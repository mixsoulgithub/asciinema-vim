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
        gap_seconds: f64,
        current_ms: i64,
        total_ms: i64,
        command: Option<&str>,
        search: Option<&str>,
        search_info: Option<(Option<usize>, usize)>,
        visual: Option<(i64, i64, i64)>,
        message: Option<&str>,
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

        let mut new_grid = vec![GridCell::default(); area_cols * area_rows];
        for row in 0..area_rows {
            let line = vt.line(row);
            for col in 0..area_cols {
                let cell = &line[col];
                let target = &mut new_grid[row * area_cols + col];
                target.ch = cell.char();
                target.width = cell.width();
                target.pen = *cell.pen();
            }
        }

        let size_changed =
            self.prev_cols != area_cols || self.prev_rows != area_rows || layout_changed;
        if size_changed {
            // 布局变化后重新绘制整个录制区域
            self.prev_grid = vec![GridCell::default(); area_cols * area_rows];
            self.prev_cols = area_cols;
            self.prev_rows = area_rows;
        }

        let mut wrote_frame = false;
        for row in 0..area_rows {
            let mut col = 0;
            while col < area_cols {
                let idx = row * area_cols + col;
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
                while end < area_cols {
                    let eidx = row * area_cols + end;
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
                    let cell = &new_grid[row * area_cols + c];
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
        let bottom = match (command, search, visual, message) {
            (Some(cmd), _, _, _) => format!(":{}", cmd).chars().take(host_cols).collect::<String>(),
            (None, Some(query), _, _) => format!("/{}", query)
                .chars()
                .take(host_cols)
                .collect::<String>(),
            (None, None, _, Some(msg)) => format_message_line(msg, host_cols),
            (None, None, Some((start_ms, end_ms, cursor_ms)), _) => format_visual_line(
                path,
                gap_seconds,
                start_ms,
                end_ms,
                cursor_ms,
                total_ms,
                host_cols,
                search_info,
            ),
            (None, None, None, None) => format_bottom_line(
                path,
                gap_seconds,
                current_ms,
                total_ms,
                host_cols,
                search_info,
            ),
        };
        if self.prev_bottom.as_deref() != Some(bottom.as_str()) || layout_changed {
            if host_rows > 0 {
                queue!(out, MoveTo(0, bottom_row as u16), Print("\x1b[0m"))?;
                queue!(out, Clear(ClearType::CurrentLine), Print(&bottom))?;
            }
            self.prev_bottom = Some(bottom);
        }

        // 录制光标仅在可见且落在裁剪区域内时显示
        let cursor = vt.cursor();
        let cursor_target = if cursor.visible && cursor.row < area_rows && area_cols > 0 {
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
    gap_seconds: f64,
    current_ms: i64,
    total_ms: i64,
    host_cols: usize,
    search_info: Option<(Option<usize>, usize)>,
) -> String {
    let path_text = display_path(path);
    let cur_ms = current_ms.min(total_ms).max(0);
    let mut raw = format!(
        "{}    {}    {:.3}s/{:.3}s",
        path_text,
        format_gap(gap_seconds),
        cur_ms as f64 / 1000.0,
        total_ms as f64 / 1000.0
    );
    raw.push_str(&search_suffix(search_info));
    raw.chars().take(host_cols).collect()
}

fn search_suffix(search_info: Option<(Option<usize>, usize)>) -> String {
    match search_info {
        Some((Some(index), total)) => format!("    [{}/{}]", index + 1, total),
        Some((None, total)) => format!("    [-/{}]", total),
        None => String::new(),
    }
}

fn format_visual_line(
    path: &Path,
    gap_seconds: f64,
    start_ms: i64,
    end_ms: i64,
    cursor_ms: i64,
    total_ms: i64,
    host_cols: usize,
    search_info: Option<(Option<usize>, usize)>,
) -> String {
    let path_text = display_path(path);
    let len_ms = (end_ms - start_ms).max(0);
    let cur_ms = cursor_ms.min(total_ms).max(0);
    let mut raw = format!(
        "{}    {}    [{:.3}s-{:.3}s] {:.3}s    {:.3}s/{:.3}s",
        path_text,
        format_gap(gap_seconds),
        start_ms as f64 / 1000.0,
        end_ms as f64 / 1000.0,
        len_ms as f64 / 1000.0,
        cur_ms as f64 / 1000.0,
        total_ms as f64 / 1000.0
    );
    raw.push_str(&search_suffix(search_info));
    raw.chars().take(host_cols).collect()
}

fn format_message_line(message: &str, host_cols: usize) -> String {
    let raw = format!("E: {}", message);
    raw.chars().take(host_cols).collect()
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

pub fn format_gap(seconds: f64) -> String {
    if seconds.fract() == 0.0 {
        format!("{}s", seconds as i64)
    } else {
        format!("{}s", seconds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gap_formatting() {
        assert_eq!(format_gap(1.0), "1s");
        assert_eq!(format_gap(2.0), "2s");
        assert_eq!(format_gap(0.5), "0.5s");
        assert_eq!(format_gap(0.125), "0.125s");
    }

    #[test]
    fn bottom_line_truncates_from_right() {
        let line = format_bottom_line(Path::new("abc.cast"), 1.0, 1123, 29223, 10, None);
        assert_eq!(line.chars().count(), 10);
        assert_eq!(line, "abc.cast  ");
    }

    #[test]
    fn bottom_line_format() {
        let line = format_bottom_line(Path::new("x.cast"), 1.0, 11123, 29223, 80, None);
        assert_eq!(line, "x.cast    1s    11.123s/29.223s");
    }

    #[test]
    fn bottom_line_shows_search_hits() {
        let line = format_bottom_line(
            Path::new("x.cast"),
            1.0,
            1000,
            5000,
            80,
            Some((Some(1), 3)),
        );
        assert_eq!(line, "x.cast    1s    1.000s/5.000s    [2/3]");
        let line = format_bottom_line(Path::new("x.cast"), 1.0, 2000, 5000, 80, Some((None, 3)));
        assert_eq!(line, "x.cast    1s    2.000s/5.000s    [-/3]");
    }

    #[test]
    fn visual_line_format() {
        let line = format_visual_line(
            Path::new("x.cast"),
            0.5,
            1000,
            2500,
            2500,
            5000,
            80,
            None,
        );
        assert_eq!(
            line,
            "x.cast    0.5s    [1.000s-2.500s] 1.500s    2.500s/5.000s"
        );
    }

    #[test]
    fn visual_line_truncates_from_right() {
        let line = format_visual_line(
            Path::new("x.cast"),
            1.0,
            0,
            1000,
            1000,
            5000,
            20,
            None,
        );
        assert_eq!(line.chars().count(), 20);
    }

    #[test]
    fn message_line_format_and_truncate() {
        assert_eq!(format_message_line("unknown command", 80), "E: unknown command");
        let line = format_message_line("save failed: permission denied", 12);
        assert_eq!(line, "E: save fail");
    }
}
