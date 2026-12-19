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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub duration_ms: i64,
    pub start_state: FrameState,
    pub end_state: FrameState,
    // 选区 (s, e] 内事件,时间戳改为相对 s 的毫秒值
    pub events: Vec<Event>,
}

// 提取 (s, e] 选区片段,事件时间改为相对 s
pub fn extract_segment(
    cast: &Cast,
    s: i64,
    e: i64,
    start_state: FrameState,
    end_state: FrameState,
) -> Segment {
    if e <= s {
        return Segment {
            duration_ms: 0,
            start_state,
            end_state,
            events: Vec::new(),
        };
    }
    let start = cast.events.partition_point(|ev| ev.t_ms <= s);
    let end = cast.events.partition_point(|ev| ev.t_ms <= e);
    let events = cast.events[start..end]
        .iter()
        .map(|ev| {
            let mut copied = ev.clone();
            copied.t_ms -= s;
            copied
        })
        .collect();
    Segment {
        duration_ms: e - s,
        start_state,
        end_state,
        events,
    }
}

fn state_restore_data(state: &FrameState) -> String {
    let mut data = String::with_capacity(state.dump.len() + 2);
    data.push('\u{1b}');
    data.push('c');
    data.push_str(&state.dump);
    data
}

fn push_state_restore(
    events: &mut Vec<Event>,
    t_ms: i64,
    from_size: (usize, usize),
    state: &FrameState,
) {
    if from_size != (state.cols, state.rows) {
        events.push(Event {
            t_ms,
            code: Arc::from("r"),
            data: Arc::from(format!("{}x{}", state.cols, state.rows)),
            comments_before: Vec::new(),
        });
    }
    events.push(ris_event(t_ms, state_restore_data(state)));
}

// 在 cur 插入片段:后续事件后移 duration,插入前后用 RIS+dump 衔接源/目标状态
pub fn compute_paste_insert_events(
    cast: &Cast,
    cur: i64,
    segment: &Segment,
    dest_state: &FrameState,
) -> Vec<Event> {
    let duration = segment.duration_ms;
    if duration <= 0 {
        return cast.events.to_vec();
    }
    let prefix_end = cast.events.partition_point(|ev| ev.t_ms <= cur);
    let mut events: Vec<Event> = cast.events[..prefix_end].to_vec();
    push_state_restore(
        &mut events,
        cur,
        (dest_state.cols, dest_state.rows),
        &segment.start_state,
    );
    for event in &segment.events {
        let mut copied = event.clone();
        copied.t_ms += cur;
        events.push(copied);
    }
    push_state_restore(
        &mut events,
        cur + duration,
        (segment.end_state.cols, segment.end_state.rows),
        dest_state,
    );
    for event in &cast.events[prefix_end..] {
        let mut shifted = event.clone();
        shifted.t_ms += duration;
        events.push(shifted);
    }
    events
}

