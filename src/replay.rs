use crate::cast::{Cast, Event, Header};
use crate::timeline::TimelineIndex;
use avt::Vt;

pub use crate::timeline::Snapshot;

#[derive(Debug, Clone)]
pub struct EventEffect {
    pub changed_lines: Vec<usize>,
    pub rebuild_all: bool,
}

pub struct Replay {
    pub vt: Vt,
    // 当前 vt 对应已应用事件数
    pub applied: usize,
    // 当前 vt 对应的绝对时间
    pub t_ms: i64,
}

impl Replay {
    pub fn new(cast: &Cast) -> Replay {
        Replay {
            vt: new_vt(cast.header.cols, cast.header.rows),
            applied: 0,
            t_ms: 0,
        }
    }

    pub(crate) fn placeholder() -> Replay {
        let vt = Vt::builder()
            .size(1, 1)
            .scrollback_limit(0)
            .build();
        Replay {
            vt,
            applied: 0,
            t_ms: 0,
        }
    }

    // 从 0 重置全部状态,供剪切或撤销后使用
    pub fn reset(&mut self, header: &Header) {
        self.vt = new_vt(header.cols, header.rows);
        self.applied = 0;
        self.t_ms = 0;
    }

    // 跳转到 target_t_ms,使 vt 变成 Frame(target_t_ms)
    pub fn seek(
        &mut self,
        events: &[Event],
        header: &Header,
        target_t_ms: i64,
    ) -> Result<(), String> {
        self.seek_with_index(events, header, target_t_ms, None)
    }

    // 优先使用共享索引中的最近 checkpoint 恢复,再补齐剩余事件
    pub fn seek_with_index(
        &mut self,
        events: &[Event],
        header: &Header,
        target_t_ms: i64,
        index: Option<&TimelineIndex>,
    ) -> Result<(), String> {
        let target_applied = events.partition_point(|e| e.t_ms <= target_t_ms);
        let checkpoint = index.and_then(|idx| idx.checkpoint_at_or_before(target_applied));

        if self.applied <= target_applied {
            // 前向跳转:若 checkpoint 比当前更靠前则直接恢复它
            if let Some(snap) = checkpoint.filter(|s| s.applied > self.applied) {
                restore_snapshot(self, snap);
            }
            return self.feed_to(events, target_applied);
        }

        // 需要回退:恢复最近 checkpoint,没有则从 0 开始
        if let Some(snap) = checkpoint {
            restore_snapshot(self, snap);
        } else {
            self.reset(header);
        }
        self.feed_to(events, target_applied)
    }

    // 向后推进一个事件并返回变化行
    pub fn apply_next(&mut self, events: &[Event]) -> Result<EventEffect, String> {
        if self.applied >= events.len() {
            return Err("no event to apply".to_string());
        }
        let idx = self.applied;
        let event = &events[idx];
        let effect = apply_event(&mut self.vt, event, idx)?;
        self.applied += 1;
        self.t_ms = event.t_ms;
        Ok(effect)
    }

    fn feed_to(&mut self, events: &[Event], target_applied: usize) -> Result<(), String> {
        while self.applied < target_applied {
            self.apply_next(events)?;
        }
        Ok(())
    }
}

fn restore_snapshot(replay: &mut Replay, snap: &Snapshot) {
    replay.vt = new_vt(snap.cols, snap.rows);
    replay.vt.feed_str(&snap.dump);
    replay.applied = snap.applied;
    replay.t_ms = snap.t_ms;
}

pub(crate) fn new_vt(cols: usize, rows: usize) -> Vt {
    Vt::builder()
        .size(cols, rows)
        .scrollback_limit(0)
        .build()
}

pub(crate) fn row_text_of_line(vt: &Vt, row: usize) -> String {
    let mut text = String::new();
    for cell in vt.line(row).cells() {
        if cell.width() == 0 {
            continue;
        }
        text.push(cell.char());
    }
    text
}

pub(crate) fn row_text_of_vt(vt: &Vt) -> Vec<String> {
    let (_, rows) = vt.size();
    (0..rows).map(|row| row_text_of_line(vt, row)).collect()
}

