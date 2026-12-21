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

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "asciinema_vim_inspect_{}_{}_{}_{}",
            tag,
            std::process::id(),
            nanos,
            counter
        ));
        fs::create_dir_all(&path).unwrap();
        TempDir { path }
    }

    fn write_cast(&self, name: &str, text: &str) -> PathBuf {
        let path = self.path.join(name);
        fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run_cli(args: &[&str]) -> Output {
    Command::new(bin()).args(args).output().unwrap()
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

fn stdout_json(output: &Output) -> Value {
    let stdout = stdout_text(output);
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("invalid json {:?}: {}", stdout, e))
}

fn flash_cast_text() -> String {
    "{\"version\":3,\"term\":{\"cols\":10,\"rows\":2}}\n\
     [0.2, \"o\", \"0123456789\"]\n\
     [0.2, \"o\", \"\\u001b[2J\\u001b[H\"]\n\
     [0.2, \"o\", \"AB\"]\n"
        .to_string()
}

#[test]
fn inspect_dump_diff_json_commands_work() {
    let tmp = TempDir::new("json");
    let cast = tmp.write_cast("x.cast", &flash_cast_text());
    let cast_s = cast.to_string_lossy().to_string();

    let inspect = run_cli(&["inspect", &cast_s, "--json"]);
    assert_eq!(
        inspect.status.code(),
        Some(0),
        "stderr={}",
        stderr_text(&inspect)
    );
    let inspect_json = stdout_json(&inspect);
    assert_eq!(inspect_json["schema"], "asciinema-vim.inspect/1");
    assert_eq!(inspect_json["cast"]["cols"], 10);
    assert_eq!(inspect_json["frames"]["count"], 3);
    assert_eq!(
        inspect_json["screen"]["blank_frames_after_paint"],
        serde_json::json!([1])
    );
    assert_eq!(inspect_json["cell_changes"]["to_blank"]["max"], 10);
    assert!(stderr_text(&inspect).is_empty());

    let dump = run_cli(&["dump", &cast_s, "--at", "0.2", "--json"]);
    assert_eq!(dump.status.code(), Some(0), "stderr={}", stderr_text(&dump));
    let dump_json = stdout_json(&dump);
    assert_eq!(dump_json["schema"], "asciinema-vim.dump/1");
    assert_eq!(dump_json["at_ms"], 200);
    assert_eq!(dump_json["cols"], 10);
    let rows = dump_json["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].as_array().unwrap().len(), 10);
    assert_eq!(rows[0][0]["ch"], "0");
    assert_eq!(rows[0][0]["width"], 1);
    assert_eq!(rows[0][0]["fg"], Value::Null);

    // 多时间点按输入顺序输出数组
    let dump_multi = run_cli(&["dump", &cast_s, "--at", "0.6", "--at", "0.2", "--json"]);
    assert_eq!(dump_multi.status.code(), Some(0));
    let multi = stdout_json(&dump_multi);
    let arr = multi.as_array().unwrap();
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["at_ms"], 600);
    assert_eq!(arr[1]["at_ms"], 200);
    assert_eq!(arr[0]["rows"][0][0]["ch"], "A");

    let dump_text = run_cli(&["dump", &cast_s, "--at", "0.2", "--format", "text"]);
    assert_eq!(dump_text.status.code(), Some(0));
    assert_eq!(stdout_text(&dump_text), "0123456789\n\n");

    let dump_ansi = run_cli(&["dump", &cast_s, "--at", "0.2", "--format", "ansi"]);
    assert_eq!(dump_ansi.status.code(), Some(0));
    assert!(!dump_ansi.stdout.is_empty());

    let diff = run_cli(&["diff", &cast_s, "--from", "0.2", "--to", "0.6", "--json"]);
    assert_eq!(diff.status.code(), Some(0), "stderr={}", stderr_text(&diff));
    let diff_json = stdout_json(&diff);
    assert_eq!(diff_json["schema"], "asciinema-vim.diff/1");
    assert_eq!(diff_json["from"]["at_ms"], 200);
    assert_eq!(diff_json["to"]["at_ms"], 600);
    assert_eq!(diff_json["changed_cells"], 10);
    assert_eq!(diff_json["truncated"], false);
    assert_eq!(diff_json["cells"].as_array().unwrap().len(), 10);

    // 两 cast 模式
    let diff_two = run_cli(&["diff", &cast_s, &cast_s, "--at", "0.2", "--json"]);
    assert_eq!(diff_two.status.code(), Some(0));
    let two_json = stdout_json(&diff_two);
    assert_eq!(two_json["changed_cells"], 0);
}

#[test]
fn check_exit_codes_and_json_output() {
    let tmp = TempDir::new("check");
    let cast = tmp.write_cast("x.cast", &flash_cast_text());
    let cast_s = cast.to_string_lossy().to_string();

    let ok = run_cli(&["check", &cast_s, "--json"]);
    assert_eq!(ok.status.code(), Some(0), "stderr={}", stderr_text(&ok));
    let ok_json = stdout_json(&ok);
    assert_eq!(ok_json["schema"], "asciinema-vim.check/1");
    assert_eq!(ok_json["ok"], true);
    assert_eq!(ok_json["violations"].as_array().unwrap().len(), 0);
    assert!(ok_json["metrics"]["frames"]["count"].as_u64().unwrap() > 0);

    let ok_text = run_cli(&["check", &cast_s]);
    assert_eq!(ok_text.status.code(), Some(0));
    assert_eq!(stdout_text(&ok_text).trim(), "OK");

    let violation = run_cli(&[
        "check",
        &cast_s,
        "--json",
        "--max-to-blank-cells",
        "5",
        "--forbid-blank-frames",
    ]);
    assert_eq!(
        violation.status.code(),
        Some(2),
        "stderr={}",
        stderr_text(&violation)
    );
    let bad_json = stdout_json(&violation);
    assert_eq!(bad_json["ok"], false);
    let violations = bad_json["violations"].as_array().unwrap();
    assert!(violations.iter().any(|v| v["rule"] == "max_to_blank_cells"));
    assert!(violations
        .iter()
        .any(|v| v["rule"] == "forbid_blank_frames"));
    let first = violations
        .iter()
        .find(|v| v["rule"] == "max_to_blank_cells")
        .unwrap();
    assert_eq!(first["value"], 10);
    assert_eq!(first["threshold"], 5);
    assert!(first["frame"].is_u64());
    assert!(first["time_ms"].is_i64() || first["time_ms"].is_u64());

    let violation_text = run_cli(&["check", &cast_s, "--max-changed-cells", "1"]);
    assert_eq!(violation_text.status.code(), Some(2));
    assert!(stdout_text(&violation_text).contains("violation: rule=max_changed_cells"));
}

#[test]
fn help_and_error_exit_codes() {
    let help = run_cli(&["--help"]);
    assert_eq!(help.status.code(), Some(0));
    let text = stdout_text(&help);
    for name in ["inspect", "dump", "diff", "check"] {
        assert!(
            text.contains(&format!("asciinema-vim {}", name)),
            "missing {}",
            name
        );
    }

    let tmp = TempDir::new("errors");
    let cast = tmp.write_cast("x.cast", &flash_cast_text());
    let cast_s = cast.to_string_lossy().to_string();

    let missing_at = run_cli(&["dump", &cast_s, "--json"]);
    assert_eq!(missing_at.status.code(), Some(1));
    assert!(missing_at.stdout.is_empty());
    assert!(stderr_text(&missing_at).contains("--at is required"));

    let negative = run_cli(&["inspect", &cast_s, "--frame-gap-ms", "-1"]);
    assert_eq!(negative.status.code(), Some(1));
    assert!(negative.stdout.is_empty());

    let unknown = run_cli(&[
        "diff", &cast_s, "--from", "0.1", "--to", "0.2", "--limit", "x",
    ]);
    assert_eq!(unknown.status.code(), Some(1));
    assert!(unknown.stdout.is_empty());

    let other = tmp.write_cast(
        "other.cast",
        "{\"version\":3,\"term\":{\"cols\":12,\"rows\":2}}\n[0.1, \"o\", \"A\"]\n",
    );
    let other_s = other.to_string_lossy().to_string();
    let mismatch = run_cli(&["diff", &cast_s, &other_s, "--at", "0.2", "--json"]);
    assert_eq!(mismatch.status.code(), Some(1));
    assert!(mismatch.stdout.is_empty());
    assert!(stderr_text(&mismatch).contains("dimensions differ"));

    let sub_help = run_cli(&["inspect", "--help"]);
    assert_eq!(sub_help.status.code(), Some(0));
    assert!(stdout_text(&sub_help).contains("asciinema-vim inspect"));
}
