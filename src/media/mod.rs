pub mod avt_adapter;
pub mod crop;
pub mod export;
pub mod sheet;
pub mod tools;
pub mod video;

use crop::CellRect;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct ScreenshotArgs {
    pub cast: PathBuf,
    pub at_ms: Option<i64>,
    pub output: PathBuf,
    pub crop: Option<CellRect>,
    pub theme: Option<String>,
    pub font_size_px: Option<f32>,
    pub font_families: Option<Vec<String>>,
    pub line_height: Option<f32>,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VideoArgs {
    pub cast: PathBuf,
    pub output: PathBuf,
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
    pub fps: u32,
    pub speed: f64,
    pub crop: Option<CellRect>,
    pub theme: Option<String>,
    pub font_size_px: Option<f32>,
    pub font_families: Option<Vec<String>>,
    pub line_height: Option<f32>,
    pub ffmpeg: Option<PathBuf>,
    pub json: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DoctorArgs {
    pub json: bool,
}

pub const DEFAULT_VIDEO_FPS: u32 = 15;
pub const MIN_VIDEO_FPS: u32 = 1;
pub const MAX_VIDEO_FPS: u32 = 60;

pub fn run(args: &[String]) -> Result<(), String> {
    let Some(command) = args.first() else {
        return Err("missing media subcommand".to_string());
    };
    match command.as_str() {
        "screenshot" => {
            let parsed = parse_screenshot_args(&args[1..])?;
            export::run_screenshot(&parsed)
        }
        "video" => {
            let parsed = parse_video_args(&args[1..])?;
            video::run_video(&parsed)
        }
        "doctor" => {
            let parsed = parse_doctor_args(&args[1..])?;
            tools::run_doctor(parsed.json)
        }
        "sheet" => {
            let parsed = sheet::parse_sheet_args(&args[1..])?;
            sheet::run_sheet(&parsed)
        }
        other => Err(format!("unknown media command {:?}", other)),
    }
}

pub fn parse_screenshot_args(args: &[String]) -> Result<ScreenshotArgs, String> {
    let mut parsed = ScreenshotArgs {
        cast: PathBuf::new(),
        at_ms: None,
        output: PathBuf::new(),
        crop: None,
        theme: None,
        font_size_px: None,
        font_families: None,
        line_height: None,
        json: false,
    };
    let mut cast: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--at" => {
                let value = next_value(args, &mut i, "--at")?;
                if parsed.at_ms.is_some() {
                    return Err("duplicate option --at".to_string());
                }
                parsed.at_ms = Some(parse_time_value("--at", value)?);
            }
            "-o" | "--output" => {
                let value = next_value(args, &mut i, arg)?;
                if output.is_some() {
                    return Err("duplicate option -o".to_string());
                }
                output = Some(PathBuf::from(value));
            }
            "--crop" => {
                if parsed.crop.is_some() {
                    return Err("duplicate option --crop".to_string());
                }
                let value = next_value(args, &mut i, "--crop")?;
                parsed.crop = Some(parse_cli_crop(value)?);
            }
            "--theme" => {
                let value = next_value(args, &mut i, "--theme")?;
                set_string_once(&mut parsed.theme, value, "--theme")?;
            }
            "--font-size" => {
                let value = next_value(args, &mut i, "--font-size")?;
                if parsed.font_size_px.is_some() {
                    return Err("duplicate option --font-size".to_string());
                }
                parsed.font_size_px = Some(parse_positive_f32("--font-size", value)?);
            }
            "--font-family" => {
                let value = next_value(args, &mut i, "--font-family")?;
                if parsed.font_families.is_some() {
                    return Err("duplicate option --font-family".to_string());
                }
                parsed.font_families = Some(parse_font_families(value)?);
            }
            "--line-height" => {
                let value = next_value(args, &mut i, "--line-height")?;
                if parsed.line_height.is_some() {
                    return Err("duplicate option --line-height".to_string());
                }
                parsed.line_height = Some(parse_positive_f32("--line-height", value)?);
            }
            "--json" => parsed.json = true,
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("unknown option {}", other));
            }
            other => {
                if cast.is_some() {
                    return Err(format!("unexpected argument {}", other));
                }
                cast = Some(PathBuf::from(other));
            }
        }
        i += 1;
    }
    parsed.cast = cast.ok_or_else(|| "missing <cast> path".to_string())?;
    let output = output.ok_or_else(|| "-o <path> is required".to_string())?;
    export::screenshot_format(&output)?;
    parsed.output = output;
    Ok(parsed)
}

