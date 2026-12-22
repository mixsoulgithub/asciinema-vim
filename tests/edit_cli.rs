use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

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
        "asciinema_vim_edit_{}_{}_{}_{}",
        tag,
        std::process::id(),
        nanos,
        counter
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_cast(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(
        &path,
        format!(
            "{{\"version\":3,\"term\":{{\"cols\":10,\"rows\":3}}}}\n{}",
            body
        ),
    )
    .unwrap();
    path
}

fn run_cli(args: &[&str]) -> Output {
    Command::new(bin()).args(args).output().unwrap()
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
        .unwrap_or_else(|err| panic!("invalid json {:?}: {}", stdout, err))
}

struct ParsedCast {
    events: Vec<(i64, String, String, Vec<String>)>,
    trailing_comments: Vec<String>,
}

fn parse_cast(path: &Path) -> ParsedCast {
    let text = fs::read_to_string(path).unwrap();
    let mut lines = text.lines();
    let _header = lines.next().unwrap();
    let mut events = Vec::new();
    let mut pending_comments = Vec::new();
    let mut cumulative_ms = 0.0_f64;
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with('#') {
            pending_comments.push(line.to_string());
            continue;
        }
        let value: Value = serde_json::from_str(line).unwrap();
        let arr = value.as_array().unwrap();
        let interval = arr[0].as_f64().unwrap();
        cumulative_ms += interval;
        events.push((
            (cumulative_ms * 1000.0).round() as i64,
            arr[1].as_str().unwrap().to_string(),
            arr[2].as_str().unwrap().to_string(),
            std::mem::take(&mut pending_comments),
        ));
    }
    ParsedCast {
        events,
        trailing_comments: pending_comments,
    }
}

fn assert_no_temp_files(dir: &Path) {
    let leftovers: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "temporary files left behind: {:?}",
        leftovers
    );
}

