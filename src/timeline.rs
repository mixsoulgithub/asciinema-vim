use crate::cast::{Cast, Event, Header};
use crate::changes::ChangeTracker;
use crate::replay::{apply_event, new_vt};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub const SNAPSHOT_BYTES_THRESHOLD: usize = 262_144;
pub const SNAPSHOT_EVENTS_THRESHOLD: usize = 1000;

const CACHE_MAGIC: &[u8; 6] = b"AVTIDX";
const CACHE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    // 已应用事件数(0..=events.len())
    pub applied: usize,
    // 时间戳组结束时的绝对时间
    pub t_ms: i64,
    pub cols: usize,
    pub rows: usize,
    // Vt::dump() 的输出
    pub dump: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimelineIndex {
    // 按 applied 升序,只落在时间戳组边界,包含末尾状态
    pub checkpoints: Vec<Snapshot>,
    pub change_times: Vec<i64>,
}

impl TimelineIndex {
    pub fn build(events: &[Event], header: &Header) -> Result<TimelineIndex, String> {
        let mut vt = new_vt(header.cols, header.rows);
        let mut tracker = ChangeTracker::new(&vt);
        let mut checkpoints = Vec::new();
        let mut change_times = Vec::new();
        let mut bytes_since = 0usize;
        let mut events_since = 0usize;

        let mut idx = 0usize;
        while idx < events.len() {
            let t_ms = events[idx].t_ms;
            let mut changed_lines = Vec::new();
            let mut rebuild_all = false;

            while idx < events.len() && events[idx].t_ms == t_ms {
                let event = &events[idx];
                let effect = apply_event(&mut vt, event, idx)?;
                if event.code.as_ref() == "o" {
                    bytes_since += event.data.len();
                }
                events_since += 1;
                if effect.rebuild_all {
                    rebuild_all = true;
                } else {
                    changed_lines.extend(effect.changed_lines);
                }
                idx += 1;
            }

            if tracker.observe_group(&vt, &changed_lines, rebuild_all) {
                change_times.push(t_ms);
            }

            if bytes_since >= SNAPSHOT_BYTES_THRESHOLD
                || events_since >= SNAPSHOT_EVENTS_THRESHOLD
            {
                record_checkpoint(&mut checkpoints, &vt, idx, t_ms);
                bytes_since = 0;
                events_since = 0;
            }
        }

        if checkpoints.last().map(|s| s.applied) != Some(events.len()) {
            let t_ms = events.last().map(|e| e.t_ms).unwrap_or(0);
            record_checkpoint(&mut checkpoints, &vt, events.len(), t_ms);
        }

        Ok(TimelineIndex {
            checkpoints,
            change_times,
        })
    }

    pub fn checkpoint_at_or_before(&self, applied: usize) -> Option<&Snapshot> {
        self.checkpoints
            .iter()
            .rposition(|s| s.applied <= applied)
            .map(|idx| &self.checkpoints[idx])
    }
}

// 基于可见变化点的帧视图。帧起点 S = sorted(unique({0} ∪ change_times)),
// change_times 已由 TimelineIndex::build 按时间戳组升序去重,这里只处理 0 的隐式重复。
#[derive(Debug, Clone, Copy)]
pub struct Frames<'a> {
    change_times: &'a [i64],
    total_ms: i64,
}

