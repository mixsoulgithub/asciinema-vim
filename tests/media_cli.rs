use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use image::GenericImageView;
use serde_json::Value;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_asciinema-vim")
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "asciinema_vim_media_{}_{}_{}_{}",
        tag,
        std::process::id(),
        nanos,
        counter
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_cast(
    dir: &Path,
    name: &str,
    cols: usize,
    rows: usize,
    theme: Option<&str>,
    events: &str,
) -> PathBuf {
    let theme_part = theme
        .map(|t| format!(",\"theme\":{}", t))
        .unwrap_or_default();
    let content = format!(
        "{{\"version\":3,\"term\":{{\"cols\":{},\"rows\":{}{}}}}}\n{}",
        cols, rows, theme_part, events
    );
    let path = dir.join(name);
    fs::write(&path, content).unwrap();
    path
}

fn run_cli(args: &[&str], path_override: Option<&Path>) -> Output {
    let mut cmd = Command::new(bin());
    cmd.args(args);
    cmd.env_remove("ASCIINEMA_VIM_FFMPEG");
    if let Some(path) = path_override {
        cmd.env("PATH", path);
    }
    cmd.output().unwrap()
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn assert_failure(output: &Output) {
    assert!(
        !output.status.success(),
        "expected failure, got {:?}",
        output.status
    );
}

fn stdout_json(output: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("invalid json {:?}: {}", stdout, e))
}

fn assert_no_temp_files(dir: &Path) {
    let leftovers: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".tmp") || name.contains(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "temporary files left behind: {:?}",
        leftovers
    );
}

fn decode_gif(bytes: &[u8]) -> (Vec<(u16, Vec<u8>)>, gif::Repeat) {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = options.read_info(Cursor::new(bytes)).unwrap();
    let repeat = decoder.repeat();
    let mut frames = Vec::new();
    while let Some(frame) = decoder.read_next_frame().unwrap() {
        frames.push((frame.delay, frame.buffer.to_vec()));
    }
    (frames, repeat)
}