const BODY: &str = "\
# head A
[0, \"o\", \"A\"]
# before B
[0.5, \"o\", \"B\"]
# removed C
[0.5, \"o\", \"C\"]
# after D
[0.5, \"o\", \"D\"]
[0.5, \"x\", \"0\"]
# trailing
";

#[test]
fn delete_and_cut_cli_outputs_json_cast_and_comments() {
    let dir = temp_dir("cli_basic");
    let cast = write_cast(&dir, "in.cast", BODY);

    let deleted = dir.join("deleted.cast");
    let res = run_cli(&[
        "delete",
        cast.to_str().unwrap(),
        "--from",
        "500ms",
        "--to",
        "1s",
        "-o",
        deleted.to_str().unwrap(),
        "--json",
    ]);
    assert_success(&res);
    let summary = stdout_json(&res);
    assert_eq!(summary["schema"], "asciinema-vim.delete/1");
    assert_eq!(summary["mode"], "gap-delete");
    assert_eq!(summary["input"], cast.display().to_string());
    assert_eq!(summary["output"], deleted.display().to_string());
    assert_eq!(summary["from_ms"], 500);
    assert_eq!(summary["to_ms"], 1000);
    assert_eq!(summary["old_duration_ms"], 2000);
    assert_eq!(summary["new_duration_ms"], 2000);
    assert_eq!(summary["events_before"], 5);
    assert_eq!(summary["events_after"], 6);

    let parsed = parse_cast(&deleted);
    assert_eq!(parsed.events.last().unwrap().0, 2000);
    assert!(!parsed.events.iter().any(|(_, _, data, _)| data == "C"));
    assert!(!parsed
        .events
        .iter()
        .any(|(_, _, _, comments)| comments.iter().any(|c| c == "# removed C")));
    assert!(parsed
        .events
        .iter()
        .any(|(_, _, data, comments)| data == "D" && comments.iter().any(|c| c == "# after D")));
    assert_eq!(parsed.trailing_comments, vec!["# trailing".to_string()]);
    // 区间内是空白恢复事件(合成 RIS)
    assert!(parsed
        .events
        .iter()
        .any(|(t, code, data, comments)| *t == 500
            && code == "o"
            && data.starts_with('\u{1b}')
            && comments.is_empty()));

    let cut = dir.join("cut.cast");
    let res = run_cli(&[
        "cut",
        cast.to_str().unwrap(),
        "--from",
        "500ms",
        "--to",
        "1s",
        "-o",
        cut.to_str().unwrap(),
        "--json",
    ]);
    assert_success(&res);
    let summary = stdout_json(&res);
    assert_eq!(summary["schema"], "asciinema-vim.cut/1");
    assert_eq!(summary["mode"], "compress");
    assert_eq!(summary["old_duration_ms"], 2000);
    assert_eq!(summary["new_duration_ms"], 1500);
    assert_eq!(summary["events_before"], 5);
    let parsed = parse_cast(&cut);
    assert_eq!(parsed.events.last().unwrap().0, 1500);
    assert!(!parsed.events.iter().any(|(_, _, data, _)| data == "C"));
    assert!(parsed
        .events
        .iter()
        .any(|(t, code, data, _)| *t == 500 && code == "o" && data.starts_with("\u{1b}c")));
    assert!(parsed
        .events
        .iter()
        .any(|(_, _, data, comments)| data == "D" && comments.iter().any(|c| c == "# after D")));
    assert_eq!(parsed.trailing_comments, vec!["# trailing".to_string()]);

    // 非 JSON 摘要为单行
    let human = dir.join("human.cast");
    let res = run_cli(&[
        "cut",
        cast.to_str().unwrap(),
        "--from",
        "500ms",
        "--to",
        "1s",
        "-o",
        human.to_str().unwrap(),
    ]);
    assert_success(&res);
    let stdout = String::from_utf8_lossy(&res.stdout);
    assert_eq!(stdout.trim().lines().count(), 1);
    assert!(stdout.contains("compress"));
    assert!(stdout.contains("2000ms -> 1500ms"));
    assert!(stdout.contains("5 -> "));

    // inspect 可重新读取输出
    let res = run_cli(&["inspect", cut.to_str().unwrap(), "--json"]);
    assert_success(&res);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn delete_and_cut_validate_args_ranges_and_preserve_targets() {
    let dir = temp_dir("cli_errors");
    let cast = write_cast(&dir, "in.cast", BODY);
    let existing = dir.join("existing.cast");
    fs::write(&existing, b"keep me").unwrap();
    let cast_str = cast.to_str().unwrap();
    let existing_str = existing.to_str().unwrap();
    let missing_output = dir.join("no_such_dir").join("out.cast");
    let missing_output_str = missing_output.to_str().unwrap();

    let bad_cases: Vec<Vec<&str>> = vec![
        vec!["delete", cast_str, "--from", "0", "-o", existing_str],
        vec!["delete", cast_str, "--to", "1s", "-o", existing_str],
        vec!["delete", cast_str, "--from", "0", "--to", "1s"],
        vec![
            "delete",
            cast_str,
            "--from",
            "-1s",
            "--to",
            "1s",
            "-o",
            existing_str,
        ],
        vec![
            "delete",
            cast_str,
            "--from",
            "bad",
            "--to",
            "1s",
            "-o",
            existing_str,
        ],
        vec![
            "delete",
            cast_str,
            "--from",
            "1s",
            "--to",
            "1s",
            "-o",
            existing_str,
        ],
        vec![
            "delete",
            cast_str,
            "--from",
            "2s",
            "--to",
            "1s",
            "-o",
            existing_str,
        ],
        vec![
            "delete",
            cast_str,
            "--from",
            "0",
            "--to",
            "3s",
            "-o",
            existing_str,
        ],
        vec![
            "cut",
            cast_str,
            "--from",
            "0",
            "--to",
            "1s",
            "-o",
            existing_str,
            "--bogus",
        ],
        vec![
            "cut",
            cast_str,
            "extra.cast",
            "--from",
            "0",
            "--to",
            "1s",
            "-o",
            existing_str,
        ],
        vec![
            "cut",
            cast_str,
            "--from",
            "0",
            "--from",
            "1s",
            "--to",
            "2s",
            "-o",
            existing_str,
        ],
        vec![
            "cut",
            cast_str,
            "--from",
            "0",
            "--to",
            "1s",
            "--output",
            missing_output_str,
        ],
    ];
    for args in &bad_cases {
        let res = run_cli(args);
        assert_failure(&res);
        assert!(!res.stderr.is_empty(), "args {:?}", args);
        assert_eq!(fs::read(&existing).unwrap(), b"keep me");
    }
    assert!(!missing_output.exists());
    assert!(!dir.join("no_such_dir").exists());
    assert_no_temp_files(&dir);

    // 非法范围不创建输出
    let target = dir.join("missing.cast");
    let res = run_cli(&[
        "delete",
        cast_str,
        "--from",
        "0",
        "--to",
        "3s",
        "-o",
        target.to_str().unwrap(),
    ]);
    assert_failure(&res);
    assert!(String::from_utf8_lossy(&res.stderr).contains("invalid range"));
    assert!(!target.exists());

    // 输入输出同路径时可原子替换
    let same = write_cast(&dir, "same.cast", BODY);
    let res = run_cli(&[
        "cut",
        same.to_str().unwrap(),
        "--from",
        "500ms",
        "--to",
        "1s",
        "-o",
        same.to_str().unwrap(),
        "--json",
    ]);
    assert_success(&res);
    let parsed = parse_cast(&same);
    assert_eq!(parsed.events.last().unwrap().0, 1500);
    assert_no_temp_files(&dir);

    // recovered 输入的 stderr 警告,输出仍可加载
    let recovered = dir.join("recovered.cast");
    fs::write(
        &recovered,
        "{\"version\":3,\"term\":{\"cols\":10,\"rows\":3}}\n[0, \"o\", \"A\"]\n[0.5, \"o\", \"B\"]\ntruncated\n",
    )
    .unwrap();
    let out = dir.join("recovered_out.cast");
    let res = run_cli(&[
        "delete",
        recovered.to_str().unwrap(),
        "--from",
        "0",
        "--to",
        "500ms",
        "-o",
        out.to_str().unwrap(),
        "--json",
    ]);
    assert_success(&res);
    assert!(String::from_utf8_lossy(&res.stderr).contains("recovered:"));
    let summary = stdout_json(&res);
    assert_eq!(summary["old_duration_ms"], 500);
    let parsed = parse_cast(&out);
    assert!(!parsed.events.is_empty());

    // --help 列出 delete/cut 用法
    let res = run_cli(&["--help"]);
    assert_success(&res);
    let help = String::from_utf8_lossy(&res.stdout);
    assert!(help.contains("asciinema-vim delete <cast> --from <time> --to <time>"));
    assert!(help.contains("asciinema-vim cut <cast> --from <time> --to <time>"));
    let res = run_cli(&["delete", "--help"]);
    assert_success(&res);
    assert!(String::from_utf8_lossy(&res.stdout).contains("--from <time> --to <time>"));
    let _ = fs::remove_dir_all(&dir);
}
