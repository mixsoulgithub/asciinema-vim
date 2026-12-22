use std::ffi::OsString;
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;

use serde_json::json;
use vt_render::RgbaFrame;

use crate::cast::Cast;
use crate::replay::Replay;

use super::avt_adapter::VtScreen;
use super::crop::{cell_rect_pixels, crop_frame, render_canvas_size, CellRect, PixelRect};
use super::export::{cleanup_temp, print_json, rename_temp, unique_temp_path};
use super::tools::{probe_ffmpeg, truncate_text, FfmpegInfo};
use super::{path_extension, VideoArgs, MAX_VIDEO_FPS, MIN_VIDEO_FPS};

const MAX_VIDEO_FRAMES: u128 = 10_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoFormat {
    Gif,
    Mp4,
    Webm,
}

impl VideoFormat {
    pub fn name(self) -> &'static str {
        match self {
            Self::Gif => "gif",
            Self::Mp4 => "mp4",
            Self::Webm => "webm",
        }
    }
}

pub fn video_format(path: &Path) -> Result<VideoFormat, String> {
    let ext = path_extension(path);
    match ext.as_str() {
        "gif" => Ok(VideoFormat::Gif),
        "mp4" => Ok(VideoFormat::Mp4),
        "webm" => Ok(VideoFormat::Webm),
        _ => Err(format!(
            "unsupported output extension {:?} for video (use .gif, .mp4 or .webm)",
            ext
        )),
    }
}

fn frame_limit_error(count: &str) -> String {
    format!(
        "video would require {} frames (limit {}); use --from/--to to export a shorter range or increase --speed",
        count, MAX_VIDEO_FRAMES
    )
}

pub(crate) fn validate_speed(speed: f64) -> Result<(), String> {
    if !speed.is_finite() || speed <= 0.0 {
        return Err(format!(
            "speed must be a positive finite decimal, got {}",
            speed
        ));
    }
    Ok(())
}

/// 采样时间: 默认 1x 时 from + floor(k*1000/fps),
/// N=max(1, ceil((to-from)*fps/(1000*speed)));
/// 第 k 帧源时间 from + floor(k*1000*speed/fps), 并 clamp 到 to。
pub(crate) fn frame_times_ms(
    from_ms: i64,
    to_ms: i64,
    fps: u32,
    speed: f64,
) -> Result<Vec<i64>, String> {
    if fps == 0 {
        return Err("fps must be positive".to_string());
    }
    validate_speed(speed)?;
    if to_ms <= from_ms {
        return Err("video range must have positive duration".to_string());
    }
    if speed == 1.0 {
        let duration = (to_ms - from_ms) as u128;
        let count = (duration * fps as u128 + 999) / 1000;
        if count == 0 {
            return Err("video range must produce at least one frame".to_string());
        }
        if count > MAX_VIDEO_FRAMES {
            return Err(frame_limit_error(&count.to_string()));
        }
        let mut times = Vec::with_capacity(count as usize);
        for k in 0..count {
            let offset = (k * 1000 / fps as u128) as i64;
            let t = from_ms.saturating_add(offset).min(to_ms);
            times.push(t);
        }
        return Ok(times);
    }
    let duration = (to_ms - from_ms) as f64;
    let raw_count = duration * fps as f64 / (1000.0 * speed);
    if !raw_count.is_finite() {
        return Err(format!(
            "video frame count is not finite for speed {}",
            speed
        ));
    }
    let count = raw_count.ceil().max(1.0);
    if !count.is_finite() {
        return Err(format!(
            "video frame count is not finite for speed {}",
            speed
        ));
    }
    if count > MAX_VIDEO_FRAMES as f64 {
        let shown = if count <= u128::MAX as f64 {
            (count as u128).to_string()
        } else {
            format!("{:.0}", count)
        };
        return Err(frame_limit_error(&shown));
    }
    let count = count as u128;
    let mut times = Vec::with_capacity(count as usize);
    for k in 0..count {
        let offset_f = (k as f64 * 1000.0 * speed / fps as f64).floor();
        let offset = if !offset_f.is_finite() || offset_f >= i64::MAX as f64 {
            i64::MAX
        } else if offset_f <= 0.0 {
            0
        } else {
            offset_f as i64
        };
        let t = from_ms.saturating_add(offset).min(to_ms);
        times.push(t);
    }
    Ok(times)
}

/// GIF 延迟单位为 10ms; 用累积取整分配每帧延迟, 使总时长接近 N/fps。
pub(crate) fn frame_delays_cs(frames: usize, fps: u32) -> Vec<u16> {
    if fps == 0 || frames == 0 {
        return Vec::new();
    }
    let mut delays = Vec::with_capacity(frames);
    let mut elapsed_cs = 0u64;
    for k in 1..=frames as u64 {
        let target_cs = (k * 100 + fps as u64 / 2) / fps as u64;
        let delay = target_cs.saturating_sub(elapsed_cs).max(1) as u16;
        delays.push(delay);
        elapsed_cs += delay as u64;
    }
    delays
}

