use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::SystemTime;

pub(crate) const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

pub(crate) fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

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
    pub code: Arc<str>,
    pub data: Arc<str>,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileIdentity {
    #[cfg(unix)]
    Unix { dev: u64, ino: u64 },
    #[cfg(not(unix))]
    Fallback {
        len: u64,
        modified: Option<SystemTime>,
    },
}

impl FileIdentity {
    pub fn from_metadata(meta: &std::fs::Metadata) -> FileIdentity {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            FileIdentity::Unix {
                dev: meta.dev(),
                ino: meta.ino(),
            }
        }
        #[cfg(not(unix))]
        {
            FileIdentity::Fallback {
                len: meta.len(),
                modified: meta.modified().ok(),
            }
        }
    }

    // Unix 以 dev/ino 判定文件被替换;其他平台由长度/时间与内容校验判定
    pub fn is_replaced(&self, other: &FileIdentity) -> bool {
        #[cfg(unix)]
        {
            match (self, other) {
                (
                    FileIdentity::Unix { dev: d0, ino: i0 },
                    FileIdentity::Unix { dev: d1, ino: i1 },
                ) => d0 != d1 || i0 != i1,
            }
        }
        #[cfg(not(unix))]
        {
            let _ = (self, other);
            false
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ParseCheckpoint {
    pub cumulative_seconds: f64,
    pub last_t_ms: Option<i64>,
    pub line_no: usize,
    // 已消费的最后一行是否以换行结束
    pub ends_with_newline: bool,
}

#[derive(Debug, Clone)]
pub struct LiveSeed {
    pub identity: FileIdentity,
    pub len: u64,
    pub modified: Option<SystemTime>,
    // 最后一条完整行之后的字节 offset;初始恢复时指向被丢弃尾部起点
    pub offset: usize,
    // offset 之前已消费字节的 FNV-1a 指纹
    pub hash: u64,
    pub checkpoint: ParseCheckpoint,
}

#[derive(Debug, Clone)]
pub struct LiveBatch {
    pub events: Vec<Event>,
    pub trailing_comments: Vec<String>,
    pub checkpoint: ParseCheckpoint,
    pub parsed_bytes: usize,
}

struct LineError {
    line: usize,
    message: String,
}

impl LineError {
    fn text(&self) -> String {
        format!("line {}: {}", self.line, self.message)
    }
}

// 完整加载与增量读取共用的行级解析状态
struct BodyParser {
    cumulative_seconds: f64,
    last_t_ms: Option<i64>,
    pending_comments: Vec<String>,
    line_no: usize,
    ends_with_newline: bool,
}

impl BodyParser {
    fn new() -> BodyParser {
        BodyParser {
            cumulative_seconds: 0.0,
            last_t_ms: None,
            pending_comments: Vec::new(),
            line_no: 2,
            ends_with_newline: true,
        }
    }

    fn from_checkpoint(checkpoint: ParseCheckpoint, pending_comments: Vec<String>) -> BodyParser {
        BodyParser {
            cumulative_seconds: checkpoint.cumulative_seconds,
            last_t_ms: checkpoint.last_t_ms,
            pending_comments,
            line_no: checkpoint.line_no,
            ends_with_newline: checkpoint.ends_with_newline,
        }
    }

    fn checkpoint(&self) -> ParseCheckpoint {
        ParseCheckpoint {
            cumulative_seconds: self.cumulative_seconds,
            last_t_ms: self.last_t_ms,
            line_no: self.line_no,
            ends_with_newline: self.ends_with_newline,
        }
    }

    // 输入已去掉换行与 \r 的行内容;失败时不修改任何状态
    fn feed_content(
        &mut self,
        buf: &[u8],
        has_newline: bool,
    ) -> Result<Option<Event>, LineError> {
        let line = self.line_no;
        let text = std::str::from_utf8(buf).map_err(|e| LineError {
            line,
            message: format!("invalid UTF-8: {}", e),
        })?;
        if text.trim().is_empty() {
            self.line_no += 1;
            self.ends_with_newline = has_newline;
            return Ok(None);
        }
        if text.starts_with('#') {
            if !has_newline {
                return Err(LineError {
                    line,
                    message: "truncated comment".to_string(),
                });
            }
            self.pending_comments.push(text.to_string());
            self.line_no += 1;
            self.ends_with_newline = has_newline;
            return Ok(None);
        }
        let (interval, code, data) = parse_event_fields(text).map_err(|message| LineError {
            line,
            message,
        })?;
        let next_cumulative = self.cumulative_seconds + interval;
        let t_ms = (next_cumulative * 1000.0).round() as i64;
        if let Some(prev) = self.last_t_ms {
            if t_ms < prev {
                return Err(LineError {
                    line,
                    message: "timestamp moved backwards".to_string(),
                });
            }
        }
        self.cumulative_seconds = next_cumulative;
        self.last_t_ms = Some(t_ms);
        self.line_no += 1;
        self.ends_with_newline = has_newline;
        Ok(Some(Event {
            t_ms,
            code,
            data,
            comments_before: std::mem::take(&mut self.pending_comments),
        }))
    }
}

struct PendingError {
    message: String,
    line: usize,
    line_start: usize,
}

struct ParseMeta {
    total_bytes: usize,
    complete_offset: usize,
    complete_hash: u64,
    checkpoint: ParseCheckpoint,
}

fn is_blank_line(bytes: &[u8]) -> bool {
    match std::str::from_utf8(bytes) {
        Ok(line) => line.trim().is_empty(),
        Err(_) => bytes
            .iter()
            .all(|b| matches!(*b, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c)),
    }
}

fn parse_event_fields(line: &str) -> Result<(f64, Arc<str>, Arc<str>), String> {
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
    Ok((interval, shared_code(code), shared_data(data)))
}

fn shared_code(code: &str) -> Arc<str> {
    static OUT: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("o"));
    static INPUT: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("i"));
    static MARKER: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("m"));
    static RESIZE: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("r"));
    static EXIT: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("x"));
    match code {
        "o" => OUT.clone(),
        "i" => INPUT.clone(),
        "m" => MARKER.clone(),
        "r" => RESIZE.clone(),
        "x" => EXIT.clone(),
        _ => Arc::from(code),
    }
}

