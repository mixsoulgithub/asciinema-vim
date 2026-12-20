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

/// 采样时间: from + floor(k*1000/fps), k=0..N-1, N=max(1, ceil((to-from)*fps/1000)),
/// 最后一帧严格小于 to。
pub(crate) fn frame_times_ms(
    from_ms: i64,
    to_ms: i64,
    fps: u32,
) -> Result<Vec<i64>, String> {
    if fps == 0 {
        return Err("fps must be positive".to_string());
    }
    if to_ms <= from_ms {
        return Err("video range must have positive duration".to_string());
    }
    let duration = (to_ms - from_ms) as u128;
    let count = (duration * fps as u128 + 999) / 1000;
    if count == 0 {
        return Err("video range must produce at least one frame".to_string());
    }
    if count > MAX_VIDEO_FRAMES {
        return Err(format!(
            "video would require {} frames (limit {}); use --from/--to to export a shorter range",
            count, MAX_VIDEO_FRAMES
        ));
    }
    let mut times = Vec::with_capacity(count as usize);
    for k in 0..count {
        let offset = (k * 1000 / fps as u128) as i64;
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
}

// 内存 Cast 视频导出核心,不读写磁盘 timeline cache
#[allow(clippy::too_many_arguments)]
pub fn export_video_cast<C, P>(
    cast: &Cast,
    from_ms: i64,
    to_ms: i64,
    fps: u32,
    output: &Path,
    options: vt_render::RenderOptions,
    ffmpeg: Option<&Path>,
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
    if cancel() {
        return Err("export cancelled".to_string());
    }
    let format = video_format(output)?;
    let times = frame_times_ms(from_ms, to_ms, fps)?;
    let mut renderer = vt_render::Renderer::new(options)?;
    let index = crate::timeline::TimelineIndex::build(&cast.events, &cast.header)?;
    let mut replay = Replay::new(cast);
    replay
        .seek_with_index(&cast.events, &cast.header, from_ms, Some(&index))
        .map_err(|e| format!("replay error: {}", e))?;
    let (canvas_cols, canvas_rows) = replay.vt.size();
    if canvas_cols == 0 || canvas_rows == 0 {
        return Err("recording frame has empty terminal size".to_string());
    }
    let pixel_size = renderer.frame_size(canvas_cols, canvas_rows);
    if pixel_size.0 == 0 || pixel_size.1 == 0 {
        return Err("renderer produced empty frame size".to_string());
    }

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
                pixel_size,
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
                pixel_size,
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
    })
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
        &args.output,
        options,
        args.ffmpeg.as_deref(),
        &|| false,
        &mut |_, _| {},
    )?;

    let summary = json!({
        "output": args.output.display().to_string(),
        "format": output.format.name(),
        "width": output.width,
        "height": output.height,
        "from_ms": from_ms,
        "to_ms": to_ms,
        "duration_ms": to_ms - from_ms,
        "fps": args.fps,
        "frames": output.frames,
        "ffmpeg_version": output.ffmpeg_version,
    });
    if args.json {
        print_json(&summary)?;
    } else {
        println!(
            "wrote {} ({}, {}x{}, {} frames @ {} fps, {}ms)",
            args.output.display(),
            output.format.name(),
            output.width,
            output.height,
            output.frames,
            args.fps,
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
    pixel_size: (u32, u32),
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
            let frame = renderer.render(&screen)?;
            if (frame.width, frame.height) != pixel_size {
                return Err(format!(
                    "renderer frame size mismatch: expected {}x{}, got {}x{}",
                    pixel_size.0, pixel_size.1, frame.width, frame.height
                ));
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
    pixel_size: (u32, u32),
    cancel: &C,
    progress: &mut P,
) -> Result<(), String>
where
    C: Fn() -> bool,
    P: FnMut(usize, usize),
{
    let width = u16::try_from(pixel_size.0)
        .map_err(|_| "GIF width exceeds 65535".to_string())?;
    let height = u16::try_from(pixel_size.1)
        .map_err(|_| "GIF height exceeds 65535".to_string())?;
    let tmp = unique_temp_path(target)?;
    let result = (|| -> Result<(), String> {
        let file = File::create(&tmp)
            .map_err(|e| format!("failed to create {}: {}", tmp.display(), e))?;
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
            pixel_size,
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
            args.extend(["-c:v", encoder, "-pix_fmt", "yuv420p"].iter().map(OsString::from));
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
    pixel_size: (u32, u32),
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
            pixel_size,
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
        let times = frame_times_ms(0, 1000, 15).unwrap();
        assert_eq!(times.len(), 15);
        assert_eq!(times[0], 0);
        assert_eq!(times[14], 933);
        assert!(times.iter().all(|&t| t < 1000));

        let delays = frame_delays_cs(15, 15);
        assert_eq!(delays.len(), 15);
        let total: u32 = delays.iter().map(|&d| d as u32).sum();
        assert_eq!(total, 100);

        let times = frame_times_ms(500, 1000, 15).unwrap();
        assert_eq!(times.len(), 8);
        assert_eq!(times[0], 500);
        assert!(times.iter().all(|&t| t >= 500 && t < 1000));

        let times = frame_times_ms(0, 1, 15).unwrap();
        assert_eq!(times.len(), 1);
        assert_eq!(times[0], 0);

        let times = frame_times_ms(0, 1001, 1).unwrap();
        assert_eq!(times, vec![0, 1000]);

        let delays = frame_delays_cs(8, 15);
        let total: u32 = delays.iter().map(|&d| d as u32).sum();
        assert_eq!(total, 53);

        let delays = frame_delays_cs(60, 60);
        assert_eq!(delays.len(), 60);
        assert!(delays.iter().all(|&d| d >= 1));
        let total: u32 = delays.iter().map(|&d| d as u32).sum();
        assert_eq!(total, 100);

        assert!(frame_times_ms(10, 10, 15).is_err());
    }

    #[test]
    fn format_and_ffmpeg_args() {
        assert_eq!(video_format(Path::new("a.gif")).unwrap(), VideoFormat::Gif);
        assert_eq!(video_format(Path::new("a.MP4")).unwrap(), VideoFormat::Mp4);
        assert_eq!(video_format(Path::new("a.webm")).unwrap(), VideoFormat::Webm);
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
            formats: FormatCaps { mp4: true, webm: true },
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
        let events =
            crate::cut::compute_gap_delete_events(&cast, 500, 1000, &state_s, &state_e);
        let edited = Cast {
            events,
            ..cast.clone()
        };
        let options = super::super::build_render_options(
            None,
            &edited.header,
            None,
            None,
            None,
        )
        .unwrap();
        let out = dir.join("edited.gif");
        let mut last_progress = (0usize, 0usize);
        let mut progress = |done: usize, total: usize| last_progress = (done, total);
        let result = export_video_cast(
            &edited,
            0,
            1000,
            super::super::DEFAULT_VIDEO_FPS,
            &out,
            options,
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
        let options = super::super::build_render_options(
            None,
            &edited.header,
            None,
            None,
            None,
        )
        .unwrap();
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
            &cancelled,
            options,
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
