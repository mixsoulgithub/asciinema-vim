use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;
use vt_render::encode::EncodeFormat;

use crate::cast::Cast;
use crate::replay::Replay;

use super::avt_adapter::VtScreen;
use super::{path_extension, ScreenshotArgs};

pub fn screenshot_format(path: &Path) -> Result<EncodeFormat, String> {
    let ext = path_extension(path);
    EncodeFormat::from_extension(&ext).ok_or_else(|| {
        format!(
            "unsupported output extension {:?} for screenshot (use .png, .jpg, .jpeg or .webp)",
            ext
        )
    })
}

fn format_name(format: EncodeFormat) -> &'static str {
    match format {
        EncodeFormat::Png => "png",
        EncodeFormat::Jpeg => "jpg",
        EncodeFormat::Webp => "webp",
    }
}

#[derive(Debug)]
pub struct ScreenshotOutput {
    pub width: u32,
    pub height: u32,
    pub at_ms: i64,
    pub duration_ms: i64,
}

// 内存 Cast 单帧导出核心,不读写磁盘 timeline cache
pub fn export_screenshot_cast<C, P>(
    cast: &Cast,
    at_ms: i64,
    output: &Path,
    options: vt_render::RenderOptions,
    cancel: &C,
    progress: &mut P,
) -> Result<ScreenshotOutput, String>
where
    C: Fn() -> bool,
    P: FnMut(usize, usize),
{
    if cancel() {
        return Err("export cancelled".to_string());
    }
    let format = screenshot_format(output)?;
    let total_ms = cast.total_ms().max(0);
    let at_ms = at_ms.max(0).min(total_ms);
    let mut renderer = vt_render::Renderer::new(options)?;
    let index = crate::timeline::TimelineIndex::build(&cast.events, &cast.header)?;
    let mut replay = Replay::new(cast);
    replay
        .seek_with_index(&cast.events, &cast.header, at_ms, Some(&index))
        .map_err(|e| format!("replay error: {}", e))?;
    if cancel() {
        return Err("export cancelled".to_string());
    }
    let screen = VtScreen::new(&replay.vt);
    let frame = renderer.render(&screen)?;
    let bytes = vt_render::encode::encode(&frame, format, None)?;
    if cancel() {
        return Err("export cancelled".to_string());
    }
    atomic_write_bytes(output, &bytes)?;
    progress(1, 1);
    Ok(ScreenshotOutput {
        width: frame.width,
        height: frame.height,
        at_ms,
        duration_ms: total_ms,
    })
}

pub(crate) fn run_screenshot(args: &ScreenshotArgs) -> Result<(), String> {
    let cast = Cast::load(&args.cast)?;
    if let Some(recovery) = &cast.recovered {
        eprintln!("{}", recovery.message());
    }
    let format = screenshot_format(&args.output)?;
    let options = super::build_render_options(
        args.theme.as_deref(),
        &cast.header,
        args.font_size_px,
        args.font_families.as_deref(),
        args.line_height,
    )?;
    let output = export_screenshot_cast(
        &cast,
        args.at_ms.unwrap_or(0),
        &args.output,
        options,
        &|| false,
        &mut |_, _| {},
    )?;

    let format_label = format_name(format);
    if args.json {
        let summary = json!({
            "output": args.output.display().to_string(),
            "format": format_label,
            "width": output.width,
            "height": output.height,
            "at_ms": output.at_ms,
            "duration_ms": output.duration_ms,
        });
        print_json(&summary)?;
    } else {
        println!(
            "wrote {} ({}, {}x{})",
            args.output.display(),
            format_label,
            output.width,
            output.height
        );
    }
    Ok(())
}

pub(crate) fn print_json(value: &serde_json::Value) -> Result<(), String> {
    let text = serde_json::to_string(value)
        .map_err(|e| format!("failed to encode json summary: {}", e))?;
    println!("{}", text);
    Ok(())
}

