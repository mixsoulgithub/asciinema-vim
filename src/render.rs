use crate::complete::PopupLine;
use crate::prompt::format_prompt_line;
use crate::search;
use avt::{Color, Pen, Vt};
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::queue;
use crossterm::style::Print;
use crossterm::terminal::{Clear, ClearType};
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
struct GridCell {
    ch: char,
    // width 为 0 表示宽字符尾格,只参与 diff 不实际输出
    width: u8,
    pen: Pen,
}

impl Default for GridCell {
    fn default() -> Self {
        GridCell {
            ch: ' ',
            width: 1,
            pen: Pen::default(),
        }
    }
}

struct Layout {
    host_cols: usize,
    host_rows: usize,
    vt_cols: usize,
    vt_rows: usize,
}

pub struct Renderer {
    prev_grid: Vec<GridCell>,
    prev_cols: usize,
    prev_rows: usize,
    prev_layout: Option<Layout>,
    prev_bottom: Option<String>,
    prev_cursor: Option<(usize, usize)>,
}

impl Renderer {
    pub fn new() -> Renderer {
        Renderer {
            prev_grid: Vec::new(),
            prev_cols: 0,
            prev_rows: 0,
            prev_layout: None,
            prev_bottom: None,
            prev_cursor: None,
        }
    }