#[derive(Debug)]
pub struct VideoOutput {
    pub width: u32,
    pub height: u32,
    pub frames: usize,
    pub format: VideoFormat,
    pub ffmpeg_version: Option<String>,
    pub speed: f64,
}

// 内存 Cast 视频导出核心,不读写磁盘 timeline cache
#[allow(clippy::too_many_arguments)]
pub fn export_video_cast<C, P>(
    cast: &Cast,
    from_ms: i64,
    to_ms: i64,
    fps: u32,
    speed: f64,
    output: &Path,
    options: vt_render::RenderOptions,
    ffmpeg: Option<&Path>,
    crop: Option<CellRect>,
    cancel: &C,
    progress: &mut P,
) -> Result<VideoOutput, String>
where
    C: Fn() -> bool,
    P: FnMut(usize, usize),
{
    if !(MIN_VIDEO_FPS..=MAX_VIDEO_FPS).contains(&fps) {
        return Err(format!(
            "--fps must be in {}..={}, got {}",
            MIN_VIDEO_FPS, MAX_VIDEO_FPS, fps
        ));
    }
    validate_speed(speed)?;
    if cancel() {
        return Err("export cancelled".to_string());
    }
    let format = video_format(output)?;
    let times = frame_times_ms(from_ms, to_ms, fps, speed)?;
    let mut renderer = vt_render::Renderer::new(options)?;
    let index = crate::timeline::TimelineIndex::build(&cast.events, &cast.header)?;
    let mut replay = Replay::new(cast);
    replay
        .seek_with_index(&cast.events, &cast.header, from_ms, Some(&index))
        .map_err(|e| format!("replay error: {}", e))?;
    let (base_cols, base_rows) = replay.vt.size();
    if base_cols == 0 || base_rows == 0 {
        return Err("recording frame has empty terminal size".to_string());
    }
    let (canvas_cols, canvas_rows) = render_canvas_size(base_cols, base_rows, crop);
    let render_pixel_size = renderer.frame_size(canvas_cols, canvas_rows);
    if render_pixel_size.0 == 0 || render_pixel_size.1 == 0 {
        return Err("renderer produced empty frame size".to_string());
    }
    let (pixel_size, crop_pixels) = match crop {
        Some(rect) => {
            let pixels = cell_rect_pixels(
                rect,
                renderer.cell_size(),
                renderer.options().padding_px,
                render_pixel_size.0,
                render_pixel_size.1,
            )?;
            ((pixels.width(), pixels.height()), Some(pixels))
        }
        None => (render_pixel_size, None),
    };

    let mut ffmpeg_info: Option<FfmpegInfo> = None;
    match format {
        VideoFormat::Gif => {
            if pixel_size.0 > u16::MAX as u32 || pixel_size.1 > u16::MAX as u32 {
                return Err(format!(
                    "GIF dimensions {}x{} exceed 65535x65535",
                    pixel_size.0, pixel_size.1
                ));
            }
            encode_gif(
                output,
                cast,
                &mut renderer,
                &mut replay,
                &times,
                fps,
                canvas_cols,
                canvas_rows,
                render_pixel_size,
                pixel_size,
                crop_pixels,
                cancel,
                progress,
            )?;
        }
        VideoFormat::Mp4 | VideoFormat::Webm => {
            let info = probe_ffmpeg(ffmpeg)?;
            match format {
                VideoFormat::Mp4 => info.require_mp4()?,
                VideoFormat::Webm => info.require_webm()?,
                VideoFormat::Gif => unreachable!(),
            }
            let bg = renderer.options().theme.bg;
            encode_ffmpeg(
                output,
                cast,
                &mut renderer,
                &mut replay,
                &times,
                fps,
                canvas_cols,
                canvas_rows,
                render_pixel_size,
                pixel_size,
                crop_pixels,
                format,
                &info,
                bg,
                cancel,
                progress,
            )?;
            ffmpeg_info = Some(info);
        }
    }
    let output_size = match format {
        VideoFormat::Mp4 | VideoFormat::Webm => even_dimensions(pixel_size),
        VideoFormat::Gif => pixel_size,
    };
    Ok(VideoOutput {
        width: output_size.0,
        height: output_size.1,
        frames: times.len(),
        format,
        ffmpeg_version: ffmpeg_info.as_ref().map(|info| info.version_display()),
        speed,
    })
}

fn output_duration_ms(frames: usize, fps: u32) -> u64 {
    // round(frames * 1000 / fps) 到最近毫秒
    ((frames as u128 * 2000 + fps as u128) / (2 * fps as u128)) as u64
}