pub fn parse_video_args(args: &[String]) -> Result<VideoArgs, String> {
    let mut parsed = VideoArgs {
        cast: PathBuf::new(),
        output: PathBuf::new(),
        from_ms: None,
        to_ms: None,
        fps: DEFAULT_VIDEO_FPS,
        speed: 1.0,
        crop: None,
        theme: None,
        font_size_px: None,
        font_families: None,
        line_height: None,
        ffmpeg: None,
        json: false,
    };
    let mut cast: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut fps_seen = false;
    let mut speed_seen = false;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--from" => {
                let value = next_value(args, &mut i, "--from")?;
                if parsed.from_ms.is_some() {
                    return Err("duplicate option --from".to_string());
                }
                parsed.from_ms = Some(parse_time_value("--from", value)?);
            }
            "--to" => {
                let value = next_value(args, &mut i, "--to")?;
                if parsed.to_ms.is_some() {
                    return Err("duplicate option --to".to_string());
                }
                parsed.to_ms = Some(parse_time_value("--to", value)?);
            }
            "--fps" => {
                let value = next_value(args, &mut i, "--fps")?;
                if fps_seen {
                    return Err("duplicate option --fps".to_string());
                }
                fps_seen = true;
                let fps: u32 = value
                    .parse()
                    .map_err(|_| format!("--fps must be an integer, got {:?}", value))?;
                if !(MIN_VIDEO_FPS..=MAX_VIDEO_FPS).contains(&fps) {
                    return Err(format!(
                        "--fps must be in {}..={}, got {}",
                        MIN_VIDEO_FPS, MAX_VIDEO_FPS, fps
                    ));
                }
                parsed.fps = fps;
            }
            "--speed" => {
                if speed_seen {
                    return Err("duplicate option --speed".to_string());
                }
                let value = next_value(args, &mut i, "--speed")?;
                speed_seen = true;
                parsed.speed =
                    parse_video_speed(value).map_err(|err| format!("--speed {}", err))?;
            }
            "-o" | "--output" => {
                let value = next_value(args, &mut i, arg)?;
                if output.is_some() {
                    return Err("duplicate option -o".to_string());
                }
                output = Some(PathBuf::from(value));
            }
            "--crop" => {
                if parsed.crop.is_some() {
                    return Err("duplicate option --crop".to_string());
                }
                let value = next_value(args, &mut i, "--crop")?;
                parsed.crop = Some(parse_cli_crop(value)?);
            }
            "--theme" => {
                let value = next_value(args, &mut i, "--theme")?;
                set_string_once(&mut parsed.theme, value, "--theme")?;
            }
            "--font-size" => {
                let value = next_value(args, &mut i, "--font-size")?;
                if parsed.font_size_px.is_some() {
                    return Err("duplicate option --font-size".to_string());
                }
                parsed.font_size_px = Some(parse_positive_f32("--font-size", value)?);
            }
            "--font-family" => {
                let value = next_value(args, &mut i, "--font-family")?;
                if parsed.font_families.is_some() {
                    return Err("duplicate option --font-family".to_string());
                }
                parsed.font_families = Some(parse_font_families(value)?);
            }
            "--line-height" => {
                let value = next_value(args, &mut i, "--line-height")?;
                if parsed.line_height.is_some() {
                    return Err("duplicate option --line-height".to_string());
                }
                parsed.line_height = Some(parse_positive_f32("--line-height", value)?);
            }
            "--ffmpeg" => {
                let value = next_value(args, &mut i, "--ffmpeg")?;
                if parsed.ffmpeg.is_some() {
                    return Err("duplicate option --ffmpeg".to_string());
                }
                if value.trim().is_empty() {
                    return Err("--ffmpeg needs a path".to_string());
                }
                parsed.ffmpeg = Some(PathBuf::from(value));
            }
            "--json" => parsed.json = true,
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("unknown option {}", other));
            }
            other => {
                if cast.is_some() {
                    return Err(format!("unexpected argument {}", other));
                }
                cast = Some(PathBuf::from(other));
            }
        }
        i += 1;
    }
    parsed.cast = cast.ok_or_else(|| "missing <cast> path".to_string())?;
    let output = output.ok_or_else(|| "-o <path> is required".to_string())?;
    video::video_format(&output)?;
    parsed.output = output;
    Ok(parsed)
}

