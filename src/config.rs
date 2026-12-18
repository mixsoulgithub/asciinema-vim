use crate::render::format_duration;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const DEFAULT_CONFIG_TEXT: &str = "\
# asciinema-vim configuration.
# Copy this file to ~/.config/asciinema-vim/config.ini or pass --config <path>.
# Only keys you want to change need to be present.

[prefs]
# Skip unchanged idle ranges when seeking with h/l (true/false/on/off).
smart_seek = true
# Margin before a change point; seconds decimal or d/h/m/s composite, minimum 1ms.
smart_seek_margin = 0.001s
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub smart_seek: bool,
    pub smart_seek_margin_ms: i64,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            smart_seek: true,
            smart_seek_margin_ms: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionKind {
    Bool,
    Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionDefault {
    Bool(bool),
    DurationMs(i64),
}

#[allow(dead_code)]
pub struct OptionSpec {
    pub name: &'static str,
    pub kind: OptionKind,
    pub default: OptionDefault,
    pub summary: &'static str,
}

pub const OPTION_SPECS: &[OptionSpec] = &[
    OptionSpec {
        name: "smart_seek",
        kind: OptionKind::Bool,
        default: OptionDefault::Bool(true),
        summary: "Skip unchanged idle ranges when seeking with h/l",
    },
    OptionSpec {
        name: "smart_seek_margin",
        kind: OptionKind::Duration,
        default: OptionDefault::DurationMs(1),
        summary: "Margin before a change point, minimum 1ms",
    },
];

#[allow(dead_code)]
pub fn option_spec(name: &str) -> Option<&'static OptionSpec> {
    OPTION_SPECS.iter().find(|spec| spec.name == name)
}

pub fn parse_bool(value: &str) -> Result<bool, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "on" => Ok(true),
        "false" | "off" => Ok(false),
        _ => Err(format!(
            "expected true/false/on/off, got {:?}",
            value.trim()
        )),
    }
}

pub fn parse_duration_ms(input: &str) -> Result<i64, String> {
    let ms = parse_duration_ms_nonneg(input)?;
    if ms < 1 {
        return Err("duration rounds to 0ms (minimum 1ms)".to_string());
    }
    Ok(ms)
}

// 媒体导出允许 0ms 时间点，配置项仍走 parse_duration_ms 的最小 1ms 约束。
pub fn parse_duration_ms_nonneg(input: &str) -> Result<i64, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("empty duration".to_string());
    }

    if s.chars().all(|c| c.is_ascii_digit() || c == '.') {
        let seconds: f64 = s
            .parse()
            .map_err(|_| format!("invalid duration {:?}", input))?;
        return finalize_duration_ms_nonneg(seconds * 1000.0);
    }

    let bytes = s.as_bytes();
    let mut i = 0;
    let mut total_ms = 0.0_f64;
    let mut parts = 0;
    while i < bytes.len() {
        let start = i;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
            i += 1;
        }
        if i == start {
            return Err(format!("invalid duration {:?}", input));
        }
        let number: f64 = s[start..i]
            .parse()
            .map_err(|_| format!("invalid duration {:?}", input))?;
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let unit = &s[unit_start..i];
        let multiplier = match unit {
            "ms" => 1.0,
            "s" => 1000.0,
            "m" => 60_000.0,
            "h" => 3_600_000.0,
            "d" => 86_400_000.0,
            _ => return Err(format!("invalid duration unit {:?} in {:?}", unit, input)),
        };
        total_ms += number * multiplier;
        parts += 1;
    }
    if parts == 0 {
        return Err(format!("invalid duration {:?}", input));
    }
    finalize_duration_ms_nonneg(total_ms)
}

fn finalize_duration_ms_nonneg(ms: f64) -> Result<i64, String> {
    if !ms.is_finite() || ms < 0.0 {
        return Err("duration must be non-negative".to_string());
    }
    let rounded = ms.round();
    if rounded > i64::MAX as f64 {
        return Err("duration too large".to_string());
    }
    Ok(rounded as i64)
}

pub fn set_option(config: &mut Config, name: &str, value: &str) -> Result<(), String> {
    match name {
        "smart_seek" => {
            config.smart_seek =
                parse_bool(value).map_err(|e| format!("smart_seek: {}", e))?;
            Ok(())
        }
        "smart_seek_margin" => {
            let ms = parse_duration_ms(value)
                .map_err(|e| format!("smart_seek_margin: {}", e))?;
            if ms < 1 {
                return Err("smart_seek_margin: must be at least 1ms".to_string());
            }
            config.smart_seek_margin_ms = ms;
            Ok(())
        }
        _ => Err(format!("unknown option {:?}", name)),
    }
}

