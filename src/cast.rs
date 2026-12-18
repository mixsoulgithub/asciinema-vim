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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovery {
    // 被丢弃尾部起始行的 1-based 行号
    pub line: usize,
    // 丢弃的非空行数
    pub dropped_lines: usize,
    // 从起始行到文件末尾丢弃的字节数(含 NUL 残留)
    pub dropped_bytes: usize,
}

impl Recovery {
    pub fn message(&self) -> String {
        format!(
            "recovered: dropped truncated tail ({} bytes, line {})",
            self.dropped_bytes, self.line
        )
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Cast {
    pub path: PathBuf,
    pub header: Header,
    pub events: Vec<Event>,
    pub trailing_comments: Vec<String>,
    // 仅加载时存在,不参与序列化
    pub recovered: Option<Recovery>,
    // 是否由 Cast::load 从磁盘读取;内存 parse 的 cast 不读写磁盘缓存
    pub from_disk: bool,
}

struct RawLine<'a> {
    no: usize,
    bytes: &'a [u8],
    start: usize,
    has_newline: bool,
}

enum ParsedLine {
    Blank,
    Comment,
    TruncatedComment,
    Event {
        interval: f64,
        code: String,
        data: String,
    },
}

fn is_blank_line(bytes: &[u8]) -> bool {
    match std::str::from_utf8(bytes) {
        Ok(line) => line.trim().is_empty(),
        Err(_) => bytes
            .iter()
            .all(|b| matches!(*b, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c)),
    }
}

fn parse_event_fields(line: &str) -> Result<(f64, String, String), String> {
    let value: Value =
        serde_json::from_str(line).map_err(|e| format!("invalid event JSON: {}", e))?;
    let arr = value
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(|| "event must be a 3-element array".to_string())?;

    let interval = arr[0]
        .as_f64()
        .ok_or_else(|| "interval must be a number".to_string())?;
    if !interval.is_finite() || interval < 0.0 {
        return Err("interval must be non-negative".to_string());
    }
    let code = arr[1]
        .as_str()
        .ok_or_else(|| "code must be a string".to_string())?;
    let data = arr[2]
        .as_str()
        .ok_or_else(|| "data must be a string".to_string())?;
    Ok((interval, code.to_string(), data.to_string()))
}

impl Cast {
    pub fn total_ms(&self) -> i64 {
        self.events.last().map(|e| e.t_ms).unwrap_or(0)
    }

    pub fn load(path: &Path) -> Result<Cast, String> {
        let bytes = std::fs::read(path)
            .map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
        let mut cast = Cast::parse_bytes(path, &bytes)?;
        cast.from_disk = true;
        Ok(cast)
    }

    #[allow(dead_code)]
    pub fn parse(path: &Path, text: &str) -> Result<Cast, String> {
        Cast::parse_bytes(path, text.as_bytes())
    }