pub fn parse_doctor_args(args: &[String]) -> Result<DoctorArgs, String> {
    let mut parsed = DoctorArgs::default();
    for arg in args {
        match arg.as_str() {
            "--json" => parsed.json = true,
            other if other.starts_with('-') => {
                return Err(format!("unknown option {}", other));
            }
            other => return Err(format!("unexpected argument {}", other)),
        }
    }
    Ok(parsed)
}

pub(super) fn next_value<'a>(
    args: &'a [String],
    index: &mut usize,
    flag: &str,
) -> Result<&'a str, String> {
    *index += 1;
    args.get(*index)
        .map(String::as_str)
        .ok_or_else(|| format!("{} needs a value", flag))
}

pub(super) fn set_string_once(
    slot: &mut Option<String>,
    value: &str,
    flag: &str,
) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("duplicate option {}", flag));
    }
    *slot = Some(value.to_string());
    Ok(())
}

pub(super) fn parse_time_value(flag: &str, value: &str) -> Result<i64, String> {
    crate::config::parse_duration_ms_nonneg(value).map_err(|e| format!("{}: {}", flag, e))
}

pub(crate) fn parse_cli_crop(value: &str) -> Result<CellRect, String> {
    crop::parse_crop_spec(value).map_err(|err| format!("--{}", err))
}

pub(crate) fn crop_json(crop: Option<CellRect>) -> serde_json::Value {
    match crop {
        Some(rect) => serde_json::json!({
            "col": rect.col,
            "row": rect.row,
            "cols": rect.cols,
            "rows": rect.rows,
        }),
        None => serde_json::Value::Null,
    }
}

pub(crate) fn parse_video_speed(value: &str) -> Result<f64, String> {
    let speed: f64 = value
        .parse()
        .map_err(|_| format!("must be a positive finite decimal, got {:?}", value))?;
    if !speed.is_finite() || speed <= 0.0 {
        return Err(format!(
            "must be a positive finite decimal, got {:?}",
            value
        ));
    }
    Ok(speed)
}

pub(super) fn parse_positive_f32(flag: &str, value: &str) -> Result<f32, String> {
    let parsed: f32 = value
        .parse()
        .map_err(|_| format!("{} must be a number, got {:?}", flag, value))?;
    if !parsed.is_finite() || parsed <= 0.0 {
        return Err(format!("{} must be positive, got {:?}", flag, value));
    }
    Ok(parsed)
}

pub(super) fn parse_font_families(value: &str) -> Result<Vec<String>, String> {
    let families: Vec<String> = value
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect();
    if families.is_empty() {
        return Err("--font-family needs at least one family name".to_string());
    }
    Ok(families)
}

pub fn build_render_options(
    theme_name: Option<&str>,
    header: &crate::cast::Header,
    font_size_px: Option<f32>,
    font_families: Option<&[String]>,
    line_height: Option<f32>,
) -> Result<vt_render::RenderOptions, String> {
    let theme = avt_adapter::resolve_theme(header, theme_name)?;
    let mut options = vt_render::RenderOptions::default();
    options.theme = theme;
    if let Some(size) = font_size_px {
        options.font_size_px = size;
    }
    if let Some(height) = line_height {
        options.line_height = height;
    }
    if let Some(families) = font_families {
        options.font_families = families.to_vec();
    }
    Ok(options)
}