    // 每帧调用,只输出变化的 run、底栏和光标状态
    pub fn render<W: Write>(
        &mut self,
        out: &mut W,
        vt: &Vt,
        host_cols: usize,
        host_rows: usize,
        path: &Path,
        gap_label: &str,
        current_ms: i64,
        total_ms: i64,
        command: Option<&str>,
        search: Option<&str>,
        search_info: Option<(Option<usize>, usize)>,
        pending_count: u32,
        visual: Option<(i64, i64, i64)>,
        message: Option<&str>,
        status: Option<&str>,
        popup: Option<&[PopupLine]>,
        highlight: Option<&str>,
    ) -> std::io::Result<()> {
        let (vt_cols, vt_rows) = vt.size();
        let layout_changed = match &self.prev_layout {
            Some(l) => {
                l.host_cols != host_cols
                    || l.host_rows != host_rows
                    || l.vt_cols != vt_cols
                    || l.vt_rows != vt_rows
            }
            None => true,
        };

        if layout_changed {
            // 尺寸变化后清空整个宿主屏幕,避免旧内容残留
            queue!(out, MoveTo(0, 0), Clear(ClearType::All))?;
            self.prev_grid.clear();
            self.prev_cols = 0;
            self.prev_rows = 0;
            self.prev_bottom = None;
            self.prev_cursor = None;
            self.prev_layout = Some(Layout {
                host_cols,
                host_rows,
                vt_cols,
                vt_rows,
            });
        }

        let bottom_row = host_rows.saturating_sub(1);
        let area_rows = vt_rows.min(bottom_row);
        let area_cols = vt_cols.min(host_cols);
        let canvas_rows = bottom_row;
        let canvas_cols = host_cols;

        let mut new_grid = vec![GridCell::default(); canvas_cols * canvas_rows];
        let fill_rows = vt_rows.min(canvas_rows);
        let fill_cols = vt_cols.min(canvas_cols);
        for row in 0..fill_rows {
            let line = vt.line(row);
            for col in 0..fill_cols {
                let cell = &line[col];
                let target = &mut new_grid[row * canvas_cols + col];
                target.ch = cell.char();
                target.width = cell.width();
                target.pen = *cell.pen();
            }
        }

        // 只对当前帧上可见的匹配做反显 toggle,不改字符和宽度
        if let Some(pattern) = highlight {
            let masks = search::highlight_masks(vt, pattern);
            let rows = fill_rows.min(masks.len());
            for row in 0..rows {
                let mask_row = &masks[row];
                let cols = fill_cols.min(mask_row.len());
                for col in 0..cols {
                    if mask_row[col] {
                        let pen = &mut new_grid[row * canvas_cols + col].pen;
                        if pen.is_inverse() {
                            pen.unset_inverse();
                        } else {
                            pen.set_inverse();
                        }
                    }
                }
            }
        }

        // 浮层最后合成,不修改录制帧状态;关闭后 grid diff 会恢复底层内容
        let mut popup_range: Option<(usize, usize)> = None;
        if let Some(lines) = popup {
            if canvas_rows > 0 && !lines.is_empty() && canvas_cols > 0 {
                let visible = lines.len().min(canvas_rows).min(8);
                let start_row = canvas_rows - visible;
                let mut inverse = Pen::default();
                inverse.set_inverse();
                for (offset, line) in lines.iter().take(visible).enumerate() {
                    let row = start_row + offset;
                    let pen = if line.selected {
                        inverse
                    } else {
                        Pen::default()
                    };
                    let mut chars = line.text.chars();
                    for col in 0..canvas_cols {
                        let ch = chars.next().unwrap_or(' ');
                        new_grid[row * canvas_cols + col] = GridCell {
                            ch,
                            width: 1,
                            pen,
                        };
                    }
                }
                popup_range = Some((start_row, visible));
            }
        }

        let size_changed =
            self.prev_cols != canvas_cols || self.prev_rows != canvas_rows || layout_changed;
        if size_changed {
            // 布局变化后重新绘制整个可用画布
            self.prev_grid = vec![GridCell::default(); canvas_cols * canvas_rows];
            self.prev_cols = canvas_cols;
            self.prev_rows = canvas_rows;
        }

        let mut wrote_frame = false;
        for row in 0..canvas_rows {
            let mut col = 0;
            while col < canvas_cols {
                let idx = row * canvas_cols + col;
                if self.prev_grid.get(idx) == Some(&new_grid[idx]) {
                    col += 1;
                    continue;
                }
                // 宽字符尾格没有独立输出,跳过以避免光标列错位
                if new_grid[idx].width == 0 {
                    col += 1;
                    continue;
                }
                // 找到相同 pen 的连续变化段,宽字符尾格不输出
                let start = col;
                let pen = new_grid[idx].pen;
                let mut end = col + 1;
                while end < canvas_cols {
                    let eidx = row * canvas_cols + end;
                    if self.prev_grid.get(eidx) == Some(&new_grid[eidx])
                        || new_grid[eidx].pen != pen
                    {
                        break;
                    }
                    end += 1;
                }

                queue!(out, MoveTo(start as u16, row as u16))?;
                write_sgr(out, &pen)?;
                for c in start..end {
                    let cell = &new_grid[row * canvas_cols + c];
                    if cell.width == 0 {
                        continue;
                    }
                    queue!(out, Print(cell.ch))?;
                }
                wrote_frame = true;
                col = end;
            }
        }

        if wrote_frame || size_changed {
            // 末尾重置 SGR,防止影响底栏
            queue!(out, Print("\x1b[0m"))?;
        }

        self.prev_grid = new_grid;

        // 底栏固定占用宿主最后一行
        let bottom = match (command, search, visual, message, status) {
            (Some(cmd), _, _, _, _) => format_prompt_line(':', cmd, host_cols),
            (None, Some(query), _, _, _) => format_prompt_line('/', query, host_cols),
            (None, None, _, Some(msg), _) => format_message_line(msg, host_cols),
            (None, None, _, None, Some(status)) => format_status_line(status, host_cols),
            (None, None, Some((start_ms, end_ms, cursor_ms)), None, None) => format_visual_line(
                path,
                gap_label,
                start_ms,
                end_ms,
                cursor_ms,
                total_ms,
                host_cols,
                search_info,
                pending_count,
            ),
            (None, None, None, None, None) => format_bottom_line(
                path,
                gap_label,
                current_ms,
                total_ms,
                host_cols,
                search_info,
                pending_count,
            ),
        };
        if self.prev_bottom.as_deref() != Some(bottom.as_str()) || layout_changed {
            if host_rows > 0 {
                queue!(out, MoveTo(0, bottom_row as u16), Print("\x1b[0m"))?;
                queue!(out, Clear(ClearType::CurrentLine), Print(&bottom))?;
            }
            self.prev_bottom = Some(bottom);
        }

        // 录制光标仅在可见、落在裁剪区域内且未被浮层覆盖时显示
        let cursor = vt.cursor();
        let covered = popup_range
            .map(|(start, height)| cursor.row >= start && cursor.row < start + height)
            .unwrap_or(false);
        let cursor_target = if cursor.visible && cursor.row < area_rows && area_cols > 0 && !covered
        {
            let col = if cursor.col >= area_cols {
                area_cols - 1
            } else {
                cursor.col
            };
            Some((col, cursor.row))
        } else {
            None
        };

        if self.prev_cursor != cursor_target || layout_changed {
            if let Some((col, row)) = cursor_target {
                queue!(out, Show, MoveTo(col as u16, row as u16))?;
            } else {
                queue!(out, Hide)?;
            }
            self.prev_cursor = cursor_target;
        }

        Ok(())
    }
}