    // 按字节逐行解析,只容忍最后一条非空内容上的截断错误
    fn parse_bytes(path: &Path, bytes: &[u8]) -> Result<Cast, String> {
        let original_len = bytes.len();
        // 文件尾部的 NUL 串视为截断残留,先剥掉
        let mut body_end = original_len;
        while body_end > 0 && bytes[body_end - 1] == 0 {
            body_end -= 1;
        }
        let had_trailing_nuls = body_end < original_len;
        let body = &bytes[..body_end];

        let mut raw_lines: Vec<RawLine> = Vec::new();
        let mut offset = 0usize;
        let mut line_no = 1usize;
        while offset < body.len() {
            let (line_end, next_offset, has_newline) =
                match body[offset..].iter().position(|&b| b == b'\n') {
                    Some(i) => {
                        let end = offset + i;
                        (end, end + 1, true)
                    }
                    None => (body.len(), body.len(), false),
                };
            let mut line_bytes = &body[offset..line_end];
            // 保持 str::lines 对残余 \r 的处理语义
            if line_bytes.last() == Some(&b'\r') {
                line_bytes = &line_bytes[..line_bytes.len() - 1];
            }
            raw_lines.push(RawLine {
                no: line_no,
                bytes: line_bytes,
                start: offset,
                has_newline,
            });
            offset = next_offset;
            line_no += 1;
        }

        let header_raw = raw_lines
            .first()
            .ok_or_else(|| "line 1: missing header".to_string())?;
        let header_line = std::str::from_utf8(header_raw.bytes)
            .map_err(|e| format!("line 1: invalid header UTF-8: {}", e))?;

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

        let last_content_idx = raw_lines
            .iter()
            .enumerate()
            .skip(1)
            .rev()
            .find(|(_, line)| !is_blank_line(line.bytes))
            .map(|(idx, _)| idx);

        let mut events = Vec::new();
        let mut pending_comments: Vec<String> = Vec::new();
        let mut trailing_comments: Vec<String> = Vec::new();
        let mut cumulative_seconds = 0.0_f64;
        let mut last_t_ms: Option<i64> = None;
        let mut recovered: Option<Recovery> = None;

        for (idx, raw) in raw_lines.iter().enumerate().skip(1) {
            let is_last_content = last_content_idx == Some(idx);
            let make_recovery = || Recovery {
                line: raw.no,
                dropped_lines: raw_lines[idx..]
                    .iter()
                    .filter(|line| !is_blank_line(line.bytes))
                    .count(),
                dropped_bytes: original_len - raw.start,
            };

            let parsed = (|| -> Result<ParsedLine, String> {
                let line = std::str::from_utf8(raw.bytes)
                    .map_err(|e| format!("invalid UTF-8: {}", e))?;
                if line.trim().is_empty() {
                    return Ok(ParsedLine::Blank);
                }
                if line.starts_with('#') {
                    if is_last_content && !raw.has_newline {
                        return Ok(ParsedLine::TruncatedComment);
                    }
                    return Ok(ParsedLine::Comment);
                }
                let (interval, code, data) = parse_event_fields(line)?;
                Ok(ParsedLine::Event {
                    interval,
                    code,
                    data,
                })
            })();

            let parsed = match parsed {
                Ok(parsed) => parsed,
                Err(msg) => {
                    let msg = format!("line {}: {}", raw.no, msg);
                    if is_last_content {
                        recovered = Some(make_recovery());
                        break;
                    }
                    return Err(msg);
                }
            };

            match parsed {
                ParsedLine::Blank => {}
                ParsedLine::Comment => {
                    let line = std::str::from_utf8(raw.bytes).unwrap();
                    pending_comments.push(line.to_string());
                }
                ParsedLine::TruncatedComment => {
                    recovered = Some(make_recovery());
                    break;
                }
                ParsedLine::Event {
                    interval,
                    code,
                    data,
                } => {
                    let next_cumulative = cumulative_seconds + interval;
                    let t_ms = (next_cumulative * 1000.0).round() as i64;
                    if let Some(prev) = last_t_ms {
                        if t_ms < prev {
                            let msg = format!("line {}: timestamp moved backwards", raw.no);
                            if is_last_content {
                                recovered = Some(make_recovery());
                                break;
                            }
                            return Err(msg);
                        }
                    }
                    cumulative_seconds = next_cumulative;
                    last_t_ms = Some(t_ms);
                    events.push(Event {
                        t_ms,
                        code,
                        data,
                        comments_before: std::mem::take(&mut pending_comments),
                    });
                }
            }
        }

        if recovered.is_none() && had_trailing_nuls {
            let (line, dropped_lines) = if body.is_empty() {
                (1, 1)
            } else if body.ends_with(b"\n") {
                (raw_lines.len() + 1, 1)
            } else {
                (raw_lines.len(), 0)
            };
            recovered = Some(Recovery {
                line,
                dropped_lines,
                dropped_bytes: original_len - body_end,
            });
        }

        // 没有后续事件的注释归入 trailing_comments
        trailing_comments.extend(pending_comments);

        Ok(Cast {
            path: path.to_path_buf(),
            header,
            events,
            trailing_comments,
            recovered,
            from_disk: false,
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
        // 中段坏行后面还有合法行,必须报错而不是尾部恢复
        let text = format!(
            "{}\n[0.1, \"o\", \"a\"]\nnot json\n[0.2, \"o\", \"b\"]\n",
            header()
        );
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

    #[test]
    fn complete_file_has_no_recovery() {
        let text = format!(
            "{}\n# c\n[0.1, \"o\", \"a\"]\n# tail\n",
            header()
        );
        let cast = Cast::parse(Path::new("x.cast"), &text).unwrap();
        assert!(cast.recovered.is_none());
        assert_eq!(cast.events.len(), 1);
        assert_eq!(cast.trailing_comments, vec!["# tail".to_string()]);
    }

    #[test]
    fn truncated_last_event_json_recovers_prefix() {
        let prefix = format!("{}\n[0.5, \"o\", \"ok\"]\n", header());
        let tail = "[1.2, \"o\", \"ab";
        let text = format!("{}{}", prefix, tail);
        let cast = Cast::parse(Path::new("x.cast"), &text).unwrap();
        assert_eq!(cast.events.len(), 1);
        assert_eq!(cast.events[0].data, "ok");
        assert_eq!(cast.events[0].t_ms, 500);
        let recovery = cast.recovered.unwrap();
        assert_eq!(recovery.line, 3);
        assert_eq!(recovery.dropped_lines, 1);
        assert_eq!(recovery.dropped_bytes, tail.len());
    }

    #[test]
    fn truncated_last_event_utf8_recovers() {
        let path = temp_file_path("utf8_tail");
        let mut bytes = format!("{}\n[0.1, \"o\", \"a\"]\n", header()).into_bytes();
        let tail_start = bytes.len();
        bytes.extend_from_slice(b"[0.2, \"o\", \"");
        // 中(U+4E2D)只有前两个字节,构成截断的 UTF-8
        bytes.extend_from_slice(&[0xe4, 0xb8]);
        std::fs::write(&path, &bytes).unwrap();

        let cast = Cast::load(&path).unwrap();
        assert_eq!(cast.events.len(), 1);
        assert_eq!(cast.events[0].data, "a");
        let recovery = cast.recovered.unwrap();
        assert_eq!(recovery.line, 3);
        assert_eq!(recovery.dropped_lines, 1);
        assert_eq!(recovery.dropped_bytes, bytes.len() - tail_start);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn trailing_nul_bytes_are_stripped() {
        // NUL 接在带换行的完整行之后
        let path = temp_file_path("nul_after_newline");
        let mut bytes = format!("{}\n[0.1, \"o\", \"a\"]\n", header()).into_bytes();
        bytes.extend_from_slice(&[0, 0, 0]);
        std::fs::write(&path, &bytes).unwrap();
        let cast = Cast::load(&path).unwrap();
        assert_eq!(cast.events.len(), 1);
        let recovery = cast.recovered.unwrap();
        assert_eq!(recovery.line, 3);
        assert_eq!(recovery.dropped_lines, 1);
        assert_eq!(recovery.dropped_bytes, 3);
        let _ = std::fs::remove_file(&path);

        // NUL 接在完整行之后但没有换行
        let mut bytes = format!("{}\n[0.1, \"o\", \"a\"]", header()).into_bytes();
        bytes.extend_from_slice(&[0, 0]);
        std::fs::write(&path, &bytes).unwrap();
        let cast = Cast::load(&path).unwrap();
        assert_eq!(cast.events.len(), 1);
        let recovery = cast.recovered.unwrap();
        assert_eq!(recovery.line, 2);
        assert_eq!(recovery.dropped_lines, 0);
        assert_eq!(recovery.dropped_bytes, 2);
        let _ = std::fs::remove_file(&path);

        // NUL 接在半行之后
        let mut bytes = format!("{}\n[0.1, \"o\", \"a\"]\n[0.2, \"o\", \"b", header())
            .into_bytes();
        let tail_start = bytes.len() - "[0.2, \"o\", \"b".len();
        bytes.extend_from_slice(&[0, 0, 0]);
        std::fs::write(&path, &bytes).unwrap();
        let cast = Cast::load(&path).unwrap();
        assert_eq!(cast.events.len(), 1);
        let recovery = cast.recovered.unwrap();
        assert_eq!(recovery.line, 3);
        assert_eq!(recovery.dropped_lines, 1);
        assert_eq!(recovery.dropped_bytes, bytes.len() - tail_start);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn truncated_trailing_comment_is_dropped() {
        let text = format!(
            "{}\n[0.1, \"o\", \"a\"]\n# truncated comment",
            header()
        );
        let cast = Cast::parse(Path::new("x.cast"), &text).unwrap();
        assert_eq!(cast.events.len(), 1);
        assert!(cast.trailing_comments.is_empty());
        let recovery = cast.recovered.unwrap();
        assert_eq!(recovery.line, 3);
        assert_eq!(recovery.dropped_lines, 1);
        assert_eq!(recovery.dropped_bytes, "# truncated comment".len());
    }

    #[test]
    fn middle_corruption_still_errors() {
        let text = format!(
            "{}\nbad json\n[0.1, \"o\", \"a\"]\n",
            header()
        );
        let err = Cast::parse(Path::new("x.cast"), &text).unwrap_err();
        assert!(err.starts_with("line 2:"), "unexpected error: {}", err);

        // 中段截断的 UTF-8 也要报行号
        let path = temp_file_path("mid_utf8");
        let mut bytes = format!("{}\n", header()).into_bytes();
        bytes.extend_from_slice(&[0xff, 0xfe]);
        bytes.extend_from_slice(b"\n[0.1, \"o\", \"a\"]\n");
        std::fs::write(&path, &bytes).unwrap();
        let err = Cast::load(&path).unwrap_err();
        assert!(err.starts_with("line 2:"), "unexpected error: {}", err);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn unrecoverable_header_errors() {
        for bad in [
            "",
            "not json\n",
            "[]\n",
            "{\"version\":2,\"term\":{\"cols\":80,\"rows\":24}}\n",
            "{\"version\":3}\n",
            "{\"version\":3,\"term\":{\"cols\":0,\"rows\":24}}\n",
        ] {
            let err = Cast::parse(Path::new("x.cast"), bad).unwrap_err();
            assert!(err.starts_with("line 1:"), "{:?} -> {}", bad, err);
        }
    }

    #[test]
    fn recovered_cast_roundtrips_to_v3() {
        let text = format!(
            "{}\n# c1\n[0.125, \"o\", \"hello\"]\n[0.25, \"o\", \"partial",
            header()
        );
        let cast = Cast::parse(Path::new("x.cast"), &text).unwrap();
        assert!(cast.recovered.is_some());
        let serialized = cast.to_v3_string().unwrap();
        assert!(serialized.ends_with('\n'));
        let reloaded = Cast::parse(Path::new("x.cast"), &serialized).unwrap();
        assert!(reloaded.recovered.is_none());
        assert_eq!(reloaded.events, cast.events);
        assert_eq!(reloaded.trailing_comments, cast.trailing_comments);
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
