use crate::cast::{Cast, Event};
use crate::replay::Replay;
use crate::timeline::TimelineIndex;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameState {
    pub cols: usize,
    pub rows: usize,
    pub dump: String,
}

// 用独立 Replay 计算 Frame(t_ms) 的尺寸与 dump
#[allow(dead_code)]
pub fn frame_state(cast: &Cast, t_ms: i64) -> Result<FrameState, String> {
    frame_state_with_index(cast, t_ms, None)
}

pub fn frame_state_with_index(
    cast: &Cast,
    t_ms: i64,
    index: Option<&TimelineIndex>,
) -> Result<FrameState, String> {
    let mut replay = Replay::new(cast);
    replay.seek_with_index(&cast.events, &cast.header, t_ms, index)?;
    let (cols, rows) = replay.vt.size();
    Ok(FrameState {
        cols,
        rows,
        dump: replay.vt.dump(),
    })
}

// 计算删除 (s, e] 并压缩后续时间线后的事件序列
pub fn compute_cut_events(
    cast: &Cast,
    s: i64,
    e: i64,
    state_s: &FrameState,
    state_e: &FrameState,
) -> Vec<Event> {
    let prefix_end = cast.events.partition_point(|ev| ev.t_ms <= s);
    let suffix_start = cast.events.partition_point(|ev| ev.t_ms <= e);
    let duration = e - s;

    let mut new_events: Vec<Event> = cast.events[..prefix_end].to_vec();

    if suffix_start < cast.events.len() {
        // 尺寸不同时先补一个 resize,保证后续事件按剪切末端的尺寸继续
        if (state_s.cols, state_s.rows) != (state_e.cols, state_e.rows) {
            new_events.push(Event {
                t_ms: s,
                code: Arc::from("r"),
                data: Arc::from(format!("{}x{}", state_e.cols, state_e.rows)),
                comments_before: Vec::new(),
            });
        }
        // 画面状态不同时用 RIS + dump 重建 Frame(e)
        if state_s.dump != state_e.dump {
            let mut data = String::with_capacity(state_e.dump.len() + 2);
            data.push('\u{1b}');
            data.push('c');
            data.push_str(&state_e.dump);
            new_events.push(Event {
                t_ms: s,
                code: Arc::from("o"),
                data: Arc::from(data),
                comments_before: Vec::new(),
            });
        }
        for event in &cast.events[suffix_start..] {
            let mut shifted = event.clone();
            shifted.t_ms -= duration;
            new_events.push(shifted);
        }
    } else {
        // 剪到末尾时不补帧,只保留 removed 中最后一个 x 事件并重定位到 s
        let removed = &cast.events[prefix_end..suffix_start];
        if let Some(x_event) = removed.iter().rev().find(|ev| ev.code.as_ref() == "x") {
            let mut relocated = x_event.clone();
            relocated.t_ms = s;
            new_events.push(relocated);
        }
    }

    new_events
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cast::{Cast, Header};
    use crate::replay::Replay;
    use avt::Vt;
    use std::path::PathBuf;

    fn make_cast(cols: usize, rows: usize, items: &[(i64, &str, &str)]) -> Cast {
        Cast {
            path: PathBuf::from("x.cast"),
            header: Header {
                raw: format!("{{\"version\":3,\"term\":{{\"cols\":{},\"rows\":{}}}}}", cols, rows),
                cols,
                rows,
            },
            events: items
                .iter()
                .map(|(t, code, data)| Event {
                    t_ms: *t,
                    code: Arc::from(*code),
                    data: Arc::from(*data),
                    comments_before: Vec::new(),
                })
                .collect(),
            trailing_comments: Vec::new(),
            recovered: None,
            from_disk: false,
        }
    }

    fn frame_vt(cast: &Cast, t_ms: i64) -> Vt {
        let mut replay = Replay::new(cast);
        replay.seek(&cast.events, &cast.header, t_ms).unwrap();
        replay.vt
    }

    fn assert_frames_equal(a: &Vt, b: &Vt, msg: &str) {
        assert_eq!(a.size(), b.size(), "size mismatch: {}", msg);
        assert_eq!(a.cursor(), b.cursor(), "cursor mismatch: {}", msg);
        assert_eq!(a.dump(), b.dump(), "dump mismatch: {}", msg);
    }

    #[test]
    fn pure_time_cut_removes_events_and_compresses_timeline() {
        let cast = make_cast(
            20,
            4,
            &[
                (0, "o", "a\r\n"),
                (500, "o", "b\r\n"),
                (1000, "o", "c\r\n"),
                (1500, "o", "d\r\n"),
                (2000, "o", "e\r\n"),
                (3000, "o", "f\r\n"),
            ],
        );
        let state_s = frame_state(&cast, 1000).unwrap();
        let state_e = frame_state(&cast, 2000).unwrap();
        let events = compute_cut_events(&cast, 1000, 2000, &state_s, &state_e);

        let times: Vec<i64> = events.iter().map(|e| e.t_ms).collect();
        // prefix 0,500,1000 + 合成补帧 1000 + suffix 3000-1000=2000
        assert_eq!(times, vec![0, 500, 1000, 1000, 2000]);
        assert_eq!(events.last().unwrap().t_ms, 2000);

        let cut_cast = Cast {
            events,
            ..cast.clone()
        };
        assert_eq!(cut_cast.total_ms(), 2000);
        // 剪切点之后各时间点帧与原时间线对应 t + D 的帧一致
        for t in [1000, 1500, 2000] {
            let before = frame_vt(&cast, t + 1000);
            let after = frame_vt(&cut_cast, t);
            assert_frames_equal(&before, &after, &format!("t={}", t));
        }
    }

    #[test]
    fn cut_with_resize_and_output_restores_shifted_frames() {
        let cast = make_cast(
            20,
            4,
            &[
                (0, "o", "start\r\n"),
                (500, "o", "\u{1b}[31mred \u{4e2d}\u{1b}[0m\r\n"),
                (1000, "o", "before\r\n"),
                (1500, "o", "inside\r\n"),
                (2000, "r", "12x5"),
                (2000, "o", "at end\r\n"),
                (2500, "o", "after\r\n"),
                (3000, "o", "last\r\n"),
            ],
        );
        let state_s = frame_state(&cast, 1000).unwrap();
        let state_e = frame_state(&cast, 2000).unwrap();
        assert_ne!(state_s.cols, state_e.cols);
        assert_ne!(state_s.dump, state_e.dump);

        let events = compute_cut_events(&cast, 1000, 2000, &state_s, &state_e);
        let synthetic: Vec<(&str, i64)> = events
            .iter()
            .filter(|e| {
                e.t_ms == 1000 && (e.code.as_ref() == "r" || e.code.as_ref() == "o")
            })
            .filter(|e| e.data.starts_with("\u{1b}c") || e.code.as_ref() == "r")
            .map(|e| (e.code.as_ref(), e.t_ms))
            .collect();
        // prefix 里本来就有 t=1000 的 o,合成 resize 与合成 o 位于其后
        assert_eq!(synthetic, vec![("r", 1000), ("o", 1000)]);
        // 合成 resize 位于合成 o 之前
        let r_idx = events
            .iter()
            .position(|e| e.t_ms == 1000 && e.code.as_ref() == "r")
            .unwrap();
        let o_idx = events
            .iter()
            .position(|e| {
                e.t_ms == 1000 && e.code.as_ref() == "o" && e.data.starts_with("\u{1b}c")
            })
            .unwrap();
        assert!(r_idx < o_idx);

        let cut_cast = Cast {
            events,
            ..cast.clone()
        };
        assert_frames_equal(
            &frame_vt(&cast, 2000),
            &frame_vt(&cut_cast, 1000),
            "Frame(s) == Frame(e)",
        );
        for t in [1000, 1500, 2000] {
            let before = frame_vt(&cast, t + 1000);
            let after = frame_vt(&cut_cast, t);
            assert_frames_equal(&before, &after, &format!("shifted t={}", t));
        }
    }

    #[test]
    fn same_timestamp_boundaries_keep_s_and_remove_e() {
        let cast = make_cast(
            20,
            4,
            &[
                (0, "o", "a"),
                (1000, "o", "S"),
                (2000, "o", "E1"),
                (2000, "o", "E2"),
                (3000, "o", "Z"),
            ],
        );
        let state_s = frame_state(&cast, 1000).unwrap();
        let state_e = frame_state(&cast, 2000).unwrap();
        let events = compute_cut_events(&cast, 1000, 2000, &state_s, &state_e);

        // t=1000 保留,t=2000 的原事件删除,由 t=1000 的合成 o 还原 Frame(2000)
        assert!(events
            .iter()
            .any(|e| e.t_ms == 1000
                && e.code.as_ref() == "o"
                && e.data.as_ref() == "S"));
        assert!(!events.iter().any(|e| {
            e.code.as_ref() == "o" && (e.data.as_ref() == "E1" || e.data.as_ref() == "E2")
        }));

        let cut_cast = Cast {
            events,
            ..cast.clone()
        };
        assert_frames_equal(
            &frame_vt(&cast, 2000),
            &frame_vt(&cut_cast, 1000),
            "boundary Frame(s) == Frame(e)",
        );
        assert_frames_equal(
            &frame_vt(&cast, 3000),
            &frame_vt(&cut_cast, 2000),
            "suffix shifted",
        );
    }

    #[test]
    fn cut_to_end_with_x_relocates_x_to_s() {
        let cast = make_cast(
            20,
            4,
            &[
                (0, "o", "a\r\n"),
                (1000, "o", "b\r\n"),
                (2000, "o", "c\r\n"),
                (3000, "x", "exit-raw"),
            ],
        );
        let state_s = frame_state(&cast, 1000).unwrap();
        let state_e = frame_state(&cast, 3000).unwrap();
        let events = compute_cut_events(&cast, 1000, 3000, &state_s, &state_e);

        assert_eq!(events.len(), 3);
        assert_eq!(events[2].code.as_ref(), "x");
        assert_eq!(events[2].t_ms, 1000);
        assert_eq!(events[2].data.as_ref(), "exit-raw");
        let cut_cast = Cast {
            events,
            ..cast.clone()
        };
        assert_eq!(cut_cast.total_ms(), 1000);
    }

    #[test]
    fn cut_to_end_without_x_keeps_last_prefix_time() {
        let cast = make_cast(
            20,
            4,
            &[
                (0, "o", "a\r\n"),
                (1000, "o", "b\r\n"),
                (2000, "o", "c\r\n"),
            ],
        );
        let state_s = frame_state(&cast, 1500).unwrap();
        let state_e = frame_state(&cast, 2000).unwrap();
        let events = compute_cut_events(&cast, 1500, 2000, &state_s, &state_e);

        assert_eq!(events.len(), 2);
        let cut_cast = Cast {
            events,
            ..cast.clone()
        };
        assert_eq!(cut_cast.total_ms(), 1000);
        assert_frames_equal(
            &frame_vt(&cast, 1500),
            &frame_vt(&cut_cast, 1000),
            "Frame(s) preserved",
        );
    }

    #[test]
    fn synthetic_events_respect_size_and_dump_differences() {
        let cast = make_cast(
            20,
            4,
            &[
                (0, "o", "a"),
                (1000, "o", "b"),
                (2000, "o", "c"),
                (3000, "o", "d"),
            ],
        );
        let same = FrameState {
            cols: 20,
            rows: 4,
            dump: "D".to_string(),
        };
        let resized_only = FrameState {
            cols: 10,
            rows: 3,
            dump: "D".to_string(),
        };
        let changed = FrameState {
            cols: 10,
            rows: 3,
            dump: "X".to_string(),
        };

        let events = compute_cut_events(&cast, 1000, 2000, &same, &same);
        // prefix 0,1000 + suffix 3000-1000=2000,无合成事件
        assert!(events.iter().all(|e| e.code.as_ref() == "o"));
        let times: Vec<i64> = events.iter().map(|e| e.t_ms).collect();
        assert_eq!(times, vec![0, 1000, 2000]);

        let events = compute_cut_events(&cast, 1000, 2000, &same, &resized_only);
        let synthetic: Vec<(&str, &str)> = events
            .iter()
            .filter(|e| e.code.as_ref() == "r" || e.data.starts_with('\u{1b}'))
            .map(|e| (e.code.as_ref(), e.data.as_ref()))
            .collect();
        assert_eq!(synthetic, vec![("r", "10x3")]);

        let events = compute_cut_events(&cast, 1000, 2000, &same, &changed);
        let codes: Vec<&str> = events.iter().map(|e| e.code.as_ref()).collect();
        assert_eq!(codes, vec!["o", "o", "r", "o", "o"]);
        assert_eq!(events[2].data.as_ref(), "10x3");
        assert_eq!(events[3].data.as_ref(), "\u{1b}cX");
    }
}
