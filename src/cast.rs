use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Header {
    // 首行原始文本,不含换行
    pub raw: String,
    pub cols: usize,
    pub rows: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    // 距文件开始的绝对时间,毫秒
    pub t_ms: i64,
    pub code: String,
    pub data: String,
    // 事件前紧邻的 # 注释行原始文本,不含换行
    pub comments_before: Vec<String>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Cast {
    pub path: PathBuf,
    pub header: Header,
    pub events: Vec<Event>,
    pub trailing_comments: Vec<String>,
}

impl Cast {
    pub fn total_ms(&self) -> i64 {
        self.events.last().map(|e| e.t_ms).unwrap_or(0)
    }

    pub fn load(path: &Path) -> Result<Cast, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
        Cast::parse(path, &text)
    }

    pub fn parse(path: &Path, text: &str) -> Result<Cast, String> {
        let mut lines = text.lines().enumerate();

        let (_, header_line) = lines
            .next()
            .ok_or_else(|| "line 1: missing header".to_string())?;

        // 解析 header,要求是 JSON object 且 version 为 3
        let header_value: Value = serde_json::from_str(header_line)
            .map_err(|e| format!("line 1: invalid header JSON: {}", e))?;
        let header_obj = header_value
            .as_object()
            .ok_or_else(|| "line 1: header must be a JSON object".to_string())?;

        let version = header_obj
            .get("version")
            .and_then(Value::as_u64)
            .ok_or_else(|| "line 1: missing or invalid version".to_string())?;
        if version != 3 {
            return Err(format!("line 1: unsupported version {}, expected 3", version));
        }

        let term = header_obj
            .get("term")
            .and_then(Value::as_object)
            .ok_or_else(|| "line 1: missing term object".to_string())?;
        let cols = term
            .get("cols")
            .and_then(Value::as_u64)
            .filter(|v| *v > 0)
            .ok_or_else(|| "line 1: term.cols must be a positive integer".to_string())?
            as usize;
        let rows = term
            .get("rows")
            .and_then(Value::as_u64)
            .filter(|v| *v > 0)
            .ok_or_else(|| "line 1: term.rows must be a positive integer".to_string())?
            as usize;

        let header = Header {
            raw: header_line.to_string(),
            cols,
            rows,
        };

        let mut events = Vec::new();
        let mut pending_comments: Vec<String> = Vec::new();
        let mut trailing_comments: Vec<String> = Vec::new();
        let mut cumulative_seconds = 0.0_f64;
        let mut last_t_ms: Option<i64> = None;

        for (idx, line) in lines {
            let line_no = idx + 1;

            if line.trim().is_empty() {
                continue;
            }

            if line.starts_with('#') {
                pending_comments.push(line.to_string());
                continue;
            }

            let value: Value = serde_json::from_str(line)
                .map_err(|e| format!("line {}: invalid event JSON: {}", line_no, e))?;
            let arr = value
                .as_array()
                .filter(|a| a.len() == 3)
                .ok_or_else(|| format!("line {}: event must be a 3-element array", line_no))?;

            let interval = arr[0]
                .as_f64()
                .ok_or_else(|| format!("line {}: interval must be a number", line_no))?;
            if !interval.is_finite() || interval < 0.0 {
                return Err(format!("line {}: interval must be non-negative", line_no));
            }
            let code = arr[1]
                .as_str()
                .ok_or_else(|| format!("line {}: code must be a string", line_no))?;
            let data = arr[2]
                .as_str()
                .ok_or_else(|| format!("line {}: data must be a string", line_no))?;

            cumulative_seconds += interval;
            let t_ms = (cumulative_seconds * 1000.0).round() as i64;

            if let Some(prev) = last_t_ms {
                if t_ms < prev {
                    return Err(format!("line {}: timestamp moved backwards", line_no));
                }
            }
            last_t_ms = Some(t_ms);

            events.push(Event {
                t_ms,
                code: code.to_string(),
                data: data.to_string(),
                comments_before: std::mem::take(&mut pending_comments),
            });
        }

        // 没有后续事件的注释归入 trailing_comments
        trailing_comments.extend(pending_comments);

        Ok(Cast {
            path: path.to_path_buf(),
            header,
            events,
            trailing_comments,
        })
    }

    // 序列化为 asciicast v3 文本
    pub fn to_v3_string(&self) -> Result<String, String> {
        let mut out = String::new();
        out.push_str(&self.header.raw);
        out.push('\n');

        let mut prev_ms = 0i64;
        for event in &self.events {
            if event.t_ms < prev_ms {
                return Err(format!(
                    "timestamp moved backwards: {} < {}",
                    event.t_ms, prev_ms
                ));
            }
            for comment in &event.comments_before {
                out.push_str(comment);
                out.push('\n');
            }
            let secs = (event.t_ms - prev_ms) as f64 / 1000.0;
            let code = serde_json::to_string(&event.code)
                .map_err(|e| format!("cannot serialize code: {}", e))?;
            let data = serde_json::to_string(&event.data)
                .map_err(|e| format!("cannot serialize data: {}", e))?;
            out.push_str(&format!("[{:.3}, {}, {}]\n", secs, code, data));
            prev_ms = event.t_ms;
        }

        for comment in &self.trailing_comments {
            out.push_str(comment);
            out.push('\n');
        }

        Ok(out)
    }

    // 原子写回 cast.path:同目录临时文件写入并 flush,再 rename 覆盖
    pub fn save(&self) -> Result<(), String> {
        let content = self.to_v3_string()?;
        let path = &self.path;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let file_name = path
            .file_name()
            .ok_or_else(|| format!("invalid path: {}", path.display()))?
            .to_string_lossy();
        let tmp_path = parent.join(format!(".{}.{}.tmp", file_name, std::process::id()));

        let write_result = (|| -> std::io::Result<()> {
            let mut file = std::fs::File::create(&tmp_path)?;
            file.write_all(content.as_bytes())?;
            file.flush()?;
            Ok(())
        })();

        if let Err(e) = write_result {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("save failed: {}", e));
        }

        if let Err(e) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("save failed: {}", e));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> &'static str {
        r#"{"version":3,"term":{"cols":80,"rows":24}}"#
    }

    #[test]
    fn intervals_accumulate_to_absolute_ms() {
        let text = format!(
            "{}\n[0.5, \"o\", \"a\"]\n[0.25, \"o\", \"b\"]\n[1, \"o\", \"c\"]\n",
            header()
        );
        let cast = Cast::parse(Path::new("x.cast"), &text).unwrap();
        let times: Vec<i64> = cast.events.iter().map(|e| e.t_ms).collect();
        assert_eq!(times, vec![500, 750, 1750]);
        assert_eq!(cast.total_ms(), 1750);
    }

    #[test]
    fn equal_timestamps_allowed() {
        let text = format!(
            "{}\n[0.5, \"o\", \"a\"]\n[0, \"o\", \"b\"]\n",
            header()
        );
        let cast = Cast::parse(Path::new("x.cast"), &text).unwrap();
        assert_eq!(cast.events[0].t_ms, cast.events[1].t_ms);
    }

    #[test]
    fn comments_attach_to_next_event_or_trailing() {
        let text = format!(
            "{}\n# c1\n# c2\n[0.1, \"o\", \"a\"]\n\n# t1\n# t2\n",
            header()
        );
        let cast = Cast::parse(Path::new("x.cast"), &text).unwrap();
        assert_eq!(cast.events.len(), 1);
        assert_eq!(
            cast.events[0].comments_before,
            vec!["# c1".to_string(), "# c2".to_string()]
        );
        assert_eq!(
            cast.trailing_comments,
            vec!["# t1".to_string(), "# t2".to_string()]
        );
    }

    #[test]
    fn unknown_code_is_preserved() {
        let text = format!("{}\n[0.1, \"zz\", \"data\"]\n", header());
        let cast = Cast::parse(Path::new("x.cast"), &text).unwrap();
        assert_eq!(cast.events[0].code, "zz");
        assert_eq!(cast.events[0].data, "data");
    }

    #[test]
    fn error_reports_one_based_line_number() {
        let text = format!("{}\n[0.1, \"o\", \"a\"]\nnot json\n", header());
        let err = Cast::parse(Path::new("x.cast"), &text).unwrap_err();
        assert!(err.starts_with("line 3:"), "unexpected error: {}", err);

        let err = Cast::parse(Path::new("x.cast"), "{}\n").unwrap_err();
        assert!(err.starts_with("line 1:"));
    }

    #[test]
    fn empty_event_stream_has_zero_total() {
        let text = format!("{}\n", header());
        let cast = Cast::parse(Path::new("x.cast"), &text).unwrap();
        assert!(cast.events.is_empty());
        assert_eq!(cast.total_ms(), 0);
    }

    #[test]
    fn v3_roundtrip_preserves_all_fields() {
        let raw_header = r#"{"version":3,"term":{"cols":80,"rows":20},"title":"demo","env":{"TERM":"xterm"}}"#;
        let text = format!(
            "{}\n# first\n# second\n[0.125, \"o\", \"\\u001b[31m\u{4e2d}\u{6587}\\u001b[0m\\r\\n\"]\n[0.250, \"i\", \"input\\nline\"]\n[0, \"m\", \"{{}}\"]\n[0.500, \"r\", \"40x10\"]\n[0.100, \"x\", \"\\\"quoted\\\"\\\\\"]\n[0.025, \"zz\", \"unknown\"]\n# trailing1\n# trailing2\n",
            raw_header
        );
        let original = Cast::parse(Path::new("x.cast"), &text).unwrap();
        let serialized = original.to_v3_string().unwrap();
        assert!(serialized.ends_with('\n'));
        assert!(serialized.contains("[0.125, \"o\""));

        let reloaded = Cast::parse(Path::new("x.cast"), &serialized).unwrap();
        assert_eq!(reloaded.header.raw, raw_header);
        assert_eq!(reloaded.events, original.events);
        assert_eq!(reloaded.trailing_comments, original.trailing_comments);
        assert!(reloaded.events.iter().any(|e| e.code == "zz"));
    }

    fn temp_file_path(tag: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "asciinema_vim_{}_{}_{}.cast",
            tag,
            std::process::id(),
            unique
        ))
    }

    #[test]
    fn save_writes_atomically_and_reloads() {
        let path = temp_file_path("save_ok");
        let original_text = format!(
            "{}\n# c1\n[0.100, \"o\", \"hello\"]\n[0.200, \"x\", \"\"]\n",
            header()
        );
        std::fs::write(&path, &original_text).unwrap();

        let cast = Cast::parse(&path, &original_text).unwrap();
        cast.save().unwrap();

        let saved_text = std::fs::read_to_string(&path).unwrap();
        let reloaded = Cast::parse(&path, &saved_text).unwrap();
        assert_eq!(reloaded.header.raw, cast.header.raw);
        assert_eq!(reloaded.events, cast.events);
        assert_eq!(reloaded.trailing_comments, cast.trailing_comments);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn save_failure_keeps_original_and_cleans_temp() {
        let dir = temp_file_path("save_fail_dir");
        std::fs::create_dir_all(&dir).unwrap();
        // 目标路径是目录,rename 会失败;目录内原有内容应保持不变
        let target = dir.join("target.cast");
        std::fs::create_dir(&target).unwrap();
        let inner = target.join("keep.txt");
        std::fs::write(&inner, "keep").unwrap();

        let text = format!("{}\n[0.1, \"o\", \"a\"]\n", header());
        let mut cast = Cast::parse(&target, &text).unwrap();
        cast.path = target.clone();

        let err = cast.save().unwrap_err();
        assert!(err.contains("save failed"), "unexpected error: {}", err);
        assert_eq!(std::fs::read_to_string(&inner).unwrap(), "keep");

        // 临时文件已被删除,只剩目标目录
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(entries, vec!["target.cast".to_string()]);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