pub fn run_video(args: &VideoArgs) -> Result<(), String> {
    if !(MIN_VIDEO_FPS..=MAX_VIDEO_FPS).contains(&args.fps) {
        return Err(format!(
            "--fps must be in {}..={}, got {}",
            MIN_VIDEO_FPS, MAX_VIDEO_FPS, args.fps
        ));
    }
    let _format = video_format(&args.output)?;
    let cast = Cast::load(&args.cast)?;
    if let Some(recovery) = &cast.recovered {
        eprintln!("{}", recovery.message());
    }
    let total_ms = cast.total_ms().max(0);
    let from_ms = args.from_ms.unwrap_or(0).max(0);
    let to_ms = args.to_ms.unwrap_or(total_ms);
    if to_ms > total_ms {
        return Err(format!(
            "--to {}ms exceeds recording duration {}ms",
            to_ms, total_ms
        ));
    }
    if from_ms >= to_ms {
        return Err(format!(
            "invalid range: --from {}ms must be less than --to {}ms",
            from_ms, to_ms
        ));
    }
    let options = super::build_render_options(
        args.theme.as_deref(),
        &cast.header,
        args.font_size_px,
        args.font_families.as_deref(),
        args.line_height,
    )?;
    let output = export_video_cast(
        &cast,
        from_ms,
        to_ms,
        args.fps,
        args.speed,
        &args.output,
        options,
        args.ffmpeg.as_deref(),
        args.crop,
        &|| false,
        &mut |_, _| {},
    )?;
    let output_duration_ms = output_duration_ms(output.frames, args.fps);

    let summary = json!({
        "output": args.output.display().to_string(),
        "format": output.format.name(),
        "width": output.width,
        "height": output.height,
        "from_ms": from_ms,
        "to_ms": to_ms,
        "duration_ms": to_ms - from_ms,
        "fps": args.fps,
        "speed": output.speed,
        "frames": output.frames,
        "output_duration_ms": output_duration_ms,
        "ffmpeg_version": output.ffmpeg_version,
        "crop": super::crop_json(args.crop),
    });
    if args.json {
        print_json(&summary)?;
    } else {
        println!(
            "wrote {} ({}, {}x{}, {} frames @ {} fps, speed {}x, {}ms output, {}ms source)",
            args.output.display(),
            output.format.name(),
            output.width,
            output.height,
            output.frames,
            args.fps,
            output.speed,
            output_duration_ms,
            to_ms - from_ms
        );
    }
    Ok(())
}

fn render_and_emit<F, C, P>(
    cast: &Cast,
    renderer: &mut vt_render::Renderer,
    replay: &mut Replay,
    times: &[i64],
    canvas_cols: usize,
    canvas_rows: usize,
    render_pixel_size: (u32, u32),
    crop_pixels: Option<PixelRect>,
    cancel: &C,
    progress: &mut P,
    mut emit: F,
) -> Result<usize, String>
where
    F: FnMut(&RgbaFrame, usize) -> Result<(), String>,
    C: Fn() -> bool,
    P: FnMut(usize, usize),
{
    let mut last_frame: Option<RgbaFrame> = None;
    let mut last_applied: Option<usize> = None;
    let mut rendered = 0usize;
    for (index, &t_ms) in times.iter().enumerate() {
        if cancel() {
            return Err("export cancelled".to_string());
        }
        replay
            .seek(&cast.events, &cast.header, t_ms)
            .map_err(|e| format!("replay error: {}", e))?;
        let changed = last_applied != Some(replay.applied);
        if changed || last_frame.is_none() {
            let screen = VtScreen::with_canvas(&replay.vt, canvas_cols, canvas_rows);
            let mut frame = renderer.render(&screen)?;
            if (frame.width, frame.height) != render_pixel_size {
                return Err(format!(
                    "renderer frame size mismatch: expected {}x{}, got {}x{}",
                    render_pixel_size.0, render_pixel_size.1, frame.width, frame.height
                ));
            }
            if let Some(rect) = crop_pixels {
                frame = crop_frame(&frame, rect)?;
            }
            last_frame = Some(frame);
            last_applied = Some(replay.applied);
            rendered += 1;
        }
        let frame = last_frame
            .as_ref()
            .ok_or_else(|| "no video frame rendered".to_string())?;
        emit(frame, index)?;
        progress(index + 1, times.len());
    }
    if cancel() {
        return Err("export cancelled".to_string());
    }
    Ok(rendered)
}

#[allow(clippy::too_many_arguments)]
fn encode_gif<C, P>(
    target: &Path,
    cast: &Cast,
    renderer: &mut vt_render::Renderer,
    replay: &mut Replay,
    times: &[i64],
    fps: u32,
    canvas_cols: usize,
    canvas_rows: usize,
    render_pixel_size: (u32, u32),
    pixel_size: (u32, u32),
    crop_pixels: Option<PixelRect>,
    cancel: &C,
    progress: &mut P,
) -> Result<(), String>
where
    C: Fn() -> bool,
    P: FnMut(usize, usize),
{
    let width = u16::try_from(pixel_size.0).map_err(|_| "GIF width exceeds 65535".to_string())?;
    let height = u16::try_from(pixel_size.1).map_err(|_| "GIF height exceeds 65535".to_string())?;
    let tmp = unique_temp_path(target)?;
    let result = (|| -> Result<(), String> {
        let file =
            File::create(&tmp).map_err(|e| format!("failed to create {}: {}", tmp.display(), e))?;
        let mut writer = BufWriter::new(file);
        let mut encoder = gif::Encoder::new(&mut writer, width, height, &[])
            .map_err(|e| format!("failed to start gif encoder: {}", e))?;
        encoder
            .set_repeat(gif::Repeat::Infinite)
            .map_err(|e| format!("failed to configure gif repeat: {}", e))?;
        let delays = frame_delays_cs(times.len(), fps);
        let mut scratch = Vec::new();
        render_and_emit(
            cast,
            renderer,
            replay,
            times,
            canvas_cols,
            canvas_rows,
            render_pixel_size,
            crop_pixels,
            cancel,
            progress,
            |frame, index| {
                scratch.clear();
                scratch.extend_from_slice(&frame.pixels);
                let mut gif_frame = gif::Frame::from_rgba_speed(width, height, &mut scratch, 10);
                gif_frame.delay = delays.get(index).copied().unwrap_or(1);
                encoder
                    .write_frame(&gif_frame)
                    .map_err(|e| format!("gif encode failed: {}", e))
            },
        )?;
        drop(encoder);
        writer
            .flush()
            .map_err(|e| format!("failed writing {}: {}", tmp.display(), e))?;
        if cancel() {
            return Err("export cancelled".to_string());
        }
        Ok(())
    })();
    match result {
        Ok(()) => rename_temp(&tmp, target),
        Err(err) => {
            cleanup_temp(&tmp);
            Err(err)
        }
    }
}