fn has_command(name: &str) -> bool {
    Command::new(name)
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[test]
fn screenshot_formats_decode_and_theme_applies() {
    let dir = temp_dir("screenshots");
    let theme = r##"{"fg":"#eeeeee","bg":"#102030","palette":"#000000:#aa0000:#00aa00:#aaaa00:#0000aa:#aa00aa:#00aaaa:#aaaaaa"}"##;
    let events = "\
[0, \"o\", \"\\u001b[1;31mhello\\u001b[0m \\u4e2d\\u6587 \\u001b[4;38;2;10;200;30mRGB\\u001b[0m\\r\\n\"]
[0, \"o\", \"\\u250c\\u2500\\u2510\\r\\n\"]
[0, \"o\", \"\\u001b[7mcursor\\u001b[0m\"]
";
    let cast = write_cast(&dir, "sample.cast", 24, 5, Some(theme), events);
    for ext in ["png", "jpg", "webp"] {
        let out = dir.join(format!("shot.{}", ext));
        let res = run_cli(
            &[
                "screenshot",
                cast.to_str().unwrap(),
                "--at",
                "0",
                "-o",
                out.to_str().unwrap(),
                "--json",
            ],
            None,
        );
        assert_success(&res);
        let value = stdout_json(&res);
        let width = value["width"].as_u64().unwrap() as u32;
        let height = value["height"].as_u64().unwrap() as u32;
        assert_eq!(value["at_ms"], 0);
        assert_eq!(value["duration_ms"], 0);
        assert_eq!(
            value["format"].as_str().unwrap(),
            if ext == "jpg" { "jpg" } else { ext }
        );
        let img = image::open(&out).unwrap();
        assert_eq!(img.dimensions(), (width, height));
        let rgba = img.to_rgba8();
        assert_eq!(rgba.get_pixel(0, 0).0[..3], [0x10, 0x20, 0x30]);
        let colors: std::collections::HashSet<[u8; 3]> =
            rgba.pixels().map(|p| [p.0[0], p.0[1], p.0[2]]).collect();
        assert!(colors.len() > 3, "sample should contain multiple colors");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn screenshot_time_semantics_and_clamp() {
    let dir = temp_dir("times");
    let events = "\
[0.5, \"o\", \"A\"]
[1.5, \"o\", \"B\"]
";
    let cast = write_cast(&dir, "timeline.cast", 10, 2, None, events);
    let base = run_cli(
        &[
            "screenshot",
            cast.to_str().unwrap(),
            "--at",
            "0.499s",
            "-o",
            dir.join("early.png").to_str().unwrap(),
            "--json",
        ],
        None,
    );
    assert_success(&base);
    let at500 = run_cli(
        &[
            "screenshot",
            cast.to_str().unwrap(),
            "--at",
            "0.5s",
            "-o",
            dir.join("at500.png").to_str().unwrap(),
            "--json",
        ],
        None,
    );
    assert_success(&at500);
    assert_ne!(
        fs::read(dir.join("early.png")).unwrap(),
        fs::read(dir.join("at500.png")).unwrap()
    );

    // 空闲区间画面相同。
    let idle_a = run_cli(
        &[
            "screenshot",
            cast.to_str().unwrap(),
            "--at",
            "0.6s",
            "-o",
            dir.join("idle_a.png").to_str().unwrap(),
        ],
        None,
    );
    assert_success(&idle_a);
    let idle_b = run_cli(
        &[
            "screenshot",
            cast.to_str().unwrap(),
            "--at",
            "1.4s",
            "-o",
            dir.join("idle_b.png").to_str().unwrap(),
        ],
        None,
    );
    assert_success(&idle_b);
    assert_eq!(
        fs::read(dir.join("idle_a.png")).unwrap(),
        fs::read(dir.join("idle_b.png")).unwrap()
    );

    // --at 超过总时长 clamp 到 total=2000ms。
    let clamped = run_cli(
        &[
            "screenshot",
            cast.to_str().unwrap(),
            "--at",
            "99s",
            "-o",
            dir.join("clamped.png").to_str().unwrap(),
            "--json",
        ],
        None,
    );
    assert_success(&clamped);
    let value = stdout_json(&clamped);
    assert_eq!(value["at_ms"], 2000);
    assert_eq!(value["duration_ms"], 2000);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn screenshot_and_gif_work_without_ffmpeg_on_path() {
    let dir = temp_dir("no_ffmpeg");
    let empty = dir.join("empty");
    fs::create_dir(&empty).unwrap();
    let events = "[0, \"o\", \"hello\\r\\n\"]\n[0.5, \"o\", \"world\\r\\n\"]\n[0.5, \"o\", \"done\\r\\n\"]\n";
    let cast = write_cast(&dir, "demo.cast", 20, 3, None, events);
    let shot = dir.join("shot.png");
    let res = run_cli(
        &[
            "screenshot",
            cast.to_str().unwrap(),
            "--at",
            "0.5",
            "-o",
            shot.to_str().unwrap(),
            "--json",
        ],
        Some(&empty),
    );
    assert_success(&res);
    assert!(shot.exists());

    let gif_path = dir.join("clip.gif");
    let res = run_cli(
        &[
            "video",
            cast.to_str().unwrap(),
            "--from",
            "0",
            "--to",
            "1s",
            "--fps",
            "10",
            "-o",
            gif_path.to_str().unwrap(),
            "--json",
        ],
        Some(&empty),
    );
    assert_success(&res);
    let value = stdout_json(&res);
    assert_eq!(value["format"], "gif");
    assert_eq!(value["frames"], 10);
    assert_eq!(value["duration_ms"], 1000);
    assert!(value["ffmpeg_version"].is_null());
    let bytes = fs::read(&gif_path).unwrap();
    assert!(bytes.windows(11).any(|w| w == b"NETSCAPE2.0"));
    let (frames, repeat) = decode_gif(&bytes);
    assert_eq!(frames.len(), 10);
    assert!(matches!(repeat, gif::Repeat::Infinite));
    let delay_sum: u32 = frames.iter().map(|(d, _)| *d as u32).sum();
    assert_eq!(delay_sum, 100);

    // 无 ffmpeg 时只有 MP4/WebM 失败。
    let mp4 = dir.join("clip.mp4");
    let res = run_cli(
        &[
            "video",
            cast.to_str().unwrap(),
            "--from",
            "0",
            "--to",
            "0.5s",
            "-o",
            mp4.to_str().unwrap(),
        ],
        Some(&empty),
    );
    assert_failure(&res);
    assert!(String::from_utf8_lossy(&res.stderr).contains("ffmpeg not found"));
    assert!(!mp4.exists());
    assert_no_temp_files(&dir);

    // doctor 无 ffmpeg 仍成功并报告缺失。
    let doctor = run_cli(&["doctor", "--json"], Some(&empty));
    assert_success(&doctor);
    let value = stdout_json(&doctor);
    assert_eq!(value["renderer"]["available"], true);
    assert_eq!(value["ffmpeg"]["available"], false);
    assert!(value["ffmpeg"]["error"]
        .as_str()
        .unwrap()
        .contains("ffmpeg not found"));
    assert_eq!(value["ffmpeg"]["mp4"]["supported"], false);
    assert_eq!(value["ffmpeg"]["webm"]["supported"], false);
    let human = run_cli(&["doctor"], Some(&empty));
    assert_success(&human);
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("renderer: available"), "{}", text);
    assert!(text.contains("ffmpeg: unavailable"), "{}", text);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gif_timeline_frames_delays_and_static_reuse() {
    let dir = temp_dir("gif");
    let empty = dir.join("empty");
    fs::create_dir(&empty).unwrap();
    let events = "[0, \"o\", \"AAA\"]\n[0.5, \"o\", \"BB\"]\n[0.501, \"o\", \"C\"]\n";
    let cast = write_cast(&dir, "anim.cast", 12, 2, None, events);
    let out = dir.join("anim.gif");
    let res = run_cli(
        &[
            "video",
            cast.to_str().unwrap(),
            "--from",
            "0",
            "--to",
            "1s",
            "--fps",
            "10",
            "-o",
            out.to_str().unwrap(),
            "--json",
        ],
        Some(&empty),
    );
    assert_success(&res);
    let value = stdout_json(&res);
    assert_eq!(value["frames"], 10);
    assert_eq!(value["width"].as_u64().unwrap() > 0, true);
    let bytes = fs::read(&out).unwrap();
    let (frames, repeat) = decode_gif(&bytes);
    assert!(matches!(repeat, gif::Repeat::Infinite));
    assert_eq!(frames.len(), 10);
    assert_eq!(frames[0].1, frames[1].1);
    assert_eq!(frames[0].1, frames[2].1);
    assert_ne!(frames[0].1, frames[5].1);
    assert_eq!(frames[5].1, frames[6].1);
    let total_delay: u32 = frames.iter().map(|(d, _)| *d as u32).sum();
    assert_eq!(total_delay, 100);

    // 小于一帧的范围仍稳定生成 1 帧。
    let tiny = dir.join("tiny.gif");
    let res = run_cli(
        &[
            "video",
            cast.to_str().unwrap(),
            "--from",
            "0",
            "--to",
            "0.01s",
            "--fps",
            "15",
            "-o",
            tiny.to_str().unwrap(),
            "--json",
        ],
        Some(&empty),
    );
    assert_success(&res);
    let value = stdout_json(&res);
    assert_eq!(value["frames"], 1);
    assert_eq!(value["duration_ms"], 10);

    // fps=1 的范围边界。
    let slow = dir.join("slow.gif");
    let res = run_cli(
        &[
            "video",
            cast.to_str().unwrap(),
            "--from",
            "0",
            "--to",
            "1.001s",
            "--fps",
            "1",
            "-o",
            slow.to_str().unwrap(),
            "--json",
        ],
        Some(&empty),
    );
    assert_success(&res);
    let value = stdout_json(&res);
    assert_eq!(value["frames"], 2);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn video_speed_cli_summary_timing_and_errors() {
    let dir = temp_dir("speed");
    let empty = dir.join("empty");
    fs::create_dir(&empty).unwrap();
    let events = "[0, \"o\", \"AAA\"]\n[0.5, \"o\", \"BB\"]\n[1.0, \"x\", \"0\"]\n";
    let cast = write_cast(&dir, "speed.cast", 12, 2, None, events);

    let base = dir.join("base.gif");
    let res = run_cli(
        &[
            "video",
            cast.to_str().unwrap(),
            "--from",
            "0",
            "--to",
            "1s",
            "--fps",
            "10",
            "-o",
            base.to_str().unwrap(),
            "--json",
        ],
        Some(&empty),
    );
    assert_success(&res);
    let value = stdout_json(&res);
    assert_eq!(value["speed"], 1.0);
    assert_eq!(value["frames"], 10);
    assert_eq!(value["duration_ms"], 1000);
    assert_eq!(value["output_duration_ms"], 1000);
    assert_eq!(value["from_ms"], 0);
    assert_eq!(value["to_ms"], 1000);

    // 显式 --speed 1 与默认 speed 1.0 输出完全一致
    let explicit_one = dir.join("explicit-one.gif");
    let res = run_cli(
        &[
            "video",
            cast.to_str().unwrap(),
            "--from",
            "0",
            "--to",
            "1s",
            "--fps",
            "10",
            "--speed",
            "1",
            "-o",
            explicit_one.to_str().unwrap(),
            "--json",
        ],
        Some(&empty),
    );
    assert_success(&res);
    assert_eq!(fs::read(&base).unwrap(), fs::read(&explicit_one).unwrap());

    for (speed, frames, delay_cs, output_ms) in [
        ("2", 5u64, 50u32, 500u64),
        ("0.5", 20, 200, 2000),
        ("1000", 1, 10, 100),
    ] {
        let out = dir.join(format!("speed-{}.gif", speed.replace('.', "_")));
        let res = run_cli(
            &[
                "video",
                cast.to_str().unwrap(),
                "--from",
                "0",
                "--to",
                "1s",
                "--fps",
                "10",
                "--speed",
                speed,
                "-o",
                out.to_str().unwrap(),
                "--json",
            ],
            Some(&empty),
        );
        assert_success(&res);
        let value = stdout_json(&res);
        assert_eq!(
            value["speed"].as_f64().unwrap(),
            speed.parse::<f64>().unwrap()
        );
        assert_eq!(value["frames"], frames);
        assert_eq!(value["output_duration_ms"], output_ms);
        assert_eq!(value["duration_ms"], 1000);
        let (gif_frames, _) = decode_gif(&fs::read(&out).unwrap());
        assert_eq!(gif_frames.len() as u64, frames);
        let delay_sum: u32 = gif_frames.iter().map(|(d, _)| *d as u32).sum();
        assert_eq!(delay_sum, delay_cs);
    }

    // 人类摘要包含 speed 和实际输出时长
    let human_out = dir.join("human.gif");
    let res = run_cli(
        &[
            "video",
            cast.to_str().unwrap(),
            "--from",
            "0",
            "--to",
            "1s",
            "--fps",
            "10",
            "--speed",
            "2",
            "-o",
            human_out.to_str().unwrap(),
        ],
        Some(&empty),
    );
    assert_success(&res);
    let stdout = String::from_utf8_lossy(&res.stdout);
    assert!(stdout.contains("speed 2x"), "{}", stdout);
    assert!(stdout.contains("500ms output"), "{}", stdout);
    assert!(stdout.contains("1000ms source"), "{}", stdout);

    // 参数错误在创建输出前失败
    for (extra, needle) in [
        (vec!["--speed", "0"], "--speed"),
        (vec!["--speed", "-1"], "--speed"),
        (vec!["--speed", "nan"], "--speed"),
        (vec!["--speed", "inf"], "--speed"),
        (vec!["--speed", "abc"], "--speed"),
        (
            vec!["--speed", "2", "--speed", "3"],
            "duplicate option --speed",
        ),
        (vec!["--speed"], "needs a value"),
        (vec!["--speed", "2", "--bogus"], "unknown option"),
    ] {
        let out = dir.join("invalid.gif");
        let mut args = vec![
            "video",
            cast.to_str().unwrap(),
            "--from",
            "0",
            "--to",
            "1s",
            "-o",
            out.to_str().unwrap(),
        ];
        args.extend(extra.iter().copied());
        let res = run_cli(&args, Some(&empty));
        assert_failure(&res);
        let stderr = String::from_utf8_lossy(&res.stderr);
        assert!(stderr.contains(needle), "stderr {}", stderr);
        assert!(!out.exists());
    }

    // 极小 speed 触发帧数上限,错误提示包含 --speed
    let huge = dir.join("huge.gif");
    let res = run_cli(
        &[
            "video",
            cast.to_str().unwrap(),
            "--from",
            "0",
            "--to",
            "1s",
            "--fps",
            "10",
            "--speed",
            "0.0000001",
            "-o",
            huge.to_str().unwrap(),
        ],
        Some(&empty),
    );
    assert_failure(&res);
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert!(stderr.contains("limit"), "{}", stderr);
    assert!(stderr.contains("--speed"), "{}", stderr);
    assert!(!huge.exists());
    assert_no_temp_files(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn resize_uses_fixed_video_canvas_and_actual_screenshot_size() {
    let dir = temp_dir("resize");
    let empty = dir.join("empty");
    fs::create_dir(&empty).unwrap();
    let events =
        "[0, \"o\", \"AAAAA\"]\n[0.2, \"r\", \"6x2\"]\n[0.2, \"o\", \"BB\"]\n[0.1, \"x\", \"0\"]\n";
    let cast = write_cast(&dir, "resize.cast", 10, 3, None, events);
    let shot0 = dir.join("shot0.png");
    let shot1 = dir.join("shot1.png");
    let r0 = run_cli(
        &[
            "screenshot",
            cast.to_str().unwrap(),
            "--at",
            "0",
            "-o",
            shot0.to_str().unwrap(),
            "--json",
        ],
        Some(&empty),
    );
    assert_success(&r0);
    let r1 = run_cli(
        &[
            "screenshot",
            cast.to_str().unwrap(),
            "--at",
            "0.5s",
            "-o",
            shot1.to_str().unwrap(),
            "--json",
        ],
        Some(&empty),
    );
    assert_success(&r1);
    let v0 = stdout_json(&r0);
    let v1 = stdout_json(&r1);
    assert!(v0["width"].as_u64().unwrap() > v1["width"].as_u64().unwrap());
    assert!(v0["height"].as_u64().unwrap() > v1["height"].as_u64().unwrap());

    let gif = dir.join("resize.gif");
    let rv = run_cli(
        &[
            "video",
            cast.to_str().unwrap(),
            "--from",
            "0",
            "--to",
            "0.5s",
            "--fps",
            "5",
            "-o",
            gif.to_str().unwrap(),
            "--json",
        ],
        Some(&empty),
    );
    assert_success(&rv);
    let vv = stdout_json(&rv);
    assert_eq!(vv["width"], v0["width"]);
    assert_eq!(vv["height"], v0["height"]);
    assert_eq!(vv["frames"], 3);
    let (frames, _) = decode_gif(&fs::read(&gif).unwrap());
    assert_eq!(frames.len(), 3);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn screenshot_theme_font_and_error_handling() {
    let dir = temp_dir("errors");
    let events = "[0, \"o\", \"hello\"]\n[0.5, \"o\", \" world\"]\n";
    let cast = write_cast(&dir, "errors.cast", 20, 3, None, events);

    let default_png = dir.join("default.png");
    let github_png = dir.join("github.png");
    let r = run_cli(
        &[
            "screenshot",
            cast.to_str().unwrap(),
            "-o",
            default_png.to_str().unwrap(),
        ],
        None,
    );
    assert_success(&r);
    let r = run_cli(
        &[
            "screenshot",
            cast.to_str().unwrap(),
            "-o",
            github_png.to_str().unwrap(),
            "--theme",
            "github-dark",
        ],
        None,
    );
    assert_success(&r);
    assert_ne!(
        fs::read(&default_png).unwrap(),
        fs::read(&github_png).unwrap()
    );
    let r = run_cli(
        &[
            "screenshot",
            cast.to_str().unwrap(),
            "-o",
            github_png.to_str().unwrap(),
            "--theme",
            "no-such-theme",
        ],
        None,
    );
    assert_failure(&r);
    let stderr = String::from_utf8_lossy(&r.stderr);
    assert!(
        stderr.contains("unknown theme") && stderr.contains("github-dark"),
        "{}",
        stderr
    );

    let r = run_cli(
        &[
            "screenshot",
            cast.to_str().unwrap(),
            "-o",
            github_png.to_str().unwrap(),
            "--font-family",
            "DefinitelyMissingFontFamilyXYZ",
        ],
        None,
    );
    assert_failure(&r);
    let stderr = String::from_utf8_lossy(&r.stderr);
    assert!(
        stderr.contains("DefinitelyMissingFontFamilyXYZ"),
        "{}",
        stderr
    );

    let r = run_cli(
        &[
            "screenshot",
            cast.to_str().unwrap(),
            "-o",
            "missing_dir/out.png",
        ],
        None,
    );
    assert_failure(&r);
    assert!(String::from_utf8_lossy(&r.stderr).contains("output directory"));

    // 范围与参数错误。
    for args in [
        vec!["video", cast.to_str().unwrap(), "-o", "out.mkv"],
        vec![
            "video",
            cast.to_str().unwrap(),
            "-o",
            "out.gif",
            "--from",
            "0.5",
        ],
        vec![
            "video",
            cast.to_str().unwrap(),
            "-o",
            "out.gif",
            "--to",
            "9s",
        ],
        vec![
            "video",
            cast.to_str().unwrap(),
            "-o",
            "out.gif",
            "--fps",
            "61",
        ],
        vec!["video", cast.to_str().unwrap(), "-o", "missing_dir/out.gif"],
        vec!["screenshot", cast.to_str().unwrap(), "-o", "out.bmp"],
    ] {
        let r = run_cli(&args, None);
        assert_failure(&r);
    }

    // 非法 header 主题回退默认主题, 不导致导出失败。
    let bad_theme = write_cast(
        &dir,
        "bad_theme.cast",
        20,
        3,
        Some(r##"{"fg":"bad","palette":"#000000"}"##),
        events,
    );
    let out = dir.join("bad_theme.png");
    let r = run_cli(
        &[
            "screenshot",
            bad_theme.to_str().unwrap(),
            "-o",
            out.to_str().unwrap(),
        ],
        None,
    );
    assert_success(&r);
    assert_eq!(fs::read(&out).unwrap(), fs::read(&default_png).unwrap());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mp4_and_webm_with_real_ffmpeg_when_available() {
    if !has_command("ffmpeg") || !has_command("ffprobe") {
        return;
    }
    let dir = temp_dir("ffmpeg");
    let events = "[0, \"o\", \"\\u001b[31mred\\u001b[0m\\r\\n\"]\n[0.5, \"o\", \"second line\\r\\n\"]\n[0.5, \"o\", \"third line\\r\\n\"]\n";
    let cast = write_cast(&dir, "video.cast", 20, 4, None, events);
    for (ext, codec) in [("mp4", "h264"), ("webm", "vp9")] {
        let out = dir.join(format!("clip.{}", ext));
        let r = run_cli(
            &[
                "video",
                cast.to_str().unwrap(),
                "--from",
                "0",
                "--to",
                "1s",
                "--fps",
                "10",
                "-o",
                out.to_str().unwrap(),
                "--json",
            ],
            None,
        );
        assert_success(&r);
        let value = stdout_json(&r);
        assert_eq!(value["format"], ext);
        assert_eq!(value["frames"], 10);
        assert!(!value["ffmpeg_version"].as_str().unwrap().is_empty());
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_name,width,height,r_frame_rate:format=duration",
                "-of",
                "json",
                out.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            probe.status.success(),
            "ffprobe failed: {}",
            String::from_utf8_lossy(&probe.stderr)
        );
        let info: Value = serde_json::from_slice(&probe.stdout).unwrap();
        let stream = &info["streams"][0];
        assert_eq!(
            stream["width"].as_u64().unwrap(),
            value["width"].as_u64().unwrap()
        );
        assert_eq!(
            stream["height"].as_u64().unwrap(),
            value["height"].as_u64().unwrap()
        );
        assert_eq!(stream["codec_name"].as_str().unwrap(), codec);
        assert_eq!(stream["r_frame_rate"].as_str().unwrap(), "10/1");
        let duration: f64 = info["format"]["duration"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!((duration - 1.0).abs() < 0.2, "duration={}", duration);
    }
    let doctor = run_cli(&["doctor", "--json"], None);
    assert_success(&doctor);
    let value = stdout_json(&doctor);
    assert_eq!(value["renderer"]["available"], true);
    assert_eq!(value["ffmpeg"]["available"], true);
    assert_eq!(value["ffmpeg"]["version_ok"], true);
    assert_eq!(value["ffmpeg"]["mp4"]["supported"], true);
    assert_eq!(value["ffmpeg"]["webm"]["supported"], true);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sheet_contact_sheet_grid_times_and_formats() {
    let dir = temp_dir("sheet");
    let empty = dir.join("empty");
    fs::create_dir(&empty).unwrap();
    let events = "\
[0, \"o\", \"A\\r\\n\"]
[0.5, \"o\", \"B\\r\\n\"]
[0.5, \"o\", \"C\\r\\n\"]
[0.5, \"o\", \"D\\r\\n\"]
[0.5, \"x\", \"0\"]
";
    let cast = write_cast(&dir, "sheet.cast", 10, 2, None, events);

    let out = dir.join("grid.png");
    let res = run_cli(
        &[
            "sheet",
            cast.to_str().unwrap(),
            "--every",
            "0.5s",
            "-o",
            out.to_str().unwrap(),
            "--json",
        ],
        Some(&empty),
    );
    assert_success(&res);
    let value = stdout_json(&res);
    assert_eq!(value["format"], "png");
    assert_eq!(value["cols"], 4);
    assert_eq!(value["count"], 5);
    assert_eq!(
        value["times_ms"],
        serde_json::json!([0, 500, 1000, 1500, 2000])
    );
    let width = value["width"].as_u64().unwrap() as u32;
    let height = value["height"].as_u64().unwrap() as u32;
    let img = image::open(&out).unwrap();
    assert_eq!(img.dimensions(), (width, height));
    assert_eq!(value["output"], out.display().to_string());

    // --at 与 dump 一样 clamp 到 total,支持重复传参和逗号分隔;--cols 2 --no-label
    let out_at = dir.join("at.webp");
    let res = run_cli(
        &[
            "sheet",
            cast.to_str().unwrap(),
            "--at",
            "0,1",
            "--at",
            "2.5",
            "--cols",
            "2",
            "--no-label",
            "--theme",
            "github-dark",
            "-o",
            out_at.to_str().unwrap(),
            "--json",
        ],
        Some(&empty),
    );
    assert_success(&res);
    let value = stdout_json(&res);
    assert_eq!(value["format"], "webp");
    assert_eq!(value["cols"], 2);
    assert_eq!(value["count"], 3);
    assert_eq!(value["times_ms"], serde_json::json!([0, 1000, 2000]));
    let img = image::open(&out_at).unwrap();
    assert_eq!(
        img.dimensions(),
        (
            value["width"].as_u64().unwrap() as u32,
            value["height"].as_u64().unwrap() as u32
        )
    );

    // from/to 采样并补齐末尾 to
    let out_range = dir.join("range.jpg");
    let res = run_cli(
        &[
            "sheet",
            cast.to_str().unwrap(),
            "--every",
            "600ms",
            "--from",
            "100ms",
            "--to",
            "1.5s",
            "-o",
            out_range.to_str().unwrap(),
            "--json",
        ],
        Some(&empty),
    );
    assert_success(&res);
    let value = stdout_json(&res);
    assert_eq!(value["format"], "jpg");
    assert_eq!(value["times_ms"], serde_json::json!([100, 700, 1300, 1500]));
    assert!(image::open(&out_range).is_ok());

    // 采样数少于 --cols 时有效列数收窄,不留空尾列
    let out_single = dir.join("single.png");
    let res = run_cli(
        &[
            "sheet",
            cast.to_str().unwrap(),
            "--at",
            "0",
            "-o",
            out_single.to_str().unwrap(),
            "--json",
        ],
        Some(&empty),
    );
    assert_success(&res);
    let value = stdout_json(&res);
    assert_eq!(value["cols"], 1);
    assert_eq!(value["count"], 1);
    let img = image::open(&out_single).unwrap();
    assert_eq!(
        img.dimensions(),
        (
            value["width"].as_u64().unwrap() as u32,
            value["height"].as_u64().unwrap() as u32
        )
    );

    // 错误参数:无采样、互斥、--at 带 from/to、非法间隔、非法范围、超过 256 帧
    let bad_cases: Vec<Vec<String>> = vec![
        vec![
            "sheet".into(),
            cast.display().to_string(),
            "-o".into(),
            dir.join("a.png").display().to_string(),
        ],
        vec![
            "sheet".into(),
            cast.display().to_string(),
            "--at".into(),
            "0".into(),
            "--every".into(),
            "1s".into(),
            "-o".into(),
            dir.join("b.png").display().to_string(),
        ],
        vec![
            "sheet".into(),
            cast.display().to_string(),
            "--every".into(),
            "0".into(),
            "-o".into(),
            dir.join("c.png").display().to_string(),
        ],
        vec![
            "sheet".into(),
            cast.display().to_string(),
            "--every".into(),
            "1s".into(),
            "--from".into(),
            "1s".into(),
            "--to".into(),
            "1s".into(),
            "-o".into(),
            dir.join("d.png").display().to_string(),
        ],
        vec![
            "sheet".into(),
            cast.display().to_string(),
            "--every".into(),
            "1s".into(),
            "--to".into(),
            "3s".into(),
            "-o".into(),
            dir.join("e.png").display().to_string(),
        ],
        vec![
            "sheet".into(),
            cast.display().to_string(),
            "--every".into(),
            "1ms".into(),
            "-o".into(),
            dir.join("f.png").display().to_string(),
        ],
        vec![
            "sheet".into(),
            cast.display().to_string(),
            "--at".into(),
            "0".into(),
            "--from".into(),
            "100ms".into(),
            "-o".into(),
            dir.join("h.png").display().to_string(),
        ],
        vec![
            "sheet".into(),
            cast.display().to_string(),
            "--at".into(),
            "0".into(),
            "--to".into(),
            "1s".into(),
            "-o".into(),
            dir.join("i.png").display().to_string(),
        ],
        vec![
            "sheet".into(),
            cast.display().to_string(),
            "--at".into(),
            "0".into(),
            "-o".into(),
            dir.join("g.gif").display().to_string(),
        ],
    ];
    for args in &bad_cases {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let res = run_cli(&refs, Some(&empty));
        assert_failure(&res);
        assert!(!res.stderr.is_empty());
    }
    for name in [
        "a.png", "b.png", "c.png", "d.png", "e.png", "f.png", "g.gif", "h.png", "i.png",
    ] {
        assert!(!dir.join(name).exists(), "{} should not exist", name);
    }
    assert_no_temp_files(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_crop_option_applies_to_screenshot_video_and_sheet_json() {
    let dir = temp_dir("cli_crop");
    let events = "[0, \"o\", \"ABCDEFGH\\r\\nIJKLMNOP\\r\\nQRSTUVWX\"]\n[0.5, \"o\", \"\\u001b[31mred\\u001b[0m\"]\n[0.5, \"x\", \"0\"]\n";
    let cast = write_cast(&dir, "crop.cast", 8, 3, None, events);

    // screenshot 无 crop JSON 固定为 null
    let full_png = dir.join("shot_full.png");
    let res = run_cli(
        &[
            "screenshot",
            cast.to_str().unwrap(),
            "--at",
            "0.2s",
            "-o",
            full_png.to_str().unwrap(),
            "--json",
        ],
        None,
    );
    assert_success(&res);
    let full = stdout_json(&res);
    assert!(full["crop"].is_null());
    let full_dims = image::open(&full_png).unwrap().dimensions();

    let crop_png = dir.join("shot_crop.png");
    let res = run_cli(
        &[
            "screenshot",
            cast.to_str().unwrap(),
            "--at",
            "0.2s",
            "--crop",
            "1,1,2,1",
            "--theme",
            "github-dark",
            "-o",
            crop_png.to_str().unwrap(),
            "--json",
        ],
        None,
    );
    assert_success(&res);
    let value = stdout_json(&res);
    assert_eq!(
        value["crop"],
        serde_json::json!({"col": 1, "row": 1, "cols": 2, "rows": 1})
    );
    let dims = image::open(&crop_png).unwrap().dimensions();
    assert_eq!(
        dims,
        (
            value["width"].as_u64().unwrap() as u32,
            value["height"].as_u64().unwrap() as u32
        )
    );
    assert!(dims.0 < full_dims.0 && dims.1 < full_dims.1);

    // video GIF 使用 crop 尺寸与 JSON crop 字段
    let full_gif = dir.join("clip_full.gif");
    let res = run_cli(
        &[
            "video",
            cast.to_str().unwrap(),
            "--from",
            "0",
            "--to",
            "1s",
            "--fps",
            "4",
            "-o",
            full_gif.to_str().unwrap(),
            "--json",
        ],
        None,
    );
    assert_success(&res);
    let full_video = stdout_json(&res);
    assert!(full_video["crop"].is_null());
    let full_bytes = fs::read(&full_gif).unwrap();
    let full_gif_dims = (
        u16::from_le_bytes([full_bytes[6], full_bytes[7]]) as u32,
        u16::from_le_bytes([full_bytes[8], full_bytes[9]]) as u32,
    );

    let crop_gif = dir.join("clip_crop.gif");
    let res = run_cli(
        &[
            "video",
            cast.to_str().unwrap(),
            "--from",
            "0",
            "--to",
            "1s",
            "--fps",
            "4",
            "--speed",
            "2",
            "--crop",
            "1,1,2,1",
            "-o",
            crop_gif.to_str().unwrap(),
            "--json",
        ],
        None,
    );
    assert_success(&res);
    let value = stdout_json(&res);
    assert_eq!(
        value["crop"],
        serde_json::json!({"col": 1, "row": 1, "cols": 2, "rows": 1})
    );
    assert_eq!(value["frames"], 2);
    assert_eq!(value["speed"], 2.0);
    let bytes = fs::read(&crop_gif).unwrap();
    let gif_dims = (
        u16::from_le_bytes([bytes[6], bytes[7]]) as u32,
        u16::from_le_bytes([bytes[8], bytes[9]]) as u32,
    );
    assert_eq!(
        gif_dims,
        (
            value["width"].as_u64().unwrap() as u32,
            value["height"].as_u64().unwrap() as u32
        )
    );
    assert!(gif_dims.0 < full_gif_dims.0 && gif_dims.1 < full_gif_dims.1);

    // sheet crop: JSON crop 字段和图像尺寸一致
    let full_sheet = dir.join("sheet_full.png");
    let res = run_cli(
        &[
            "sheet",
            cast.to_str().unwrap(),
            "--at",
            "0,0.5",
            "--no-label",
            "-o",
            full_sheet.to_str().unwrap(),
            "--json",
        ],
        None,
    );
    assert_success(&res);
    let full_sheet_json = stdout_json(&res);
    assert!(full_sheet_json["crop"].is_null());
    let full_sheet_dims = image::open(&full_sheet).unwrap().dimensions();

    let crop_sheet = dir.join("sheet_crop.png");
    let res = run_cli(
        &[
            "sheet",
            cast.to_str().unwrap(),
            "--at",
            "0,0.5",
            "--no-label",
            "--crop",
            "1,1,2,1",
            "-o",
            crop_sheet.to_str().unwrap(),
            "--json",
        ],
        None,
    );
    assert_success(&res);
    let value = stdout_json(&res);
    assert_eq!(
        value["crop"],
        serde_json::json!({"col": 1, "row": 1, "cols": 2, "rows": 1})
    );
    let dims = image::open(&crop_sheet).unwrap().dimensions();
    assert_eq!(
        dims,
        (
            value["width"].as_u64().unwrap() as u32,
            value["height"].as_u64().unwrap() as u32
        )
    );
    assert!(dims.0 < full_sheet_dims.0 && dims.1 < full_sheet_dims.1);

    // 参数错误不会创建输出
    for (cmd, args) in [
        (
            "screenshot",
            vec![
                "screenshot",
                cast.to_str().unwrap(),
                "--at",
                "0",
                "--crop",
                "1,2,0,1",
                "-o",
                "bad1.png",
            ],
        ),
        (
            "video",
            vec![
                "video",
                cast.to_str().unwrap(),
                "--crop",
                "bad",
                "-o",
                "bad2.gif",
            ],
        ),
        (
            "sheet",
            vec![
                "sheet",
                cast.to_str().unwrap(),
                "--at",
                "0",
                "--crop",
                "1,2,1",
                "-o",
                "bad3.png",
            ],
        ),
        (
            "sheet",
            vec![
                "sheet",
                cast.to_str().unwrap(),
                "--at",
                "0",
                "--crop",
                "1,2,1,1",
                "--crop",
                "1,2,1,1",
                "-o",
                "bad4.png",
            ],
        ),
        (
            "video",
            vec![
                "video",
                cast.to_str().unwrap(),
                "--crop",
                "-o",
                "bad5.gif",
            ],
        ),
    ] {
        let _ = cmd;
        let mut full_args: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        let out_idx = full_args.iter().position(|s| s == "-o").unwrap() + 1;
        let output_path = dir.join(&full_args[out_idx]);
        full_args[out_idx] = output_path.display().to_string();
        let refs: Vec<&str> = full_args.iter().map(String::as_str).collect();
        let res = run_cli(&refs, None);
        assert_failure(&res);
        assert!(!output_path.exists());
    }
    assert_no_temp_files(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
mod fake_ffmpeg {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{}\n", body)).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn ffmpeg_version_and_capability_errors_exit_nonzero() {
        let dir = temp_dir("fake_caps");
        let events = "[0, \"o\", \"A\"]\n[0.2, \"o\", \"B\"]\n[0.3, \"o\", \"C\"]\n";
        let cast = write_cast(&dir, "caps.cast", 12, 2, None, events);

        let old = write_script(
            &dir,
            "ffmpeg-old",
            r#"case "$*" in
  *"-version"*) echo "ffmpeg version 3.4.2 Copyright"; exit 0;;
  *"-encoders"*) echo " V....D libx264"; exit 0;;
  *"-formats"*) echo " DE mp4"; exit 0;;
  *) exit 1;;
esac"#,
        );
        let target = dir.join("out.mp4");
        let r = run_cli(
            &[
                "video",
                cast.to_str().unwrap(),
                "--from",
                "0",
                "--to",
                "0.5s",
                "-o",
                target.to_str().unwrap(),
                "--ffmpeg",
                old.to_str().unwrap(),
            ],
            None,
        );
        assert_failure(&r);
        let stderr = String::from_utf8_lossy(&r.stderr);
        assert!(stderr.contains("version too old"), "{}", stderr);
        assert!(stderr.contains("3.4.2"), "{}", stderr);
        assert!(!target.exists());
        assert_no_temp_files(&dir);

        let no_x264 = write_script(
            &dir,
            "ffmpeg-no-x264",
            r#"case "$*" in
  *"-version"*) echo "ffmpeg version 6.1.1 Copyright"; exit 0;;
  *"-encoders"*) echo " V....D libvpx"; exit 0;;
  *"-formats"*) echo " DE mp4"; echo " DE webm"; exit 0;;
  *) exit 1;;
esac"#,
        );
        let r = run_cli(
            &[
                "video",
                cast.to_str().unwrap(),
                "--from",
                "0",
                "--to",
                "0.5s",
                "-o",
                target.to_str().unwrap(),
                "--ffmpeg",
                no_x264.to_str().unwrap(),
            ],
            None,
        );
        assert_failure(&r);
        let stderr = String::from_utf8_lossy(&r.stderr);
        assert!(stderr.contains("libx264"), "{}", stderr);
        assert!(stderr.contains("mp4"), "{}", stderr);
        assert!(!target.exists());
        assert_no_temp_files(&dir);

        let unknown_version = write_script(
            &dir,
            "ffmpeg-unparseable",
            r#"case "$*" in
  *"-version"*) echo "ffmpeg version N-109876-gabcdef Copyright"; exit 0;;
  *"-encoders"*) echo " V....D libx264"; exit 0;;
  *"-formats"*) echo " DE mp4"; exit 0;;
  *) exit 1;;
esac"#,
        );
        let r = run_cli(
            &[
                "video",
                cast.to_str().unwrap(),
                "--from",
                "0",
                "--to",
                "0.5s",
                "-o",
                target.to_str().unwrap(),
                "--ffmpeg",
                unknown_version.to_str().unwrap(),
                "--json",
            ],
            None,
        );
        assert_failure(&r);
        let stderr = String::from_utf8_lossy(&r.stderr);
        assert!(stderr.contains("cannot parse ffmpeg version"), "{}", stderr);
        assert!(stderr.contains("N-109876-gabcdef"), "{}", stderr);
        assert!(!target.exists());
        assert_no_temp_files(&dir);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fake_webm_fallback_uses_libvpx_and_mid_failure_cleans_up() {
        let dir = temp_dir("fake_webm");
        let events = "[0, \"o\", \"A\"]\n[0.2, \"o\", \"B\"]\n[0.3, \"o\", \"C\"]\n";
        let cast = write_cast(&dir, "webm.cast", 12, 2, None, events);
        let args_log = dir.join("args.log");
        let script = write_script(
            &dir,
            "ffmpeg-libvpx",
            &format!(
                r#"case "$*" in
  *"-version"*) echo "ffmpeg version 6.1.1 Copyright"; exit 0;;
  *"-encoders"*) echo " V....D libvpx"; exit 0;;
  *"-formats"*) echo " DE webm"; exit 0;;
  *)
    printf '%s\n' "$*" > "{log}"
    last=""
    for a in "$@"; do last="$a"; done
    cat > /dev/null
    printf 'fake-webm-data' > "$last"
    exit 0;;
esac"#,
                log = args_log.display()
            ),
        );
        let target = dir.join("clip.webm");
        let r = run_cli(
            &[
                "video",
                cast.to_str().unwrap(),
                "--from",
                "0",
                "--to",
                "0.5s",
                "--fps",
                "5",
                "--speed",
                "2",
                "-o",
                target.to_str().unwrap(),
                "--ffmpeg",
                script.to_str().unwrap(),
                "--json",
            ],
            None,
        );
        assert_success(&r);
        let args = fs::read_to_string(&args_log).unwrap();
        assert!(args.contains("-c:v libvpx"), "{}", args);
        assert!(!args.contains("libvpx-vp9"), "{}", args);
        assert!(args.contains("-f webm"), "{}", args);
        assert!(args.contains("-r 5"), "{}", args);
        assert_eq!(fs::read(&target).unwrap(), b"fake-webm-data");
        let value = stdout_json(&r);
        assert_eq!(value["ffmpeg_version"], "6.1.1");
        assert_eq!(value["frames"], 2);
        assert_eq!(value["speed"], 2.0);
        assert_eq!(value["output_duration_ms"], 400);
        assert_no_temp_files(&dir);

        let failing = write_script(
            &dir,
            "ffmpeg-fail",
            r#"case "$*" in
  *"-version"*) echo "ffmpeg version 6.1.1 Copyright"; exit 0;;
  *"-encoders"*) echo " V....D libx264"; exit 0;;
  *"-formats"*) echo " DE mp4"; exit 0;;
  *)
    echo "simulated encode failure" >&2
    exit 1;;
esac"#,
        );
        let mp4 = dir.join("clip.mp4");
        fs::write(&mp4, b"original-content").unwrap();
        let r = run_cli(
            &[
                "video",
                cast.to_str().unwrap(),
                "--from",
                "0",
                "--to",
                "0.5s",
                "--fps",
                "5",
                "-o",
                mp4.to_str().unwrap(),
                "--ffmpeg",
                failing.to_str().unwrap(),
            ],
            None,
        );
        assert_failure(&r);
        let stderr = String::from_utf8_lossy(&r.stderr);
        assert!(stderr.contains("simulated encode failure"), "{}", stderr);
        assert_eq!(fs::read(&mp4).unwrap(), b"original-content");
        assert_no_temp_files(&dir);
        let _ = fs::remove_dir_all(&dir);
    }
}
