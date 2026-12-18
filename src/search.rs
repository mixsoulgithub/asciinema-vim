use crate::cast::{Event, Header};
use crate::replay::{apply_event, new_vt, row_text_of_line, row_text_of_vt, Snapshot};
use crate::timeline::TimelineIndex;
use avt::Vt;

// 按软换行标记把物理 row_text 拼成逻辑行,并用 \n 分隔硬换行
#[allow(dead_code)]
fn count_logical_matches(rows: &[String], vt: &Vt, pattern: &str, buf: &mut String) -> usize {
    if pattern.is_empty() {
        return 0;
    }
    buf.clear();
    for (row, text) in rows.iter().enumerate() {
        buf.push_str(text);
        if row + 1 < rows.len() && !vt.line(row).is_wrapped() {
            buf.push('\n');
        }
    }
    buf.match_indices(pattern).count()
}

#[derive(Clone, Copy)]
struct CellSpan {
    row: usize,
    col: usize,
    width: usize,
}

// 计算当前帧所有可见的非重叠匹配,返回按物理行列的标记;
// 宽字符头格与 width==0 的尾格都会被标记
pub fn highlight_masks(vt: &Vt, pattern: &str) -> Vec<Vec<bool>> {
    let (cols, rows) = vt.size();
    let mut masks = vec![vec![false; cols]; rows];
    if pattern.is_empty() || cols == 0 || rows == 0 {
        return masks;
    }

    let mut logical = String::new();
    let mut spans: Vec<(usize, usize, CellSpan)> = Vec::new();
    for row in 0..rows {
        let cells = vt.line(row).cells();
        for (col, cell) in cells.iter().enumerate() {
            // 与 row_text_of_line 相同:跳过宽字符尾格
            if cell.width() == 0 {
                continue;
            }
            let start = logical.len();
            logical.push(cell.char());
            let span = CellSpan {
                row,
                col,
                width: cell.width() as usize,
            };
            spans.push((start, logical.len(), span));
        }
        if row + 1 < rows && !vt.line(row).is_wrapped() {
            logical.push('\n');
        }
    }

    for (start, _) in logical.match_indices(pattern) {
        let end = start + pattern.len();
        for (span_start, span_end, span) in &spans {
            if *span_start < end && *span_end > start {
                let limit = (span.col + span.width).min(cols);
                for col in span.col..limit {
                    masks[span.row][col] = true;
                }
            }
        }
    }
    masks
}



struct LogicalBlock {
    start: usize,
    end: usize,
    count: usize,
}

fn logical_ranges(vt: &Vt, rows: usize) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = 0usize;
    for row in 0..rows {
        // row 的 is_wrapped 表示它是否与下一物理行同属一个逻辑行
        if row + 1 >= rows || !vt.line(row).is_wrapped() {
            ranges.push((start, row + 1));
            start = row + 1;
        }
    }
    if start < rows {
        ranges.push((start, rows));
    }
    ranges
}

fn count_block(
    rows: &[String],
    start: usize,
    end: usize,
    pattern: &str,
    buf: &mut String,
) -> usize {
    if pattern.is_empty() {
        return 0;
    }
    buf.clear();
    for row in start..end {
        buf.push_str(&rows[row]);
    }
    buf.match_indices(pattern).count()
}

// 按逻辑行维护文本与匹配数,只重算受影响逻辑行
struct SearchCache<'a> {
    pattern: &'a str,
    rows: Vec<String>,
    blocks: Vec<LogicalBlock>,
    total: usize,
    buf: String,
    changed: Vec<bool>,
}

