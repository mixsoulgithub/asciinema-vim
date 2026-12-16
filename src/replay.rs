use crate::cast::{Cast, Event, Header};
use avt::Vt;

#[derive(Debug, Clone)]
pub struct Snapshot {
    // 已应用事件数(0..=events.len())
    pub applied: usize,
    // 应用完第 applied 个事件后的绝对时间;applied 为 0 时视作 0
    pub t_ms: i64,
    pub cols: usize,
    pub rows: usize,
    // Vt::dump() 的输出
    pub dump: String,
}

pub struct Replay {
    pub vt: Vt,
    // 当前 vt 对应已应用事件数
    pub applied: usize,
    // 当前 vt 对应的绝对时间
    pub t_ms: i64,
    // 按 applied 升序
    pub snapshots: Vec<Snapshot>,
    // 自上一个快照以来的累计输出字节数、事件数、时间差
    pub bytes_since: usize,
    pub events_since: usize,
    pub t_since_ms: i64,
}

impl Replay {
    pub fn new(cast: &Cast) -> Replay {
        Replay {
            vt: new_vt(cast.header.cols, cast.header.rows),
            applied: 0,
            t_ms: 0,
            snapshots: Vec::new(),
            bytes_since: 0,
            events_since: 0,
            t_since_ms: 0,
        }
    }

    // 从 0 重置全部状态,供剪切或撤销后使用
    #[allow(dead_code)]
    pub fn reset(&mut self, header: &Header) {
        self.vt = new_vt(header.cols, header.rows);
        self.applied = 0;
        self.t_ms = 0;
        self.snapshots.clear();
        self.bytes_since = 0;
        self.events_since = 0;
        self.t_since_ms = 0;
    }

    // 删除所有 applied >= 该值的快照
    #[allow(dead_code)]
    pub fn invalidate_from(&mut self, applied: usize) {
        self.snapshots.retain(|s| s.applied < applied);
    }

    // 跳转到 target_t_ms,使 vt 变成 Frame(target_t_ms)
    pub fn seek(
        &mut self,
        events: &[Event],
        header: &Header,
        target_t_ms: i64,
    ) -> Result<(), String> {
        let target_applied = events.partition_point(|e| e.t_ms <= target_t_ms);

        if self.applied <= target_applied {
            // 当前状态在目标之前,直接向前喂事件
            return self.feed_to(events, target_applied);
        }

        // 需要回退:找 applied <= target_applied 的最大快照
        let found = self
            .snapshots
            .iter()
            .rposition(|s| s.applied <= target_applied);

        if let Some(idx) = found {
            let snap = self.snapshots[idx].clone();
            self.snapshots.truncate(idx + 1);
            self.vt = new_vt(snap.cols, snap.rows);
            self.vt.feed_str(&snap.dump);
            self.applied = snap.applied;
            self.t_ms = snap.t_ms;
            self.bytes_since = 0;
            self.events_since = 0;
            self.t_since_ms = 0;
        } else {
            self.snapshots.clear();
            self.vt = new_vt(header.cols, header.rows);
            self.applied = 0;
            self.t_ms = 0;
            self.bytes_since = 0;
            self.events_since = 0;
            self.t_since_ms = 0;
        }

        self.feed_to(events, target_applied)
    }

    fn feed_to(&mut self, events: &[Event], target_applied: usize) -> Result<(), String> {
        while self.applied < target_applied {
            let idx = self.applied;
            let event = &events[idx];

            let last_snapshot_t = self
                .snapshots
                .iter()
                .rev()
                .find(|s| s.applied <= self.applied)
                .map(|s| s.t_ms)
                .unwrap_or(0);

            apply_event(&mut self.vt, event, idx)?;
            self.applied += 1;
            self.t_ms = event.t_ms;

            if event.code == "o" {
                self.bytes_since += event.data.len();
            }
            self.events_since += 1;
            self.t_since_ms = event.t_ms - last_snapshot_t;

            if self.t_since_ms >= 1000 || self.bytes_since >= 262144 || self.events_since >= 1000
            {
                self.record_snapshot();
            }
        }
        Ok(())
    }

    fn record_snapshot(&mut self) {
        let (cols, rows) = self.vt.size();
        let snapshot = Snapshot {
            applied: self.applied,
            t_ms: self.t_ms,
            cols,
            rows,
            dump: self.vt.dump(),
        };
        self.snapshots.push(snapshot);
        self.bytes_since = 0;
        self.events_since = 0;
        self.t_since_ms = 0;
    }
}