impl<'a> Frames<'a> {
    pub fn new(change_times: &'a [i64], total_ms: i64) -> Frames<'a> {
        Frames {
            change_times,
            total_ms: total_ms.max(0),
        }
    }

    fn has_explicit_zero(&self) -> bool {
        self.change_times.first() == Some(&0)
    }

    pub fn count(&self) -> usize {
        self.change_times.len() + usize::from(!self.has_explicit_zero())
    }

    pub fn start(&self, frame: usize) -> i64 {
        debug_assert!(frame < self.count());
        if frame == 0 {
            return 0;
        }
        if self.has_explicit_zero() {
            self.change_times[frame]
        } else {
            self.change_times[frame - 1]
        }
    }

    pub fn current(&self, current_ms: i64) -> usize {
        let cur = current_ms.clamp(0, self.total_ms);
        let passed = self.change_times.partition_point(|&t| t <= cur);
        let frame = if self.has_explicit_zero() {
            passed.saturating_sub(1)
        } else {
            passed
        };
        frame.min(self.count() - 1)
    }

    pub fn end_of(&self, frame: usize) -> i64 {
        let last = self.count() - 1;
        let frame = frame.min(last);
        if frame < last {
            (self.start(frame + 1) - 1).clamp(0, self.total_ms)
        } else {
            self.total_ms
        }
    }

    pub fn next(&self, current_ms: i64, count: u32) -> i64 {
        let frame = self.current(current_ms);
        let steps = usize::try_from(count).unwrap_or(usize::MAX);
        let target = frame.saturating_add(steps);
        if target < self.count() {
            self.start(target)
        } else {
            self.total_ms
        }
    }

    pub fn prev(&self, current_ms: i64, count: u32) -> i64 {
        let frame = self.current(current_ms);
        let steps = usize::try_from(count).unwrap_or(usize::MAX);
        self.start(frame.saturating_sub(steps))
    }

    pub fn end(&self, current_ms: i64, count: u32) -> i64 {
        let frame = self.current(current_ms);
        let steps = usize::try_from(count.saturating_sub(1)).unwrap_or(usize::MAX);
        let target = frame.saturating_add(steps).min(self.count() - 1);
        self.end_of(target)
    }
}

fn record_checkpoint(checkpoints: &mut Vec<Snapshot>, vt: &avt::Vt, applied: usize, t_ms: i64) {
    let (cols, rows) = vt.size();
    let snapshot = Snapshot {
        applied,
        t_ms,
        cols,
        rows,
        dump: vt.dump(),
    };
    match checkpoints.last_mut() {
        Some(last) if last.applied == applied => *last = snapshot,
        Some(last) if last.applied > applied => {
            let pos = checkpoints.partition_point(|s| s.applied < applied);
            if pos >= checkpoints.len() || checkpoints[pos].applied != applied {
                checkpoints.insert(pos, snapshot);
            }
        }
        _ => checkpoints.push(snapshot),
    }
}

pub fn default_cache_dir() -> Option<PathBuf> {
    // 测试默认不触碰用户真实缓存目录;缓存模块测试显式传目录
    #[cfg(test)]
    {
        None
    }
    #[cfg(not(test))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(xdg).join("asciinema-vim").join("timeline"));
        }
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join(".cache")
                .join("asciinema-vim")
                .join("timeline"),
        )
    }
}

pub fn load_or_build(
    cast: &Cast,
    cache_dir: Option<&Path>,
    allow_cache: bool,
) -> Result<Arc<TimelineIndex>, String> {
    if allow_cache && cast.from_disk {
        if let Some(cache_dir) = cache_dir {
            if let Some(cache_path) = cache_path_for_cast(cast, cache_dir) {
                if let Some(index) = read_cache_file(&cache_path) {
                    return Ok(Arc::new(index));
                }
                let index = TimelineIndex::build(&cast.events, &cast.header)?;
                write_cache_file(&cache_path, &index);
                return Ok(Arc::new(index));
            }
        }
    }
    Ok(Arc::new(TimelineIndex::build(&cast.events, &cast.header)?))
}

fn cache_path_for_cast(cast: &Cast, cache_dir: &Path) -> Option<PathBuf> {
    let meta = fs::metadata(&cast.path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let canonical = fs::canonicalize(&cast.path).ok()?;
    let modified = meta.modified().ok()?;
    let mtime_ns = match modified.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos(),
        Err(e) => e.duration().as_nanos(),
    };
    let key = format!(
        "v{}\n{}\n{}\n{}",
        CACHE_VERSION,
        canonical.to_string_lossy(),
        meta.len(),
        mtime_ns
    );
    Some(cache_dir.join(format!("{:032x}.idx", fnv1a128(key.as_bytes()))))
}

fn fnv1a128(bytes: &[u8]) -> u128 {
    let mut hash: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    for &byte in bytes {
        hash ^= byte as u128;
        hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    hash
}

fn write_cache_file(path: &Path, index: &TimelineIndex) {
    if let Some(parent) = path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let bytes = encode_index(index);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "timeline.idx".to_string());
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = parent.join(format!(".{}.{}.{}.tmp", file_name, std::process::id(), unique));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(&bytes)?;
        file.flush()?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&tmp);
        return;
    }
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

fn read_cache_file(path: &Path) -> Option<TimelineIndex> {
    let bytes = fs::read(path).ok()?;
    decode_index(&bytes)
}

fn encode_index(index: &TimelineIndex) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(CACHE_MAGIC);
    out.extend_from_slice(&CACHE_VERSION.to_le_bytes());
    out.extend_from_slice(&(index.checkpoints.len() as u64).to_le_bytes());
    for cp in &index.checkpoints {
        out.extend_from_slice(&(cp.applied as u64).to_le_bytes());
        out.extend_from_slice(&cp.t_ms.to_le_bytes());
        out.extend_from_slice(&(cp.cols as u64).to_le_bytes());
        out.extend_from_slice(&(cp.rows as u64).to_le_bytes());
        let dump = cp.dump.as_bytes();
        out.extend_from_slice(&(dump.len() as u32).to_le_bytes());
        out.extend_from_slice(dump);
    }
    out.extend_from_slice(&(index.change_times.len() as u64).to_le_bytes());
    for &t in &index.change_times {
        out.extend_from_slice(&t.to_le_bytes());
    }
    out
}

