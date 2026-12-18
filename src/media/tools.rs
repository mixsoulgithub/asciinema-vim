use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::json;

pub(crate) const MIN_FFMPEG_VERSION: &str = "4.0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ParsedVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl ParsedVersion {
    pub fn meets_min(&self) -> bool {
        self.major >= 4
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EncoderCaps {
    pub libx264: bool,
    pub libvpx_vp9: bool,
    pub libvpx: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FormatCaps {
    pub mp4: bool,
    pub webm: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct FfmpegInfo {
    pub path: PathBuf,
    pub source: &'static str,
    pub version_raw: String,
    pub version_parsed: Option<String>,
    pub version: Option<ParsedVersion>,
    pub version_ok: bool,
    pub encoders: EncoderCaps,
    pub formats: FormatCaps,
    pub mp4_missing: Vec<String>,
    pub webm_missing: Vec<String>,
    pub notes: Vec<String>,
}

impl FfmpegInfo {
    pub fn version_display(&self) -> String {
        self.version_parsed
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.version_raw.clone())
    }

    pub fn webm_encoder(&self) -> &'static str {
        if self.encoders.libvpx_vp9 {
            "libvpx-vp9"
        } else {
            "libvpx"
        }
    }

    pub fn require_mp4(&self) -> Result<(), String> {
        self.require("mp4", &self.mp4_missing)
    }

    pub fn require_webm(&self) -> Result<(), String> {
        self.require("webm", &self.webm_missing)
    }

    fn require(&self, target: &str, missing: &[String]) -> Result<(), String> {
        if !self.version_ok {
            let version_text = if self.version_raw.is_empty() {
                "<empty>".to_string()
            } else {
                self.version_raw.clone()
            };
            let reason = match self.version {
                Some(_) => format!(
                    "ffmpeg version too old at {}: {} (need >= {})",
                    self.path.display(),
                    version_text,
                    MIN_FFMPEG_VERSION
                ),
                None => format!(
                    "cannot parse ffmpeg version at {}: {:?} (need >= {})",
                    self.path.display(),
                    version_text,
                    MIN_FFMPEG_VERSION
                ),
            };
            return Err(reason);
        }
        if !missing.is_empty() {
            return Err(format!(
                "ffmpeg at {} (version {}) lacks required capability for {}: missing {}",
                self.path.display(),
                self.version_display(),
                target,
                missing.join(", ")
            ));
        }
        Ok(())
    }
}

/// 解析顺序: CLI --ffmpeg, 环境变量 ASCIINEMA_VIM_FFMPEG, PATH 中的 ffmpeg。
pub(crate) fn resolve_ffmpeg_path(explicit: Option<&Path>) -> Result<(PathBuf, &'static str), String> {
    let env_value = std::env::var("ASCIINEMA_VIM_FFMPEG").ok();
    let path_var = std::env::var("PATH").ok();
    resolve_ffmpeg_path_with(explicit, env_value.as_deref(), path_var.as_deref())
}

pub(crate) fn resolve_ffmpeg_path_with(
    explicit: Option<&Path>,
    env_value: Option<&str>,
    path_var: Option<&str>,
) -> Result<(PathBuf, &'static str), String> {
    if let Some(path) = explicit {
        if path.as_os_str().is_empty() {
            return Err("--ffmpeg path is empty".to_string());
        }
        if is_executable_file(path) {
            return Ok((path.to_path_buf(), "cli"));
        }
        return Err(format!(
            "ffmpeg not found or not executable at --ffmpeg path {}",
            path.display()
        ));
    }
    if let Some(value) = env_value {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if is_executable_file(&path) {
                return Ok((path, "env"));
            }
            return Err(format!(
                "ffmpeg from ASCIINEMA_VIM_FFMPEG not found or not executable: {}",
                path.display()
            ));
        }
    }
    if let Some(paths) = path_var {
        for dir in std::env::split_paths(paths) {
            for name in executable_names() {
                let candidate = dir.join(&name);
                if is_executable_file(&candidate) {
                    return Ok((candidate, "path"));
                }
            }
        }
    }
    Err("ffmpeg not found (checked --ffmpeg, ASCIINEMA_VIM_FFMPEG, PATH)".to_string())
}