fn new_vt(cols: usize, rows: usize) -> Vt {
    Vt::builder()
        .size(cols, rows)
        .scrollback_limit(0)
        .build()
}

fn apply_event(vt: &mut Vt, event: &Event, idx: usize) -> Result<(), String> {
    match event.code.as_str() {
        "o" => {
            vt.feed_str(&event.data);
        }
        "r" => {
            let (cols, rows) = parse_size(&event.data)
                .map_err(|e| format!("event {}: invalid resize data {:?}: {}", idx, event.data, e))?;
            vt.resize(cols, rows);
        }
        // i / m / x 以及未知 code 不改变虚拟终端
        _ => {}
    }
    Ok(())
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
        assert!(replay.snapshots.is_empty());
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
    fn threshold_time_creates_snapshot() {
        // 事件 t_ms: 0, 999, 1000
        let cast = parse("[0, \"o\", \"a\"]\n[0.999, \"o\", \"b\"]\n[0.001, \"o\", \"c\"]\n");
        let mut replay = Replay::new(&cast);
        replay
            .seek(&cast.events, &cast.header, 1000)
            .unwrap();
        let applied: Vec<usize> = replay.snapshots.iter().map(|s| s.applied).collect();
        assert_eq!(applied, vec![3]);
        assert_eq!(replay.snapshots[0].t_ms, 1000);
    }

    #[test]
    fn threshold_bytes_creates_snapshot() {
        let big = "x".repeat(262144);
        let text = format!(
            "{{\"version\":3,\"term\":{{\"cols\":10,\"rows\":3}}}}\n{}\n",
            serde_json::to_string(&serde_json::json!([0.1, "o", big])).unwrap()
        );
        let cast = Cast::parse(Path::new("x.cast"), &text).unwrap();
        let mut replay = Replay::new(&cast);
        replay
            .seek(&cast.events, &cast.header, 100)
            .unwrap();
        let applied: Vec<usize> = replay.snapshots.iter().map(|s| s.applied).collect();
        assert_eq!(applied, vec![1]);
    }

    #[test]
    fn threshold_events_creates_snapshot() {
        let mut events = String::new();
        for _ in 0..1000 {
            events.push_str("[0, \"i\", \"\\u0003\"]\n");
        }
        let cast = parse(&events);
        let mut replay = Replay::new(&cast);
        replay.seek(&cast.events, &cast.header, 0).unwrap();
        let applied: Vec<usize> = replay.snapshots.iter().map(|s| s.applied).collect();
        assert_eq!(applied, vec![1000]);
    }

    #[test]
    fn invalidate_from_removes_later_snapshots() {
        let mut events = String::new();
        for _ in 0..2500 {
            events.push_str("[0, \"o\", \"a\"]\n");
        }
        let cast = parse(&events);
        let mut replay = Replay::new(&cast);
        replay.seek(&cast.events, &cast.header, 0).unwrap();
        assert_eq!(replay.snapshots.len(), 2);

        replay.invalidate_from(2000);
        assert_eq!(replay.snapshots.len(), 1);
        assert_eq!(replay.snapshots[0].applied, 1000);

        // 失效后向前和向后跳转仍与从头回放一致
        let fresh = frame_fresh(&cast, 2000);
        replay.seek(&cast.events, &cast.header, 0).unwrap();
        assert_eq!(replay.vt.dump(), fresh.dump());
        assert_eq!(replay.vt.size(), fresh.size());
        assert_eq!(replay.vt.cursor(), fresh.cursor());
        replay.seek(&cast.events, &cast.header, 2500).unwrap();
        let fresh = frame_fresh(&cast, 2500);
        assert_eq!(replay.vt.dump(), fresh.dump());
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

        // 随机访问时间点,触发快照恢复和从头回放
        let mut replay = Replay::new(&cast);
        let mut seed: u64 = 0x1234_5678;
        for _ in 0..40 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let t = (seed >> 33) as i64 % (total + 200);
            replay.seek(&cast.events, &cast.header, t).unwrap();
            let fresh = frame_fresh(&cast, t);
            assert_eq!(replay.vt.dump(), fresh.dump(), "dump mismatch at t={}", t);
            assert_eq!(replay.vt.size(), fresh.size(), "size mismatch at t={}", t);
            assert_eq!(replay.vt.cursor(), fresh.cursor(), "cursor mismatch at t={}", t);
        }
        // 确认测试过程确实产生过快照
        assert!(!replay.snapshots.is_empty());
    }
}
