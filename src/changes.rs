use crate::cast::{Event, Header};
use crate::replay::{apply_event, new_vt};
use avt::{Cell, Vt};

fn cursor_state(vt: &Vt) -> (usize, usize, bool) {
    let cursor = vt.cursor();
    (cursor.col, cursor.row, cursor.visible)
}

fn rows_of(vt: &Vt) -> Vec<Vec<Cell>> {
    let (_, rows) = vt.size();
    (0..rows)
        .map(|row| vt.line(row).cells().to_vec())
        .collect()
}

// 懒构建变化点:按时间戳组比较可见帧 cell、尺寸和光标
pub fn compute_change_times(events: &[Event], header: &Header) -> Result<Vec<i64>, String> {
    let mut vt = new_vt(header.cols, header.rows);
    let mut prev_cursor = cursor_state(&vt);
    let mut prev_size = vt.size();
    let mut prev_cells = rows_of(&vt);
    let mut times = Vec::new();
    let mut idx = 0;

    while idx < events.len() {
        let t_ms = events[idx].t_ms;
        let mut changed_lines = Vec::new();
        let mut rebuild_all = false;

        while idx < events.len() && events[idx].t_ms == t_ms {
            let effect = apply_event(&mut vt, &events[idx], idx)?;
            if effect.rebuild_all {
                rebuild_all = true;
            } else {
                changed_lines.extend(effect.changed_lines);
            }
            idx += 1;
        }

        let size = vt.size();
        let cursor = cursor_state(&vt);
        let mut visible_changed = false;

        if size != prev_size {
            visible_changed = true;
            rebuild_all = true;
        }
        if cursor != prev_cursor {
            visible_changed = true;
        }

        if rebuild_all || prev_cells.len() != size.1 {
            let cells = rows_of(&vt);
            if cells != prev_cells {
                visible_changed = true;
            }
            prev_cells = cells;
        } else {
            let mut seen = vec![false; prev_cells.len()];
            for &row in &changed_lines {
                if row < prev_cells.len() && !seen[row] {
                    seen[row] = true;
                    let cells = vt.line(row).cells();
                    if cells != prev_cells[row].as_slice() {
                        visible_changed = true;
                        prev_cells[row] = cells.to_vec();
                    }
                }
            }
        }

        if visible_changed {
            times.push(t_ms);
        }
        prev_size = size;
        prev_cursor = cursor;
    }

    Ok(times)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cast::Cast;
    use std::path::Path;

    fn parse(cols: usize, rows: usize, events: &str) -> Cast {
        let text = format!(
            "{{\"version\":3,\"term\":{{\"cols\":{},\"rows\":{}}}}}\n{}",
            cols, rows, events
        );
        Cast::parse(Path::new("x.cast"), &text).unwrap()
    }

    // 暴力对比参考实现:每个时间戳组前后比较完整可见状态
    fn brute_change_times(cast: &Cast) -> Vec<i64> {
        let mut vt = new_vt(cast.header.cols, cast.header.rows);
        let mut times = Vec::new();
        let mut idx = 0;
        while idx < cast.events.len() {
            let t = cast.events[idx].t_ms;
            let before_size = vt.size();
            let before_cursor = cursor_state(&vt);
            let before_rows = rows_of(&vt);
            while idx < cast.events.len() && cast.events[idx].t_ms == t {
                apply_event(&mut vt, &cast.events[idx], idx).unwrap();
                idx += 1;
            }
            if vt.size() != before_size
                || cursor_state(&vt) != before_cursor
                || rows_of(&vt) != before_rows
            {
                times.push(t);
            }
        }
        times
    }

    #[test]
    fn ignores_mode_only_sgr_and_control_codes() {
        let cast = parse(
            20,
            4,
            concat!(
                "[0, \"o\", \"A\"]\n",
                // 纯 SGR 改当前 pen 但不打印,无可见变化
                "[0.1, \"o\", \"\\u001b[31m\"]\n",
                // i/m/x 和未知 code 无可见变化
                "[0.1, \"i\", \"abc\"]\n",
                "[0.1, \"m\", \"marker\"]\n",
                "[0.1, \"x\", \"0\"]\n",
                "[0.1, \"zz\", \"data\"]\n",
                // 只改不可见模式
                "[0.1, \"o\", \"\\u001b[?2004h\"]\n",
                // 隐藏光标是可见光标状态变化
                "[0.1, \"o\", \"\\u001b[?25l\"]\n",
            ),
        );
        let times = compute_change_times(&cast.events, &cast.header).unwrap();
        assert_eq!(times, vec![0, 700]);
        assert_eq!(times, brute_change_times(&cast));
    }

    #[test]
    fn detects_cell_pen_cursor_resize_and_same_timestamp_groups() {
        let cast = parse(
            10,
            3,
            concat!(
                // t=0 输出
                "[0, \"o\", \"ab\"]\n",
                // t=100 同时间戳:先写 X 再恢复原画面与光标,组结束后不可见 -> 不算变化
                "[0.1, \"o\", \"X\"]\n",
                "[0, \"o\", \"\\r\\u001b[0mab\\u001b[K\"]\n",
                // t=200 光标移动(无 cell 变化)
                "[0.1, \"o\", \"\\u001b[2;3H\"]\n",
                // t=300 同字符但换颜色 pen 变化
                "[0.1, \"o\", \"\\u001b[1;1H\\u001b[31ma\"]\n",
                // t=400 resize
                "[0.1, \"r\", \"6x2\"]\n",
                // t=500 纯 SGR 参数序列,不打印
                "[0.1, \"o\", \"\\u001b[4;38;5;208m\"]\n",
                // t=600 同时间戳多事件产生可见文本
                "[0.1, \"o\", \"HE\"]\n",
                "[0, \"o\", \"LLO\"]\n",
            ),
        );
        let times = compute_change_times(&cast.events, &cast.header).unwrap();
        assert_eq!(times, vec![0, 200, 300, 400, 600]);
        assert_eq!(times, brute_change_times(&cast));
    }

    #[test]
    fn idle_gap_changes_only_at_output() {
        let cast = parse(
            20,
            4,
            concat!(
                "[1.0, \"o\", \"start\"]\n",
                "[4.0, \"o\", \"end\"]\n",
                "[4.0, \"x\", \"0\"]\n",
                "[1.0, \"m\", \"mark\"]\n",
            ),
        );
        let times = compute_change_times(&cast.events, &cast.header).unwrap();
        assert_eq!(times, vec![1000, 5000]);
        assert_eq!(times, brute_change_times(&cast));
    }
}