pub fn format_option(config: &Config, name: &str) -> Option<String> {
    match name {
        "smart_seek" => Some(format!(
            "smart_seek = {}",
            if config.smart_seek { "on" } else { "off" }
        )),
        "smart_seek_margin" => Some(format!(
            "smart_seek_margin = {}",
            format_duration(config.smart_seek_margin_ms)
        )),
        _ => None,
    }
}

pub fn format_all_options(config: &Config) -> String {
    OPTION_SPECS
        .iter()
        .filter_map(|spec| format_option(config, spec.name))
        .collect::<Vec<_>>()
        .join("    ")
}

pub fn parse_config_text(text: &str, path: &str) -> Result<Config, String> {
    let mut config = Config::default();
    let mut section: Option<String> = None;
    let mut seen: HashMap<String, usize> = HashMap::new();

    for (index, raw) in text.lines().enumerate() {
        let line_no = index + 1;
        let body = raw.split('#').next().unwrap_or("").trim();
        if body.is_empty() {
            continue;
        }
        let err = |message: String| format!("{}:{}: {}", path, line_no, message);

        if body.starts_with('[') {
            if !body.ends_with(']') {
                return Err(err("malformed section header".to_string()));
            }
            let name = body[1..body.len() - 1].trim();
            if name != "prefs" {
                return Err(err(format!(
                    "unknown section [{}] (only [prefs] is allowed)",
                    name
                )));
            }
            section = Some("prefs".to_string());
            continue;
        }

        let Some((key, value)) = body.rsplit_once('=') else {
            return Err(err("expected key = value".to_string()));
        };
        let key = key.trim();
        let value = value.trim();
        if section.as_deref() != Some("prefs") {
            return Err(err("key outside [prefs] section".to_string()));
        }
        if key.is_empty() {
            return Err(err("empty option name".to_string()));
        }
        if let Some(previous) = seen.get(key) {
            return Err(err(format!(
                "duplicate key {:?} (already set on line {})",
                key, previous
            )));
        }
        set_option(&mut config, key, value).map_err(err)?;
        seen.insert(key.to_string(), line_no);
    }

    Ok(config)
}

pub fn default_config_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("asciinema-vim/config.ini"));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return Some(
                PathBuf::from(home)
                    .join(".config")
                    .join("asciinema-vim")
                    .join("config.ini"),
            );
        }
    }
    None
}

// 解析配置来源:显式路径 > 环境变量 > 默认路径
pub fn resolve_config_path(
    explicit: Option<&Path>,
    env_value: Option<&str>,
    default_path: Option<&Path>,
) -> Option<(PathBuf, bool)> {
    if let Some(path) = explicit {
        return Some((path.to_path_buf(), true));
    }
    if let Some(value) = env_value {
        if !value.is_empty() {
            return Some((PathBuf::from(value), true));
        }
    }
    default_path.map(|path| (path.to_path_buf(), false))
}

pub fn load_config(explicit: Option<&Path>, no_config: bool) -> Result<Config, String> {
    if no_config {
        if explicit.is_some() {
            return Err("cannot combine --no-config and --config".to_string());
        }
        return Ok(Config::default());
    }
    let env_value = std::env::var("ASCIINEMA_VIM_CONFIG").ok();
    let default_path = default_config_path();
    let Some((path, required)) = resolve_config_path(
        explicit,
        env_value.as_deref(),
        default_path.as_deref(),
    ) else {
        return Ok(Config::default());
    };

    match std::fs::read_to_string(&path) {
        Ok(text) => parse_config_text(&text, &path.display().to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !required => {
            Ok(Config::default())
        }
        Err(e) => Err(format!("{}: {}", path.display(), e)),
    }
}

pub fn write_init_config(path: Option<&Path>, force: bool) -> Result<PathBuf, String> {
    let path = match path {
        Some(path) => path.to_path_buf(),
        None => default_config_path()
            .ok_or_else(|| "cannot determine default config path".to_string())?,
    };
    if path.exists() && !force {
        return Err(format!(
            "{}: config already exists (use --force to overwrite)",
            path.display()
        ));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("{}: {}", parent.display(), e))?;
        }
    }
    std::fs::write(&path, DEFAULT_CONFIG_TEXT)
        .map_err(|e| format!("{}: {}", path.display(), e))?;
    Ok(path)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliArgs {
    pub file: Option<PathBuf>,
    pub help: bool,
    pub version: bool,
    pub config: Option<PathBuf>,
    pub no_config: bool,
    pub print_config: bool,
    pub init_config: Option<Option<PathBuf>>,
    pub force: bool,
}