fn shared_data(data: &str) -> Arc<str> {
    static EMPTY: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from(""));
    if data.is_empty() {
        EMPTY.clone()
    } else {
        Arc::from(data)
    }
}

fn parse_header(header_line: &str) -> Result<Header, String> {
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

    Ok(Header {
        raw: header_line.to_string(),
        cols,
        rows,
    })
}

impl Cast {
    pub fn total_ms(&self) -> i64 {
        self.events.last().map(|e| e.t_ms).unwrap_or(0)
    }

    pub fn scratch(path: PathBuf) -> Cast {
        Cast {
            path,
            header: Header {
                raw: "{\"version\":3,\"term\":{\"cols\":80,\"rows\":24}}".to_string(),
                cols: 80,
                rows: 24,
            },
            events: Vec::new(),
            trailing_comments: Vec::new(),
            recovered: None,
            from_disk: false,
        }
    }

    pub fn load(path: &Path) -> Result<Cast, String> {
        let file = std::fs::File::open(path)
            .map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
        let file_len = file.metadata().map(|m| m.len() as usize).unwrap_or(0);
        let (mut cast, _) = Cast::parse_reader(path, BufReader::new(&file), file_len)?;
        cast.from_disk = true;
        Ok(cast)
    }

    // TUI 加载入口:同时返回 live tail 初始状态
    pub fn load_live(path: &Path) -> Result<(Cast, LiveSeed), String> {
        let file = std::fs::File::open(path)
            .map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
        let meta_before = file
            .metadata()
            .map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
        let file_len = meta_before.len() as usize;
        let (mut cast, meta) = Cast::parse_reader(path, BufReader::new(&file), file_len)?;
        cast.from_disk = true;
        let meta_after = file.metadata().unwrap_or(meta_before);
        let seed = LiveSeed {
            identity: FileIdentity::from_metadata(&meta_after),
            len: meta.total_bytes as u64,
            modified: meta_after.modified().ok(),
            offset: meta.complete_offset,
            hash: meta.complete_hash,
            checkpoint: meta.checkpoint,
        };
        Ok((cast, seed))
    }

