use serde_json::Value;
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
}