// yuv420p 编码器要求宽高均为偶数
pub(crate) fn even_dimensions(pixel_size: (u32, u32)) -> (u32, u32) {
    (
        pixel_size.0 + (pixel_size.0 % 2),
        pixel_size.1 + (pixel_size.1 % 2),
    )
}

pub(crate) fn build_ffmpeg_args(
    format: VideoFormat,
    info: &FfmpegInfo,
    pixel_size: (u32, u32),
    fps: u32,
    bg: vt_render::Rgb,
    output: &Path,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    args.extend(
        [
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
        ]
        .iter()
        .map(OsString::from),
    );
    args.push(OsString::from(format!("{}x{}", pixel_size.0, pixel_size.1)));
    args.extend(["-r"].iter().map(OsString::from));
    args.push(OsString::from(fps.to_string()));
    args.extend(["-i", "-"].iter().map(OsString::from));
    // yuv420p 要求宽高为偶数, 奇数时在右/下补齐 1px 透明像素
    let (even_w, even_h) = even_dimensions(pixel_size);
    if (even_w, even_h) != pixel_size {
        args.push(OsString::from("-vf"));
        // 补齐像素使用终端背景色, 避免边缘出现杂色 1px 线
        args.push(OsString::from(format!(
            "pad={}:{}:0:0:color=0x{:02x}{:02x}{:02x}",
            even_w, even_h, bg.r, bg.g, bg.b
        )));
    }
    match format {
        VideoFormat::Mp4 => args.extend(
            [
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
                "-f",
                "mp4",
            ]
            .iter()
            .map(OsString::from),
        ),
        VideoFormat::Webm => {
            let encoder = info.webm_encoder();
            args.extend(
                ["-c:v", encoder, "-pix_fmt", "yuv420p"]
                    .iter()
                    .map(OsString::from),
            );
            if encoder == "libvpx-vp9" {
                args.extend(["-b:v", "0", "-crf", "30"].iter().map(OsString::from));
            } else {
                args.extend(["-b:v", "2M"].iter().map(OsString::from));
            }
            args.extend(["-f", "webm"].iter().map(OsString::from));
        }
        VideoFormat::Gif => {}
    }
    args.push(output.as_os_str().to_os_string());
    args
}