fn executable_names() -> Vec<OsString> {
    vec![OsString::from("ffmpeg"), OsString::from("ffmpeg.exe")]
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub(crate) fn parse_version_line(line: &str) -> (String, Option<ParsedVersion>) {
    let trimmed = line.trim();
    let token = if let Some(rest) = trimmed.strip_prefix("ffmpeg version ") {
        rest.split_whitespace().next().unwrap_or("")
    } else {
        trimmed.split_whitespace().next().unwrap_or("")
    };
    (token.to_string(), parse_version_token(token))
}

pub(crate) fn parse_version_token(token: &str) -> Option<ParsedVersion> {
    let token = token.trim();
    if token.is_empty() || !token.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    let mut parts = [0u32; 3];
    let mut count = 0usize;
    for segment in token.split('.') {
        if count >= 3 {
            break;
        }
        let digits: String = segment.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return None;
        }
        parts[count] = digits.parse().ok()?;
        count += 1;
    }
    if count == 0 {
        return None;
    }
    Some(ParsedVersion {
        major: parts[0],
        minor: parts[1],
        patch: parts[2],
    })
}

fn base_version_string(token: &str) -> Option<String> {
    let token = token.trim();
    if token.is_empty() || !token.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    let mut parts = Vec::new();
    for segment in token.split('.') {
        if parts.len() >= 3 {
            break;
        }
        let digits: String = segment.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return None;
        }
        parts.push(digits);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("."))
    }
}

pub(crate) fn parse_encoder_names(stdout: &str) -> HashSet<String> {
    parse_table_names(stdout)
}

pub(crate) fn parse_format_names(stdout: &str) -> HashSet<String> {
    parse_table_names(stdout)
}

fn parse_table_names(stdout: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    for raw in stdout.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('-') {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.is_empty() {
            continue;
        }
        let flag_like = tokens[0].len() <= 6
            && !tokens[0].is_empty()
            && tokens[0].chars().all(|c| c == '.' || c.is_ascii_uppercase());
        let candidate = if flag_like && tokens.len() >= 2 && tokens[1] != "=" {
            tokens[1]
        } else {
            tokens[0]
        };
        if !candidate.is_empty() && !candidate.ends_with(':') && candidate != "=" {
            names.insert(candidate.to_string());
        }
    }
    names
}