impl<'a> SearchCache<'a> {
    fn new(vt: &Vt, pattern: &'a str) -> SearchCache<'a> {
        let rows = row_text_of_vt(vt);
        let mut cache = SearchCache {
            pattern,
            changed: vec![false; rows.len()],
            rows,
            blocks: Vec::new(),
            total: 0,
            buf: String::new(),
        };
        cache.rebuild_blocks(vt);
        cache
    }

    fn rebuild_blocks(&mut self, vt: &Vt) {
        let ranges = logical_ranges(vt, self.rows.len());
        let mut blocks = Vec::with_capacity(ranges.len());
        let mut total = 0usize;
        for (start, end) in ranges {
            let count = count_block(&self.rows, start, end, self.pattern, &mut self.buf);
            total += count;
            blocks.push(LogicalBlock { start, end, count });
        }
        self.blocks = blocks;
        self.total = total;
    }

    // 应用一个时间戳分组后的变化,返回总出现次数是否增加
    fn update(&mut self, vt: &Vt, changed_lines: &[usize], rebuild_all: bool) -> bool {
        let old_total = self.total;
        let row_count = vt.size().1;
        if rebuild_all || self.rows.len() != row_count {
            self.rows = row_text_of_vt(vt);
            self.changed.clear();
            self.changed.resize(self.rows.len(), false);
            self.rebuild_blocks(vt);
            return self.total > old_total;
        }

        for &row in changed_lines {
            if row < self.rows.len() && !self.changed[row] {
                self.changed[row] = true;
                self.rows[row] = row_text_of_line(vt, row);
            }
        }

        let ranges = logical_ranges(vt, self.rows.len());
        let old_blocks = std::mem::take(&mut self.blocks);
        let mut blocks = Vec::with_capacity(ranges.len());
        let mut total = 0usize;
        for (start, end) in ranges {
            let affected = (start..end).any(|row| self.changed[row]);
            let old_count = if affected {
                None
            } else {
                old_blocks
                    .binary_search_by_key(&start, |b| b.start)
                    .ok()
                    .filter(|&idx| old_blocks[idx].end == end)
                    .map(|idx| old_blocks[idx].count)
            };
            let count = match old_count {
                Some(count) => count,
                None => count_block(&self.rows, start, end, self.pattern, &mut self.buf),
            };
            total += count;
            blocks.push(LogicalBlock { start, end, count });
        }
        self.changed.fill(false);
        self.blocks = blocks;
        self.total = total;
        self.total > old_total
    }
}

struct Segment<'a> {
    start: usize,
    end: usize,
    snapshot: Option<&'a Snapshot>,
}

fn scan_segment(
    segment: &Segment,
    events: &[Event],
    header: &Header,
    pattern: &str,
    hits: &mut Vec<i64>,
) -> Result<(), String> {
    let mut vt = match segment.snapshot {
        Some(snap) => {
            let mut vt = new_vt(snap.cols, snap.rows);
            vt.feed_str(&snap.dump);
            vt
        }
        None => new_vt(header.cols, header.rows),
    };
    let mut cache = SearchCache::new(&vt, pattern);
    let mut idx = segment.start;
    while idx < segment.end {
        let t_ms = events[idx].t_ms;
        let mut changed = Vec::new();
        let mut rebuild_all = false;
        while idx < segment.end && events[idx].t_ms == t_ms {
            let effect = apply_event(&mut vt, &events[idx], idx)?;
            if effect.rebuild_all {
                rebuild_all = true;
            } else {
                changed.extend(effect.changed_lines);
            }
            idx += 1;
        }
        // 只有 o/r 真正改变了屏幕行才重算;Frame(0) 内只更新基线不计命中
        if rebuild_all || !changed.is_empty() {
            let increased = cache.update(&vt, &changed, rebuild_all);
            if t_ms > 0 && increased {
                hits.push(t_ms);
            }
        }
    }
    Ok(())
}