fn decode_index(bytes: &[u8]) -> Option<TimelineIndex> {
    let mut pos = 0usize;
    if take_bytes(bytes, &mut pos, CACHE_MAGIC.len())? != CACHE_MAGIC {
        return None;
    }
    if take_u32(bytes, &mut pos)? != CACHE_VERSION {
        return None;
    }
    let checkpoint_count = take_u64(bytes, &mut pos)?;
    if checkpoint_count > (bytes.len() - pos) as u64 / 36 {
        return None;
    }
    let mut checkpoints = Vec::with_capacity(checkpoint_count as usize);
    let mut prev_applied: Option<usize> = None;
    for _ in 0..checkpoint_count {
        let applied = take_u64(bytes, &mut pos)? as usize;
        if let Some(prev) = prev_applied {
            if applied <= prev {
                return None;
            }
        }
        prev_applied = Some(applied);
        let t_ms = take_i64(bytes, &mut pos)?;
        let cols = take_u64(bytes, &mut pos)? as usize;
        let rows = take_u64(bytes, &mut pos)? as usize;
        let dump_len = take_u32(bytes, &mut pos)? as usize;
        let dump = take_bytes(bytes, &mut pos, dump_len)?;
        let dump = std::str::from_utf8(dump).ok()?.to_string();
        checkpoints.push(Snapshot {
            applied,
            t_ms,
            cols,
            rows,
            dump,
        });
    }
    let change_count = take_u64(bytes, &mut pos)?;
    if change_count > (bytes.len() - pos) as u64 / 8 {
        return None;
    }
    let mut change_times = Vec::with_capacity(change_count as usize);
    for _ in 0..change_count {
        change_times.push(take_i64(bytes, &mut pos)?);
    }
    if pos != bytes.len() {
        return None;
    }
    if change_times.windows(2).any(|w| w[1] < w[0]) {
        return None;
    }
    Some(TimelineIndex {
        checkpoints,
        change_times,
    })
}

fn take_bytes<'a>(bytes: &'a [u8], pos: &mut usize, len: usize) -> Option<&'a [u8]> {
    let end = pos.checked_add(len)?;
    if end > bytes.len() {
        return None;
    }
    let slice = &bytes[*pos..end];
    *pos = end;
    Some(slice)
}

fn take_u32(bytes: &[u8], pos: &mut usize) -> Option<u32> {
    let slice = take_bytes(bytes, pos, 4)?;
    Some(u32::from_le_bytes(slice.try_into().ok()?))
}

fn take_u64(bytes: &[u8], pos: &mut usize) -> Option<u64> {
    let slice = take_bytes(bytes, pos, 8)?;
    Some(u64::from_le_bytes(slice.try_into().ok()?))
}