#[allow(dead_code)]
pub(crate) fn refresh_row_text(
    rows: &mut Vec<String>,
    vt: &Vt,
    changed_lines: &[usize],
    rebuild_all: bool,
) {
    let (_, row_count) = vt.size();
    if rebuild_all || rows.len() != row_count {
        *rows = row_text_of_vt(vt);
        return;
    }
    let mut seen = vec![false; rows.len()];
    for &row in changed_lines {
        if row < rows.len() && !seen[row] {
            seen[row] = true;
            rows[row] = row_text_of_line(vt, row);
        }
    }
}

pub(crate) fn apply_event(
    vt: &mut Vt,
    event: &Event,
    idx: usize,
) -> Result<EventEffect, String> {
    match event.code.as_ref() {
        "o" => {
            let lines = vt.feed_str(&event.data).lines;
            Ok(EventEffect {
                changed_lines: lines,
                rebuild_all: false,
            })
        }
        "r" => {
            let (cols, rows) = parse_size(&event.data)
                .map_err(|e| format!("event {}: invalid resize data {:?}: {}", idx, event.data, e))?;
            let old_size = vt.size();
            let lines = vt.resize(cols, rows).lines;
            Ok(EventEffect {
                changed_lines: lines,
                rebuild_all: old_size != (cols, rows),
            })
        }
        // i / m / x 以及未知 code 不改变虚拟终端
        _ => Ok(EventEffect {
            changed_lines: Vec::new(),
            rebuild_all: false,
        }),
    }
}

