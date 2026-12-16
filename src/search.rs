use crate::cast::{Event, Header};
use crate::replay::{apply_event, new_vt, row_text_of_line, row_text_of_vt};
use avt::Vt;

fn match_count(text: &str, pattern: &str) -> usize {
    if pattern.is_empty() {
        0
    } else {
        text.match_indices(pattern).count()
    }
}

struct SearchCache {
    pattern: String,
    rows: Vec<String>,
    counts: Vec<usize>,
    total: usize,
}

impl SearchCache {
    fn new(vt: &Vt, pattern: &str) -> SearchCache {
        let rows = row_text_of_vt(vt);
        let counts: Vec<usize> = rows.iter().map(|r| match_count(r, pattern)).collect();
        let total = counts.iter().sum();
        SearchCache {
            pattern: pattern.to_string(),
            rows,
            counts,
            total,
        }
    }

    // 应用一个时间戳分组后的变化,返回总出现次数是否增加
    fn update(&mut self, vt: &Vt, changed_lines: &[usize], rebuild_all: bool) -> bool {
        let old_total = self.total;
        let (_, row_count) = vt.size();
        if rebuild_all || self.rows.len() != row_count {
            self.rows = row_text_of_vt(vt);
            self.counts = self
                .rows
                .iter()
                .map(|r| match_count(r, &self.pattern))
                .collect();
            self.total = self.counts.iter().sum();
        } else {
            let mut seen = vec![false; self.rows.len()];
            for &row in changed_lines {
                if row < self.rows.len() && !seen[row] {
                    seen[row] = true;
                    let text = row_text_of_line(vt, row);
                    let new_count = match_count(&text, &self.pattern);
                    self.total = self.total - self.counts[row] + new_count;
                    self.counts[row] = new_count;
                    self.rows[row] = text;
                }
            }
        }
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

        if cache.update(&vt, &changed, rebuild_all) {
            hits.push(t);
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
        let text = format!(
            "{{\"version\":3,\"term\":{{\"cols\":20,\"rows\":4}}}}\n{}",
            events
        );
        Cast::parse(Path::new("x.cast"), &text).unwrap()
    }

    fn hits(cast: &Cast, pattern: &str) -> Vec<i64> {
        find_all_hits(&cast.events, &cast.header, pattern).unwrap()
    }

    // 穷举全屏扫描:每个时间戳组整组应用后全量计算总次数增量
    fn exhaustive_match_times(cast: &Cast, pattern: &str) -> Vec<i64> {
        let mut vt = new_vt(cast.header.cols, cast.header.rows);
        let total_count = |vt: &Vt| -> usize {
            row_text_of_vt(vt)
                .iter()
                .map(|r| match_count(r, pattern))
                .sum()
        };
        let mut idx = 0;
        // 先应用 t <= 0 的事件作为 Frame(0) 基线
        while idx < cast.events.len() && cast.events[idx].t_ms <= 0 {
            apply_event(&mut vt, &cast.events[idx], idx).unwrap();
            idx += 1;
        }
        let mut old_count = total_count(&vt);
        let mut hits = Vec::new();
        while idx < cast.events.len() {
            let t = cast.events[idx].t_ms;
            while idx < cast.events.len() && cast.events[idx].t_ms == t {
                apply_event(&mut vt, &cast.events[idx], idx).unwrap();
                idx += 1;
            }
            let new_count = total_count(&vt);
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
}