fn run_ffmpeg_capture(path: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new(path)
        .args(args)
        .output()
        .map_err(|e| format!("failed to run ffmpeg at {}: {}", path.display(), e))?;
    if !output.status.success() {
        let stderr = truncate_text(&String::from_utf8_lossy(&output.stderr), 2000);
        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status)
        } else {
            stderr
        };
        return Err(format!(
            "ffmpeg at {} {} failed: {}",
            path.display(),
            args.join(" "),
            detail
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub(crate) fn probe_ffmpeg(explicit: Option<&Path>) -> Result<FfmpegInfo, String> {
    let (path, source) = resolve_ffmpeg_path(explicit)?;
    let version_output = run_ffmpeg_capture(&path, &["-hide_banner", "-version"])?;
    let first_line = version_output.lines().next().unwrap_or("");
    let (version_raw, version) = parse_version_line(first_line);
    let version_parsed = base_version_string(&version_raw);
    let version_ok = version.map(|v| v.meets_min()).unwrap_or(false);

    let mut notes = Vec::new();
    let encoders = match run_ffmpeg_capture(&path, &["-hide_banner", "-encoders"]) {
        Ok(stdout) => {
            let names = parse_encoder_names(&stdout);
            EncoderCaps {
                libx264: names.contains("libx264"),
                libvpx_vp9: names.contains("libvpx-vp9"),
                libvpx: names.contains("libvpx"),
            }
        }
        Err(err) => {
            notes.push(err);
            EncoderCaps::default()
        }
    };
    let formats = match run_ffmpeg_capture(&path, &["-hide_banner", "-formats"]) {
        Ok(stdout) => {
            let names = parse_format_names(&stdout);
            FormatCaps {
                mp4: names.contains("mp4"),
                webm: names.contains("webm"),
            }
        }
        Err(err) => {
            notes.push(err);
            FormatCaps::default()
        }
    };

    let mut mp4_missing = Vec::new();
    if !encoders.libx264 {
        mp4_missing.push("encoder libx264".to_string());
    }
    if !formats.mp4 {
        mp4_missing.push("muxer mp4".to_string());
    }
    let mut webm_missing = Vec::new();
    if !(encoders.libvpx_vp9 || encoders.libvpx) {
        webm_missing.push("encoder libvpx-vp9 or libvpx".to_string());
    }
    if !formats.webm {
        webm_missing.push("muxer webm".to_string());
    }

    Ok(FfmpegInfo {
        path,
        source,
        version_raw,
        version_parsed,
        version,
        version_ok,
        encoders,
        formats,
        mp4_missing,
        webm_missing,
        notes,
    })
}

pub(crate) fn truncate_text(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars).collect();
    out.push_str("...");
    out
}

pub(crate) fn renderer_doctor() -> (bool, Option<String>) {
    match vt_render::Renderer::new(vt_render::RenderOptions::default()) {
        Ok(_) => (true, None),
        Err(err) => (false, Some(err)),
    }
}

pub(crate) fn doctor_json() -> serde_json::Value {
    let (renderer_available, renderer_error) = renderer_doctor();
    let renderer = json!({
        "available": renderer_available,
        "error": renderer_error,
        "font_families": vt_render::DEFAULT_FONT_FAMILIES,
        "fallback_families": vt_render::DEFAULT_FALLBACK_FAMILIES,
    });
    let ffmpeg = match probe_ffmpeg(None) {
        Ok(info) => json!({
            "available": true,
            "error": null,
            "path": info.path.display().to_string(),
            "source": info.source,
            "version": info.version_raw,
            "version_parsed": info.version_parsed,
            "version_ok": info.version_ok,
            "minimum_version": MIN_FFMPEG_VERSION,
            "encoders": {
                "libx264": info.encoders.libx264,
                "libvpx_vp9": info.encoders.libvpx_vp9,
                "libvpx": info.encoders.libvpx,
            },
            "formats": {
                "mp4": info.formats.mp4,
                "webm": info.formats.webm,
            },
            "mp4": {
                "supported": info.version_ok && info.mp4_missing.is_empty(),
                "missing": info.mp4_missing,
            },
            "webm": {
                "supported": info.version_ok && info.webm_missing.is_empty(),
                "missing": info.webm_missing,
            },
            "notes": info.notes,
        }),
        Err(err) => json!({
            "available": false,
            "error": err,
            "path": null,
            "source": null,
            "version": null,
            "version_parsed": null,
            "version_ok": false,
            "minimum_version": MIN_FFMPEG_VERSION,
            "encoders": {
                "libx264": false,
                "libvpx_vp9": false,
                "libvpx": false,
            },
            "formats": {
                "mp4": false,
                "webm": false,
            },
            "mp4": {
                "supported": false,
                "missing": ["ffmpeg"],
            },
            "webm": {
                "supported": false,
                "missing": ["ffmpeg"],
            },
            "notes": [],
        }),
    };
    json!({
        "renderer": renderer,
        "ffmpeg": ffmpeg,
    })
}

pub(crate) fn run_doctor(json_output: bool) -> Result<(), String> {
    if json_output {
        let value = doctor_json();
        let text = serde_json::to_string(&value)
            .map_err(|e| format!("failed to encode doctor json: {}", e))?;
        println!("{}", text);
        return Ok(());
    }
    let (renderer_available, renderer_error) = renderer_doctor();
    if renderer_available {
        println!(
            "renderer: available (primary families: {}, fallback families: {})",
            vt_render::DEFAULT_FONT_FAMILIES.len(),
            vt_render::DEFAULT_FALLBACK_FAMILIES.len()
        );
    } else {
        println!(
            "renderer: unavailable: {}",
            renderer_error.unwrap_or_else(|| "unknown error".to_string())
        );
    }
    match probe_ffmpeg(None) {
        Ok(info) => {
            println!(
                "ffmpeg: {} (source {}, version {}, {})",
                info.path.display(),
                info.source,
                info.version_raw,
                if info.version_ok { "ok" } else { "unsupported" }
            );
            println!(
                "  mp4: {}",
                capability_line(info.version_ok, &info.mp4_missing)
            );
            println!(
                "  webm: {}",
                capability_line(info.version_ok, &info.webm_missing)
            );
            for note in &info.notes {
                println!("  note: {}", note);
            }
        }
        Err(err) => println!("ffmpeg: unavailable: {}", err),
    }
    Ok(())
}

fn capability_line(version_ok: bool, missing: &[String]) -> String {
    if !version_ok {
        "unsupported (ffmpeg version too old or unparseable)".to_string()
    } else if missing.is_empty() {
        "supported".to_string()
    } else {
        format!("unsupported (missing {})", missing.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parsing_samples() {
        let (raw, v) = parse_version_line("ffmpeg version 8.0.1-3ubuntu2 Copyright (c)");
        assert_eq!(raw, "8.0.1-3ubuntu2");
        let v = v.unwrap();
        assert_eq!((v.major, v.minor, v.patch), (8, 0, 1));
        assert_eq!(base_version_string(&raw).as_deref(), Some("8.0.1"));
        assert!(v.meets_min());

        let (raw, v) = parse_version_line("ffmpeg version 4.0 Copyright");
        assert_eq!(raw, "4.0");
        assert_eq!(v, Some(ParsedVersion { major: 4, minor: 0, patch: 0 }));
        assert!(v.unwrap().meets_min());
        assert_eq!(base_version_string(&raw).as_deref(), Some("4.0"));

        let (raw, v) = parse_version_line("ffmpeg version 3.4.13-0ubuntu0.1");
        assert_eq!(raw, "3.4.13-0ubuntu0.1");
        assert!(!v.unwrap().meets_min());

        let (raw, v) = parse_version_line("ffmpeg version N-109876-gabcdef");
        assert_eq!(raw, "N-109876-gabcdef");
        assert!(v.is_none());
        assert_eq!(base_version_string(&raw), None);

        let (raw, v) = parse_version_line("garbage");
        assert_eq!(raw, "garbage");
        assert!(v.is_none());
    }

    #[test]
    fn encoder_and_format_table_parsing() {
        let encoders = "\
Encoders:
 V..... = Video
 ------
 V....D libx264              libx264 H.264
 V....D libx264rgb           libx264 RGB
 A....D aac                  AAC
 V....D libvpx               libvpx VP8
 V....D libvpx-vp9           libvpx VP9
";
        let names = parse_encoder_names(encoders);
        assert!(names.contains("libx264"));
        assert!(names.contains("libvpx-vp9"));
        assert!(names.contains("libvpx"));
        assert!(!names.contains("aac2"));

        let formats = "\
File formats:
 D. = Demuxing supported
 .E = Muxing supported
 --
 DE mp4              MP4 (MPEG-4 Part 14)
  E webm             WebM
";
        let names = parse_format_names(formats);
        assert!(names.contains("mp4"));
        assert!(names.contains("webm"));

        let simple = parse_encoder_names("libx264\nlibvpx-vp9\n");
        assert!(simple.contains("libx264"));
        assert!(simple.contains("libvpx-vp9"));
    }

    #[test]
    fn path_resolution_order_and_errors() {
        let dir = temp_dir("resolve");
        let ff = dir.join("ffmpeg");
        std::fs::write(&ff, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&ff, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let (path, source) = resolve_ffmpeg_path_with(Some(&ff), None, None).unwrap();
        assert_eq!(path, ff);
        assert_eq!(source, "cli");

        let (path, source) =
            resolve_ffmpeg_path_with(None, Some(ff.to_str().unwrap()), None).unwrap();
        assert_eq!(path, ff);
        assert_eq!(source, "env");

        let (path, source) = resolve_ffmpeg_path_with(None, None, Some(dir.to_str().unwrap())).unwrap();
        assert_eq!(path, ff);
        assert_eq!(source, "path");

        let missing = dir.join("missing");
        let err = resolve_ffmpeg_path_with(Some(&missing), None, None).unwrap_err();
        assert!(err.contains("--ffmpeg"));
        let err = resolve_ffmpeg_path_with(None, Some(missing.to_str().unwrap()), None).unwrap_err();
        assert!(err.contains("ASCIINEMA_VIM_FFMPEG"));
        let err = resolve_ffmpeg_path_with(None, None, Some("/nonexistent_path_value")).unwrap_err();
        assert!(err.contains("ffmpeg not found"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "asciinema_vim_tools_{}_{}_{}",
            tag,
            std::process::id(),
            unique
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