pub fn parse_cli(args: &[String]) -> Result<CliArgs, String> {
    let mut parsed = CliArgs::default();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "-h" | "--help" => parsed.help = true,
            "-V" | "--version" => parsed.version = true,
            "--config" => {
                i += 1;
                let Some(value) = args.get(i) else {
                    return Err("--config needs a path".to_string());
                };
                parsed.config = Some(PathBuf::from(value));
            }
            "--no-config" => parsed.no_config = true,
            "--print-config" => parsed.print_config = true,
            "--init-config" => {
                let value = args
                    .get(i + 1)
                    .filter(|v| !v.starts_with('-'))
                    .map(PathBuf::from);
                if value.is_some() {
                    i += 1;
                }
                parsed.init_config = Some(value);
            }
            "--force" => parsed.force = true,
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("unknown option {}", other));
            }
            other => {
                if parsed.file.is_some() {
                    return Err(format!("unexpected argument {}", other));
                }
                parsed.file = Some(PathBuf::from(other));
            }
        }
        i += 1;
    }
    if parsed.no_config && parsed.config.is_some() {
        return Err("cannot combine --no-config and --config".to_string());
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn temp_path(tag: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "asciinema_vim_cfg_{}_{}_{}",
            tag,
            std::process::id(),
            unique
        ))
    }

    #[test]
    fn default_text_parses_to_defaults() {
        let parsed = parse_config_text(DEFAULT_CONFIG_TEXT, "default").unwrap();
        assert_eq!(parsed, Config::default());
        let config = Config::default();
        assert_eq!(format_option(&config, "smart_seek").unwrap(), "smart_seek = on");
        assert_eq!(
            format_option(&config, "smart_seek_margin").unwrap(),
            "smart_seek_margin = 0.001s"
        );
        assert_eq!(
            format_all_options(&config),
            "smart_seek = on    smart_seek_margin = 0.001s"
        );
    }

    #[test]
    fn ini_overlay_and_errors() {
        let config = parse_config_text(
            "# comment\n\n[prefs]\nsmart_seek = false\nsmart_seek_margin = 0.05s # tail\n",
            "t.ini",
        )
        .unwrap();
        assert!(!config.smart_seek);
        assert_eq!(config.smart_seek_margin_ms, 50);

        let cases = [
            ("[prefs]\nsmart_seek = on\nsmart_seek = off\n", "t.ini:3:"),
            ("[other]\nsmart_seek = on\n", "t.ini:1:"),
            ("[prefs]\nunknown = 1\n", "t.ini:2:"),
            ("[prefs]\nsmart_seek = maybe\n", "t.ini:2:"),
            ("[prefs]\nsmart_seek_margin = nope\n", "t.ini:2:"),
            ("[prefs]\nsmart_seek_margin = 0.0004s\n", "t.ini:2:"),
            ("smart_seek = on\n", "t.ini:1:"),
            ("[prefs]\nnot a pair\n", "t.ini:2:"),
        ];
        for (text, prefix) in cases {
            let err = parse_config_text(text, "t.ini").unwrap_err();
            assert!(err.starts_with(prefix), "unexpected: {}", err);
        }
    }

    #[test]
    fn duration_parser_accepts_decimal_and_composite() {
        assert_eq!(parse_duration_ms("0.001").unwrap(), 1);
        assert_eq!(parse_duration_ms("0.001s").unwrap(), 1);
        assert_eq!(parse_duration_ms("1ms").unwrap(), 1);
        assert_eq!(parse_duration_ms("50ms").unwrap(), 50);
        assert_eq!(parse_duration_ms("0.05s").unwrap(), 50);
        assert_eq!(parse_duration_ms("1.5").unwrap(), 1500);
        assert_eq!(parse_duration_ms("1m").unwrap(), 60_000);
        assert_eq!(parse_duration_ms("1h2m3.456s").unwrap(), 3_723_456);
        assert_eq!(parse_duration_ms("1d2h").unwrap(), 93_600_000);
        assert!(parse_duration_ms("0").is_err());
        assert!(parse_duration_ms("0.0004s").is_err());
        assert!(parse_duration_ms("-1s").is_err());
        assert!(parse_duration_ms("1x").is_err());
        assert!(parse_duration_ms("").is_err());
    }

    #[test]
    fn resolve_order_explicit_env_default() {
        let explicit = PathBuf::from("/x/explicit.ini");
        let env = "/x/env.ini";
        let default = PathBuf::from("/x/default.ini");
        assert_eq!(
            resolve_config_path(Some(&explicit), Some(env), Some(&default)),
            Some((explicit.clone(), true))
        );
        assert_eq!(
            resolve_config_path(None, Some(env), Some(&default)),
            Some((PathBuf::from(env), true))
        );
        assert_eq!(
            resolve_config_path(None, None, Some(&default)),
            Some((default, false))
        );
        assert_eq!(resolve_config_path(None, Some(""), None), None);
    }

    #[test]
    fn load_explicit_missing_and_no_config() {
        let missing = temp_path("missing.ini");
        let err = load_config(Some(&missing), false).unwrap_err();
        assert!(err.contains(&missing.display().to_string()));

        let path = temp_path("bad.ini");
        std::fs::write(&path, "[prefs]\nsmart_seek = maybe\n").unwrap();
        let err = load_config(Some(&path), false).unwrap_err();
        assert!(
            err.starts_with(&format!("{}:2:", path.display())),
            "unexpected: {}",
            err
        );
        let _ = std::fs::remove_file(&path);

        let err = load_config(Some(&missing), true).unwrap_err();
        assert!(err.contains("--no-config"));
    }

    #[test]
    fn env_and_default_discovery() {
        let _guard = ENV_LOCK.lock().unwrap();
        let cfg_path = temp_path("env.ini");
        let default_dir = temp_path("xdg");
        let default_path = default_dir.join("asciinema-vim/config.ini");
        std::fs::write(&cfg_path, "[prefs]\nsmart_seek = off\n").unwrap();

        let old_env = std::env::var("ASCIINEMA_VIM_CONFIG").ok();
        let old_xdg = std::env::var("XDG_CONFIG_HOME").ok();
        std::env::set_var("ASCIINEMA_VIM_CONFIG", &cfg_path);
        std::env::set_var("XDG_CONFIG_HOME", &default_dir);
        let loaded = load_config(None, false).unwrap();
        assert!(!loaded.smart_seek);
        std::env::remove_var("ASCIINEMA_VIM_CONFIG");
        // 默认路径不存在时静默使用内置默认
        let loaded_default = load_config(None, false).unwrap();
        assert_eq!(loaded_default, Config::default());

        // 建立默认文件后读取
        std::fs::create_dir_all(default_path.parent().unwrap()).unwrap();
        std::fs::write(&default_path, "[prefs]\nsmart_seek_margin = 0.05s\n").unwrap();
        let loaded_default = load_config(None, false).unwrap();
        assert_eq!(loaded_default.smart_seek_margin_ms, 50);

        // --no-config 跳过环境变量与默认文件
        std::env::set_var("ASCIINEMA_VIM_CONFIG", &cfg_path);
        let skipped = load_config(None, true).unwrap();
        assert_eq!(skipped, Config::default());

        match old_env {
            Some(v) => std::env::set_var("ASCIINEMA_VIM_CONFIG", v),
            None => std::env::remove_var("ASCIINEMA_VIM_CONFIG"),
        }
        match old_xdg {
            Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }
        let _ = std::fs::remove_file(&cfg_path);
        let _ = std::fs::remove_dir_all(&default_dir);
    }

    #[test]
    fn init_config_and_force() {
        let dir = temp_path("init");
        let path = dir.join("nested/config.ini");
        let written = write_init_config(Some(&path), false).unwrap();
        assert_eq!(written, path);
        assert!(path.exists());
        let err = write_init_config(Some(&path), false).unwrap_err();
        assert!(err.contains("--force"), "unexpected: {}", err);
        std::fs::write(&path, "changed").unwrap();
        write_init_config(Some(&path), true).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), DEFAULT_CONFIG_TEXT);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_flag_parsing() {
        let args: Vec<String> = ["--no-config", "a.cast"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let cli = parse_cli(&args).unwrap();
        assert!(cli.no_config);
        assert_eq!(cli.file, Some(PathBuf::from("a.cast")));

        let args: Vec<String> = ["--config", "x.ini", "--no-config"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(parse_cli(&args).unwrap_err().contains("--no-config"));

        let args: Vec<String> = ["--init-config", "--force"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let cli = parse_cli(&args).unwrap();
        assert_eq!(cli.init_config, Some(None));
        assert!(cli.force);

        let args: Vec<String> = ["--init-config", "my.ini"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let cli = parse_cli(&args).unwrap();
        assert_eq!(cli.init_config, Some(Some(PathBuf::from("my.ini"))));

        let args: Vec<String> = ["--print-config"].iter().map(|s| s.to_string()).collect();
        let cli = parse_cli(&args).unwrap();
        assert!(cli.print_config);
        assert!(cli.file.is_none());

        let args: Vec<String> = ["--bogus"].iter().map(|s| s.to_string()).collect();
        assert!(parse_cli(&args).unwrap_err().contains("unknown option"));
    }
}