fn write_sgr<W: Write>(out: &mut W, pen: &Pen) -> std::io::Result<()> {
    let mut params: Vec<String> = Vec::new();

    if pen.is_bold() {
        params.push("1".to_string());
    }
    if pen.is_faint() {
        params.push("2".to_string());
    }
    if pen.is_italic() {
        params.push("3".to_string());
    }
    if pen.is_underline() {
        params.push("4".to_string());
    }
    if pen.is_blink() {
        params.push("5".to_string());
    }
    if pen.is_inverse() {
        params.push("7".to_string());
    }
    if pen.is_strikethrough() {
        params.push("9".to_string());
    }

    if let Some(color) = pen.foreground() {
        push_color(&mut params, color, true);
    }
    if let Some(color) = pen.background() {
        push_color(&mut params, color, false);
    }

    let sgr = if params.is_empty() {
        "\x1b[0m".to_string()
    } else {
        format!("\x1b[0;{}m", params.join(";"))
    };
    queue!(out, Print(sgr))
}

fn push_color(params: &mut Vec<String>, color: Color, fg: bool) {
    match color {
        Color::Indexed(n) if n <= 7 => {
            let base = if fg { 30 } else { 40 };
            params.push((base + n as u16).to_string());
        }
        Color::Indexed(n) if n <= 15 => {
            let base = if fg { 90 } else { 100 };
            params.push((base + (n - 8) as u16).to_string());
        }
        Color::Indexed(n) => {
            params.push(if fg { "38" } else { "48" }.to_string());
            params.push("5".to_string());
            params.push(n.to_string());
        }
        Color::RGB(rgb) => {
            params.push(if fg { "38" } else { "48" }.to_string());
            params.push("2".to_string());
            params.push(rgb.r.to_string());
            params.push(rgb.g.to_string());
            params.push(rgb.b.to_string());
        }
    }
}

fn format_bottom_line(
    path: &Path,
    gap_label: &str,
    current_ms: i64,
    total_ms: i64,
    host_cols: usize,
    search_info: Option<(Option<usize>, usize)>,
    pending_count: u32,
) -> String {
    let path_text = display_path(path);
    let cur_ms = current_ms.min(total_ms).max(0);
    let mut raw = format!(
        "{}    {}    {}/{}",
        path_text,
        gap_label,
        format_duration(cur_ms),
        format_duration(total_ms.max(0))
    );
    raw.push_str(&search_suffix(search_info));
    raw.push_str(&count_suffix(pending_count));
    raw.chars().take(host_cols).collect()
}

fn search_suffix(search_info: Option<(Option<usize>, usize)>) -> String {
    match search_info {
        Some((Some(index), total)) => format!("    [{}/{}]", index + 1, total),
        Some((None, total)) => format!("    [-/{}]", total),
        None => String::new(),
    }
}

fn count_suffix(count: u32) -> String {
    if count > 0 {
        format!("    [{}]", count)
    } else {
        String::new()
    }
}