    #[allow(dead_code)]
    pub fn parse(path: &Path, text: &str) -> Result<Cast, String> {
        let (cast, _) = Cast::parse_reader(path, std::io::Cursor::new(text.as_bytes()), 0)?;
        Ok(cast)
    }

    // 增量解析一段以换行结尾的完整行;失败时不修改 Cast
    pub fn preview_live_lines(
        &self,
        checkpoint: &ParseCheckpoint,
        bytes: &[u8],
    ) -> Result<LiveBatch, String> {
        if bytes.is_empty() || bytes.last() != Some(&b'\n') {
            return Err("incomplete line in live batch".to_string());
        }
        let mut parser = BodyParser::from_checkpoint(*checkpoint, self.trailing_comments.clone());
        let mut events = Vec::new();
        let mut start = 0usize;
        while start < bytes.len() {
            let rel = bytes[start..]
                .iter()
                .position(|&b| b == b'\n')
                .ok_or_else(|| "incomplete line in live batch".to_string())?;
            let end = start + rel + 1;
            let mut content = &bytes[start..end - 1];
            if content.last() == Some(&b'\r') {
                content = &content[..content.len() - 1];
            }
            match parser.feed_content(content, true) {
                Ok(Some(event)) => events.push(event),
                Ok(None) => {}
                Err(err) => return Err(err.text()),
            }
            start = end;
        }
        Ok(LiveBatch {
            events,
            trailing_comments: std::mem::take(&mut parser.pending_comments),
            checkpoint: parser.checkpoint(),
            parsed_bytes: bytes.len(),
        })
    }

    // 计算未消费尾部在完整加载语义下的 recovery 信息,不修改 Cast
    pub fn live_tail_recovered(
        &self,
        checkpoint: &ParseCheckpoint,
        tail: &[u8],
    ) -> Option<Recovery> {
        if tail.is_empty() {
            return None;
        }
        let mut trimmed = tail.len();
        let mut nul_count = 0usize;
        while trimmed > 0 && tail[trimmed - 1] == 0 {
            trimmed -= 1;
            nul_count += 1;
        }
        if trimmed == 0 {
            let body_lines = checkpoint.line_no.saturating_sub(1);
            let (line, dropped_lines) = if body_lines == 0 {
                (1, 1)
            } else if checkpoint.ends_with_newline {
                (body_lines + 1, 1)
            } else {
                (body_lines, 0)
            };
            return Some(Recovery {
                line,
                dropped_lines,
                dropped_bytes: nul_count,
            });
        }
        let mut content = &tail[..trimmed];
        if content.last() == Some(&b'\r') {
            content = &content[..content.len() - 1];
        }
        let mut parser = BodyParser::from_checkpoint(*checkpoint, Vec::new());
        match parser.feed_content(content, false) {
            Ok(_) => {
                if nul_count == 0 {
                    return None;
                }
                let body_lines = parser.line_no.saturating_sub(1);
                let (line, dropped_lines) = if body_lines == 0 {
                    (1, 1)
                } else if parser.ends_with_newline {
                    (body_lines + 1, 1)
                } else {
                    (body_lines, 0)
                };
                Some(Recovery {
                    line,
                    dropped_lines,
                    dropped_bytes: nul_count,
                })
            }
            Err(err) => Some(Recovery {
                line: err.line,
                dropped_lines: 1,
                dropped_bytes: tail.len(),
            }),
        }
    }