fn take_i64(bytes: &[u8], pos: &mut usize) -> Option<i64> {
    let slice = take_bytes(bytes, pos, 8)?;
    Some(i64::from_le_bytes(slice.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cast::Cast;
    use std::sync::Arc;
    use std::time::Duration;

    fn header() -> Header {
        Header {
            raw: "{\"version\":3,\"term\":{\"cols\":10,\"rows\":3}}".to_string(),
            cols: 10,
            rows: 3,
        }
    }

    fn event(t_ms: i64, code: &str, data: &str) -> Event {
        Event {
            t_ms,
            code: Arc::from(code),
            data: Arc::from(data),
            comments_before: Vec::new(),
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "asciinema_vim_timeline_{}_{}_{}",
            tag,
            std::process::id(),
            unique
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn temp_cast(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        let content = format!(
            "{{\"version\":3,\"term\":{{\"cols\":10,\"rows\":3}}}}\n{}\n",
            body
        );
        fs::write(&path, content).unwrap();
        path
    }

    fn cache_files(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| p.extension().map(|x| x == "idx").unwrap_or(false))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn frames_without_changes_cover_whole_timeline() {
        let frames = Frames::new(&[], 5000);
        assert_eq!(frames.count(), 1);
        assert_eq!(frames.start(0), 0);
        assert_eq!(frames.current(0), 0);
        assert_eq!(frames.current(4999), 0);
        assert_eq!(frames.current(5000), 0);
        assert_eq!(frames.end_of(0), 5000);
        assert_eq!(frames.next(2500, 1), 5000);
        assert_eq!(frames.prev(2500, 1), 0);
        assert_eq!(frames.end(2500, 1), 5000);
    }

    #[test]
    fn frames_dedup_zero_and_split_adjacent_milliseconds() {
        let frames = Frames::new(&[0, 1, 2, 4], 4);
        assert_eq!(frames.count(), 4);
        assert_eq!(
            (0..4).map(|k| frames.start(k)).collect::<Vec<_>>(),
            vec![0, 1, 2, 4]
        );
        assert_eq!(
            (0..4).map(|k| frames.end_of(k)).collect::<Vec<_>>(),
            vec![0, 1, 3, 4]
        );
        assert_eq!(
            [0, 1, 2, 3, 4].map(|t| frames.current(t)),
            [0, 1, 2, 2, 3]
        );
        assert_eq!(frames.next(0, 1), 1);
        assert_eq!(frames.prev(4, 2), 1);
    }

    #[test]
    fn frames_last_zero_length_and_end_clamp() {
        let frames = Frames::new(&[0, 1000], 1000);
        assert_eq!(frames.count(), 2);
        assert_eq!(frames.end_of(0), 999);
        assert_eq!(frames.end_of(1), 1000);
        assert_eq!(frames.current(999), 0);
        assert_eq!(frames.current(1000), 1);
        assert_eq!(frames.next(999, 1), 1000);
        assert_eq!(frames.next(1000, 1), 1000);
        assert_eq!(frames.prev(1000, 99), 0);
        assert_eq!(frames.end(0, 1), 999);
        assert_eq!(frames.end(0, 2), 1000);
    }

    #[test]
    fn frames_counts_beyond_bounds_clamp() {
        let frames = Frames::new(&[0, 100, 200], 1000);
        assert_eq!(frames.next(0, 2), 200);
        assert_eq!(frames.next(0, 3), 1000);
        assert_eq!(frames.next(0, u32::MAX), 1000);
        assert_eq!(frames.prev(1000, 2), 0);
        assert_eq!(frames.prev(1000, u32::MAX), 0);
        assert_eq!(frames.end(0, 2), 199);
        assert_eq!(frames.end(0, 3), 1000);
        assert_eq!(frames.end(0, u32::MAX), 1000);
    }

    #[test]
    fn checkpoints_only_at_timestamp_group_boundaries_with_final_state() {
        let mut events = Vec::new();
        // 同一时间戳 1001 个事件只在整组结束后形成一个 checkpoint
        for _ in 0..1001 {
            events.push(event(1000, "i", "x"));
        }
        // 同时间戳 2 个事件作为最后一组
        events.push(event(2000, "o", "A"));
        events.push(event(2000, "o", "B"));
        let index = TimelineIndex::build(&events, &header()).unwrap();
        let applied: Vec<usize> = index.checkpoints.iter().map(|s| s.applied).collect();
        let times: Vec<i64> = index.checkpoints.iter().map(|s| s.t_ms).collect();
        assert_eq!(applied, vec![1001, 1003]);
        assert_eq!(times, vec![1000, 2000]);
        assert!(index.checkpoints[1].dump.contains('A'));
        assert!(index.checkpoints[1].dump.contains('B'));
    }

    #[test]
    fn empty_event_stream_has_final_checkpoint() {
        let index = TimelineIndex::build(&[], &header()).unwrap();
        assert_eq!(index.checkpoints.len(), 1);
        assert_eq!(index.checkpoints[0].applied, 0);
        assert_eq!(index.checkpoints[0].t_ms, 0);
        assert!(index.change_times.is_empty());
    }

    #[test]
    fn cache_roundtrip_and_hit_return_cached_index() {
        let dir = temp_dir("roundtrip");
        let cache_dir = dir.join("cache");
        let path = temp_cast(&dir, "a.cast", "[0.1, \"o\", \"A\"]");
        let cast = Cast::load(&path).unwrap();

        let built = load_or_build(&cast, Some(&cache_dir), true).unwrap();
        let files = cache_files(&cache_dir);
        assert_eq!(files.len(), 1);
        let encoded = fs::read(&files[0]).unwrap();
        assert_eq!(decode_index(&encoded).as_ref(), Some(built.as_ref()));

        // 写入一个合法但内容不同的缓存,证明 load_or_build 确实命中缓存而不重建
        let mut fake = (*built).clone();
        fake.change_times = vec![12345];
        write_cache_file(&files[0], &fake);
        let hit = load_or_build(&cast, Some(&cache_dir), true).unwrap();
        assert_eq!(hit.change_times, vec![12345]);
        assert_eq!(decode_index(&fs::read(&files[0]).unwrap()), Some(fake));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_key_changes_with_size_and_mtime() {
        let dir = temp_dir("key");
        let cache_dir = dir.join("cache");
        let path = temp_cast(&dir, "a.cast", "[0.1, \"o\", \"A\"]");
        let cast = Cast::load(&path).unwrap();
        let _ = load_or_build(&cast, Some(&cache_dir), true).unwrap();
        assert_eq!(cache_files(&cache_dir).len(), 1);

        // 文件大小变化 -> 新 key,重建并写入新缓存
        let path2 = temp_cast(&dir, "b.cast", "[0.1, \"o\", \"BBBB\"]");
        let cast2 = Cast::load(&path2).unwrap();
        let index2 = load_or_build(&cast2, Some(&cache_dir), true).unwrap();
        assert_eq!(cache_files(&cache_dir).len(), 2);
        assert!(index2.checkpoints[0].dump.contains('B'));

        // 仅 mtime 变化 -> 也视为失效并生成新 key
        let file = fs::File::options().write(true).open(&path2).unwrap();
        file.set_modified(SystemTime::now() + Duration::from_secs(3600))
            .unwrap();
        let cast3 = Cast::load(&path2).unwrap();
        let _ = load_or_build(&cast3, Some(&cache_dir), true).unwrap();
        assert_eq!(cache_files(&cache_dir).len(), 3);

        // 原文件内容为 A 的缓存不会污染新内容
        let stale = load_or_build(&cast2, Some(&cache_dir), true).unwrap();
        assert!(stale.checkpoints.iter().all(|cp| cp.dump.contains('B') || !cp.dump.contains('A')));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_truncated_or_version_mismatch_cache_is_rebuilt() {
        let dir = temp_dir("corrupt");
        let cache_dir = dir.join("cache");
        let path = temp_cast(&dir, "a.cast", "[0.1, \"o\", \"A\"]");
        let cast = Cast::load(&path).unwrap();
        let good = load_or_build(&cast, Some(&cache_dir), true).unwrap();
        let cache_path = cache_files(&cache_dir).pop().unwrap();
        let encoded = encode_index(&good);

        // 截断
        fs::write(&cache_path, &encoded[..encoded.len() / 2]).unwrap();
        assert!(read_cache_file(&cache_path).is_none());
        let rebuilt = load_or_build(&cast, Some(&cache_dir), true).unwrap();
        assert_eq!(rebuilt.as_ref(), good.as_ref());
        assert!(decode_index(&fs::read(&cache_path).unwrap()).is_some());

        // magic 损坏
        let mut corrupt = encode_index(&good);
        corrupt[0] ^= 0xff;
        fs::write(&cache_path, &corrupt).unwrap();
        assert!(read_cache_file(&cache_path).is_none());
        let rebuilt = load_or_build(&cast, Some(&cache_dir), true).unwrap();
        assert_eq!(rebuilt.as_ref(), good.as_ref());

        // 版本不匹配
        let mut version_mismatch = encode_index(&good);
        version_mismatch[CACHE_MAGIC.len()..CACHE_MAGIC.len() + 4]
            .copy_from_slice(&999u32.to_le_bytes());
        fs::write(&cache_path, &version_mismatch).unwrap();
        assert!(read_cache_file(&cache_path).is_none());
        let rebuilt = load_or_build(&cast, Some(&cache_dir), true).unwrap();
        assert_eq!(rebuilt.as_ref(), good.as_ref());
        assert!(decode_index(&fs::read(&cache_path).unwrap()).is_some());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn modified_cast_does_not_write_cache() {
        let dir = temp_dir("modified");
        let cache_dir = dir.join("cache");
        let path = temp_cast(&dir, "a.cast", "[0.1, \"o\", \"A\"]");
        let mut cast = Cast::load(&path).unwrap();
        cast.events.push(event(200, "o", "B"));
        let _ = load_or_build(&cast, Some(&cache_dir), false).unwrap();
        assert!(cache_files(&cache_dir).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_write_failure_does_not_block_build() {
        let dir = temp_dir("writefail");
        let blocker = dir.join("not_a_dir");
        fs::write(&blocker, "x").unwrap();
        let path = temp_cast(&dir, "a.cast", "[0.1, \"o\", \"A\"]");
        let cast = Cast::load(&path).unwrap();
        let index = load_or_build(&cast, Some(&blocker), true).unwrap();
        assert!(!index.checkpoints.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
