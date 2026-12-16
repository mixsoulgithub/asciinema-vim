use crate::cast::{Event, Header};
use crate::replay::{apply_event, new_vt, refresh_row_text, row_text_of_vt};
use avt::Vt;

// 按软换行标记把物理 row_text 拼成逻辑行,并用 \n 分隔硬换行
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



struct SearchCache<'a> {
    pattern: &'a str,
    rows: Vec<String>,
    total: usize,
    buf: String,
}

impl<'a> SearchCache<'a> {
    fn new(vt: &Vt, pattern: &'a str) -> SearchCache<'a> {
        let rows = row_text_of_vt(vt);
        let mut buf = String::new();
        let total = count_logical_matches(&rows, vt, pattern, &mut buf);
        SearchCache {
            pattern,
            rows,
            total,
            buf,
        }
    }

    // 应用一个时间戳分组后的变化,返回总出现次数是否增加
    fn update(&mut self, vt: &Vt, changed_lines: &[usize], rebuild_all: bool) -> bool {
        let old_total = self.total;
        refresh_row_text(&mut self.rows, vt, changed_lines, rebuild_all);
        self.total = count_logical_matches(&self.rows, vt, self.pattern, &mut self.buf);
        self.total > old_total
    }
}

// 扫描整条时间线,返回所有总出现次数增加的时刻
pub fn find_all_hits(
    events: &[Event],
    header: &Header,
    pattern: &str,
) -> Result<Vec<i64>, String> {
    if pattern.is_empty() {
        return Ok(Vec::new());
    }

    let mut vt = new_vt(header.cols, header.rows);
    let mut idx = 0;

    // Frame(0) 内的初始内容不算搜索命中
    while idx < events.len() && events[idx].t_ms <= 0 {
        apply_event(&mut vt, &events[idx], idx)?;
        idx += 1;
    }
    let mut cache = SearchCache::new(&vt, pattern);

    let mut hits = Vec::new();
    while idx < events.len() {
        let t = events[idx].t_ms;
        let mut changed = Vec::new();
        let mut rebuild_all = false;

        // 同时间戳事件必须整组应用完再比较总次数
        while idx < events.len() && events[idx].t_ms == t {
            let effect = apply_event(&mut vt, &events[idx], idx)?;
            if effect.rebuild_all {
                rebuild_all = true;
            } else {
                changed.extend(effect.changed_lines);
            }
            idx += 1;
        }

        // 只有 o/r 真正改变了屏幕行才重算
        if rebuild_all || !changed.is_empty() {
            if cache.update(&vt, &changed, rebuild_all) {
                hits.push(t);
            }
        }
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
        find_all_hits(&cast.events, &cast.header, pattern).unwrap()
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