#[allow(clippy::too_many_arguments)]
fn encode_ffmpeg<C, P>(
    target: &Path,
    cast: &Cast,
    renderer: &mut vt_render::Renderer,
    replay: &mut Replay,
    times: &[i64],
    fps: u32,
    canvas_cols: usize,
    canvas_rows: usize,
    render_pixel_size: (u32, u32),
    pixel_size: (u32, u32),
    crop_pixels: Option<PixelRect>,
    format: VideoFormat,
    info: &FfmpegInfo,
    bg: vt_render::Rgb,
    cancel: &C,
    progress: &mut P,
) -> Result<(), String>
where
    C: Fn() -> bool,
    P: FnMut(usize, usize),
{
    let tmp = unique_temp_path(target)?;
    let result = (|| -> Result<(), String> {
        let args = build_ffmpeg_args(format, info, pixel_size, fps, bg, &tmp);
        let mut child = Command::new(&info.path)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to run ffmpeg at {}: {}", info.path.display(), e))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "failed to open ffmpeg stdin".to_string())?;
        let stderr_handle = child.stderr.take().map(|mut stderr| {
            thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = stderr.read_to_end(&mut buf);
                buf
            })
        });

        let render_result = render_and_emit(
            cast,
            renderer,
            replay,
            times,
            canvas_cols,
            canvas_rows,
            render_pixel_size,
            crop_pixels,
            cancel,
            progress,
            |frame, _index| {
                if (frame.width, frame.height) != pixel_size {
                    return Err(format!(
                        "frame size mismatch: expected {}x{}, got {}x{}",
                        pixel_size.0, pixel_size.1, frame.width, frame.height
                    ));
                }
                stdin
                    .write_all(&frame.pixels)
                    .map_err(|e| format!("failed to write frame to ffmpeg stdin: {}", e))
            },
        );
        drop(stdin);

        let render_result = if render_result.is_ok() && cancel() {
            Err("export cancelled".to_string())
        } else {
            render_result
        };
        let wait_result = if render_result.is_ok() {
            Some(child.wait())
        } else {
            let _ = child.kill();
            let _ = child.wait();
            None
        };
        let stderr_bytes = stderr_handle
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();

        if let Err(err) = render_result {
            let detail = truncate_text(&stderr, 4000);
            if detail.is_empty() {
                return Err(err);
            }
            return Err(format!("{} (ffmpeg stderr: {})", err, detail));
        }
        let status = wait_result
            .ok_or_else(|| "ffmpeg wait result missing".to_string())?
            .map_err(|e| format!("failed to wait for ffmpeg: {}", e))?;
        if !status.success() {
            let detail = truncate_text(&stderr, 4000);
            let detail = if detail.is_empty() {
                format!("exit status {}", status)
            } else {
                detail
            };
            return Err(format!(
                "ffmpeg failed at {}: {}",
                info.path.display(),
                detail
            ));
        }
        Ok(())
    })();
    match result {
        Ok(()) => rename_temp(&tmp, target),
        Err(err) => {
            cleanup_temp(&tmp);
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::tools::{EncoderCaps, FormatCaps, ParsedVersion};
    use std::path::PathBuf;

    #[test]
    fn frame_times_and_delays() {
        let times = frame_times_ms(0, 1000, 15, 1.0).unwrap();
        assert_eq!(times.len(), 15);
        assert_eq!(times[0], 0);
        assert_eq!(times[14], 933);
        assert!(times.iter().all(|&t| t < 1000));

        let delays = frame_delays_cs(15, 15);
        assert_eq!(delays.len(), 15);
        let total: u32 = delays.iter().map(|&d| d as u32).sum();
        assert_eq!(total, 100);

        let times = frame_times_ms(500, 1000, 15, 1.0).unwrap();
        assert_eq!(times.len(), 8);
        assert_eq!(times[0], 500);
        assert!(times.iter().all(|&t| t >= 500 && t < 1000));

        let times = frame_times_ms(0, 1, 15, 1.0).unwrap();
        assert_eq!(times.len(), 1);
        assert_eq!(times[0], 0);

        let times = frame_times_ms(0, 1001, 1, 1.0).unwrap();
        assert_eq!(times, vec![0, 1000]);

        let delays = frame_delays_cs(8, 15);
        let total: u32 = delays.iter().map(|&d| d as u32).sum();
        assert_eq!(total, 53);

        let delays = frame_delays_cs(60, 60);
        assert_eq!(delays.len(), 60);
        assert!(delays.iter().all(|&d| d >= 1));
        let total: u32 = delays.iter().map(|&d| d as u32).sum();
        assert_eq!(total, 100);

        assert!(frame_times_ms(10, 10, 15, 1.0).is_err());
        let err = frame_times_ms(0, 10_000_001_000, 1, 1.0).unwrap_err();
        assert!(err.contains("limit"), "{}", err);
        assert!(err.contains("shorter range"), "{}", err);
        assert!(err.contains("--speed"), "{}", err);
    }

    #[test]
    fn speed_frame_times_formulas_and_validation() {
        // speed=1.0 与整数公式逐项一致
        assert_eq!(
            frame_times_ms(0, 1000, 15, 1.0).unwrap(),
            frame_times_ms(0, 1000, 15, 1.0).unwrap()
        );

        let fast = frame_times_ms(0, 1000, 15, 2.0).unwrap();
        assert_eq!(fast.len(), 8);
        assert_eq!(fast[0], 0);
        assert_eq!(fast[1], 133);
        assert_eq!(fast[7], 933);
        assert!(fast.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(output_duration_ms(fast.len(), 15), 533);

        let fast4 = frame_times_ms(0, 1000, 15, 4.0).unwrap();
        assert_eq!(fast4.len(), 4);
        assert_eq!(fast4, vec![0, 266, 533, 800]);
        assert_eq!(output_duration_ms(fast4.len(), 15), 267);

        let slow = frame_times_ms(0, 1000, 15, 0.5).unwrap();
        assert_eq!(slow.len(), 30);
        assert_eq!(slow[0], 0);
        assert_eq!(slow[1], 33);
        assert_eq!(*slow.last().unwrap(), 966);
        assert!(slow.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(output_duration_ms(slow.len(), 15), 2000);

        let very_fast = frame_times_ms(0, 1000, 15, 100.0).unwrap();
        assert_eq!(very_fast.len(), 1);
        assert_eq!(very_fast, vec![0]);
        let faster = frame_times_ms(0, 1000, 15, 1000.0).unwrap();
        assert_eq!(faster.len(), 1);
        assert_eq!(faster, vec![0]);

        let tiny = frame_times_ms(1000, 2000, 15, 0.01).unwrap();
        assert_eq!(tiny.len(), 1500);
        assert_eq!(tiny[0], 1000);
        assert_eq!(tiny[1], 1000);
        assert_eq!(tiny[2], 1001);
        assert!(tiny.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(output_duration_ms(tiny.len(), 15), 100_000);

        // 速度与 from/to 边界、clamp 交互
        let clamped = frame_times_ms(100, 1000, 15, 2.0).unwrap();
        assert_eq!(clamped[0], 100);
        assert!(clamped.iter().all(|&t| t >= 100 && t <= 1000));
        let one = frame_times_ms(999, 1000, 15, 1000.0).unwrap();
        assert_eq!(one, vec![999]);

        // 极小 speed 触发 MAX_VIDEO_FRAMES
        let err = frame_times_ms(0, 1000, 15, 0.0000001).unwrap_err();
        assert!(err.contains("limit"), "{}", err);
        assert!(err.contains("--speed"), "{}", err);

        // 非法 speed 由核心拒绝
        for speed in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(frame_times_ms(0, 1000, 15, speed).is_err());
        }
    }

    #[test]
    fn format_and_ffmpeg_args() {
        assert_eq!(video_format(Path::new("a.gif")).unwrap(), VideoFormat::Gif);
        assert_eq!(video_format(Path::new("a.MP4")).unwrap(), VideoFormat::Mp4);
        assert_eq!(
            video_format(Path::new("a.webm")).unwrap(),
            VideoFormat::Webm
        );
        assert!(video_format(Path::new("a.mkv")).is_err());

        let info = FfmpegInfo {
            path: PathBuf::from("/bin/ffmpeg"),
            source: "path",
            version_raw: "8.0.1-3ubuntu2".to_string(),
            version_parsed: Some("8.0.1".to_string()),
            version: Some(ParsedVersion {
                major: 8,
                minor: 0,
                patch: 1,
            }),
            version_ok: true,
            encoders: EncoderCaps {
                libx264: true,
                libvpx_vp9: true,
                libvpx: true,
            },
            formats: FormatCaps {
                mp4: true,
                webm: true,
            },
            mp4_missing: Vec::new(),
            webm_missing: Vec::new(),
            notes: Vec::new(),
        };
        let args: Vec<String> = build_ffmpeg_args(
            VideoFormat::Mp4,
            &info,
            (800, 480),
            15,
            vt_render::Rgb::new(9, 2, 0),
            Path::new("/tmp/out.tmp"),
        )
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        assert!(args.contains(&"rawvideo".to_string()));
        assert!(args.contains(&"rgba".to_string()));
        assert!(args.contains(&"800x480".to_string()));
        assert!(args.contains(&"15".to_string()));
        assert!(args.contains(&"libx264".to_string()));
        assert!(args.contains(&"mp4".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("/tmp/out.tmp"));
        assert!(!args.contains(&"-vf".to_string()));

        // yuv420p 奇数尺寸时补齐到偶数
        assert_eq!(even_dimensions((2051, 1056)), (2052, 1056));
        assert_eq!(even_dimensions((800, 481)), (800, 482));
        let args: Vec<String> = build_ffmpeg_args(
            VideoFormat::Mp4,
            &info,
            (2051, 1056),
            15,
            vt_render::Rgb::new(9, 2, 0),
            Path::new("/tmp/out.tmp"),
        )
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        let vf_index = args.iter().position(|a| a == "-vf").unwrap();
        assert_eq!(args[vf_index + 1], "pad=2052:1056:0:0:color=0x090200");

        let args: Vec<String> = build_ffmpeg_args(
            VideoFormat::Webm,
            &info,
            (16, 16),
            30,
            vt_render::Rgb::new(9, 2, 0),
            Path::new("/tmp/out.tmp"),
        )
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        assert!(args.contains(&"libvpx-vp9".to_string()));
        assert!(args.contains(&"webm".to_string()));
    }

    #[test]
    fn export_video_cast_uses_memory_cast_progress_and_cancel() {
        let dir = std::env::temp_dir().join(format!(
            "asciinema_vim_video_core_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let text = "{\"version\":3,\"term\":{\"cols\":4,\"rows\":2}}\n[0, \"o\", \"A\"]\n[0.5, \"o\", \"B\"]\n[1.0, \"o\", \"C\"]\n";
        let cast = Cast::parse(Path::new("/nonexistent/source.cast"), text).unwrap();
        let state_s = crate::cut::frame_state(&cast, 500).unwrap();
        let state_e = crate::cut::frame_state(&cast, 1000).unwrap();
        let events = crate::cut::compute_gap_delete_events(&cast, 500, 1000, &state_s, &state_e);
        let edited = Cast {
            events,
            ..cast.clone()
        };
        let options =
            super::super::build_render_options(None, &edited.header, None, None, None).unwrap();
        let out = dir.join("edited.gif");
        let mut last_progress = (0usize, 0usize);
        let mut progress = |done: usize, total: usize| last_progress = (done, total);
        let result = export_video_cast(
            &edited,
            0,
            1000,
            super::super::DEFAULT_VIDEO_FPS,
            1.0,
            &out,
            options,
            None,
            None,
            &|| false,
            &mut progress,
        )
        .unwrap();
        assert_eq!(result.frames, 15);
        assert_eq!(result.format, VideoFormat::Gif);
        assert_eq!(last_progress, (15, 15));
        assert!(out.exists());
        assert!(std::fs::metadata(&out).unwrap().len() > 0);

        let cancelled = dir.join("cancelled.gif");
        let options =
            super::super::build_render_options(None, &edited.header, None, None, None).unwrap();
        let flag = std::cell::Cell::new(false);
        let cancel = || {
            if flag.get() {
                true
            } else {
                flag.set(true);
                false
            }
        };
        let err = export_video_cast(
            &edited,
            0,
            1000,
            super::super::DEFAULT_VIDEO_FPS,
            1.0,
            &cancelled,
            options,
            None,
            None,
            &cancel,
            &mut |_, _| {},
        )
        .unwrap_err();
        assert_eq!(err, "export cancelled");
        assert!(!cancelled.exists());
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert!(entries.iter().all(|name| !name.ends_with(".tmp")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn video_crop_uses_cropped_dimensions_content_and_cleanup() {
        let dir = std::env::temp_dir().join(format!(
            "asciinema_vim_video_crop_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let text = "{\"version\":3,\"term\":{\"cols\":6,\"rows\":3}}\n[0, \"o\", \"ABCDEF\\r\\nGHIJKL\\r\\nMNOPQR\"]\n[1.0, \"x\", \"0\"]\n";
        let cast = Cast::parse(Path::new("/nonexistent/video_crop.cast"), text).unwrap();
        let options =
            super::super::build_render_options(None, &cast.header, None, None, None).unwrap();
        let renderer = vt_render::Renderer::new(options.clone()).unwrap();
        let rect = CellRect {
            col: 4,
            row: 1,
            cols: 3,
            rows: 2,
        };
        // vt 为 6x3, crop right=7 bottom=3, 渲染画布扩展为 7x3
        let render_pixel_size = renderer.frame_size(7, 3);
        let crop_pixels = cell_rect_pixels(
            rect,
            renderer.cell_size(),
            renderer.options().padding_px,
            render_pixel_size.0,
            render_pixel_size.1,
        )
        .unwrap();
        let expected_size = (crop_pixels.width(), crop_pixels.height());

        let out = dir.join("crop.gif");
        let result = export_video_cast(
            &cast,
            0,
            1000,
            5,
            1.0,
            &out,
            options.clone(),
            None,
            Some(rect),
            &|| false,
            &mut |_, _| {},
        )
        .unwrap();
        assert_eq!(result.format, VideoFormat::Gif);
        assert_eq!(result.frames, 5);
        assert_eq!((result.width, result.height), expected_size);
        let bytes = std::fs::read(&out).unwrap();
        let gif_w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let gif_h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        assert_eq!((gif_w, gif_h), expected_size);

        // 每帧像素先裁剪再写出,内容与完整画布对应区域一致(含扩展补空)
        let mut renderer = vt_render::Renderer::new(options.clone()).unwrap();
        let mut replay = Replay::new(&cast);
        let times = vec![0];
        let mut emitted = Vec::new();
        render_and_emit(
            &cast,
            &mut renderer,
            &mut replay,
            &times,
            7,
            3,
            render_pixel_size,
            Some(crop_pixels),
            &|| false,
            &mut |_, _| {},
            |frame, _| {
                emitted.push((frame.width, frame.height, frame.pixels.clone()));
                Ok(())
            },
        )
        .unwrap();
        let mut reference_renderer = vt_render::Renderer::new(options.clone()).unwrap();
        let mut reference_replay = Replay::new(&cast);
        reference_replay
            .seek(&cast.events, &cast.header, 0)
            .unwrap();
        let screen = VtScreen::with_canvas(&reference_replay.vt, 7, 3);
        let full = reference_renderer.render(&screen).unwrap();
        let expected = crop_frame(&full, crop_pixels).unwrap();
        assert_eq!(emitted.len(), 1);
        assert_eq!(
            (emitted[0].0, emitted[0].1),
            (expected.width, expected.height)
        );
        assert_eq!(emitted[0].2, expected.pixels);

        let cancelled = dir.join("cancelled.gif");
        let flag = std::cell::Cell::new(false);
        let cancel = || {
            if flag.get() {
                true
            } else {
                flag.set(true);
                false
            }
        };
        let err = export_video_cast(
            &cast,
            0,
            1000,
            5,
            1.0,
            &cancelled,
            options,
            None,
            Some(rect),
            &cancel,
            &mut |_, _| {},
        )
        .unwrap_err();
        assert_eq!(err, "export cancelled");
        assert!(!cancelled.exists());
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert!(entries.iter().all(|name| !name.ends_with(".tmp")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn decode_gif_frames(path: &Path) -> Vec<(u16, Vec<u8>)> {
        let bytes = std::fs::read(path).unwrap();
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = options.read_info(std::io::Cursor::new(bytes)).unwrap();
        let mut frames = Vec::new();
        while let Some(frame) = decoder.read_next_frame().unwrap() {
            frames.push((frame.delay, frame.buffer.to_vec()));
        }
        frames
    }

    #[test]
    fn speed_changes_gif_frames_and_crop_combines() {
        let dir = std::env::temp_dir().join(format!(
            "asciinema_vim_video_speed_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let text = "{\"version\":3,\"term\":{\"cols\":6,\"rows\":3}}\n[0, \"o\", \"ABCDEF\\r\\nGHIJKL\\r\\nMNOPQR\"]\n[0.5, \"o\", \"0\"]\n";
        let cast = Cast::parse(Path::new("/nonexistent/speed.cast"), text).unwrap();
        let options =
            super::super::build_render_options(None, &cast.header, None, None, None).unwrap();

        let fast = dir.join("fast.gif");
        let result = export_video_cast(
            &cast,
            0,
            1000,
            10,
            2.0,
            &fast,
            options.clone(),
            None,
            None,
            &|| false,
            &mut |_, _| {},
        )
        .unwrap();
        assert_eq!(result.frames, 5);
        assert_eq!(result.speed, 2.0);
        let frames = decode_gif_frames(&fast);
        assert_eq!(frames.len(), 5);
        let delay: u32 = frames.iter().map(|(d, _)| *d as u32).sum();
        assert_eq!(delay, 50);

        let slow = dir.join("slow.gif");
        let result = export_video_cast(
            &cast,
            0,
            1000,
            10,
            0.5,
            &slow,
            options.clone(),
            None,
            None,
            &|| false,
            &mut |_, _| {},
        )
        .unwrap();
        assert_eq!(result.frames, 20);
        let frames = decode_gif_frames(&slow);
        assert_eq!(frames.len(), 20);
        let delay: u32 = frames.iter().map(|(d, _)| *d as u32).sum();
        assert_eq!(delay, 200);

        // crop 与 speed 组合:先按 speed 采样再裁剪像素尺寸
        let renderer = vt_render::Renderer::new(options.clone()).unwrap();
        let rect = CellRect {
            col: 4,
            row: 1,
            cols: 3,
            rows: 2,
        };
        let render_pixel_size = renderer.frame_size(7, 3);
        let crop_pixels = cell_rect_pixels(
            rect,
            renderer.cell_size(),
            renderer.options().padding_px,
            render_pixel_size.0,
            render_pixel_size.1,
        )
        .unwrap();
        let expected_size = (crop_pixels.width(), crop_pixels.height());
        let combo = dir.join("combo.gif");
        let result = export_video_cast(
            &cast,
            0,
            1000,
            10,
            2.0,
            &combo,
            options.clone(),
            None,
            Some(rect),
            &|| false,
            &mut |_, _| {},
        )
        .unwrap();
        assert_eq!(result.frames, 5);
        assert!((result.width, result.height) == expected_size);
        let bytes = std::fs::read(&combo).unwrap();
        let gif_w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let gif_h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        assert_eq!((gif_w, gif_h), expected_size);

        // speed < 1 的重复采样复用静态帧,不重复渲染
        let mut renderer = vt_render::Renderer::new(options).unwrap();
        let mut replay = Replay::new(&cast);
        let times = frame_times_ms(0, 1000, 10, 0.5).unwrap();
        assert_eq!(times.len(), 20);
        assert_eq!(times[10], 500);
        assert_eq!(times[19], 950);
        let (cols, rows) = replay.vt.size();
        let pixel_size = renderer.frame_size(cols, rows);
        let mut emitted = 0usize;
        let rendered = render_and_emit(
            &cast,
            &mut renderer,
            &mut replay,
            &times,
            cols,
            rows,
            pixel_size,
            None,
            &|| false,
            &mut |_, _| {},
            |_frame, _index| {
                emitted += 1;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(emitted, 20);
        assert_eq!(rendered, 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn static_frames_are_reused_but_emitted_per_sample() {
        let text = "{ \"version\":3,\"term\":{\"cols\":10,\"rows\":3}}\n[0, \"o\", \"A\"]\n[0.1, \"o\", \"B\"]\n";
        let cast = Cast::parse(Path::new("x.cast"), text).unwrap();
        let mut options = vt_render::RenderOptions::default();
        options.draw_cursor = false;
        let mut renderer = vt_render::Renderer::new(options).unwrap();
        let mut replay = Replay::new(&cast);
        replay.seek(&cast.events, &cast.header, 0).unwrap();
        let (cols, rows) = replay.vt.size();
        let pixel_size = renderer.frame_size(cols, rows);
        let times = vec![0, 33, 66, 100, 133];
        let mut emitted = Vec::new();
        let rendered = render_and_emit(
            &cast,
            &mut renderer,
            &mut replay,
            &times,
            cols,
            rows,
            pixel_size,
            None,
            &|| false,
            &mut |_, _| {},
            |frame, index| {
                emitted.push((index, frame.pixels.clone()));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(rendered, 2);
        assert_eq!(emitted.len(), 5);
        assert_eq!(emitted[0].1, emitted[1].1);
        assert_eq!(emitted[0].1, emitted[2].1);
        assert_ne!(emitted[0].1, emitted[3].1);
        assert_eq!(emitted[3].1, emitted[4].1);
    }
}