    // 流式按字节读行解析,只容忍最后一条非空内容上的截断错误
    fn parse_reader<R: BufRead>(
        path: &Path,
        mut reader: R,
        file_len_hint: usize,
    ) -> Result<(Cast, ParseMeta), String> {
        let initial_capacity = if file_len_hint > 0 {
            (file_len_hint / 300).max(16)
        } else {
            0
        };
        let mut events = Vec::with_capacity(initial_capacity);
        let mut parser = BodyParser::new();
        let mut trailing_comments: Vec<String> = Vec::new();
        let mut header: Option<Header> = None;
        let mut recovered: Option<Recovery> = None;
        let mut pending_error: Option<PendingError> = None;

        let mut buf = Vec::new();
        let mut total_bytes = 0usize;
        let mut body_line_count = 0usize;
        let mut body_ends_newline = false;
        let mut trailing_nul_count = 0usize;
        let mut hash_all = FNV_OFFSET;
        let mut complete_offset = 0usize;
        let mut complete_hash = FNV_OFFSET;

        loop {
            buf.clear();
            let n = reader
                .read_until(b'\n', &mut buf)
                .map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
            if n == 0 {
                break;
            }
            let line_start = total_bytes;
            total_bytes += n;
            let hash_before = hash_all;

            let raw_len = buf.len();
            let has_newline = buf.last() == Some(&b'\n');
            let raw_full_hash = fnv1a_update(hash_before, &buf[..raw_len]);
            if has_newline {
                buf.pop();
            }
            let mut nul_stripped_here = 0usize;
            if !has_newline {
                // 只在文件末尾的无换行块上剥离尾部 NUL 串
                let mut trimmed = buf.len();
                while trimmed > 0 && buf[trimmed - 1] == 0 {
                    trimmed -= 1;
                }
                nul_stripped_here = buf.len() - trimmed;
                if nul_stripped_here > 0 {
                    trailing_nul_count += nul_stripped_here;
                    buf.truncate(trimmed);
                }
            }
            if !has_newline && nul_stripped_here == n {
                // 整个末尾块都是 NUL 残留,不构成 body 行
                if pending_error.is_none() {
                    complete_offset = line_start;
                    complete_hash = hash_before;
                    hash_all = hash_before;
                }
                continue;
            }
            let chunk_complete_hash = if !has_newline && nul_stripped_here > 0 {
                fnv1a_update(hash_before, &buf)
            } else {
                raw_full_hash
            };
            // 保持 str::lines 对残余 \r 的处理语义
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }

            body_line_count += 1;
            body_ends_newline = has_newline;

            if let Some(err) = &pending_error {
                if !is_blank_line(&buf) {
                    return Err(err.message.clone());
                }
                continue;
            }

            if header.is_none() {
                let line = std::str::from_utf8(&buf)
                    .map_err(|e| format!("line 1: invalid header UTF-8: {}", e))?;
                header = Some(parse_header(line)?);
                parser.ends_with_newline = has_newline;
                hash_all = chunk_complete_hash;
                complete_offset = total_bytes - nul_stripped_here;
                complete_hash = hash_all;
                continue;
            }

            match parser.feed_content(&buf, has_newline) {
                Ok(Some(event)) => {
                    events.push(event);
                    hash_all = chunk_complete_hash;
                    complete_offset = total_bytes - nul_stripped_here;
                    complete_hash = hash_all;
                }
                Ok(None) => {
                    hash_all = chunk_complete_hash;
                    complete_offset = total_bytes - nul_stripped_here;
                    complete_hash = hash_all;
                }
                Err(err) => {
                    pending_error = Some(PendingError {
                        message: err.text(),
                        line: err.line,
                        line_start,
                    });
                    complete_offset = line_start;
                    complete_hash = hash_before;
                    hash_all = hash_before;
                }
            }
        }

        if let Some(err) = pending_error {
            recovered = Some(Recovery {
                line: err.line,
                dropped_lines: 1,
                dropped_bytes: total_bytes - err.line_start,
            });
        } else if trailing_nul_count > 0 {
            let (line, dropped_lines) = if body_line_count == 0 {
                (1, 1)
            } else if body_ends_newline {
                (body_line_count + 1, 1)
            } else {
                (body_line_count, 0)
            };
            recovered = Some(Recovery {
                line,
                dropped_lines,
                dropped_bytes: trailing_nul_count,
            });
        }

        let header = header.ok_or_else(|| "line 1: missing header".to_string())?;
        // 没有后续事件的注释归入 trailing_comments
        trailing_comments.extend(std::mem::take(&mut parser.pending_comments));
        let meta = ParseMeta {
            total_bytes,
            complete_offset,
            complete_hash,
            checkpoint: parser.checkpoint(),
        };