fn format_visual_line(
    path: &Path,
    gap_label: &str,
    start_ms: i64,
    end_ms: i64,
    cursor_ms: i64,
    total_ms: i64,
    host_cols: usize,
    search_info: Option<(Option<usize>, usize)>,
    pending_count: u32,
) -> String {
    let path_text = display_path(path);
    let start = start_ms.max(0);
    let end = end_ms.max(0);
    let len_ms = (end - start).max(0);
    let cur_ms = cursor_ms.min(total_ms).max(0);
    let mut raw = format!(
        "{}    {}    [{}-{}] {}    {}/{}",
        path_text,
        gap_label,
        format_duration(start),
        format_duration(end),
        format_duration(len_ms),
        format_duration(cur_ms),
        format_duration(total_ms.max(0))
    );
    raw.push_str(&search_suffix(search_info));
    raw.push_str(&count_suffix(pending_count));
    raw.chars().take(host_cols).collect()
}

fn format_message_line(message: &str, host_cols: usize) -> String {
    let raw = format!("E: {}", message);
    raw.chars().take(host_cols).collect()
}

fn format_status_line(status: &str, host_cols: usize) -> String {
    status.chars().take(host_cols).collect()
}

fn display_path(path: &Path) -> String {
    if let Ok(home) = std::env::var("HOME") {
        let home_path = Path::new(&home);
        if let Ok(rest) = path.strip_prefix(home_path) {
            if rest.as_os_str().is_empty() {
                return "~".to_string();
            }
            return format!("~/{}", rest.display());
        }
    }
    path.display().to_string()
}