// 在 cur 覆盖粘贴 (cur, cur + duration] 的目标区间
pub fn compute_paste_overwrite_events(
    cast: &Cast,
    cur: i64,
    segment: &Segment,
    dest_state: &FrameState,
    target_state: Option<&FrameState>,
) -> Vec<Event> {
    let duration = segment.duration_ms;
    if duration <= 0 {
        return cast.events.to_vec();
    }
    let old_total_ms = cast.total_ms();
    let target_end = cur.saturating_add(duration);
    let prefix_end = cast.events.partition_point(|ev| ev.t_ms <= cur);
    let suffix_start = cast.events.partition_point(|ev| ev.t_ms <= target_end);

    let mut events: Vec<Event> = cast.events[..prefix_end].to_vec();
    push_state_restore(
        &mut events,
        cur,
        (dest_state.cols, dest_state.rows),
        &segment.start_state,
    );
    for event in &segment.events {
        let mut copied = event.clone();
        copied.t_ms += cur;
        events.push(copied);
    }

    if target_end < old_total_ms {
        let computed;
        let restore_state = match target_state {
            Some(state) => state,
            None => {
                computed = frame_state(cast, target_end).expect("valid cast for target state");
                &computed
            }
        };
        push_state_restore(
            &mut events,
            target_end,
            (segment.end_state.cols, segment.end_state.rows),
            restore_state,
        );
        for event in &cast.events[suffix_start..] {
            events.push(event.clone());
        }
    } else {
        let removed = &cast.events[prefix_end..suffix_start];
        let has_end_event = segment
            .events
            .last()
            .map(|event| event.t_ms == duration)
            .unwrap_or(false);
        if !has_end_event {
            push_state_restore(
                &mut events,
                target_end,
                (segment.end_state.cols, segment.end_state.rows),
                &segment.end_state,
            );
        }
        if let Some(x_event) = removed.iter().rev().find(|event| event.code.as_ref() == "x") {
            let mut kept = x_event.clone();
            kept.t_ms = target_end;
            events.push(kept);
        }
    }
    events
}

// 计算删除 (s, e] 并保留时长的留黑事件序列
pub fn compute_gap_delete_events(
    cast: &Cast,
    s: i64,
    e: i64,
    state_s: &FrameState,
    state_e: &FrameState,
) -> Vec<Event> {
    let old_total_ms = cast.total_ms();
    let s = s.clamp(0, old_total_ms);
    let e = e.clamp(0, old_total_ms);
    if s >= e {
        return cast.events.to_vec();
    }
    let prefix_end = cast.events.partition_point(|ev| ev.t_ms <= s);
    let suffix_start = cast.events.partition_point(|ev| ev.t_ms <= e);

    let mut new_events: Vec<Event> = cast.events[..prefix_end].to_vec();
    new_events.push(ris_event(s, "\u{1b}c".to_string()));

    if e < old_total_ms {
        if (state_s.cols, state_s.rows) != (state_e.cols, state_e.rows) {
            new_events.push(Event {
                t_ms: e,
                code: Arc::from("r"),
                data: Arc::from(format!("{}x{}", state_e.cols, state_e.rows)),
                comments_before: Vec::new(),
            });
        }
        let mut data = String::with_capacity(state_e.dump.len() + 2);
        data.push('\u{1b}');
        data.push('c');
        data.push_str(&state_e.dump);
        new_events.push(ris_event(e, data));
        for event in &cast.events[suffix_start..] {
            new_events.push(event.clone());
        }
    } else {
        // 删到末尾时画面保持空白,但必须保留原总时长和末尾退出事件
        let removed = &cast.events[prefix_end..suffix_start];
        if let Some(x_event) = removed.iter().rev().find(|ev| ev.code.as_ref() == "x") {
            let mut kept = x_event.clone();
            kept.t_ms = old_total_ms;
            new_events.push(kept);
        } else {
            new_events.push(Event {
                t_ms: old_total_ms,
                code: Arc::from("m"),
                data: Arc::from(""),
                comments_before: Vec::new(),
            });
        }
    }

    new_events
}