        Ok((
            Cast {
                path: path.to_path_buf(),
                header,
                events,
                trailing_comments,
                recovered,
                from_disk: false,
            },
            meta,
        ))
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
            let code = serde_json::to_string(event.code.as_ref())
                .map_err(|e| format!("cannot serialize code: {}", e))?;
            let data = serde_json::to_string(event.data.as_ref())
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
        assert_eq!(cast.events[0].code.as_ref(), "zz");
        assert_eq!(cast.events[0].data.as_ref(), "data");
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
        assert!(reloaded.events.iter().any(|e| e.code.as_ref() == "zz"));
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
        assert_eq!(cast.events[0].data.as_ref(), "ok");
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
        assert_eq!(cast.events[0].data.as_ref(), "a");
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

    #[test]
    fn streaming_load_handles_no_trailing_newline_and_header_nuls() {
        let path = temp_file_path("stream_no_newline");
        let text = format!(
            "{}\n[0.1, \"o\", \"a\"]\n[0.2, \"o\", \"b\"]",
            header()
        );
        std::fs::write(&path, &text).unwrap();
        let cast = Cast::load(&path).unwrap();
        assert_eq!(cast.events.len(), 2);
        assert!(cast.recovered.is_none());
        assert_eq!(cast.events[1].data.as_ref(), "b");
        let _ = std::fs::remove_file(&path);

        // header 行尾 NUL 串也按尾部残留剥离
        let path = temp_file_path("stream_header_nul");
        let mut bytes = header().as_bytes().to_vec();
        bytes.extend_from_slice(&[0, 0, 0]);
        std::fs::write(&path, &bytes).unwrap();
        let cast = Cast::load(&path).unwrap();
        assert_eq!(cast.header.raw, header());
        assert!(cast.events.is_empty());
        let recovery = cast.recovered.unwrap();
        assert_eq!(recovery.line, 1);
        assert_eq!(recovery.dropped_lines, 0);
        assert_eq!(recovery.dropped_bytes, 3);
        let _ = std::fs::remove_file(&path);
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

    fn apply_live(cast: &mut Cast, seed: &mut LiveSeed, complete: &[u8]) {
        let batch = cast
            .preview_live_lines(&seed.checkpoint, complete)
            .unwrap();
        cast.events.extend(batch.events);
        cast.trailing_comments = batch.trailing_comments;
        cast.recovered = None;
        seed.checkpoint = batch.checkpoint;
        seed.offset += batch.parsed_bytes;
        seed.hash = fnv1a_update(seed.hash, complete);
    }

    #[test]
    fn live_preview_matches_full_parse_across_chunks() {
        let path = temp_file_path("live_chunks");
        let initial = format!("{}\n[0.25, \"o\", \"A\"]\n# pending\n", header());
        std::fs::write(&path, &initial).unwrap();
        let (mut cast, mut seed) = Cast::load_live(&path).unwrap();
        assert_eq!(seed.offset, initial.len());
        assert_eq!(
            cast.trailing_comments,
            vec!["# pending".to_string()]
        );
        assert!(seed.checkpoint.ends_with_newline);

        let mut full = initial.into_bytes();
        let full_load = |path: &Path, bytes: &[u8]| -> Cast {
            std::fs::write(path, bytes).unwrap();
            Cast::load(path).unwrap()
        };
        // 空行
        full.push(b'\n');
        apply_live(&mut cast, &mut seed, b"\n");
        let parsed = full_load(&path, &full);
        assert_eq!(cast.events, parsed.events);
        assert_eq!(cast.trailing_comments, parsed.trailing_comments);

        // 行前注释,保留 pending comments 顺序
        full.extend_from_slice(b"# before\n");
        apply_live(&mut cast, &mut seed, b"# before\n");
        let parsed = full_load(&path, &full);
        assert_eq!(cast.events, parsed.events);
        assert_eq!(cast.trailing_comments, parsed.trailing_comments);

        // 多字节 UTF-8 在字符中间截断:先不消费不完整尾部
        let line: Vec<u8> = "[0.5, \"o\", \"héllo 中文\"]\n".as_bytes().to_vec();
        let split = line.iter().position(|&b| b == 0xe4).unwrap() + 1;
        let prefix = &line[..split];
        let tail = &line[split..];
        full.extend_from_slice(prefix);
        // 尾部不含换行,不产生完整行
        assert!(!prefix.contains(&b'\n'));
        let parsed = full_load(&path, &full);
        assert_eq!(cast.events, parsed.events);
        assert_eq!(cast.trailing_comments, parsed.trailing_comments);
        assert_eq!(
            cast.live_tail_recovered(&seed.checkpoint, &full[seed.offset..]),
            parsed.recovered
        );

        // 补齐剩余字节和换行后整行一次解析
        full.extend_from_slice(tail);
        apply_live(&mut cast, &mut seed, &line);
        let parsed = full_load(&path, &full);
        assert_eq!(cast.events, parsed.events);
        assert_eq!(cast.trailing_comments, parsed.trailing_comments);
        assert!(cast.recovered.is_none());
        assert_eq!(cast.events[1].data.as_ref(), "héllo 中文");

        // 未知 code、零间隔同时间戳、空行与 trailing comments
        let batch = "[0, \"zz\", \"wide 界\"]\n\n# trailing\n";
        full.extend_from_slice(batch.as_bytes());
        apply_live(&mut cast, &mut seed, batch.as_bytes());
        let parsed = full_load(&path, &full);
        assert_eq!(cast.events, parsed.events);
        assert_eq!(cast.trailing_comments, parsed.trailing_comments);
        assert_eq!(cast.events[2].code.as_ref(), "zz");
        assert_eq!(
            cast.trailing_comments,
            vec!["# trailing".to_string()]
        );

        // 后续事件到达时,之前的 trailing comments 转为 comments_before
        let tail_line = "[0, \"o\", \"end\"]\n";
        full.extend_from_slice(tail_line.as_bytes());
        apply_live(&mut cast, &mut seed, tail_line.as_bytes());
        let parsed = full_load(&path, &full);
        assert_eq!(cast.events, parsed.events);
        assert_eq!(cast.trailing_comments, parsed.trailing_comments);
        assert_eq!(
            cast.events[1].comments_before,
            vec!["# pending".to_string(), "# before".to_string()]
        );
        assert_eq!(
            cast.events.last().unwrap().comments_before,
            vec!["# trailing".to_string()]
        );
        assert_eq!(seed.offset, full.len());
        assert_eq!(cast.events, parsed.events);
        assert_eq!(cast.trailing_comments, parsed.trailing_comments);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn live_preview_batch_is_atomic_on_error() {
        let text = format!("{}\n[0.5, \"o\", \"A\"]\n", header());
        let cast = Cast::parse(Path::new("x.cast"), &text).unwrap();
        let checkpoint = ParseCheckpoint {
            cumulative_seconds: 0.5,
            last_t_ms: Some(500),
            line_no: 3,
            ends_with_newline: true,
        };
        let batch = b"[0.1, \"o\", \"B\"]\nnot json\n[0.1, \"o\", \"C\"]\n";
        let err = cast
            .preview_live_lines(&checkpoint, batch)
            .unwrap_err();
        assert!(err.starts_with("line 4:"), "unexpected error: {}", err);

        // 非法 UTF-8 行同样整批拒绝
        let mut bad_utf8 = b"[0.1, \"o\", \"B\"]\n".to_vec();
        bad_utf8.extend_from_slice(&[0xff, 0xfe]);
        bad_utf8.push(b'\n');
        let err = cast
            .preview_live_lines(&checkpoint, &bad_utf8)
            .unwrap_err();
        assert!(err.starts_with("line 4:"), "unexpected error: {}", err);
        // 原 cast 与 checkpoint 均未被修改
        assert_eq!(cast.events.len(), 1);
        assert_eq!(cast.events[0].data.as_ref(), "A");
        assert_eq!(checkpoint.line_no, 3);
    }

    #[test]
    fn live_seed_offsets_recovery_and_completion() {
        // 截断事件尾行前有注释:恢复 offset 指向尾行起点,注释保留为 trailing
        let path = temp_file_path("live_recover_event");
        let prefix = format!(
            "{}\n[0.5, \"o\", \"A\"]\n# note\n",
            header()
        );
        let tail = "[1.0, \"o\", \"B";
        let text = format!("{}{}", prefix, tail);
        std::fs::write(&path, &text).unwrap();
        let (mut cast, mut seed) = Cast::load_live(&path).unwrap();
        assert_eq!(cast.events.len(), 1);
        assert_eq!(cast.trailing_comments, vec!["# note".to_string()]);
        let recovery = cast.recovered.clone().unwrap();
        assert_eq!(recovery.line, 4);
        assert_eq!(recovery.dropped_bytes, tail.len());
        assert_eq!(seed.offset, prefix.len());
        assert_eq!(seed.checkpoint.line_no, 4);
        assert_eq!(
            seed.hash,
            fnv1a_update(FNV_OFFSET, &text.as_bytes()[..seed.offset])
        );

        // 补全尾行后事件只出现一次,注释挂到该事件上
        let completed = format!("{}\"]\n", text);
        std::fs::write(&path, &completed).unwrap();
        let bytes = &completed.as_bytes()[seed.offset..];
        let complete = &bytes[..bytes.iter().rposition(|&b| b == b'\n').unwrap() + 1];
        apply_live(&mut cast, &mut seed, complete);
        let full = Cast::parse(&path, &completed).unwrap();
        assert_eq!(cast.events, full.events);
        assert_eq!(cast.trailing_comments, full.trailing_comments);
        assert_eq!(cast.events.len(), 2);
        assert_eq!(cast.events[1].data.as_ref(), "B");
        assert_eq!(cast.events[1].comments_before, vec!["# note".to_string()]);
        assert!(cast.recovered.is_none());
        assert!(full.recovered.is_none());

        // 截断 comment 尾行:补全换行后成为 trailing comment
        let path = temp_file_path("live_recover_comment");
        let prefix = format!("{}\n[0.5, \"o\", \"A\"]\n", header());
        let text = format!("{}# partial", prefix);
        std::fs::write(&path, &text).unwrap();
        let (mut cast, mut seed) = Cast::load_live(&path).unwrap();
        let recovery = cast.recovered.clone().unwrap();
        assert_eq!(recovery.line, 3);
        assert_eq!(seed.offset, prefix.len());
        let completed = format!("{}# partial comment\n", prefix);
        std::fs::write(&path, &completed).unwrap();
        apply_live(&mut cast, &mut seed, b"# partial comment\n");
        let full = Cast::parse(&path, &completed).unwrap();
        assert_eq!(cast.events, full.events);
        assert_eq!(cast.trailing_comments, full.trailing_comments);
        assert_eq!(
            cast.trailing_comments,
            vec!["# partial comment".to_string()]
        );
        assert!(cast.recovered.is_none());
        let _ = std::fs::remove_file(&path);

        // NUL 残尾:offset 指向 NUL 之前
        let path = temp_file_path("live_nul_tail");
        let prefix = format!("{}\n[0.5, \"o\", \"A\"]\n", header());
        let mut bytes = prefix.clone().into_bytes();
        bytes.extend_from_slice(&[0, 0, 0]);
        std::fs::write(&path, &bytes).unwrap();
        let (cast, seed) = Cast::load_live(&path).unwrap();
        assert_eq!(cast.events.len(), 1);
        let recovery = cast.recovered.clone().unwrap();
        assert_eq!(recovery.dropped_bytes, 3);
        assert_eq!(seed.offset, prefix.len());
        assert_eq!(
            seed.hash,
            fnv1a_update(FNV_OFFSET, &bytes[..seed.offset])
        );
        assert!(seed.checkpoint.ends_with_newline);
        assert_eq!(
            cast.live_tail_recovered(&seed.checkpoint, &bytes[seed.offset..]),
            cast.recovered
        );
        let _ = std::fs::remove_file(&path);

        // 末尾事件无换行时完整加载接受它,offset 在其之后且标记未以换行结束
        let path = temp_file_path("live_no_newline_event");
        let text = format!("{}\n[0.5, \"o\", \"A\"]", header());
        std::fs::write(&path, &text).unwrap();
        let (cast, seed) = Cast::load_live(&path).unwrap();
        assert_eq!(cast.events.len(), 1);
        assert!(cast.recovered.is_none());
        assert_eq!(seed.offset, text.len());
        assert!(!seed.checkpoint.ends_with_newline);
        let _ = std::fs::remove_file(&path);
    }
}