pub(crate) fn path_extension(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn screenshot_args_parse_and_validate() {
        let parsed = parse_screenshot_args(&args(&[
            "demo.cast",
            "--at",
            "1h2m3.456s",
            "-o",
            "out.PNG",
            "--theme",
            "github-dark",
            "--font-size",
            "18",
            "--font-family",
            "DejaVu Sans Mono, Noto Sans Mono",
            "--line-height",
            "1.4",
            "--json",
        ]))
        .unwrap();
        assert_eq!(parsed.cast, PathBuf::from("demo.cast"));
        assert_eq!(parsed.at_ms, Some(3_723_456));
        assert_eq!(parsed.output, PathBuf::from("out.PNG"));
        assert_eq!(parsed.theme.as_deref(), Some("github-dark"));
        assert_eq!(parsed.font_size_px, Some(18.0));
        assert_eq!(
            parsed.font_families,
            Some(vec![
                "DejaVu Sans Mono".to_string(),
                "Noto Sans Mono".to_string()
            ])
        );
        assert_eq!(parsed.line_height, Some(1.4));
        assert!(parsed.json);

        let parsed = parse_screenshot_args(&args(&["a.cast", "-o", "b.jpeg"])).unwrap();
        assert_eq!(parsed.at_ms, None);
        assert!(!parsed.json);

        assert!(parse_screenshot_args(&args(&["a.cast", "-o", "b.bmp"]))
            .unwrap_err()
            .contains("unsupported"));
        assert!(
            parse_screenshot_args(&args(&["a.cast", "-o", "b.png", "--at", "bad"]))
                .unwrap_err()
                .contains("--at")
        );
        assert!(
            parse_screenshot_args(&args(&["a.cast", "-o", "b.png", "--at", "-1s"]))
                .unwrap_err()
                .contains("--at")
        );
        assert!(parse_screenshot_args(&args(&["a.cast"]))
            .unwrap_err()
            .contains("-o"));
        assert!(parse_screenshot_args(&args(&["-o", "b.png"]))
            .unwrap_err()
            .contains("cast"));
        assert!(
            parse_screenshot_args(&args(&["a.cast", "-o", "b.png", "--font-size", "0"]))
                .unwrap_err()
                .contains("positive")
        );
        assert!(
            parse_screenshot_args(&args(&["a.cast", "-o", "b.png", "--bogus"]))
                .unwrap_err()
                .contains("unknown option")
        );
    }

    #[test]
    fn video_args_parse_and_validate() {
        let parsed = parse_video_args(&args(&[
            "demo.cast",
            "--from",
            "1m",
            "--to",
            "2m",
            "--fps",
            "30",
            "-o",
            "out.webm",
            "--ffmpeg",
            "/opt/ffmpeg",
            "--json",
        ]))
        .unwrap();
        assert_eq!(parsed.from_ms, Some(60_000));
        assert_eq!(parsed.to_ms, Some(120_000));
        assert_eq!(parsed.fps, 30);
        assert_eq!(parsed.output, PathBuf::from("out.webm"));
        assert_eq!(parsed.ffmpeg, Some(PathBuf::from("/opt/ffmpeg")));
        assert!(parsed.json);

        let parsed = parse_video_args(&args(&["a.cast", "-o", "a.gif"])).unwrap();
        assert_eq!(parsed.fps, DEFAULT_VIDEO_FPS);
        assert_eq!(parsed.speed, 1.0);

        for speed in ["2.5", "0.01", "1000"] {
            let parsed =
                parse_video_args(&args(&["a.cast", "-o", "a.gif", "--speed", speed])).unwrap();
            assert_eq!(parsed.speed, speed.parse::<f64>().unwrap());
        }
        for speed in ["0", "-1", "nan", "inf", "abc"] {
            let err =
                parse_video_args(&args(&["a.cast", "-o", "a.gif", "--speed", speed])).unwrap_err();
            assert!(
                err.contains("--speed") && err.contains("positive finite decimal"),
                "unexpected: {}",
                err
            );
        }
        assert_eq!(
            parse_video_args(&args(&[
                "a.cast", "-o", "a.gif", "--speed", "2", "--speed", "3"
            ]))
            .unwrap_err(),
            "duplicate option --speed"
        );
        assert_eq!(
            parse_video_args(&args(&["a.cast", "-o", "a.gif", "--speed"])).unwrap_err(),
            "--speed needs a value"
        );
        assert!(
            parse_video_args(&args(&["a.cast", "-o", "a.gif", "--speed", "2", "--bogus"]))
                .unwrap_err()
                .contains("unknown option")
        );

        for fps in ["0", "61", "x"] {
            let err =
                parse_video_args(&args(&["a.cast", "-o", "a.gif", "--fps", fps])).unwrap_err();
            assert!(err.contains("--fps"), "unexpected: {}", err);
        }
        assert!(parse_video_args(&args(&["a.cast", "-o", "a.mkv"]))
            .unwrap_err()
            .contains("unsupported"));
        assert!(parse_video_args(&args(&["a.cast", "-o", "a.gif", "--from", "0.5s"])).is_ok());
    }

    #[test]
    fn cli_crop_option_defaults_parses_and_rejects_errors() {
        let expected = CellRect {
            col: 1,
            row: 2,
            cols: 3,
            rows: 4,
        };
        let shot = parse_screenshot_args(&args(&[
            "a.cast",
            "--crop",
            "1,2,3,4",
            "-o",
            "a.png",
            "--theme",
            "default",
        ]))
        .unwrap();
        assert_eq!(shot.crop, Some(expected));
        let video = parse_video_args(&args(&[
            "a.cast", "-o", "a.gif", "--speed", "2", "--crop", "1,2,3,4",
        ]))
        .unwrap();
        assert_eq!(video.crop, Some(expected));
        assert_eq!(video.speed, 2.0);
        let sheet = super::sheet::parse_sheet_args(&args(&[
            "a.cast", "--at", "0", "-o", "a.png", "--crop", "1,2,3,4",
        ]))
        .unwrap();
        assert_eq!(sheet.crop, Some(expected));

        assert_eq!(
            parse_screenshot_args(&args(&["a.cast", "-o", "a.png"])).unwrap().crop,
            None
        );
        assert_eq!(
            parse_video_args(&args(&["a.cast", "-o", "a.gif"])).unwrap().crop,
            None
        );

        let err = parse_screenshot_args(&args(&[
            "a.cast",
            "-o",
            "a.png",
            "--crop",
            "1,2,0,4",
        ]))
        .unwrap_err();
        assert!(err.starts_with("--crop must be"), "{}", err);
        assert!(err.contains("\"1,2,0,4\""), "{}", err);
        assert_eq!(
            parse_video_args(&args(&[
                "a.cast", "-o", "a.gif", "--crop", "1,2,3,4", "--crop", "1,2,3,4"
            ]))
            .unwrap_err(),
            "duplicate option --crop"
        );
        assert_eq!(
            super::sheet::parse_sheet_args(&args(&[
                "a.cast", "--at", "0", "-o", "a.png", "--crop"
            ]))
            .unwrap_err(),
            "--crop needs a value"
        );
        assert!(parse_video_args(&args(&["a.cast", "-o", "a.gif", "--crop", "bad"]))
            .unwrap_err()
            .starts_with("--crop must be"));
    }

    #[test]
    fn doctor_args_and_time_values() {
        assert_eq!(
            parse_doctor_args(&args(&[])).unwrap(),
            DoctorArgs::default()
        );
        assert!(parse_doctor_args(&args(&["--json"])).unwrap().json);
        assert!(parse_doctor_args(&args(&["--bad"])).is_err());
        assert_eq!(parse_time_value("--at", "0").unwrap(), 0);
        assert_eq!(parse_time_value("--at", "0s").unwrap(), 0);
        assert_eq!(parse_time_value("--at", "0.5s").unwrap(), 500);
        assert_eq!(parse_time_value("--at", "1h2m3.456s").unwrap(), 3_723_456);
        assert!(parse_time_value("--at", "1x").is_err());
        assert!(parse_time_value("--at", "").is_err());
    }
}