fn ris_event(t_ms: i64, data: String) -> Event {
    Event {
        t_ms,
        code: Arc::from("o"),
        data: Arc::from(data),
        comments_before: Vec::new(),
    }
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

    fn blank_vt(cols: usize, rows: usize) -> Vt {
        Vt::builder()
            .size(cols, rows)
            .scrollback_limit(0)
            .build()
    }

    #[test]
    fn gap_delete_middle_keeps_duration_and_restores_frames() {
        let cast = make_cast(
            20,
            4,
            &[
                (0, "o", "a\r\n"),
                (500, "o", "\u{1b}[31mred\u{1b}[0m\r\n"),
                (1000, "o", "b\r\n"),
                (1500, "o", "\u{1b}[32mgreen\u{1b}[0m\r\n"),
                (2000, "o", "c\r\n"),
                (2500, "o", "d\r\n"),
                (3000, "o", "e\r\n"),
            ],
        );
        let state_s = frame_state(&cast, 1000).unwrap();
        let state_e = frame_state(&cast, 2000).unwrap();
        let events = compute_gap_delete_events(&cast, 1000, 2000, &state_s, &state_e);
        let times: Vec<i64> = events.iter().map(|ev| ev.t_ms).collect();
        assert_eq!(times, vec![0, 500, 1000, 1000, 2000, 2500, 3000]);
        assert_eq!(events[3].code.as_ref(), "o");
        assert_eq!(events[3].data.as_ref(), "\u{1b}c");
        assert_eq!(
            events[4].data.as_ref(),
            format!("\u{1b}c{}", state_e.dump)
        );

        let gap_cast = Cast {
            events,
            ..cast.clone()
        };
        assert_eq!(gap_cast.total_ms(), cast.total_ms());
        let blank = blank_vt(20, 4);
        for t in [1000, 1200, 1999] {
            assert_frames_equal(
                &blank,
                &frame_vt(&gap_cast, t),
                &format!("gap t={}", t),
            );
        }
        for t in [2000, 2500, 3000] {
            assert_frames_equal(
                &frame_vt(&cast, t),
                &frame_vt(&gap_cast, t),
                &format!("restored t={}", t),
            );
        }
    }

    #[test]
    fn gap_delete_from_zero_and_boundaries() {
        let cast = make_cast(
            20,
            4,
            &[
                (0, "o", "a\r\n"),
                (1000, "o", "S"),
                (2000, "o", "E1"),
                (2000, "o", "E2"),
                (3000, "o", "Z\r\n"),
            ],
        );
        let state_s = frame_state(&cast, 0).unwrap();
        let state_e = frame_state(&cast, 1000).unwrap();
        let events = compute_gap_delete_events(&cast, 0, 1000, &state_s, &state_e);
        let times: Vec<i64> = events.iter().map(|ev| ev.t_ms).collect();
        assert_eq!(times, vec![0, 0, 1000, 2000, 2000, 3000]);
        assert_eq!(events[1].data.as_ref(), "\u{1b}c");
        let gap_cast = Cast {
            events,
            ..cast.clone()
        };
        let blank = blank_vt(20, 4);
        for t in [0, 500, 999] {
            assert_frames_equal(&blank, &frame_vt(&gap_cast, t), &format!("t={}", t));
        }
        assert_frames_equal(
            &frame_vt(&cast, 1000),
            &frame_vt(&gap_cast, 1000),
            "boundary restore",
        );

        // 同时间戳边界:(s,e] 删除 e 处事件,恢复帧仍等于原 Frame(e)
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
        let events = compute_gap_delete_events(&cast, 1000, 2000, &state_s, &state_e);
        assert!(!events.iter().any(|ev| {
            ev.code.as_ref() == "o"
                && (ev.data.as_ref() == "E1" || ev.data.as_ref() == "E2")
        }));
        let gap_cast = Cast {
            events,
            ..cast.clone()
        };
        assert_eq!(gap_cast.total_ms(), 3000);
        assert_frames_equal(
            &frame_vt(&cast, 2000),
            &frame_vt(&gap_cast, 2000),
            "same timestamp restore",
        );
        assert_frames_equal(
            &frame_vt(&cast, 3000),
            &frame_vt(&gap_cast, 3000),
            "suffix after same timestamp",
        );
    }

    #[test]
    fn gap_delete_resize_color_and_cursor_restore() {
        let cast = make_cast(
            20,
            4,
            &[
                (0, "o", "start\r\n"),
                (500, "o", "\u{1b}[31mred\u{1b}[0m\r\n"),
                (1000, "o", "b\r\n"),
                (1500, "r", "12x5"),
                (1500, "o", "\u{1b}[32mgreen\u{1b}[0m\u{1b}[?25l"),
                (2000, "o", "after\r\n"),
                (2500, "o", "tail"),
            ],
        );
        let state_s = frame_state(&cast, 1000).unwrap();
        let state_e = frame_state(&cast, 2000).unwrap();
        assert_ne!((state_s.cols, state_s.rows), (state_e.cols, state_e.rows));
        let events = compute_gap_delete_events(&cast, 1000, 2000, &state_s, &state_e);
        let synthetic: Vec<&str> = events
            .iter()
            .filter(|ev| {
                ev.t_ms == 2000
                    && (ev.code.as_ref() == "r"
                        || (ev.code.as_ref() == "o" && ev.data.starts_with('\u{1b}')))
            })
            .map(|ev| ev.code.as_ref())
            .collect();
        assert_eq!(synthetic, vec!["r", "o"]);

        let gap_cast = Cast {
            events,
            ..cast.clone()
        };
        assert_eq!(gap_cast.total_ms(), cast.total_ms());
        assert_frames_equal(
            &blank_vt(20, 4),
            &frame_vt(&gap_cast, 1999),
            "gap remains blank",
        );
        for t in [2000, 2500] {
            assert_frames_equal(
                &frame_vt(&cast, t),
                &frame_vt(&gap_cast, t),
                &format!("restored t={}", t),
            );
        }
    }

    #[test]
    fn gap_delete_alt_screen_restores_hidden_primary_buffer() {
        let cast = make_cast(
            20,
            4,
            &[
                (0, "o", "start\r\n"),
                (500, "o", "\u{1b}[31mred\u{1b}[0m\r\n"),
                (1000, "o", "\u{1b}[?1049hALT\u{1b}[?25l"),
                (1500, "o", "\u{1b}[1;1H\u{1b}[32mgreen\u{1b}[0m"),
                (2000, "o", "after\r\n"),
                (2500, "o", "tail"),
            ],
        );
        let state_s = frame_state(&cast, 1000).unwrap();
        let state_e = frame_state(&cast, 2000).unwrap();
        let events = compute_gap_delete_events(&cast, 1000, 2000, &state_s, &state_e);
        let gap_cast = Cast {
            events,
            ..cast.clone()
        };
        assert_eq!(gap_cast.total_ms(), cast.total_ms());
        assert_frames_equal(
            &blank_vt(20, 4),
            &frame_vt(&gap_cast, 1999),
            "gap remains blank on primary screen",
        );
        for t in [2000, 2500] {
            assert_frames_equal(
                &frame_vt(&cast, t),
                &frame_vt(&gap_cast, t),
                &format!("restored t={}", t),
            );
        }
    }

    #[test]
    fn gap_delete_to_end_keeps_total_and_blank_final_frame() {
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
        let events = compute_gap_delete_events(&cast, 1000, 3000, &state_s, &state_e);
        assert_eq!(events.last().unwrap().code.as_ref(), "x");
        assert_eq!(events.last().unwrap().t_ms, 3000);
        assert_eq!(events.last().unwrap().data.as_ref(), "exit-raw");
        let gap_cast = Cast {
            events,
            ..cast.clone()
        };
        assert_eq!(gap_cast.total_ms(), 3000);
        assert_frames_equal(
            &blank_vt(20, 4),
            &frame_vt(&gap_cast, 3000),
            "final frame stays blank",
        );

        // 没有 x 事件时用无副作用事件保持原总时长
        let cast = make_cast(
            20,
            4,
            &[
                (0, "o", "a\r\n"),
                (1000, "o", "b\r\n"),
                (2000, "o", "c\r\n"),
            ],
        );
        let state_s = frame_state(&cast, 1000).unwrap();
        let state_e = frame_state(&cast, 2000).unwrap();
        let events = compute_gap_delete_events(&cast, 1000, 2000, &state_s, &state_e);
        let gap_cast = Cast {
            events,
            ..cast.clone()
        };
        assert_eq!(gap_cast.total_ms(), 2000);
        assert_frames_equal(
            &blank_vt(20, 4),
            &frame_vt(&gap_cast, 2000),
            "final frame stays blank without x",
        );
    }

    #[test]
    fn gap_delete_empty_selection_is_noop() {
        let cast = make_cast(20, 4, &[(0, "o", "a"), (1000, "o", "b")]);
        let state = frame_state(&cast, 500).unwrap();
        let events = compute_gap_delete_events(&cast, 500, 500, &state, &state);
        assert_eq!(events, cast.events);
    }

    #[test]
    fn extract_segment_uses_relative_times_states_and_comments() {
        let mut cast = make_cast(
            20,
            4,
            &[
                (0, "o", "a\r\n"),
                (1000, "o", "b\r\n"),
                (2000, "o", "c\r\n"),
                (2500, "o", "d\r\n"),
            ],
        );
        cast.events[2].comments_before = vec!["# keep".to_string()];
        let start_state = frame_state(&cast, 1000).unwrap();
        let end_state = frame_state(&cast, 2500).unwrap();
        let segment = extract_segment(
            &cast,
            1000,
            2500,
            start_state.clone(),
            end_state.clone(),
        );
        assert_eq!(segment.duration_ms, 1500);
        assert_eq!(segment.start_state, start_state);
        assert_eq!(segment.end_state, end_state);
        let times: Vec<i64> = segment.events.iter().map(|ev| ev.t_ms).collect();
        assert_eq!(times, vec![1000, 1500]);
        assert_eq!(segment.events[0].data.as_ref(), "c\r\n");
        assert_eq!(segment.events[1].data.as_ref(), "d\r\n");
        assert_eq!(segment.events[0].comments_before, vec!["# keep".to_string()]);

        let empty = extract_segment(&cast, 1000, 1000, start_state.clone(), start_state);
        assert_eq!(empty.duration_ms, 0);
        assert!(empty.events.is_empty());
    }

    #[test]
    fn paste_insert_middle_shifts_suffix_and_restores_frames() {
        let cast = make_cast(
            20,
            4,
            &[
                (0, "o", "a\r\n"),
                (1000, "o", "b\r\n"),
                (2000, "o", "c\r\n"),
                (3000, "o", "d\r\n"),
            ],
        );
        let start_state = frame_state(&cast, 0).unwrap();
        let end_state = frame_state(&cast, 1000).unwrap();
        let segment = extract_segment(&cast, 0, 1000, start_state, end_state);
        let dest_state = frame_state(&cast, 1500).unwrap();
        let events = compute_paste_insert_events(&cast, 1500, &segment, &dest_state);
        let times: Vec<i64> = events.iter().map(|ev| ev.t_ms).collect();
        assert_eq!(times, vec![0, 1000, 1500, 2500, 2500, 3000, 4000]);
        assert_eq!(events[2].data.as_ref(), format!("\u{1b}c{}", segment.start_state.dump));
        assert_eq!(events[3].data.as_ref(), "b\r\n");
        assert_eq!(events[4].data.as_ref(), format!("\u{1b}c{}", dest_state.dump));

        let inserted = Cast {
            events,
            ..cast.clone()
        };
        assert_eq!(inserted.total_ms(), 4000);
        for t in [0, 1000, 1499] {
            assert_frames_equal(
                &frame_vt(&cast, t),
                &frame_vt(&inserted, t),
                &format!("before t={}", t),
            );
        }
        for t in [1500, 2000, 2499] {
            let source = frame_vt(&cast, t - 1500);
            assert_frames_equal(
                &source,
                &frame_vt(&inserted, t),
                &format!("segment t={}", t),
            );
        }
        assert_frames_equal(
            &frame_vt(&cast, 1500),
            &frame_vt(&inserted, 2500),
            "insert boundary restores target state",
        );
        for old_t in [2000, 3000] {
            assert_frames_equal(
                &frame_vt(&cast, old_t),
                &frame_vt(&inserted, old_t + 1000),
                &format!("shifted old_t={}", old_t),
            );
        }
    }

    #[test]
    fn paste_insert_at_start_and_end_boundaries() {
        let cast = make_cast(
            20,
            4,
            &[
                (0, "o", "a\r\n"),
                (1000, "o", "b\r\n"),
                (2000, "o", "c\r\n"),
            ],
        );
        let start_state = frame_state(&cast, 0).unwrap();
        let end_state = frame_state(&cast, 1000).unwrap();
        let segment = extract_segment(&cast, 0, 1000, start_state, end_state);

        // 在起点插入,片段事件落在原时间戳上,原事件整体后移
        let dest_state = frame_state(&cast, 0).unwrap();
        let events = compute_paste_insert_events(&cast, 0, &segment, &dest_state);
        let inserted = Cast {
            events,
            ..cast.clone()
        };
        assert_eq!(inserted.total_ms(), 3000);
        for t in [0, 999] {
            assert_frames_equal(
                &frame_vt(&cast, t),
                &frame_vt(&inserted, t),
                &format!("start segment t={}", t),
            );
        }
        assert_frames_equal(
            &frame_vt(&cast, 0),
            &frame_vt(&inserted, 1000),
            "start boundary restore",
        );
        for old_t in [1000, 2000] {
            assert_frames_equal(
                &frame_vt(&cast, old_t),
                &frame_vt(&inserted, old_t + 1000),
                &format!("start shifted old_t={}", old_t),
            );
        }

        // 在末尾插入:总时长增加,恢复原末尾状态
        let dest_state = frame_state(&cast, 2000).unwrap();
        let events = compute_paste_insert_events(&cast, 2000, &segment, &dest_state);
        let times: Vec<i64> = events.iter().map(|ev| ev.t_ms).collect();
        assert_eq!(times.last(), Some(&3000));
        let inserted = Cast {
            events,
            ..cast.clone()
        };
        assert_eq!(inserted.total_ms(), 3000);
        assert_frames_equal(
            &frame_vt(&cast, 0),
            &frame_vt(&inserted, 2000),
            "end insert shows source start",
        );
        assert_frames_equal(
            &frame_vt(&cast, 2000),
            &frame_vt(&inserted, 3000),
            "end insert restores old final state",
        );
    }

    #[test]
    fn paste_insert_handles_resize_alt_screen_colors_cursor_input_and_x() {
        let cast = make_cast(
            20,
            4,
            &[
                (0, "o", "base\r\n"),
                (500, "o", "\u{1b}[31mred\u{1b}[0m\r\n"),
                (1000, "o", "\u{1b}[?1049hALT\u{1b}[?25l"),
                (1500, "i", "typed"),
                (2000, "r", "12x5"),
                (2500, "o", "\u{1b}[32mgreen\u{1b}[0m"),
                (3000, "x", "exit-raw"),
            ],
        );
        let start_state = frame_state(&cast, 0).unwrap();
        let end_state = frame_state(&cast, 3000).unwrap();
        let segment = extract_segment(&cast, 0, 3000, start_state, end_state);
        let dest_state = frame_state(&cast, 0).unwrap();
        let events = compute_paste_insert_events(&cast, 0, &segment, &dest_state);
        let inserted = Cast {
            events,
            ..cast.clone()
        };
        assert_eq!(inserted.total_ms(), 6000);
        for t in [0, 500, 1000, 1500, 2000, 2500, 2999] {
            assert_frames_equal(
                &frame_vt(&cast, t),
                &frame_vt(&inserted, t),
                &format!("rich segment t={}", t),
            );
        }
        assert_frames_equal(
            &frame_vt(&cast, 0),
            &frame_vt(&inserted, 3000),
            "rich boundary restore",
        );
        for old_t in [500, 1000, 1500, 2000, 3000] {
            assert_frames_equal(
                &frame_vt(&cast, old_t),
                &frame_vt(&inserted, old_t + 3000),
                &format!("rich shifted old_t={}", old_t),
            );
        }
        assert!(inserted
            .events
            .iter()
            .any(|ev| ev.code.as_ref() == "i" && ev.data.as_ref() == "typed"));
        assert_eq!(
            inserted
                .events
                .iter()
                .filter(|ev| ev.code.as_ref() == "x")
                .count(),
            2
        );
    }

    #[test]
    fn paste_overwrite_middle_restores_target_frames() {
        let source = make_cast(
            20,
            4,
            &[
                (0, "o", "S0\r\n"),
                (500, "o", "S1\r\n"),
                (1000, "o", "S2\r\n"),
            ],
        );
        let start_state = frame_state(&source, 0).unwrap();
        let end_state = frame_state(&source, 1000).unwrap();
        let segment = extract_segment(&source, 0, 1000, start_state, end_state);
        let target = make_cast(
            20,
            4,
            &[
                (0, "o", "T0\r\n"),
                (500, "o", "T1\r\n"),
                (1000, "o", "T2\r\n"),
                (1500, "o", "T3\r\n"),
                (2000, "o", "T4\r\n"),
            ],
        );
        let dest_state = frame_state(&target, 500).unwrap();
        let target_state = frame_state(&target, 1500).unwrap();
        let events = compute_paste_overwrite_events(
            &target,
            500,
            &segment,
            &dest_state,
            Some(&target_state),
        );
        let times: Vec<i64> = events.iter().map(|ev| ev.t_ms).collect();
        assert_eq!(times, vec![0, 500, 500, 1000, 1500, 1500, 2000]);
        let overwritten = Cast {
            events,
            ..target.clone()
        };
        assert_eq!(overwritten.total_ms(), 2000);
        for t in [0, 499] {
            assert_frames_equal(
                &frame_vt(&target, t),
                &frame_vt(&overwritten, t),
                &format!("prefix t={}", t),
            );
        }
        for t in [500, 750, 1000, 1499] {
            let source_frame = frame_vt(&source, t - 500);
            assert_frames_equal(
                &source_frame,
                &frame_vt(&overwritten, t),
                &format!("segment t={}", t),
            );
        }
        for t in [1500, 2000] {
            assert_frames_equal(
                &frame_vt(&target, t),
                &frame_vt(&overwritten, t),
                &format!("target restored t={}", t),
            );
        }
    }

    #[test]
    fn paste_overwrite_to_end_keeps_exit_and_end_state() {
        let source = make_cast(
            20,
            4,
            &[
                (0, "o", "S0\r\n"),
                (1000, "o", "S1\r\n"),
                (2000, "o", "S2\r\n"),
            ],
        );
        let start_state = frame_state(&source, 0).unwrap();
        let end_state = frame_state(&source, 2000).unwrap();
        let segment = extract_segment(&source, 0, 2000, start_state, end_state);
        let target = make_cast(
            20,
            4,
            &[
                (0, "o", "T0\r\n"),
                (1000, "o", "T1\r\n"),
                (3000, "x", "exit-raw"),
            ],
        );
        let dest_state = frame_state(&target, 1000).unwrap();
        let events =
            compute_paste_overwrite_events(&target, 1000, &segment, &dest_state, None);
        let overwritten = Cast {
            events,
            ..target.clone()
        };
        assert_eq!(overwritten.total_ms(), 3000);
        assert_eq!(overwritten.events.last().unwrap().code.as_ref(), "x");
        assert_eq!(overwritten.events.last().unwrap().t_ms, 3000);
        assert_eq!(overwritten.events.last().unwrap().data.as_ref(), "exit-raw");
        for t in [1000, 2000, 3000] {
            let source_frame = frame_vt(&source, t - 1000);
            assert_frames_equal(
                &source_frame,
                &frame_vt(&overwritten, t),
                &format!("overwrite to end t={}", t),
            );
        }
    }

    #[test]
    fn paste_overwrite_extends_past_end_and_restores_end_state() {
        let source = make_cast(
            20,
            4,
            &[
                (0, "o", "S0\r\n"),
                (1000, "o", "S1\r\n"),
            ],
        );
        let start_state = frame_state(&source, 0).unwrap();
        let end_state = frame_state(&source, 2000).unwrap();
        let segment = extract_segment(&source, 0, 2000, start_state, end_state.clone());
        assert!(!segment.events.iter().any(|ev| ev.t_ms == 2000));

        let target = make_cast(
            20,
            4,
            &[
                (0, "o", "T0\r\n"),
                (1000, "o", "T1\r\n"),
                (2000, "x", "target-exit"),
            ],
        );
        let dest_state = frame_state(&target, 1000).unwrap();
        let events = compute_paste_overwrite_events(&target, 1000, &segment, &dest_state, None);
        let restored_at = events
            .iter()
            .position(|ev| {
                ev.t_ms == 3000
                    && ev.code.as_ref() == "o"
                    && ev.data.as_ref() == format!("\u{1b}c{}", end_state.dump)
            })
            .unwrap();
        let x_at = events
            .iter()
            .position(|ev| ev.t_ms == 3000 && ev.code.as_ref() == "x")
            .unwrap();
        assert!(restored_at < x_at);

        let overwritten = Cast {
            events,
            ..target.clone()
        };
        assert_eq!(overwritten.total_ms(), 3000);
        assert_eq!(overwritten.events.last().unwrap().code.as_ref(), "x");
        assert_eq!(overwritten.events.last().unwrap().data.as_ref(), "target-exit");
        let mut expected = blank_vt(20, 4);
        expected.feed_str("S0\r\nS1\r\n");
        assert_frames_equal(
            &expected,
            &frame_vt(&overwritten, 3000),
            "extended overwrite final frame equals end_state",
        );
    }

    #[test]
    fn paste_overwrite_cross_size_alt_and_pen() {
        let source = make_cast(
            20,
            4,
            &[
                (0, "o", "start\r\n"),
                (500, "r", "12x5"),
                (1000, "o", "\u{1b}[32mgreen\u{1b}[?25l"),
            ],
        );
        let start_state = frame_state(&source, 0).unwrap();
        let end_state = frame_state(&source, 1000).unwrap();
        let segment = extract_segment(&source, 0, 1000, start_state, end_state);
        let target = make_cast(
            10,
            3,
            &[
                (0, "o", "target\r\n"),
                (1000, "o", "mid\r\n"),
                (2000, "o", "end\r\n"),
            ],
        );
        let dest_state = frame_state(&target, 0).unwrap();
        let target_state = frame_state(&target, 1000).unwrap();
        let events = compute_paste_overwrite_events(
            &target,
            0,
            &segment,
            &dest_state,
            Some(&target_state),
        );
        let synthetic: Vec<(&str, i64)> = events
            .iter()
            .filter(|ev| ev.code.as_ref() == "r")
            .map(|ev| (ev.data.as_ref(), ev.t_ms))
            .collect();
        assert_eq!(synthetic, vec![("20x4", 0), ("12x5", 500), ("10x3", 1000)]);
        let overwritten = Cast {
            events,
            ..target.clone()
        };
        assert_eq!(overwritten.total_ms(), 2000);
        assert_frames_equal(
            &frame_vt(&source, 500),
            &frame_vt(&overwritten, 500),
            "source resize frame",
        );
        assert_frames_equal(
            &frame_vt(&source, 999),
            &frame_vt(&overwritten, 999),
            "source colored frame",
        );
        for t in [1000, 2000] {
            assert_frames_equal(
                &frame_vt(&target, t),
                &frame_vt(&overwritten, t),
                &format!("target restored t={}", t),
            );
        }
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