pub fn format_duration(ms: i64) -> String {
    let total_ms = ms.max(0);
    let mut rem = total_ms;
    let days = rem / 86_400_000;
    rem %= 86_400_000;
    let hours = rem / 3_600_000;
    rem %= 3_600_000;
    let minutes = rem / 60_000;
    rem %= 60_000;

    let mut out = String::new();
    if days > 0 {
        out.push_str(&format!("{}d", days));
    }
    if hours > 0 {
        out.push_str(&format!("{}h", hours));
    }
    if minutes > 0 {
        out.push_str(&format!("{}m", minutes));
    }
    if rem > 0 || out.is_empty() {
        let secs = rem / 1000;
        let millis = rem % 1000;
        out.push_str(&format!("{}.{:03}s", secs, millis));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_formatting_examples() {
        assert_eq!(format_duration(0), "0.000s");
        assert_eq!(format_duration(10), "0.010s");
        assert_eq!(format_duration(1000), "1.000s");
        assert_eq!(format_duration(11123), "11.123s");
        assert_eq!(format_duration(60_000), "1m");
        assert_eq!(format_duration(65_000), "1m5.000s");
        assert_eq!(format_duration(3_605_000), "1h5.000s");
        assert_eq!(format_duration(3_723_456), "1h2m3.456s");
        assert_eq!(format_duration(90_061_000), "1d1h1m1.000s");
        assert_eq!(format_duration(2_592_000_000), "30d");
        assert_eq!(format_duration(2_595_723_456), "30d1h2m3.456s");
        assert_eq!(format_duration(-50), "0.000s");
    }

    #[test]
    fn bottom_line_truncates_from_right() {
        let line = format_bottom_line(Path::new("abc.cast"), "1s", 1123, 29223, 10, None, 0);
        assert_eq!(line.chars().count(), 10);
        assert_eq!(line, "abc.cast  ");
    }

    #[test]
    fn bottom_line_format() {
        let line = format_bottom_line(Path::new("x.cast"), "1s", 11123, 29223, 80, None, 0);
        assert_eq!(line, "x.cast    1s    11.123s/29.223s");
        let line = format_bottom_line(Path::new("x.cast"), "0.01s", 0, 5000, 80, None, 0);
        assert_eq!(line, "x.cast    0.01s    0.000s/5.000s");
        let line = format_bottom_line(Path::new("x.cast"), "1d", 0, 5000, 80, None, 0);
        assert_eq!(line, "x.cast    1d    0.000s/5.000s");
        let line = format_bottom_line(
            Path::new("x.cast"),
            "1m",
            3_723_456,
            2_595_723_456,
            100,
            None,
            0,
        );
        assert_eq!(line, "x.cast    1m    1h2m3.456s/30d1h2m3.456s");
    }

    #[test]
    fn bottom_line_shows_search_hits() {
        let line = format_bottom_line(
            Path::new("x.cast"),
            "1s",
            1000,
            5000,
            80,
            Some((Some(1), 3)),
            0,
        );
        assert_eq!(line, "x.cast    1s    1.000s/5.000s    [2/3]");
        let line = format_bottom_line(
            Path::new("x.cast"),
            "1s",
            2000,
            5000,
            80,
            Some((None, 3)),
            0,
        );
        assert_eq!(line, "x.cast    1s    2.000s/5.000s    [-/3]");
    }

    #[test]
    fn bottom_line_shows_pending_count() {
        let line = format_bottom_line(Path::new("x.cast"), "1s", 0, 5000, 80, None, 5);
        assert_eq!(line, "x.cast    1s    0.000s/5.000s    [5]");
        let line = format_bottom_line(
            Path::new("x.cast"),
            "1s",
            1000,
            5000,
            80,
            Some((Some(0), 3)),
            12,
        );
        assert_eq!(line, "x.cast    1s    1.000s/5.000s    [1/3]    [12]");
    }

    #[test]
    fn visual_line_format() {
        let line = format_visual_line(
            Path::new("x.cast"),
            "0.1s",
            1000,
            2500,
            2500,
            5000,
            80,
            None,
            0,
        );
        assert_eq!(
            line,
            "x.cast    0.1s    [1.000s-2.500s] 1.500s    2.500s/5.000s"
        );
        let line = format_visual_line(
            Path::new("x.cast"),
            "1s",
            0,
            1000,
            1000,
            5000,
            80,
            None,
            3,
        );
        assert_eq!(
            line,
            "x.cast    1s    [0.000s-1.000s] 1.000s    1.000s/5.000s    [3]"
        );
    }

    #[test]
    fn visual_line_truncates_from_right() {
        let line = format_visual_line(
            Path::new("x.cast"),
            "1s",
            0,
            1000,
            1000,
            5000,
            20,
            None,
            0,
        );
        assert_eq!(line.chars().count(), 20);
    }

    #[test]
    fn message_line_format_and_truncate() {
        assert_eq!(format_message_line("unknown command", 80), "E: unknown command");
        let line = format_message_line("save failed: permission denied", 12);
        assert_eq!(line, "E: save fail");
        assert_eq!(
            format_status_line("smart_seek = off", 80),
            "smart_seek = off"
        );
        assert_eq!(
            format_status_line("smart_seek = on    smart_seek_margin = 0.001s", 14),
            "smart_seek = o"
        );
    }

    #[test]
    fn popup_overlay_renders_and_restores_underlying_frame() {
        let mut vt = Vt::builder()
            .size(12, 3)
            .scrollback_limit(0)
            .build();
        vt.feed_str("AAAA\r\nBBBB\r\nCCCC");
        let dump_before = vt.dump();
        let mut renderer = Renderer::new();
        let mut out = Vec::new();

        // 建立底层画面
        renderer
            .render(
                &mut out,
                &vt,
                12,
                4,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        assert!(String::from_utf8_lossy(&out).contains("AAAA"));

        out.clear();
        let popup = vec![
            PopupLine {
                text: "gap-up    Move gap up".to_string(),
                selected: true,
            },
            PopupLine {
                text: "detail line".to_string(),
                selected: false,
            },
        ];
        renderer
            .render(
                &mut out,
                &vt,
                12,
                4,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                Some(&popup),
                None,
            )
            .unwrap();
        let rendered = String::from_utf8_lossy(&out);
        assert!(rendered.contains("gap-up"));
        assert!(rendered.contains("detail"));
        assert!(rendered.contains("\x1b[0;7m"));
        assert_eq!(vt.dump(), dump_before);

        // 关闭浮层后恢复底层内容
        out.clear();
        renderer
            .render(
                &mut out,
                &vt,
                12,
                4,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let restored = String::from_utf8_lossy(&out);
        assert!(restored.contains("BBBB") || restored.contains("CCCC"));
        assert_eq!(vt.dump(), dump_before);

        // 宿主行数不足时隐藏浮层,不崩溃
        out.clear();
        renderer
            .render(
                &mut out,
                &vt,
                12,
                1,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                Some(&popup),
                None,
            )
            .unwrap();
        assert!(!String::from_utf8_lossy(&out).contains("gap-up"));
    }

    #[test]
    fn highlight_toggles_inverse_and_restores_after_diff() {
        let mut vt = Vt::builder()
            .size(10, 2)
            .scrollback_limit(0)
            .build();
        vt.feed_str("AB\x1b[7mC\x1b[0m");
        let dump_before = vt.dump();
        let mut renderer = Renderer::new();
        let mut out = Vec::new();

        renderer
            .render(
                &mut out,
                &vt,
                10,
                3,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let baseline_bottom = renderer.prev_bottom.clone();
        let original_pens: Vec<Pen> = renderer.prev_grid[..3].iter().map(|c| c.pen).collect();
        assert!(!original_pens[0].is_inverse());
        assert!(!original_pens[1].is_inverse());
        assert!(original_pens[2].is_inverse());
        let original_chars: Vec<char> = renderer.prev_grid[..3].iter().map(|c| c.ch).collect();
        let original_widths: Vec<u8> = renderer.prev_grid[..3].iter().map(|c| c.width).collect();

        // 高亮时普通 cell 反显,原本反显的 cell 翻转为非反显
        out.clear();
        renderer
            .render(
                &mut out,
                &vt,
                10,
                3,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                Some("ABC"),
            )
            .unwrap();
        assert!(renderer.prev_grid[0].pen.is_inverse());
        assert!(renderer.prev_grid[1].pen.is_inverse());
        assert!(!renderer.prev_grid[2].pen.is_inverse());
        assert_eq!(
            renderer.prev_grid[..3]
                .iter()
                .map(|c| c.ch)
                .collect::<Vec<_>>(),
            original_chars
        );
        assert_eq!(
            renderer.prev_grid[..3]
                .iter()
                .map(|c| c.width)
                .collect::<Vec<_>>(),
            original_widths
        );
        assert_eq!(renderer.prev_bottom, baseline_bottom);
        assert_eq!(vt.dump(), dump_before);

        // 取消高亮后 diff 重绘恢复原 pen 和字符
        out.clear();
        renderer
            .render(
                &mut out,
                &vt,
                10,
                3,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            renderer.prev_grid[..3]
                .iter()
                .map(|c| c.pen)
                .collect::<Vec<_>>(),
            original_pens
        );
        let restored = String::from_utf8_lossy(&out);
        assert!(restored.contains("AB"));
        assert!(restored.contains('C'));
        assert_eq!(renderer.prev_bottom, baseline_bottom);
        assert_eq!(vt.dump(), dump_before);
    }

    #[test]
    fn highlight_is_covered_by_popup_pen() {
        let mut vt = Vt::builder()
            .size(12, 3)
            .scrollback_limit(0)
            .build();
        vt.feed_str("AAAA\r\nBBBB\r\nCCCC");
        let dump_before = vt.dump();
        let mut renderer = Renderer::new();
        let mut out = Vec::new();
        let popup = vec![PopupLine {
            text: "popup".to_string(),
            selected: false,
        }];

        renderer
            .render(
                &mut out,
                &vt,
                12,
                4,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                Some(&popup),
                Some("CCCC"),
            )
            .unwrap();
        // 浮层覆盖最后一行,覆盖区域使用浮层 pen(default 非反显)
        let row2 = 2 * 12;
        for col in 0..12 {
            assert!(!renderer.prev_grid[row2 + col].pen.is_inverse());
        }
        assert_eq!(renderer.prev_grid[row2].ch, 'p');
        assert_eq!(vt.dump(), dump_before);
    }
}