fn parse_size(data: &str) -> Result<(usize, usize), String> {
    let (cols_s, rows_s) = data
        .split_once('x')
        .ok_or_else(|| "expected WxH".to_string())?;
    let cols: usize = cols_s.parse().map_err(|_| "invalid cols".to_string())?;
    let rows: usize = rows_s.parse().map_err(|_| "invalid rows".to_string())?;
    if cols == 0 || rows == 0 {
        return Err("cols and rows must be positive".to_string());
    }
    Ok((cols, rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cast::Cast;
    use std::path::Path;

    fn parse(events: &str) -> Cast {
        let text = format!(
            "{{\"version\":3,\"term\":{{\"cols\":10,\"rows\":3}}}}\n{}",
            events
        );
        Cast::parse(Path::new("x.cast"), &text).unwrap()
    }

    fn text_of(vt: &Vt) -> Vec<String> {
        vt.view().map(|l| l.text()).collect()
    }

    fn frame_fresh(cast: &Cast, t_ms: i64) -> Vt {
        let mut vt = new_vt(cast.header.cols, cast.header.rows);
        for (idx, event) in cast.events.iter().enumerate() {
            if event.t_ms > t_ms {
                break;
            }
            apply_event(&mut vt, event, idx).unwrap();
        }
        vt
    }

    #[test]
    fn opening_does_not_pre_run() {
        let cast = parse("[0.1, \"o\", \"A\"]\n[0.1, \"o\", \"B\"]\n");
        let replay = Replay::new(&cast);
        assert_eq!(replay.applied, 0);
        assert_eq!(replay.t_ms, 0);
    }

    #[test]
    fn frame_applies_events_with_t_ms_le_t() {
        let cast = parse(
            "[0.1, \"o\", \"A\"]\n[0.1, \"o\", \"B\"]\n[0.1, \"o\", \"C\"]\n",
        );
        // 事件 t_ms 分别为 100, 200, 300
        let mut replay = Replay::new(&cast);

        replay
            .seek(&cast.events, &cast.header, 99)
            .unwrap();
        assert_eq!(replay.applied, 0);

        replay
            .seek(&cast.events, &cast.header, 100)
            .unwrap();
        assert_eq!(replay.applied, 1);
        assert_eq!(text_of(&replay.vt)[0].trim_end(), "A");

        // 相等允许,199 不应包含 200 的事件
        replay
            .seek(&cast.events, &cast.header, 199)
            .unwrap();
        assert_eq!(replay.applied, 1);

        replay
            .seek(&cast.events, &cast.header, 200)
            .unwrap();
        assert_eq!(replay.applied, 2);
        assert_eq!(text_of(&replay.vt)[0].trim_end(), "AB");

        replay
            .seek(&cast.events, &cast.header, 300)
            .unwrap();
        assert_eq!(replay.applied, 3);
        assert_eq!(text_of(&replay.vt)[0].trim_end(), "ABC");
    }

    #[test]
    fn non_output_codes_do_not_change_vt() {
        let cast = parse(
            "[0.1, \"o\", \"X\"]\n[0.1, \"i\", \"y\"]\n[0.1, \"m\", \"{}\"]\n[0.1, \"x\", \"\"]\n[0.1, \"q\", \"z\"]\n",
        );
        let mut replay = Replay::new(&cast);
        replay
            .seek(&cast.events, &cast.header, 1000)
            .unwrap();
        assert_eq!(replay.applied, 5);
        assert_eq!(text_of(&replay.vt)[0].trim_end(), "X");
    }

    #[test]
    fn resize_event_changes_size() {
        let cast = parse("[0.1, \"r\", \"5x2\"]\n");
        let mut replay = Replay::new(&cast);
        replay
            .seek(&cast.events, &cast.header, 100)
            .unwrap();
        assert_eq!(replay.vt.size(), (5, 2));
    }

    #[test]
    fn invalid_resize_is_error() {
        let cast = parse("[0.1, \"r\", \"bad\"]\n");
        let mut replay = Replay::new(&cast);
        assert!(replay.seek(&cast.events, &cast.header, 100).is_err());
    }

    #[test]
    fn time_gaps_do_not_create_extra_snapshots() {
        let mut events = String::new();
        for i in 0..20 {
            let interval = if i == 0 { 0.0 } else { 2.0 };
            events.push_str(&format!("[{}, \"o\", \"a\"]\n", interval));
        }
        let cast = parse(&events);
        let index = TimelineIndex::build(&cast.events, &cast.header).unwrap();
        let applied: Vec<usize> = index.checkpoints.iter().map(|s| s.applied).collect();
        assert_eq!(applied, vec![20]);
    }

    #[test]
    fn threshold_bytes_creates_snapshot() {
        let big = "x".repeat(262144);
        let text = format!(
            "{{\"version\":3,\"term\":{{\"cols\":10,\"rows\":3}}}}\n{}\n{}\n",
            serde_json::to_string(&serde_json::json!([0.1, "o", big])).unwrap(),
            serde_json::to_string(&serde_json::json!([0.1, "o", "y"])).unwrap(),
        );
        let cast = Cast::parse(Path::new("x.cast"), &text).unwrap();
        let index = TimelineIndex::build(&cast.events, &cast.header).unwrap();
        let applied: Vec<usize> = index.checkpoints.iter().map(|s| s.applied).collect();
        assert_eq!(applied, vec![1, 2]);

        let mut replay = Replay::new(&cast);
        replay
            .seek_with_index(&cast.events, &cast.header, 100, Some(&index))
            .unwrap();
        assert_eq!(replay.applied, 1);
        replay
            .seek_with_index(&cast.events, &cast.header, 200, Some(&index))
            .unwrap();
        let fresh = frame_fresh(&cast, 200);
        assert_eq!(replay.vt.dump(), fresh.dump());
    }

    #[test]
    fn threshold_events_creates_snapshot() {
        let mut events = String::new();
        for _ in 0..2500 {
            events.push_str("[0.001, \"i\", \"x\"]\n");
        }
        let cast = parse(&events);
        let index = TimelineIndex::build(&cast.events, &cast.header).unwrap();
        let applied: Vec<usize> = index.checkpoints.iter().map(|s| s.applied).collect();
        assert_eq!(applied, vec![1000, 2000, 2500]);
    }

    #[test]
    fn seek_from_middle_checkpoint_matches_fresh_replay() {
        let mut events = String::new();
        for _ in 0..2500 {
            events.push_str("[0.01, \"o\", \"x\"]\n");
        }
        let cast = parse(&events);
        let index = TimelineIndex::build(&cast.events, &cast.header).unwrap();
        let applied: Vec<usize> = index.checkpoints.iter().map(|s| s.applied).collect();
        assert_eq!(applied, vec![1000, 2000, 2500]);

        let mut replay = Replay::new(&cast);
        for t_ms in [21000, 12000, 15000, 22000, 5000, 25000] {
            replay
                .seek_with_index(&cast.events, &cast.header, t_ms, Some(&index))
                .unwrap();
            let fresh = frame_fresh(&cast, t_ms);
            assert_eq!(replay.vt.dump(), fresh.dump(), "dump mismatch at t={}", t_ms);
            assert_eq!(replay.vt.size(), fresh.size(), "size mismatch at t={}", t_ms);
            assert_eq!(
                replay.vt.cursor(),
                fresh.cursor(),
                "cursor mismatch at t={}",
                t_ms
            );
            assert_eq!(
                replay.applied,
                cast.events.partition_point(|e| e.t_ms <= t_ms)
            );
        }
    }

    #[test]
    fn seek_with_snapshots_matches_fresh_replay() {
        // 覆盖颜色、宽字符、alternate screen、scroll region、resize、同时间戳多事件
        let cast = parse(concat!(
            "[0.2, \"o\", \"\\u001b[31mred\\u001b[0m \\u4e2d\\u6587\\r\\n\"]\n",
            "[0.3, \"o\", \"\\u001b[1;4;38;5;208mbold\\u001b[0m\\r\\n\"]\n",
            "[0.5, \"o\", \"\\u001b[?1049h\\u001b[2;4r\\u001b[2;1Halt screen\\r\\n\"]\n",
            "[0, \"o\", \"same timestamp\\r\\n\"]\n",
            "[0.6, \"r\", \"14x6\"]\n",
            "[0.1, \"o\", \"after resize \\u65e5\\u672c\\u8a9e\\r\\n\"]\n",
            "[0.7, \"o\", \"\\u001b[?1049l\\u001b[1;2Hback\\r\\n\"]\n",
            "[0.4, \"o\", \"\\u001b[38;2;10;20;30mrgb\\u001b[0m\\r\\n\"]\n",
            "[0.3, \"o\", \"\\u001b[7minverse\\u001b[0m\\r\\n\"]\n",
            "[0.5, \"o\", \"\\u001b[?25lhidden cursor\\r\\n\"]\n",
            "[0.8, \"o\", \"\\u001b[?25hshown\\r\\n\"]\n",
            "[0.6, \"o\", \"last\\r\\n\"]\n",
        ));
        let total = cast.total_ms();
        let index = TimelineIndex::build(&cast.events, &cast.header).unwrap();

        // 随机访问时间点,触发 checkpoint 恢复和从头回放
        let mut replay = Replay::new(&cast);
        let mut seed: u64 = 0x1234_5678;
        for _ in 0..40 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let t = (seed >> 33) as i64 % (total + 200);
            replay
                .seek_with_index(&cast.events, &cast.header, t, Some(&index))
                .unwrap();
            let fresh = frame_fresh(&cast, t);
            assert_eq!(replay.vt.dump(), fresh.dump(), "dump mismatch at t={}", t);
            assert_eq!(replay.vt.size(), fresh.size(), "size mismatch at t={}", t);
            assert_eq!(replay.vt.cursor(), fresh.cursor(), "cursor mismatch at t={}", t);
        }
        assert!(!index.checkpoints.is_empty());
    }

    #[test]
    fn row_text_helpers_handle_wide_unicode_spaces_and_resize() {
        let cast = parse(concat!(
            "[0.1, \"o\", \"A\\u4e2dB\\r\\n\"]\n",
            "[0.1, \"o\", \"   \\r\\n\"]\n",
            "[0.1, \"r\", \"6x2\"]\n",
            "[0.1, \"o\", \"X\"]\n",
        ));

        // 宽字符尾格跳过,其余按列拼接
        let vt = frame_fresh(&cast, 100);
        let rows = row_text_of_vt(&vt);
        assert_eq!(rows[0], "A\u{4e2d}B      ");
        assert_eq!(rows[1], "          ");

        let vt = frame_fresh(&cast, 200);
        let rows = row_text_of_vt(&vt);
        // 空格行保持全空格
        assert_eq!(rows[1], "          ");

        let vt = frame_fresh(&cast, 400);
        assert_eq!(vt.size(), (6, 2));
        assert_eq!(row_text_of_vt(&vt).len(), 2);

        // refresh_row_text 与全量重建一致
        let mut rows = row_text_of_vt(&new_vt(10, 3));
        let vt = frame_fresh(&cast, 100);
        refresh_row_text(&mut rows, &vt, &[0, 1, 2], false);
        assert_eq!(rows, row_text_of_vt(&vt));
    }
}
