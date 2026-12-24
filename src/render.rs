use crate::complete::PopupLine;
use crate::media::crop::{CellRect, CropOverlay};
use crate::prompt::format_prompt_line;
use crate::search;
use avt::{Color, Pen, Vt};
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::queue;
use crossterm::style::Print;
use crossterm::terminal::{Clear, ClearType};
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BarCell {
    Kept,
    Gap,
    Visual,
    Marker,
}

#[derive(Debug, Clone, Copy)]
struct BarSpan {
    start_ms: i64,
    end_ms: i64,
    col: usize,
    cols: usize,
    kind: BarCell,
}

pub(crate) fn canvas_rows_for_layout(host_rows: usize, hud_active: bool) -> usize {
    if hud_active && host_rows >= 4 {
        host_rows - 3
    } else if host_rows >= 3 {
        host_rows - 2
    } else {
        host_rows.saturating_sub(1)
    }
}

// 小终端在画布内居中;两轴独立计算,奇数差向下取整(偏移取小值,靠左上)
pub(crate) fn canvas_origin(
    vt_cols: usize,
    vt_rows: usize,
    host_cols: usize,
    canvas_rows: usize,
) -> (usize, usize) {
    let x_off = if vt_cols < host_cols {
        (host_cols - vt_cols) / 2
    } else {
        0
    };
    let y_off = if vt_rows < canvas_rows {
        (canvas_rows - vt_rows) / 2
    } else {
        0
    };
    (x_off, y_off)
}

struct Layout {
    host_cols: usize,
    host_rows: usize,
    vt_cols: usize,
    vt_rows: usize,
    hud_active: bool,
}