pub(crate) fn unique_temp_path(target: &Path) -> Result<PathBuf, String> {
    let file_name = target
        .file_name()
        .ok_or_else(|| format!("invalid output path: {}", target.display()))?;
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        return Err(format!(
            "output directory does not exist: {}",
            parent.display()
        ));
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_name = format!(
        ".{}.{}.{}.{}.tmp",
        file_name.to_string_lossy(),
        std::process::id(),
        nanos,
        counter
    );
    Ok(parent.join(tmp_name))
}

pub(crate) fn cleanup_temp(path: &Path) {
    let _ = fs::remove_file(path);
}

pub(crate) fn rename_temp(tmp: &Path, target: &Path) -> Result<(), String> {
    if let Err(err) = fs::rename(tmp, target) {
        cleanup_temp(tmp);
        return Err(format!(
            "failed to finalize {}: {}",
            target.display(),
            err
        ));
    }
    Ok(())
}

pub(crate) fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = unique_temp_path(target)?;
    let write_result = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.flush()?;
        Ok(())
    })();
    if let Err(err) = write_result {
        cleanup_temp(&tmp);
        return Err(format!("failed to write {}: {}", target.display(), err));
    }
    rename_temp(&tmp, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "asciinema_vim_export_{}_{}_{}",
            tag,
            std::process::id(),
            unique
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn extension_mapping() {
        assert_eq!(screenshot_format(Path::new("a.png")).unwrap(), EncodeFormat::Png);
        assert_eq!(screenshot_format(Path::new("a.JPG")).unwrap(), EncodeFormat::Jpeg);
        assert_eq!(screenshot_format(Path::new("a.jpeg")).unwrap(), EncodeFormat::Jpeg);
        assert_eq!(screenshot_format(Path::new("a.webp")).unwrap(), EncodeFormat::Webp);
        assert!(screenshot_format(Path::new("a.gif")).is_err());
        assert!(screenshot_format(Path::new("a")).is_err());
    }

    #[test]
    fn screenshot_core_exports_in_memory_edits_and_cancel() {
        let dir = temp_dir("mem_gap");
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
        let mut progress = |_, _| {};

        let gap_png = dir.join("gap.png");
        let options = super::super::build_render_options(
            None,
            &edited.header,
            None,
            None,
            None,
        )
        .unwrap();
        let output = export_screenshot_cast(
            &edited,
            700,
            &gap_png,
            options,
            &|| false,
            &mut progress,
        )
        .unwrap();
        assert_eq!(output.at_ms, 700);
        assert_eq!(output.duration_ms, 1500);

        let restored_png = dir.join("restored.png");
        let options = super::super::build_render_options(
            None,
            &edited.header,
            None,
            None,
            None,
        )
        .unwrap();
        export_screenshot_cast(
            &edited,
            1500,
            &restored_png,
            options,
            &|| false,
            &mut progress,
        )
        .unwrap();
        assert!(gap_png.exists());
        assert!(restored_png.exists());
        assert_ne!(
            fs::read(&gap_png).unwrap(),
            fs::read(&restored_png).unwrap()
        );

        let cancelled_png = dir.join("cancelled.png");
        let options = super::super::build_render_options(
            None,
            &edited.header,
            None,
            None,
            None,
        )
        .unwrap();
        let err = export_screenshot_cast(
            &edited,
            700,
            &cancelled_png,
            options,
            &|| true,
            &mut progress,
        )
        .unwrap_err();
        assert_eq!(err, "export cancelled");
        assert!(!cancelled_png.exists());

        let entries: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert!(entries.iter().all(|name| !name.ends_with(".tmp")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_preserves_target_on_rename_failure_and_cleans_temp() {
        let dir = temp_dir("atomic");
        let target = dir.join("target.png");
        fs::create_dir(&target).unwrap();
        let err = atomic_write_bytes(&target, b"data").unwrap_err();
        assert!(err.contains("finalize"));
        let entries: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(entries, vec!["target.png".to_string()]);
        assert!(target.is_dir());
        let _ = fs::remove_dir_all(&dir);
    }
}