// 按 checkpoint 分段扫描整条时间线,返回所有总出现次数增加的时刻
pub fn find_all_hits(
    index: &TimelineIndex,
    events: &[Event],
    header: &Header,
    pattern: &str,
) -> Result<Vec<i64>, String> {
    if pattern.is_empty() || events.is_empty() {
        return Ok(Vec::new());
    }

    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut snapshot: Option<&Snapshot> = None;
    for cp in &index.checkpoints {
        if cp.applied > start && cp.applied < events.len() {
            segments.push(Segment {
                start,
                end: cp.applied,
                snapshot,
            });
            start = cp.applied;
            snapshot = Some(cp);
        }
    }
    if start < events.len() {
        segments.push(Segment {
            start,
            end: events.len(),
            snapshot,
        });
    }
    if segments.is_empty() {
        return Ok(Vec::new());
    }

    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(segments.len());
    if workers <= 1 {
        let mut hits = Vec::new();
        for segment in &segments {
            scan_segment(segment, events, header, pattern, &mut hits)?;
        }
        return Ok(hits);
    }

    let chunk_size = segments.len().div_ceil(workers);
    let results: Vec<Result<Vec<i64>, String>> = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for chunk in segments.chunks(chunk_size) {
            handles.push(scope.spawn(move || -> Result<Vec<i64>, String> {
                let mut hits = Vec::new();
                for segment in chunk {
                    scan_segment(segment, events, header, pattern, &mut hits)?;
                }
                Ok(hits)
            }));
        }
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| Err("search worker panicked".to_string()))
            })
            .collect()
    });

    let mut hits = Vec::new();
    for result in results {
        hits.extend(result?);
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cast::Cast;
    use std::path::Path;

    fn parse(events: &str) -> Cast {
        parse_dims(20, 4, events)
    }

    fn parse_dims(cols: usize, rows: usize, events: &str) -> Cast {
        let text = format!(
            "{{\"version\":3,\"term\":{{\"cols\":{},\"rows\":{}}}}}\n{}",
            cols, rows, events
        );
        Cast::parse(Path::new("x.cast"), &text).unwrap()
    }

    fn hits(cast: &Cast, pattern: &str) -> Vec<i64> {
        let index = TimelineIndex::build(&cast.events, &cast.header).unwrap();
        find_all_hits(&index, &cast.events, &cast.header, pattern).unwrap()
    }

    fn expand_cast_with_filler(cast: &Cast, filler_per_group: usize) -> Cast {
        let mut events = Vec::new();
        let mut idx = 0usize;
        let mut next_t = 0i64;
        let mut first = true;
        while idx < cast.events.len() {
            let original_t = cast.events[idx].t_ms;
            let group_t = if first { 0 } else { next_t };
            first = false;
            while idx < cast.events.len() && cast.events[idx].t_ms == original_t {
                let mut event = cast.events[idx].clone();
                event.t_ms = group_t;
                events.push(event);
                idx += 1;
            }
            let mut t = group_t;
            for _ in 0..filler_per_group {
                t += 1;
                events.push(Event {
                    t_ms: t,
                    code: std::sync::Arc::from("i"),
                    data: std::sync::Arc::from("x"),
                    comments_before: Vec::new(),
                });
            }
            next_t = t + 1;
        }
        Cast {
            path: cast.path.clone(),
            header: cast.header.clone(),
            events,
            trailing_comments: Vec::new(),
            recovered: None,
            from_disk: false,
        }
    }

    fn total_logical_count(vt: &Vt, pattern: &str) -> usize {
        let rows = row_text_of_vt(vt);
        let mut buf = String::new();
        count_logical_matches(&rows, vt, pattern, &mut buf)
    }

    // 穷举全屏扫描:每个时间戳组整组应用后全量计算逻辑行总次数增量
    fn exhaustive_match_times(cast: &Cast, pattern: &str) -> Vec<i64> {
        let mut vt = new_vt(cast.header.cols, cast.header.rows);
        let mut idx = 0;
        // 先应用 t <= 0 的事件作为 Frame(0) 基线
        while idx < cast.events.len() && cast.events[idx].t_ms <= 0 {
            apply_event(&mut vt, &cast.events[idx], idx).unwrap();
            idx += 1;
        }
        let mut old_count = total_logical_count(&vt, pattern);
        let mut hits = Vec::new();
        while idx < cast.events.len() {
            let t = cast.events[idx].t_ms;
            while idx < cast.events.len() && cast.events[idx].t_ms == t {
                apply_event(&mut vt, &cast.events[idx], idx).unwrap();
                idx += 1;
            }
            let new_count = total_logical_count(&vt, pattern);
            if new_count > old_count {
                hits.push(t);
            }
            old_count = new_count;
        }
        hits
    }

    #[test]
    fn sgr_split_pattern_matches_rendered_text() {
        let cast = parse("[0.1, \"o\", \"\\u001b[31mhel\\u001b[0mlo\"]\n");
        assert_eq!(hits(&cast, "hello"), vec![100]);
    }

    #[test]
    fn escape_parameters_do_not_match() {
        let cast = parse("[0.1, \"o\", \"\\u001b[31mX\"]\n");
        assert!(hits(&cast, "31").is_empty());
    }

    #[test]
    fn same_timestamp_print_then_erase_does_not_match() {
        let cast = parse("[0.1, \"o\", \"abc\"]\n[0, \"o\", \"\\r\\u001b[K\"]\n");
        assert!(hits(&cast, "abc").is_empty());
    }

    #[test]
    fn same_timestamp_events_are_applied_as_one_group() {
        let cast = parse(
            "[0.1, \"o\", \"\\u001b[31mhe\"]\n[0, \"o\", \"llo\"]\n[0.1, \"o\", \" world\"]\n",
        );
        // 同时间戳内只产生一个匹配时刻
        assert_eq!(hits(&cast, "hello"), vec![100]);
    }

    #[test]
    fn static_text_change_or_scroll_does_not_retrigger() {
        let cast = parse(
            "[0.1, \"o\", \"needle\\r\\n\"]\n[0.1, \"o\", \"x\"]\n[0.1, \"o\", \"\\r\\nline\\r\\nline\\r\\nline\\r\\nline\"]\n[0.1, \"o\", \"more\\r\\n\"]\n",
        );
        // needle 只出现一次,后续变化/滚屏不增加总次数
        assert_eq!(hits(&cast, "needle"), vec![100]);
    }

    #[test]
    fn new_occurrence_inside_same_timestamp_counts_once() {
        let cast = parse("[0.1, \"o\", \"hi \"]\n[0, \"o\", \"x \"]\n[0, \"o\", \"x\"]\n");
        assert_eq!(hits(&cast, "x"), vec![100]);
    }

    #[test]
    fn exhaustive_differential_matches_all_hits() {
        let cast = parse(concat!(
            "[0, \"o\", \"start\\r\\n\"]\n",
            "[0.1, \"o\", \"\\u001b[31mfoo\\u001b[0m bar\\r\\n\"]\n",
            "[0.2, \"o\", \"\\u4e2d\\u6587 foo\\r\\n\"]\n",
            "[0.1, \"r\", \"12x5\"]\n",
            "[0, \"o\", \"resize foo\\r\\n\"]\n",
            "[0.1, \"o\", \"\\r\\nfoo scroll\\r\\nline\\r\\nline\\r\\nline\\r\\nline\\r\\n\"]\n",
            "[0.2, \"o\", \"bar only\\r\\n\"]\n",
            "[0.1, \"o\", \"foo foo\\r\\n\"]\n",
            "[0.2, \"o\", \"\\u001b[?1049hfoo alt\\r\\n\"]\n",
            "[0.1, \"o\", \"\\u001b[?1049lfoo back\\r\\n\"]\n",
        ));

        for pattern in ["foo", "bar", "\u{4e2d}\u{6587}", "scroll", "hello"] {
            let exhaustive = exhaustive_match_times(&cast, pattern);
            let all = hits(&cast, pattern);
            assert_eq!(all, exhaustive, "mismatch for {:?}", pattern);
        }
    }

    #[test]
    fn empty_or_missing_pattern_returns_no_hits() {
        let cast = parse("[0.1, \"o\", \"abc\"]\n");
        assert!(hits(&cast, "").is_empty());
        assert!(hits(&cast, "zzz").is_empty());
    }

    #[test]
    fn soft_wrap_matches_across_physical_rows() {
        // cols=4 时 "abcde" 软换行为 "abcd" 与 "e"
        let cast = parse_dims(4, 3, "[0.1, \"o\", \"abcde\"]\n");
        assert_eq!(hits(&cast, "cde"), vec![100]);
        assert_eq!(hits(&cast, "de"), vec![100]);
        assert_eq!(exhaustive_match_times(&cast, "cde"), vec![100]);
    }

    #[test]
    fn hard_newline_does_not_match_across_rows() {
        let cast = parse_dims(
            4,
            4,
            "[0.1, \"o\", \"foo\\r\\nbar\\r\\n\"]\n[0.1, \"o\", \"abcd\\r\\ne\"]\n",
        );
        assert!(hits(&cast, "oob").is_empty());
        assert!(hits(&cast, "foobar").is_empty());
        // 满宽但显式换行也不是软换行
        assert!(hits(&cast, "abcde").is_empty());
    }

    #[test]
    fn wide_cjk_text_matches_across_soft_wrap() {
        // cols=5 时 "a中文bc" 在 b 处软换行,逻辑行仍为 "a中文bc"
        let cast = parse_dims(5, 3, "[0.1, \"o\", \"a\\u4e2d\\u6587bc\"]\n");
        assert_eq!(hits(&cast, "\u{6587}b"), vec![100]);
        assert_eq!(hits(&cast, "\u{4e2d}\u{6587}b"), vec![100]);
    }

    #[test]
    fn resize_reflow_updates_logical_matching() {
        // resize 前只有 abc,不命中 cde
        let before = parse_dims(10, 3, "[0.1, \"o\", \"abc\"]\n[0.1, \"r\", \"4x3\"]\n");
        assert!(hits(&before, "cde").is_empty());

        // 10 列下 abc 单行;resize 到 4 列后同一时间戳继续输出 def
        let cast = parse_dims(
            10,
            3,
            "[0.1, \"o\", \"abc\"]\n[0.1, \"r\", \"4x3\"]\n[0, \"o\", \"def\"]\n",
        );
        // 跨 resize 后的软换行边界命中
        assert_eq!(hits(&cast, "cde"), vec![200]);
        assert_eq!(hits(&cast, "def"), vec![200]);
    }

    fn make_vt(cols: usize, rows: usize, text: &str) -> Vt {
        let mut vt = new_vt(cols, rows);
        vt.feed_str(text);
        vt
    }

    fn mask_cells(masks: &[Vec<bool>]) -> Vec<(usize, usize)> {
        let mut cells = Vec::new();
        for (row, line) in masks.iter().enumerate() {
            for (col, &on) in line.iter().enumerate() {
                if on {
                    cells.push((row, col));
                }
            }
        }
        cells
    }

    fn logical_count(vt: &Vt, pattern: &str) -> usize {
        let rows = row_text_of_vt(vt);
        let mut buf = String::new();
        count_logical_matches(&rows, vt, pattern, &mut buf)
    }

    #[test]
    fn highlight_single_line_multiple_occurrences_and_spaces() {
        let vt = make_vt(10, 3, "ab ab");
        let masks = highlight_masks(&vt, "ab");
        assert_eq!(
            mask_cells(&masks),
            vec![(0, 0), (0, 1), (0, 3), (0, 4)]
        );
        assert_eq!(logical_count(&vt, "ab"), 2);

        let vt = make_vt(5, 2, "a b");
        let masks = highlight_masks(&vt, " ");
        // 行尾与空白行的空白 cell 也参与 row_text,含空格 pattern 会高亮它们
        assert_eq!(
            mask_cells(&masks),
            vec![
                (0, 1),
                (0, 3),
                (0, 4),
                (1, 0),
                (1, 1),
                (1, 2),
                (1, 3),
                (1, 4)
            ]
        );
        assert_eq!(logical_count(&vt, " "), 8);
    }

    #[test]
    fn highlight_soft_wrap_spans_multiple_rows() {
        let vt = make_vt(4, 3, "abcde");
        assert!(vt.line(0).is_wrapped());
        let masks = highlight_masks(&vt, "cde");
        assert_eq!(mask_cells(&masks), vec![(0, 2), (0, 3), (1, 0)]);
        assert_eq!(logical_count(&vt, "cde"), 1);

        let masks = highlight_masks(&vt, "de");
        assert_eq!(mask_cells(&masks), vec![(0, 3), (1, 0)]);
        assert_eq!(logical_count(&vt, "de"), 1);
    }

    #[test]
    fn highlight_marks_wide_char_head_and_tail_cells() {
        let vt = make_vt(4, 2, "a\u{4e2d}b");
        let masks = highlight_masks(&vt, "\u{4e2d}");
        assert_eq!(mask_cells(&masks), vec![(0, 1), (0, 2)]);
        assert_eq!(logical_count(&vt, "\u{4e2d}"), 1);

        let masks = highlight_masks(&vt, "a\u{4e2d}");
        assert_eq!(mask_cells(&masks), vec![(0, 0), (0, 1), (0, 2)]);
        assert_eq!(logical_count(&vt, "a\u{4e2d}"), 1);
    }

    #[test]
    fn highlight_does_not_cross_hard_newline_or_missing_pattern() {
        let vt = make_vt(5, 3, "foo\r\nbar");
        assert!(mask_cells(&highlight_masks(&vt, "oob")).is_empty());
        assert!(mask_cells(&highlight_masks(&vt, "foobar")).is_empty());
        assert_eq!(logical_count(&vt, "foobar"), 0);

        assert!(mask_cells(&highlight_masks(&vt, "zzz")).is_empty());
        assert!(mask_cells(&highlight_masks(&vt, "")).is_empty());
    }

    #[test]
    fn parallel_find_all_hits_matches_exhaustive_across_checkpoints() {
        let base = parse(concat!(
            "[0, \"o\", \"start\\r\\n\"]\n",
            "[0.1, \"o\", \"\\u001b[31mfoo\\u001b[0m bar\\r\\n\"]\n",
            "[0.2, \"o\", \"\\u4e2d\\u6587 foo\\r\\n\"]\n",
            "[0.1, \"r\", \"12x5\"]\n",
            "[0, \"o\", \"resize foo\\r\\n\"]\n",
            "[0.1, \"o\", \"\\r\\nfoo scroll\\r\\nline\\r\\nline\\r\\nline\\r\\nline\\r\\n\"]\n",
            "[0.2, \"o\", \"bar only\\r\\n\"]\n",
            "[0.1, \"o\", \"foo foo\\r\\n\"]\n",
            "[0.2, \"o\", \"\\u001b[?1049hfoo alt\\r\\n\"]\n",
            "[0.1, \"o\", \"\\u001b[?1049lfoo back\\r\\n\"]\n",
        ));
        let cast = expand_cast_with_filler(&base, 400);
        let index = TimelineIndex::build(&cast.events, &cast.header).unwrap();
        assert!(index.checkpoints.len() >= 3);

        assert!(find_all_hits(&index, &cast.events, &cast.header, "")
            .unwrap()
            .is_empty());
        for pattern in ["foo", "bar", "\u{4e2d}\u{6587}", "scroll", "hello", "start"] {
            let expected = exhaustive_match_times(&cast, pattern);
            let actual = find_all_hits(&index, &cast.events, &cast.header, pattern).unwrap();
            assert_eq!(actual, expected, "mismatch for {:?}", pattern);
        }
    }

    #[test]
    fn parallel_find_all_hits_ignores_frame_zero_baseline() {
        let header = Header {
            raw: "{\"version\":3,\"term\":{\"cols\":10,\"rows\":3}}".to_string(),
            cols: 10,
            rows: 3,
        };
        let mut events = vec![Event {
            t_ms: 0,
            code: std::sync::Arc::from("o"),
            data: std::sync::Arc::from("needle"),
            comments_before: Vec::new(),
        }];
        for t in 1..=1000 {
            events.push(Event {
                t_ms: t,
                code: std::sync::Arc::from("i"),
                data: std::sync::Arc::from("x"),
                comments_before: Vec::new(),
            });
        }
        events.push(Event {
            t_ms: 1001,
            code: std::sync::Arc::from("o"),
            data: std::sync::Arc::from("\r\nneedle"),
            comments_before: Vec::new(),
        });
        let index = TimelineIndex::build(&events, &header).unwrap();
        assert!(index.checkpoints.len() >= 2);
        let hits = find_all_hits(&index, &events, &header, "needle").unwrap();
        assert_eq!(hits, vec![1001]);
    }

    #[test]
    fn resize_alone_does_not_retrigger_existing_match() {
        let cast = parse_dims(
            10,
            3,
            "[0.1, \"o\", \"abcdef\"]\n[0.1, \"r\", \"4x3\"]\n",
        );
        // 文本在 resize 前后逻辑内容相同,命中只在首次出现时产生
        assert_eq!(hits(&cast, "ef"), vec![100]);
        assert_eq!(hits(&cast, "cde"), vec![100]);
    }

}