pub struct Renderer {
    prev_grid: Vec<GridCell>,
    prev_cols: usize,
    prev_rows: usize,
    prev_layout: Option<Layout>,
    prev_bottom: Option<String>,
    prev_hud: Option<String>,
    prev_timeline: Vec<BarCell>,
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
            prev_hud: None,
            prev_timeline: Vec::new(),
            prev_cursor: None,
        }
    }

    pub fn invalidate(&mut self) {
        self.prev_grid.clear();
        self.prev_cols = 0;
        self.prev_rows = 0;
        self.prev_layout = None;
        self.prev_bottom = None;
        self.prev_hud = None;
        self.prev_timeline.clear();
        self.prev_cursor = None;
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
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
        gaps: &[(i64, i64)],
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
        self.render_view(
            out,
            vt,
            host_cols,
            host_rows,
            path,
            gap_label,
            current_ms,
            total_ms,
            gaps,
            command,
            search,
            search_info,
            pending_count,
            visual,
            message,
            status,
            popup,
            highlight,
            None,
            None,
            CropOverlay::default(),
        )
    }

    // 每帧调用,只输出变化的 run、底栏、HUD、时间线和光标状态
    #[allow(clippy::too_many_arguments)]
    pub fn render_view<W: Write>(
        &mut self,
        out: &mut W,
        vt: &Vt,
        host_cols: usize,
        host_rows: usize,
        path: &Path,
        gap_label: &str,
        current_ms: i64,
        total_ms: i64,
        gaps: &[(i64, i64)],
        command: Option<&str>,
        search: Option<&str>,
        search_info: Option<(Option<usize>, usize)>,
        pending_count: u32,
        visual: Option<(i64, i64, i64)>,
        message: Option<&str>,
        status: Option<&str>,
        popup: Option<&[PopupLine]>,
        highlight: Option<&str>,
        speed_label: Option<&str>,
        hud: Option<&str>,
        crop: CropOverlay,
    ) -> std::io::Result<()> {
        let (vt_cols, vt_rows) = vt.size();
        let hud_active = hud.is_some() && host_rows >= 4;
        let layout_changed = match &self.prev_layout {
            Some(l) => {
                l.host_cols != host_cols
                    || l.host_rows != host_rows
                    || l.vt_cols != vt_cols
                    || l.vt_rows != vt_rows
                    || l.hud_active != hud_active
            }
            None => true,
        };

        if layout_changed {
            // 尺寸或 HUD 行显示变化后清空整个宿主屏幕,避免旧内容残留
            queue!(out, MoveTo(0, 0), Clear(ClearType::All))?;
            self.prev_grid.clear();
            self.prev_cols = 0;
            self.prev_rows = 0;
            self.prev_bottom = None;
            self.prev_hud = None;
            self.prev_timeline.clear();
            self.prev_cursor = None;
            self.prev_layout = Some(Layout {
                host_cols,
                host_rows,
                vt_cols,
                vt_rows,
                hud_active,
            });
        }

        let (bottom_row, hud_row, timeline_row, canvas_rows, area_rows) = if hud_active {
            // HUD 位于时间线栏与底栏之间,底栏仍在最后一行
            let bottom = host_rows - 1;
            let hud_row = Some(host_rows - 2);
            let timeline = Some(host_rows - 3);
            let canvas = host_rows - 3;
            (bottom, hud_row, timeline, canvas, vt_rows.min(canvas))
        } else if host_rows >= 3 {
            let bottom = host_rows - 2;
            let canvas = host_rows - 2;
            (
                bottom,
                None,
                Some(host_rows - 1),
                canvas,
                vt_rows.min(canvas),
            )
        } else {
            let bottom = host_rows.saturating_sub(1);
            (bottom, None, None, bottom, vt_rows.min(bottom))
        };
        let area_cols = vt_cols.min(host_cols);
        let canvas_cols = host_cols;
        let (x_off, y_off) = canvas_origin(vt_cols, vt_rows, host_cols, canvas_rows);

        let mut new_grid = vec![GridCell::default(); canvas_cols * canvas_rows];
        let fill_rows = vt_rows.min(canvas_rows);
        let fill_cols = vt_cols.min(canvas_cols);
        for row in 0..fill_rows {
            let line = vt.line(row);
            for col in 0..fill_cols {
                let cell = &line[col];
                let target = &mut new_grid[(y_off + row) * canvas_cols + (x_off + col)];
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
                        let pen = &mut new_grid[(y_off + row) * canvas_cols + (x_off + col)].pen;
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
                        new_grid[row * canvas_cols + col] = GridCell { ch, width: 1, pen };
                    }
                }
                popup_range = Some((start_row, visible));
            }
        }

        // 裁剪框叠加层位于最上层,只改当前 UI 网格,不修改录制帧状态
        apply_crop_overlay(
            &mut new_grid,
            canvas_cols,
            canvas_rows,
            x_off,
            y_off,
            fill_cols,
            fill_rows,
            crop,
        );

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
        let crop_info = crop_footer(crop);
        let bottom = match (command, search, visual, message, status) {
            (Some(cmd), _, _, _, _) => format_prompt_line(':', cmd, host_cols),
            (None, Some(query), _, _, _) => format_prompt_line('/', query, host_cols),
            (None, None, _, Some(msg), _) => format_message_line(msg, host_cols),
            (None, None, _, None, Some(status)) => {
                format_status_line_with_extra(status, host_cols, crop_info.as_deref())
            }
            (None, None, Some((start_ms, end_ms, cursor_ms)), None, None) => {
                format_visual_line_with_speed(
                    path,
                    gap_label,
                    start_ms,
                    end_ms,
                    cursor_ms,
                    total_ms,
                    host_cols,
                    search_info,
                    pending_count,
                    speed_label,
                    crop_info.as_deref(),
                )
            }
            (None, None, None, None, None) => format_bottom_line_with_speed(
                path,
                gap_label,
                current_ms,
                total_ms,
                host_cols,
                search_info,
                pending_count,
                speed_label,
                crop_info.as_deref(),
            ),
        };
        if self.prev_bottom.as_deref() != Some(bottom.as_str()) || layout_changed {
            if host_rows > 0 {
                queue!(out, MoveTo(0, bottom_row as u16), Print("\x1b[0m"))?;
                queue!(out, Clear(ClearType::CurrentLine), Print(&bottom))?;
            }
            self.prev_bottom = Some(bottom);
        }

        if let (Some(row), Some(line)) = (hud_row, hud) {
            let text: String = line.chars().take(host_cols).collect();
            if self.prev_hud.as_deref() != Some(text.as_str()) || layout_changed {
                queue!(out, MoveTo(0, row as u16), Print("\x1b[0m"))?;
                queue!(out, Clear(ClearType::CurrentLine), Print(&text))?;
                self.prev_hud = Some(text);
            }
        } else if hud_row.is_none() {
            self.prev_hud = None;
        }

        if let Some(row) = timeline_row {
            let cells = timeline_bar_cells(
                host_cols,
                total_ms,
                gaps,
                visual.map(|(start_ms, end_ms, _)| (start_ms, end_ms)),
                current_ms,
            );
            if self.prev_timeline.len() != host_cols || layout_changed {
                self.prev_timeline = vec![BarCell::Kept; host_cols];
            }
            let mut col = 0usize;
            let mut wrote_bar = false;
            while col < host_cols {
                if self.prev_timeline.get(col) == Some(&cells[col]) {
                    col += 1;
                    continue;
                }
                let start = col;
                let kind = cells[col];
                let mut end = col + 1;
                while end < host_cols
                    && self.prev_timeline.get(end) != Some(&cells[end])
                    && cells[end] == kind
                {
                    end += 1;
                }
                queue!(out, MoveTo(start as u16, row as u16), Print(bar_sgr(kind)))?;
                for _ in start..end {
                    queue!(out, Print(' '))?;
                }
                wrote_bar = true;
                col = end;
            }
            if wrote_bar {
                queue!(out, Print("\x1b[0m"))?;
            }
            self.prev_timeline = cells;
        } else {
            self.prev_timeline.clear();
        }

        // 录制光标仅在可见、落在裁剪区域内且未被浮层覆盖时显示
        let cursor = vt.cursor();
        let cursor_host_row = y_off + cursor.row;
        let covered = popup_range
            .map(|(start, height)| {
                cursor_host_row >= start && cursor_host_row < start + height
            })
            .unwrap_or(false);
        let cursor_target = if cursor.visible && cursor.row < area_rows && area_cols > 0 && !covered
        {
            let col = if cursor.col >= area_cols {
                area_cols - 1
            } else {
                cursor.col
            };
            Some((x_off + col, cursor_host_row))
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

fn crop_footer(crop: CropOverlay) -> Option<String> {
    let (col, row) = crop.cursor?;
    let mut text = format!("crop ({},{})", col, row);
    if let Some(candidate) = crop.candidate {
        text.push_str(&format!(" {}x{}", candidate.cols, candidate.rows));
    } else if let Some(active) = crop.active {
        text.push_str(&format!(" active {}x{}", active.cols, active.rows));
    }
    Some(text)
}

fn apply_crop_overlay(
    grid: &mut [GridCell],
    canvas_cols: usize,
    canvas_rows: usize,
    x_off: usize,
    y_off: usize,
    clip_cols: usize,
    clip_rows: usize,
    crop: CropOverlay,
) {
    if canvas_cols == 0 || canvas_rows == 0 || clip_cols == 0 || clip_rows == 0 {
        return;
    }
    if let Some(rect) = crop.active {
        apply_crop_rect(
            grid,
            canvas_cols,
            canvas_rows,
            x_off,
            y_off,
            clip_cols,
            clip_rows,
            rect,
            false,
        );
    }
    if let Some(rect) = crop.candidate {
        apply_crop_rect(
            grid,
            canvas_cols,
            canvas_rows,
            x_off,
            y_off,
            clip_cols,
            clip_rows,
            rect,
            true,
        );
    }
    if let Some((col, row)) = crop.cursor {
        if col < clip_cols && row < clip_rows {
            let host_col = x_off + col;
            let host_row = y_off + row;
            if host_col < canvas_cols && host_row < canvas_rows {
                let cell = &mut grid[host_row * canvas_cols + host_col];
                cell.pen.set_inverse();
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_crop_rect(
    grid: &mut [GridCell],
    canvas_cols: usize,
    canvas_rows: usize,
    x_off: usize,
    y_off: usize,
    clip_cols: usize,
    clip_rows: usize,
    rect: CellRect,
    double: bool,
) {
    if rect.cols == 0 || rect.rows == 0 {
        return;
    }
    let local_col_end = rect.right().min(clip_cols);
    let local_row_end = rect.bottom().min(clip_rows);
    if rect.col >= local_col_end || rect.row >= local_row_end {
        return;
    }
    let col_start = x_off + rect.col;
    let col_end = (x_off + local_col_end).min(canvas_cols);
    let row_start = y_off + rect.row;
    let row_end = (y_off + local_row_end).min(canvas_rows);
    if col_start >= col_end || row_start >= row_end {
        return;
    }
    let mut pen = Pen::default();
    pen.set_inverse();
    for host_row in row_start..row_end {
        let row = host_row - y_off;
        for host_col in col_start..col_end {
            let col = host_col - x_off;
            let top = row == rect.row;
            let bottom = row + 1 == rect.bottom();
            let left = col == rect.col;
            let right = col + 1 == rect.right();
            if !(top || bottom || left || right) {
                continue;
            }
            let ch = crop_box_char(rect, row, col, double);
            grid[host_row * canvas_cols + host_col] = GridCell { ch, width: 1, pen };
        }
    }
}

fn crop_box_char(rect: CellRect, row: usize, col: usize, double: bool) -> char {
    let top = row == rect.row;
    let bottom = row + 1 == rect.bottom();
    let left = col == rect.col;
    let right = col + 1 == rect.right();
    if rect.cols == 1 && rect.rows == 1 {
        return if double { '╬' } else { '■' };
    }
    if top && left {
        return if double { '╔' } else { '┌' };
    }
    if top && right {
        return if double { '╗' } else { '┐' };
    }
    if bottom && left {
        return if double { '╚' } else { '└' };
    }
    if bottom && right {
        return if double { '╝' } else { '┘' };
    }
    if top || bottom {
        return if double { '═' } else { '─' };
    }
    if left || right {
        return if double { '║' } else { '│' };
    }
    if double {
        '╬'
    } else {
        '┼'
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

fn bar_sgr(kind: BarCell) -> &'static str {
    match kind {
        BarCell::Kept => "\x1b[0m",
        BarCell::Gap => "\x1b[0;48;5;52m",
        BarCell::Visual => "\x1b[0;48;5;62m",
        BarCell::Marker => "\x1b[0;7m",
    }
}

fn linear_col(t_ms: i64, total_ms: i64, width: usize) -> usize {
    if width == 0 || total_ms <= 0 {
        return 0;
    }
    let t = t_ms.clamp(0, total_ms) as i128;
    (((t * width as i128) / total_ms as i128) as usize).min(width - 1)
}

fn timeline_bar_cells(
    width: usize,
    total_ms: i64,
    gaps: &[(i64, i64)],
    visual: Option<(i64, i64)>,
    current_ms: i64,
) -> Vec<BarCell> {
    if width == 0 {
        return Vec::new();
    }
    let total = total_ms.max(0);
    if total == 0 {
        let mut cells = vec![BarCell::Kept; width];
        if visual.is_some() {
            cells[0] = BarCell::Visual;
        }
        cells[0] = BarCell::Marker;
        return cells;
    }

    let gap_total: i64 = gaps
        .iter()
        .map(|&(a, b)| (b - a).max(0))
        .fold(0i64, i64::saturating_add);
    let kept_total = total.saturating_sub(gap_total);
    let degraded = gaps.len() > width / 2 || gaps.len() >= width || kept_total == 0;
    let (mut cells, spans) = if degraded {
        (degraded_bar_cells(width, total, gaps), None)
    } else {
        let (cells, spans) = piecewise_bar_cells(width, total, gaps, kept_total);
        (cells, Some(spans))
    };
    let map_time = |t_ms: i64| -> usize {
        match &spans {
            Some(spans) => map_piecewise_col(t_ms, total, width, spans),
            None => linear_col(t_ms, total, width),
        }
    };

    if let Some((start_ms, end_ms)) = visual {
        let c0 = map_time(start_ms);
        let c1 = map_time(end_ms);
        let (lo, hi) = if c0 <= c1 { (c0, c1) } else { (c1, c0) };
        for cell in &mut cells[lo..=hi] {
            *cell = BarCell::Visual;
        }
    }

    let marker = map_time(current_ms);
    cells[marker] = BarCell::Marker;
    cells
}

fn degraded_bar_cells(width: usize, total_ms: i64, gaps: &[(i64, i64)]) -> Vec<BarCell> {
    let mut cells = vec![BarCell::Kept; width];
    let total = total_ms as i128;
    let width_i = width as i128;
    for col in 0..width {
        let col_start = col as i128 * total;
        let col_end = (col + 1) as i128 * total;
        for &(a, b) in gaps {
            let ga = a.clamp(0, total_ms) as i128 * width_i;
            let gb = b.clamp(0, total_ms) as i128 * width_i;
            if ga < col_end && gb > col_start {
                cells[col] = BarCell::Gap;
                break;
            }
        }
    }
    for &(a, _) in gaps {
        cells[linear_col(a, total_ms, width)] = BarCell::Gap;
    }
    cells
}

fn piecewise_bar_cells(
    width: usize,
    total_ms: i64,
    gaps: &[(i64, i64)],
    kept_total: i64,
) -> (Vec<BarCell>, Vec<BarSpan>) {
    let mut cells = vec![BarCell::Kept; width];
    let mut kept: Vec<(i64, i64)> = Vec::with_capacity(gaps.len() + 1);
    let mut prev = 0i64;
    for &(raw_a, raw_b) in gaps {
        let a = raw_a.clamp(0, total_ms);
        let b = raw_b.clamp(0, total_ms);
        if prev < a {
            kept.push((prev, a));
        }
        prev = prev.max(b);
    }
    if prev < total_ms {
        kept.push((prev, total_ms));
    }

    let remaining = width - gaps.len();
    let mut allocs = vec![0usize; kept.len()];
    let mut remainders: Vec<(i128, usize)> = Vec::with_capacity(kept.len());
    for (index, &(a, b)) in kept.iter().enumerate() {
        let num = (b - a) as i128 * remaining as i128;
        let den = kept_total as i128;
        allocs[index] = (num / den) as usize;
        remainders.push((num % den, index));
    }
    let mut extra = remaining - allocs.iter().sum::<usize>();
    remainders.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut idx = 0usize;
    while extra > 0 && !remainders.is_empty() {
        allocs[remainders[idx % remainders.len()].1] += 1;
        extra -= 1;
        idx += 1;
    }

    let mut spans = Vec::with_capacity(kept.len() + gaps.len());
    let mut col_cursor = 0usize;
    let mut kept_idx = 0usize;
    let mut prev = 0i64;
    for &(raw_a, raw_b) in gaps {
        let a = raw_a.clamp(0, total_ms);
        let b = raw_b.clamp(0, total_ms);
        if prev < a {
            let cols = allocs[kept_idx];
            kept_idx += 1;
            spans.push(BarSpan {
                start_ms: prev,
                end_ms: a,
                col: col_cursor,
                cols,
                kind: BarCell::Kept,
            });
            col_cursor += cols;
        }
        if a < b {
            spans.push(BarSpan {
                start_ms: a,
                end_ms: b,
                col: col_cursor,
                cols: 1,
                kind: BarCell::Gap,
            });
            cells[col_cursor] = BarCell::Gap;
            col_cursor += 1;
        }
        prev = prev.max(b);
    }
    if prev < total_ms {
        let cols = allocs[kept_idx];
        spans.push(BarSpan {
            start_ms: prev,
            end_ms: total_ms,
            col: col_cursor,
            cols,
            kind: BarCell::Kept,
        });
        col_cursor += cols;
    }
    debug_assert_eq!(col_cursor, width);
    (cells, spans)
}

fn map_piecewise_col(t_ms: i64, total_ms: i64, width: usize, spans: &[BarSpan]) -> usize {
    let t = t_ms.clamp(0, total_ms);
    if t >= total_ms {
        return width - 1;
    }
    for span in spans {
        if t >= span.start_ms && t < span.end_ms {
            if span.kind == BarCell::Gap || span.cols == 0 {
                return span.col.min(width - 1);
            }
            let dur = (span.end_ms - span.start_ms) as i128;
            let offset = ((t - span.start_ms) as i128 * span.cols as i128 / dur) as usize;
            return (span.col + offset)
                .min(span.col + span.cols - 1)
                .min(width - 1);
        }
    }
    width - 1
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn format_bottom_line(
    path: &Path,
    gap_label: &str,
    current_ms: i64,
    total_ms: i64,
    host_cols: usize,
    search_info: Option<(Option<usize>, usize)>,
    pending_count: u32,
) -> String {
    format_bottom_line_with_speed(
        path,
        gap_label,
        current_ms,
        total_ms,
        host_cols,
        search_info,
        pending_count,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn format_bottom_line_with_speed(
    path: &Path,
    gap_label: &str,
    current_ms: i64,
    total_ms: i64,
    host_cols: usize,
    search_info: Option<(Option<usize>, usize)>,
    pending_count: u32,
    speed_label: Option<&str>,
    crop_info: Option<&str>,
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
    raw.push_str(&speed_suffix(speed_label));
    raw.push_str(&segment_suffix(crop_info));
    raw.push_str(&search_suffix(search_info));
    raw.push_str(&count_suffix(pending_count));
    raw.chars().take(host_cols).collect()
}

fn speed_suffix(speed_label: Option<&str>) -> String {
    segment_suffix(speed_label)
}

fn segment_suffix(label: Option<&str>) -> String {
    match label {
        Some(label) if !label.is_empty() => format!("    {}", label),
        _ => String::new(),
    }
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

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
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
    format_visual_line_with_speed(
        path,
        gap_label,
        start_ms,
        end_ms,
        cursor_ms,
        total_ms,
        host_cols,
        search_info,
        pending_count,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn format_visual_line_with_speed(
    path: &Path,
    gap_label: &str,
    start_ms: i64,
    end_ms: i64,
    cursor_ms: i64,
    total_ms: i64,
    host_cols: usize,
    search_info: Option<(Option<usize>, usize)>,
    pending_count: u32,
    speed_label: Option<&str>,
    crop_info: Option<&str>,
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
    raw.push_str(&speed_suffix(speed_label));
    raw.push_str(&segment_suffix(crop_info));
    raw.push_str(&search_suffix(search_info));
    raw.push_str(&count_suffix(pending_count));
    raw.chars().take(host_cols).collect()
}

fn format_message_line(message: &str, host_cols: usize) -> String {
    let raw = format!("E: {}", message);
    raw.chars().take(host_cols).collect()
}

#[cfg(test)]
fn format_status_line(status: &str, host_cols: usize) -> String {
    status.chars().take(host_cols).collect()
}

fn format_status_line_with_extra(status: &str, host_cols: usize, extra: Option<&str>) -> String {
    let mut raw = status.to_string();
    raw.push_str(&segment_suffix(extra));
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
        let line = format_visual_line(Path::new("x.cast"), "1s", 0, 1000, 1000, 5000, 80, None, 3);
        assert_eq!(
            line,
            "x.cast    1s    [0.000s-1.000s] 1.000s    1.000s/5.000s    [3]"
        );
    }

    #[test]
    fn visual_line_truncates_from_right() {
        let line = format_visual_line(Path::new("x.cast"), "1s", 0, 1000, 1000, 5000, 20, None, 0);
        assert_eq!(line.chars().count(), 20);
    }

    #[test]
    fn message_line_format_and_truncate() {
        assert_eq!(
            format_message_line("unknown command", 80),
            "E: unknown command"
        );
        let line = format_message_line("save failed: permission denied", 12);
        assert_eq!(line, "E: save fail");
        assert_eq!(
            format_status_line("frame-next = 1000", 80),
            "frame-next = 1000"
        );
        assert_eq!(
            format_status_line("frame-next = 1000    more text", 14),
            "frame-next = 1"
        );
    }

    #[test]
    fn popup_overlay_renders_and_restores_underlying_frame() {
        let mut vt = Vt::builder().size(12, 3).scrollback_limit(0).build();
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
                &[],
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
                &[],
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
                &[],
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
                &[],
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
        let mut vt = Vt::builder().size(10, 2).scrollback_limit(0).build();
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
                &[],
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
                &[],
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
                &[],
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
        let mut vt = Vt::builder().size(12, 3).scrollback_limit(0).build();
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
                5,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[],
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

    #[test]
    fn timeline_bar_piecewise_mapping_keeps_tiny_gap_visible() {
        let cells = timeline_bar_cells(10, 1000, &[(500, 501)], None, 0);
        assert_eq!(cells.len(), 10);
        assert_eq!(cells[0], BarCell::Marker);
        assert!(cells[1..=4].iter().all(|&c| c == BarCell::Kept));
        assert_eq!(cells[5], BarCell::Gap);
        assert!(cells[6..].iter().all(|&c| c == BarCell::Kept));

        // marker 与 gap 使用同一映射并覆盖 gap
        let cells = timeline_bar_cells(10, 1000, &[(500, 501)], None, 500);
        assert_eq!(cells[5], BarCell::Marker);
        let cells = timeline_bar_cells(10, 1000, &[(500, 501)], None, 1000);
        assert_eq!(cells[5], BarCell::Gap);
        assert_eq!(cells[9], BarCell::Marker);
    }

    #[test]
    fn timeline_bar_multiple_gaps_allocate_all_columns() {
        let gaps = [(100, 200), (500, 520), (900, 950)];
        let cells = timeline_bar_cells(12, 1000, &gaps, None, 1000);
        assert_eq!(cells.len(), 12);
        assert_eq!(cells[1], BarCell::Gap);
        assert_eq!(cells[5], BarCell::Gap);
        assert_eq!(cells[10], BarCell::Gap);
        assert_eq!(cells[11], BarCell::Marker);
        assert_eq!(cells.iter().filter(|&&c| c == BarCell::Gap).count(), 3);
        assert_eq!(cells.iter().filter(|&&c| c == BarCell::Kept).count(), 8);
    }

    #[test]
    fn timeline_bar_degrades_and_pins_gap_starts() {
        // gaps.len() > W / 2 时线性铺满,并 pin 每个 gap 起点
        let gaps = [(0, 10), (100, 110), (200, 210), (300, 310)];
        let cells = timeline_bar_cells(6, 600, &gaps, None, 600);
        for col in 0..4 {
            assert_eq!(cells[col], BarCell::Gap, "col {}", col);
        }
        assert_eq!(cells[4], BarCell::Kept);
        assert_eq!(cells[5], BarCell::Marker);

        // gaps.len() >= W 同样降级,不 panic
        let gaps = [(0, 100), (200, 300), (400, 500), (600, 700)];
        let cells = timeline_bar_cells(4, 1000, &gaps, None, 1000);
        assert_eq!(cells.len(), 4);
        assert_eq!(cells[0], BarCell::Gap);
        assert_eq!(cells[1], BarCell::Gap);
        assert_eq!(cells[2], BarCell::Gap);
        assert_eq!(cells[3], BarCell::Marker);
    }

    #[test]
    fn timeline_bar_visual_priority_and_edges() {
        // 起止同列仍高亮
        let cells = timeline_bar_cells(10, 1000, &[], Some((100, 101)), 500);
        assert_eq!(cells[1], BarCell::Visual);
        assert_eq!(cells[5], BarCell::Marker);
        assert_eq!(cells.iter().filter(|&&c| c == BarCell::Visual).count(), 1);

        // visual 覆盖 gap,marker 再覆盖 visual
        let gaps = [(400, 500)];
        let cells = timeline_bar_cells(10, 1000, &gaps, Some((400, 450)), 1000);
        assert_eq!(cells[4], BarCell::Visual);
        assert_eq!(cells[9], BarCell::Marker);
        let cells = timeline_bar_cells(10, 1000, &gaps, Some((400, 450)), 450);
        assert_eq!(cells[4], BarCell::Marker);

        // 空 gaps / 全 gap / total=0 / width=0
        let cells = timeline_bar_cells(5, 1000, &[], None, 500);
        assert_eq!(cells.iter().filter(|&&c| c == BarCell::Kept).count(), 4);
        assert_eq!(cells[2], BarCell::Marker);
        let cells = timeline_bar_cells(5, 1000, &[(0, 1000)], None, 500);
        assert_eq!(cells[2], BarCell::Marker);
        assert!(cells
            .iter()
            .enumerate()
            .all(|(i, &c)| i == 2 || c == BarCell::Gap));
        let cells = timeline_bar_cells(5, 0, &[], None, 0);
        assert_eq!(cells[0], BarCell::Marker);
        assert!(cells[1..].iter().all(|&c| c == BarCell::Kept));
        assert!(timeline_bar_cells(0, 1000, &[], None, 0).is_empty());
    }

    fn render_args_ready() -> (Vt, Vec<u8>) {
        let mut vt = Vt::builder().size(6, 4).scrollback_limit(0).build();
        vt.feed_str("A\r\nB\r\nC\r\nD");
        (vt, Vec::new())
    }

    #[test]
    fn layout_with_timeline_bar_and_small_rows() {
        let (vt, mut out) = render_args_ready();
        let mut renderer = Renderer::new();
        renderer
            .render(
                &mut out,
                &vt,
                6,
                3,
                Path::new("x.cast"),
                "1s",
                1000,
                1000,
                &[(0, 500)],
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
        let rendered = String::from_utf8_lossy(&out);
        assert_eq!(renderer.prev_timeline.len(), 6);
        assert_eq!(renderer.prev_timeline[0], BarCell::Gap);
        assert_eq!(renderer.prev_timeline[5], BarCell::Marker);
        assert!(rendered.contains("48;5;52"));
        assert!(rendered.contains("x.cast"));
        assert!(rendered.contains("A"));
        assert!(!rendered.contains('B'));

        // host_rows=2 退回单底栏,无 timeline bar
        out.clear();
        renderer
            .render(
                &mut out,
                &vt,
                6,
                2,
                Path::new("x.cast"),
                "1s",
                1000,
                1000,
                &[(0, 500)],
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
        assert!(renderer.prev_timeline.is_empty());
        assert!(String::from_utf8_lossy(&out).contains("x.cast"));

        // host_rows=1 只有底栏
        out.clear();
        renderer
            .render(
                &mut out,
                &vt,
                6,
                1,
                Path::new("x.cast"),
                "1s",
                1000,
                1000,
                &[],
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
        assert!(renderer.prev_timeline.is_empty());
        assert!(String::from_utf8_lossy(&out).contains("x.cast"));
    }

    #[test]
    fn popup_stays_above_timeline_bar_and_diff_is_incremental() {
        let (vt, mut out) = render_args_ready();
        let mut renderer = Renderer::new();
        let popup = vec![PopupLine {
            text: "popup".to_string(),
            selected: true,
        }];
        renderer
            .render(
                &mut out,
                &vt,
                6,
                4,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[(400, 500)],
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
        assert!(rendered.contains("popup"));
        assert!(rendered.contains("48;5;52"));
        assert_eq!(renderer.prev_grid.len(), 6 * 2);
        assert_eq!(renderer.prev_timeline.len(), 6);

        // 相同输入不重绘整行
        out.clear();
        renderer
            .render(
                &mut out,
                &vt,
                6,
                4,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[(400, 500)],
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
        assert!(
            out.is_empty(),
            "unexpected redraw: {:?}",
            String::from_utf8_lossy(&out)
        );

        // 只移动 marker 时不重写未变化的 gap 颜色
        out.clear();
        renderer
            .render(
                &mut out,
                &vt,
                6,
                4,
                Path::new("x.cast"),
                "1s",
                250,
                1000,
                &[(400, 500)],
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
        let ticked = String::from_utf8_lossy(&out);
        assert!(!ticked.contains("48;5;52"));
        assert!(ticked.contains("7m"));
    }

    #[test]
    fn invalidate_clears_cached_layout_for_tab_switch() {
        let mut vt1 = Vt::builder().size(8, 2).scrollback_limit(0).build();
        vt1.feed_str("AAAAAAAA");
        let mut renderer = Renderer::new();
        let mut out = Vec::new();
        renderer
            .render(
                &mut out,
                &vt1,
                10,
                4,
                Path::new("a.cast"),
                "1s",
                0,
                1000,
                &[(0, 500)],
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
        assert!(!renderer.prev_grid.is_empty());
        assert!(renderer.prev_bottom.is_some());
        assert!(!renderer.prev_timeline.is_empty());
        assert!(renderer.prev_layout.is_some());

        renderer.invalidate();
        assert!(renderer.prev_grid.is_empty());
        assert_eq!(renderer.prev_cols, 0);
        assert_eq!(renderer.prev_rows, 0);
        assert!(renderer.prev_bottom.is_none());
        assert!(renderer.prev_timeline.is_empty());
        assert!(renderer.prev_layout.is_none());

        let mut vt2 = Vt::builder().size(4, 1).scrollback_limit(0).build();
        vt2.feed_str("BBBB");
        out.clear();
        renderer
            .render(
                &mut out,
                &vt2,
                10,
                3,
                Path::new("b.cast"),
                "1s",
                0,
                500,
                &[],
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
        let rendered = String::from_utf8_lossy(&out);
        assert!(rendered.contains("\u{1b}[2J"));
        assert!(rendered.contains("BBBB"));
        assert!(rendered.contains("b.cast"));
        assert!(!rendered.contains("AAAA"));
        assert!(!rendered.contains("a.cast"));
        assert_eq!(renderer.prev_grid.len(), 10 * 1);
        assert_eq!(renderer.prev_timeline.len(), 10);
    }

    #[test]
    fn canvas_height_follows_timeline_bar_presence() {
        let (vt, mut out) = render_args_ready();
        let mut renderer = Renderer::new();
        renderer
            .render(
                &mut out,
                &vt,
                6,
                4,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[],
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
        let rendered = String::from_utf8_lossy(&out);
        assert!(rendered.contains('A'));
        assert!(rendered.contains('B'));
        assert!(!rendered.contains('C'));
        assert!(!rendered.contains('D'));

        // host_rows=5: canvas 3 行,第 3 行进入录制区
        out.clear();
        renderer
            .render(
                &mut out,
                &vt,
                6,
                5,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[],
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
        let rendered = String::from_utf8_lossy(&out);
        assert!(rendered.contains('C'));
        assert!(!rendered.contains('D'));
    }

    #[test]
    fn bottom_and_visual_lines_append_speed_before_search_and_count() {
        assert_eq!(
            format_bottom_line_with_speed(
                Path::new("x.cast"),
                "1s",
                0,
                5000,
                80,
                Some((Some(1), 3)),
                2,
                Some("0.5x"),
                None
            ),
            "x.cast    1s    0.000s/5.000s    0.5x    [2/3]    [2]"
        );
        // 1x 时由调用方传 None,保持原样
        assert_eq!(
            format_bottom_line_with_speed(
                Path::new("x.cast"),
                "1s",
                0,
                5000,
                80,
                None,
                0,
                None,
                None
            ),
            "x.cast    1s    0.000s/5.000s"
        );
        assert_eq!(
            format_visual_line_with_speed(
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                1000,
                5000,
                100,
                None,
                0,
                Some("2x"),
                None
            ),
            "x.cast    1s    [0.000s-1.000s] 1.000s    1.000s/5.000s    2x"
        );
        // 从右侧按宿主宽度截断
        let narrow = format_bottom_line_with_speed(
            Path::new("x.cast"),
            "1s",
            0,
            5000,
            20,
            None,
            0,
            Some("0.5x"),
            None,
        );
        assert_eq!(narrow.chars().count(), 20);
        assert_eq!(narrow, "x.cast    1s    0.00");
    }

    #[test]
    fn hud_row_layout_hides_below_four_rows_and_shows_speed() {
        let (vt, mut out) = render_args_ready();
        let mut renderer = Renderer::new();
        let hud = "f 0/2  dt 0ms  changed 0  cells 1";
        renderer
            .render_view(
                &mut out,
                &vt,
                40,
                4,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[(400, 500)],
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                None,
                Some("0.5x"),
                Some(hud),
                CropOverlay::default(),
            )
            .unwrap();
        let rendered = String::from_utf8_lossy(&out);
        assert!(rendered.contains(hud));
        assert!(rendered.contains("0.5x"));
        assert_eq!(renderer.prev_hud.as_deref(), Some(hud));
        assert_eq!(renderer.prev_grid.len(), 40 * 1);
        assert_eq!(renderer.prev_timeline.len(), 40);
        // 第 1 行是 timeline,第 2 行 HUD,第 3 行底栏
        assert!(rendered.contains("\u{1b}[3;1H"));
        assert!(rendered.contains("\u{1b}[4;1H"));

        // host_rows=3 隐藏 HUD 并回到原布局
        out.clear();
        renderer
            .render_view(
                &mut out,
                &vt,
                40,
                3,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[],
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(hud),
                CropOverlay::default(),
            )
            .unwrap();
        let rendered = String::from_utf8_lossy(&out);
        assert!(!rendered.contains(hud));
        assert_eq!(renderer.prev_hud, None);
        assert_eq!(renderer.prev_grid.len(), 40 * 1);
    }

    #[test]
    fn crop_overlay_outline_keeps_interior_cells_visible() {
        let mut vt = Vt::builder().size(6, 3).scrollback_limit(0).build();
        vt.feed_str("ABCDEF\r\nGHIJKL\r\nMNOPQR");
        let mut renderer = Renderer::new();
        let mut out = Vec::new();
        let crop = CropOverlay {
            active: Some(CellRect {
                col: 1,
                row: 0,
                cols: 4,
                rows: 3,
            }),
            candidate: None,
            cursor: None,
        };
        renderer
            .render_view(
                &mut out,
                &vt,
                6,
                5,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[],
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                crop,
            )
            .unwrap();
        let cell = |row: usize, col: usize| renderer.prev_grid[row * 6 + col];
        assert_eq!(cell(0, 1).ch, '┌');
        assert_eq!(cell(0, 4).ch, '┐');
        assert_eq!(cell(2, 1).ch, '└');
        assert_eq!(cell(2, 4).ch, '┘');
        assert_eq!(cell(0, 2).ch, '─');
        assert_eq!(cell(1, 1).ch, '│');
        assert_eq!(cell(1, 4).ch, '│');
        assert_eq!(cell(2, 2).ch, '─');
        // 内部 cell 保持原字符和样式
        assert_eq!(cell(1, 2).ch, 'I');
        assert_eq!(cell(1, 3).ch, 'J');
        assert!(!cell(1, 2).pen.is_inverse());
        assert!(!cell(1, 3).pen.is_inverse());
        assert_eq!(cell(0, 0).ch, 'A');
        assert_eq!(cell(0, 5).ch, 'F');

        // crop 框线位于提示浮层之上,内部保留浮层内容
        let popup = vec![
            PopupLine {
                text: "abcdef".to_string(),
                selected: false,
            },
            PopupLine {
                text: "uvwxyz".to_string(),
                selected: false,
            },
        ];
        out.clear();
        renderer
            .render_view(
                &mut out,
                &vt,
                6,
                5,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[],
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                Some(&popup),
                None,
                None,
                None,
                crop,
            )
            .unwrap();
        let cell = |row: usize, col: usize| renderer.prev_grid[row * 6 + col];
        assert_eq!(cell(1, 1).ch, '│');
        assert_eq!(cell(1, 2).ch, 'c');
        assert_eq!(cell(1, 3).ch, 'd');
        assert_eq!(cell(1, 4).ch, '│');
        assert_eq!(cell(2, 1).ch, '└');
        assert_eq!(cell(2, 2).ch, '─');
        assert_eq!(cell(2, 4).ch, '┘');
        assert_eq!(cell(2, 0).ch, 'u');
        assert_eq!(cell(2, 5).ch, 'z');
    }

    #[test]
    fn crop_overlay_draws_box_cursor_footer_and_restores_underlying_cells() {
        let mut vt = Vt::builder().size(6, 3).scrollback_limit(0).build();
        vt.feed_str("ABCDEF\r\nGHIJKL\r\nMNOPQR");
        let dump_before = vt.dump();
        let mut renderer = Renderer::new();
        let mut out = Vec::new();
        let active = CellRect {
            col: 2,
            row: 1,
            cols: 3,
            rows: 1,
        };
        let candidate = CellRect {
            col: 0,
            row: 0,
            cols: 2,
            rows: 2,
        };
        let crop = CropOverlay {
            active: Some(active),
            candidate: Some(candidate),
            cursor: Some((5, 2)),
        };
        renderer
            .render_view(
                &mut out,
                &vt,
                6,
                5,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[],
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                Some("I"),
                None,
                None,
                crop,
            )
            .unwrap();
        let cell = |row: usize, col: usize| renderer.prev_grid[row * 6 + col];
        assert_eq!(cell(0, 0).ch, '╔');
        assert!(cell(0, 0).pen.is_inverse());
        assert_eq!(cell(0, 1).ch, '╗');
        assert_eq!(cell(1, 0).ch, '╚');
        assert_eq!(cell(1, 1).ch, '╝');
        assert_eq!(cell(1, 2).ch, '┌');
        assert_eq!(cell(1, 3).ch, '─');
        assert_eq!(cell(1, 4).ch, '┐');
        for col in 0..=4 {
            assert!(cell(1, col).pen.is_inverse(), "col={}", col);
        }
        // 搜索高亮保留在非框线 cell,框线 cell 被框字符覆盖
        assert_eq!(cell(0, 2).ch, 'C');
        assert!(!cell(0, 2).pen.is_inverse());
        // 空间光标叠加在底层字符上反显
        assert_eq!(cell(2, 5).ch, 'R');
        assert!(cell(2, 5).pen.is_inverse());
        assert_eq!(cell(2, 0).ch, 'M');
        assert!(!cell(2, 0).pen.is_inverse());
        // 窄宿主下底栏从右侧截断;crop 段内容由 crop_footer 单独验证
        assert_eq!(
            renderer.prev_bottom.as_deref().unwrap_or(""),
            format!(
                "{}",
                display_path(Path::new("x.cast"))
            ).chars().take(6).collect::<String>()
        );
        assert_eq!(crop_footer(crop).as_deref(), Some("crop (5,2) 2x2"));
        assert_eq!(vt.dump(), dump_before);

        // 搜索高亮先应用,框线 cell 覆盖其字符但仍保持反显
        out.clear();
        renderer
            .render_view(
                &mut out,
                &vt,
                6,
                5,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[],
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                Some("HI"),
                None,
                None,
                CropOverlay {
                    active: Some(CellRect {
                        col: 3,
                        row: 1,
                        cols: 1,
                        rows: 1,
                    }),
                    candidate: None,
                    cursor: None,
                },
            )
            .unwrap();
        let cell = |row: usize, col: usize| renderer.prev_grid[row * 6 + col];
        // 1x1 active 用实心方块; 搜索命中 HI 的其余 cell 保持反显
        assert_eq!(cell(1, 3).ch, '■');
        assert!(cell(1, 3).pen.is_inverse());
        assert_eq!(cell(1, 0).ch, 'G');
        assert!(!cell(1, 0).pen.is_inverse());
        assert_eq!(cell(1, 1).ch, 'H');
        assert!(cell(1, 1).pen.is_inverse());
        assert_eq!(cell(1, 2).ch, 'I');
        assert!(cell(1, 2).pen.is_inverse());

        // 关闭叠加层恢复底层内容
        out.clear();
        renderer
            .render_view(
                &mut out,
                &vt,
                6,
                5,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[],
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                CropOverlay::default(),
            )
            .unwrap();
        let cell = |row: usize, col: usize| renderer.prev_grid[row * 6 + col];
        assert_eq!(cell(0, 0).ch, 'A');
        assert_eq!(cell(1, 2).ch, 'I');
        assert!(!cell(1, 2).pen.is_inverse());
        assert_eq!(cell(2, 5).ch, 'R');
        assert!(!cell(2, 5).pen.is_inverse());
        let restored = String::from_utf8_lossy(&out);
        assert!(restored.contains('I'));
        assert!(restored.contains('J'));

        // 框线字符尺寸:1x1 / 单行 / 单列
        let single = CellRect {
            col: 0,
            row: 0,
            cols: 1,
            rows: 1,
        };
        assert_eq!(crop_box_char(single, 0, 0, false), '■');
        assert_eq!(crop_box_char(single, 0, 0, true), '╬');
        let row = CellRect {
            col: 0,
            row: 0,
            cols: 3,
            rows: 1,
        };
        assert_eq!(
            [
                crop_box_char(row, 0, 0, false),
                crop_box_char(row, 0, 1, false),
                crop_box_char(row, 0, 2, false)
            ],
            ['┌', '─', '┐']
        );
        let col = CellRect {
            col: 0,
            row: 0,
            cols: 1,
            rows: 3,
        };
        assert_eq!(
            [
                crop_box_char(col, 0, 0, true),
                crop_box_char(col, 1, 0, true),
                crop_box_char(col, 2, 0, true)
            ],
            ['╔', '║', '╚']
        );

        // 超出可见画布的部分裁剪掉,仍显示可见边界部分
        out.clear();
        renderer
            .render_view(
                &mut out,
                &vt,
                6,
                5,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[],
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                CropOverlay {
                    active: Some(CellRect {
                        col: 5,
                        row: 2,
                        cols: 4,
                        rows: 3,
                    }),
                    candidate: None,
                    cursor: None,
                },
            )
            .unwrap();
        assert_eq!(renderer.prev_grid[2 * 6 + 5].ch, '┌');
        assert_eq!(vt.dump(), dump_before);
    }

    #[test]
    fn canvas_origin_centers_independently_with_floor() {
        // 两轴均小,奇数差向下取整
        assert_eq!(canvas_origin(10, 5, 15, 8), (2, 1));
        // 一轴大一小
        assert_eq!(canvas_origin(20, 5, 15, 8), (0, 1));
        assert_eq!(canvas_origin(5, 20, 15, 8), (5, 0));
        // 两轴均大或相等
        assert_eq!(canvas_origin(20, 20, 15, 8), (0, 0));
        assert_eq!(canvas_origin(8, 4, 8, 4), (0, 0));
        // canvas_rows 随 HUD 布局变化
        assert_eq!(canvas_rows_for_layout(10, false), 8);
        assert_eq!(canvas_rows_for_layout(10, true), 7);
        assert_eq!(canvas_origin(8, 4, 8, 7), (0, 1));
    }

    #[test]
    fn centered_render_offsets_content_highlight_popup_and_cursor() {
        let mut vt = Vt::builder().size(4, 2).scrollback_limit(0).build();
        vt.feed_str("AB\r\nCD");
        let mut renderer = Renderer::new();
        let mut out = Vec::new();
        let popup = vec![PopupLine {
            text: "p".to_string(),
            selected: false,
        }];
        renderer
            .render_view(
                &mut out,
                &vt,
                10,
                6,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[],
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                Some(&popup),
                Some("B"),
                None,
                None,
                CropOverlay::default(),
            )
            .unwrap();
        // host 10x6 -> canvas_rows=4, origin=(3,1)
        let cell = |row: usize, col: usize| renderer.prev_grid[row * 10 + col];
        assert_eq!(cell(1, 3).ch, 'A');
        assert_eq!(cell(1, 4).ch, 'B');
        assert!(cell(1, 4).pen.is_inverse());
        assert_eq!(cell(2, 3).ch, 'C');
        assert_eq!(cell(2, 4).ch, 'D');
        // margin 保持默认空白
        assert_eq!(cell(0, 3).ch, ' ');
        assert_eq!(cell(1, 0).ch, ' ');
        assert_eq!(cell(1, 7).ch, ' ');
        assert_eq!(cell(3, 5).ch, ' ');
        // popup 浮在画布底部,不随 cast 居中
        assert_eq!(cell(3, 0).ch, 'p');
        // cursor 在偏移后的位置
        assert_eq!(renderer.prev_cursor, Some((5, 2)));
        assert!(renderer
            .prev_bottom
            .as_deref()
            .unwrap_or("")
            .contains("x.cast"));
        assert_eq!(renderer.prev_timeline.len(), 10);

        // crop 叠加层按偏移绘制,并裁剪到偏移后的可见 cast 区域
        let crop = CropOverlay {
            active: Some(CellRect {
                col: 2,
                row: 1,
                cols: 5,
                rows: 2,
            }),
            candidate: Some(CellRect {
                col: 0,
                row: 0,
                cols: 1,
                rows: 1,
            }),
            cursor: Some((0, 0)),
        };
        out.clear();
        renderer
            .render_view(
                &mut out,
                &vt,
                10,
                6,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[],
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                crop,
            )
            .unwrap();
        let cell = |row: usize, col: usize| renderer.prev_grid[row * 10 + col];
        assert_eq!(cell(1, 3).ch, '╬');
        assert!(cell(1, 3).pen.is_inverse());
        assert_eq!(cell(1, 4).ch, 'B');
        assert_eq!(cell(2, 5).ch, '┌');
        assert_eq!(cell(2, 6).ch, '─');
        // 超出可见 cast 网格的 margin 不绘制框线
        assert_eq!(cell(2, 7).ch, ' ');
        assert_eq!(cell(0, 5).ch, ' ');
        assert_eq!(cell(3, 5).ch, ' ');
    }

    #[test]
    fn centered_render_clears_old_positions_when_origin_changes() {
        let mut vt = Vt::builder().size(2, 1).scrollback_limit(0).build();
        vt.feed_str("X");
        let mut renderer = Renderer::new();
        let mut out = Vec::new();
        renderer
            .render_view(
                &mut out,
                &vt,
                10,
                6,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[],
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                CropOverlay::default(),
            )
            .unwrap();
        assert_eq!(renderer.prev_grid[1 * 10 + 4].ch, 'X');

        // host resize 改变 origin:清屏并清除旧位置
        out.clear();
        renderer
            .render_view(
                &mut out,
                &vt,
                14,
                6,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[],
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                CropOverlay::default(),
            )
            .unwrap();
        assert!(String::from_utf8_lossy(&out).contains("\u{1b}[2J"));
        assert_eq!(renderer.prev_grid[1 * 14 + 4].ch, ' ');
        assert_eq!(renderer.prev_grid[1 * 14 + 6].ch, 'X');

        // vt resize 再次改变 origin:旧位置无残影
        out.clear();
        let _ = vt.resize(4, 2);
        renderer
            .render_view(
                &mut out,
                &vt,
                10,
                6,
                Path::new("x.cast"),
                "1s",
                0,
                1000,
                &[],
                None,
                None,
                None,
                0,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                CropOverlay::default(),
            )
            .unwrap();
        assert!(String::from_utf8_lossy(&out).contains("\u{1b}[2J"));
        assert_eq!(renderer.prev_grid[1 * 10 + 3].ch, 'X');
        assert_eq!(renderer.prev_grid[1 * 10 + 6].ch, ' ');
        assert_eq!(renderer.prev_grid[1 * 10 + 4].ch, ' ');
    }
}
