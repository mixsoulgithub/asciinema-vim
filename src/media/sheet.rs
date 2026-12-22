use std::path::PathBuf;

use serde_json::json;
use vt_render::{CellView, CursorView, Screen};

use crate::cast::Cast;
use crate::render::format_duration;
use crate::replay::Replay;
use crate::timeline::TimelineIndex;

use super::avt_adapter::VtScreen;
use super::crop::CellRect;
use super::export::{atomic_write_bytes, format_name, print_json, screenshot_format};
use super::{
    build_render_options, crop_json, next_value, parse_cli_crop, parse_font_families,
    parse_positive_f32, parse_time_value, set_string_once,
};

pub const DEFAULT_SHEET_COLS: usize = 4;
pub const MAX_SHEET_SAMPLES: usize = 256;
// tile 之间横向和纵向都留 1 个 cell 间距
pub const SHEET_GAP_COLS: usize = 1;
pub const SHEET_GAP_ROWS: usize = 1;

#[derive(Debug, Clone, PartialEq)]
pub struct SheetArgs {
    pub cast: PathBuf,
    pub output: PathBuf,
    pub at_ms: Option<Vec<i64>>,
    pub every_ms: Option<i64>,
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
    pub cols: usize,
    pub no_label: bool,
    pub crop: Option<CellRect>,
    pub theme: Option<String>,
    pub font_size_px: Option<f32>,
    pub font_families: Option<Vec<String>>,
    pub line_height: Option<f32>,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetOutput {
    pub width: u32,
    pub height: u32,
    // 实际使用的列数:--cols 请求值不超过采样数
    pub cols: usize,
    pub times_ms: Vec<i64>,
}

fn parse_nonneg_f64(flag: &str, value: &str) -> Result<f64, String> {
    let parsed: f64 = value
        .parse()
        .map_err(|_| format!("{} must be a number, got {:?}", flag, value))?;
    if !parsed.is_finite() || parsed < 0.0 {
        return Err(format!(
            "{} must be a finite non-negative number, got {:?}",
            flag, value
        ));
    }
    Ok(parsed)
}

// dump --at 使用十进制秒,这里保持一致的时间解析
fn parse_at_time(flag: &str, value: &str) -> Result<i64, String> {
    let seconds = parse_nonneg_f64(flag, value)?;
    let ms = seconds * 1000.0;
    if ms > i64::MAX as f64 {
        return Err(format!("{} is too large: {:?}", flag, value));
    }
    Ok(ms.round() as i64)
}

fn parse_at_list(flag: &str, value: &str, out: &mut Vec<i64>) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("{} needs at least one time", flag));
    }
    for part in value.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            return Err(format!("{} contains an empty time", flag));
        }
        out.push(parse_at_time(flag, trimmed)?);
    }
    Ok(())
}

fn parse_cols(value: &str) -> Result<usize, String> {
    let cols: usize = value
        .parse()
        .map_err(|_| format!("--cols must be a positive integer, got {:?}", value))?;
    if cols == 0 {
        return Err("--cols must be >= 1".to_string());
    }
    Ok(cols)
}

pub fn parse_sheet_args(args: &[String]) -> Result<SheetArgs, String> {
    let mut parsed = SheetArgs {
        cast: PathBuf::new(),
        output: PathBuf::new(),
        at_ms: None,
        every_ms: None,
        from_ms: None,
        to_ms: None,
        cols: DEFAULT_SHEET_COLS,
        no_label: false,
        crop: None,
        theme: None,
        font_size_px: None,
        font_families: None,
        line_height: None,
        json: false,
    };
    let mut cast: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut cols_seen = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--at" => {
                let value = next_value(args, &mut i, "--at")?;
                let list = parsed.at_ms.get_or_insert_with(Vec::new);
                parse_at_list("--at", value, list)?;
            }
            "--every" => {
                let value = next_value(args, &mut i, "--every")?;
                if parsed.every_ms.is_some() {
                    return Err("duplicate option --every".to_string());
                }
                let every = parse_time_value("--every", value)?;
                if every <= 0 {
                    return Err("--every must be greater than zero".to_string());
                }
                parsed.every_ms = Some(every);
            }
            "--from" => {
                let value = next_value(args, &mut i, "--from")?;
                if parsed.from_ms.is_some() {
                    return Err("duplicate option --from".to_string());
                }
                parsed.from_ms = Some(parse_time_value("--from", value)?);
            }
            "--to" => {
                let value = next_value(args, &mut i, "--to")?;
                if parsed.to_ms.is_some() {
                    return Err("duplicate option --to".to_string());
                }
                parsed.to_ms = Some(parse_time_value("--to", value)?);
            }
            "--cols" => {
                let value = next_value(args, &mut i, "--cols")?;
                if cols_seen {
                    return Err("duplicate option --cols".to_string());
                }
                cols_seen = true;
                parsed.cols = parse_cols(value)?;
            }
            "--no-label" => parsed.no_label = true,
            "--crop" => {
                if parsed.crop.is_some() {
                    return Err("duplicate option --crop".to_string());
                }
                let value = next_value(args, &mut i, "--crop")?;
                parsed.crop = Some(parse_cli_crop(value)?);
            }
            "-o" | "--output" => {
                let value = next_value(args, &mut i, arg)?;
                if output.is_some() {
                    return Err("duplicate option -o".to_string());
                }
                output = Some(PathBuf::from(value));
            }
            "--theme" => {
                let value = next_value(args, &mut i, "--theme")?;
                set_string_once(&mut parsed.theme, value, "--theme")?;
            }
            "--font-size" => {
                let value = next_value(args, &mut i, "--font-size")?;
                if parsed.font_size_px.is_some() {
                    return Err("duplicate option --font-size".to_string());
                }
                parsed.font_size_px = Some(parse_positive_f32("--font-size", value)?);
            }
            "--font-family" => {
                let value = next_value(args, &mut i, "--font-family")?;
                if parsed.font_families.is_some() {
                    return Err("duplicate option --font-family".to_string());
                }
                parsed.font_families = Some(parse_font_families(value)?);
            }
            "--line-height" => {
                let value = next_value(args, &mut i, "--line-height")?;
                if parsed.line_height.is_some() {
                    return Err("duplicate option --line-height".to_string());
                }
                parsed.line_height = Some(parse_positive_f32("--line-height", value)?);
            }
            "--json" => parsed.json = true,
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("unknown option {}", other));
            }
            other => {
                if cast.is_some() {
                    return Err(format!("unexpected argument {}", other));
                }
                cast = Some(PathBuf::from(other));
            }
        }
        i += 1;
    }
    parsed.cast = cast.ok_or_else(|| "missing <cast> path".to_string())?;
    let output = output.ok_or_else(|| "-o <path> is required".to_string())?;
    screenshot_format(&output)?;
    parsed.output = output;
    if parsed.at_ms.is_some() && parsed.every_ms.is_some() {
        return Err("--at and --every are mutually exclusive".to_string());
    }
    if parsed.at_ms.is_some() && (parsed.from_ms.is_some() || parsed.to_ms.is_some()) {
        return Err("--from/--to are only valid with --every".to_string());
    }
    if parsed.at_ms.is_none() && parsed.every_ms.is_none() {
        return Err("one of --at or --every is required".to_string());
    }
    Ok(parsed)
}

// 生成采样时间列表;--at 按给定顺序 clamp 到 [0, total_ms],--every 从 from 开始每隔 every 取样并补齐 to。
pub(crate) fn select_samples(args: &SheetArgs, total_ms: i64) -> Result<Vec<i64>, String> {
    let total_ms = total_ms.max(0);
    if let Some(at) = &args.at_ms {
        if at.len() > MAX_SHEET_SAMPLES {
            return Err(format!(
                "too many samples: {} (max {}); use fewer --at times",
                at.len(),
                MAX_SHEET_SAMPLES
            ));
        }
        return Ok(at.iter().map(|&t| t.clamp(0, total_ms)).collect());
    }
    let every = args
        .every_ms
        .ok_or_else(|| "missing sampling option".to_string())?;
    if every <= 0 {
        return Err("--every must be greater than zero".to_string());
    }
    let from = args.from_ms.unwrap_or(0);
    let to = args.to_ms.unwrap_or(total_ms);
    if from < 0 || from >= to || to > total_ms {
        return Err(format!(
            "invalid range: require 0 <= --from < --to <= total ({}..{}, total {}ms)",
            from, to, total_ms
        ));
    }
    let mut times = Vec::new();
    let mut k: i64 = 0;
    loop {
        let offset = k.saturating_mul(every);
        let t = from.saturating_add(offset);
        if t > to {
            break;
        }
        if times.len() >= MAX_SHEET_SAMPLES {
            return Err(format!(
                "too many samples (max {}); narrow --from/--to or increase --every",
                MAX_SHEET_SAMPLES
            ));
        }
        times.push(t);
        k += 1;
    }
    if times.last().copied() != Some(to) {
        if times.len() >= MAX_SHEET_SAMPLES {
            return Err(format!(
                "too many samples (max {}); narrow --from/--to or increase --every",
                MAX_SHEET_SAMPLES
            ));
        }
        times.push(to);
    }
    Ok(times)
}

struct SheetTile {
    cells: Vec<CellView>,
    label: String,
    cursor_row: usize,
    cursor_col: usize,
    cursor_visible: bool,
}

struct SheetScreen {
    cols: usize,
    rows: usize,
    tile_cols: usize,
    tile_rows: usize,
    label_rows: usize,
    grid_cols: usize,
    tiles: Vec<SheetTile>,
}

impl SheetScreen {
    fn new(
        tile_cols: usize,
        tile_rows: usize,
        grid_cols: usize,
        no_label: bool,
        tiles: Vec<SheetTile>,
    ) -> SheetScreen {
        let label_rows = usize::from(!no_label);
        let effective_cols = effective_sheet_cols(grid_cols, tiles.len());
        let (cols, rows, _) =
            sheet_dimensions(tile_cols, tile_rows, grid_cols, tiles.len(), no_label);
        SheetScreen {
            cols,
            rows,
            tile_cols,
            tile_rows,
            label_rows,
            grid_cols: effective_cols,
            tiles,
        }
    }
}

impl Screen for SheetScreen {
    fn cols(&self) -> usize {
        self.cols
    }

    fn rows(&self) -> usize {
        self.rows
    }

    fn cell(&self, row: usize, col: usize) -> CellView {
        if row >= self.rows || col >= self.cols {
            return CellView::default();
        }
        let cell_step_cols = self.tile_cols + SHEET_GAP_COLS;
        let block_rows = self.label_rows + self.tile_rows;
        let cell_step_rows = block_rows + SHEET_GAP_ROWS;
        let tile_col = col % cell_step_cols;
        if tile_col >= self.tile_cols {
            return CellView::default();
        }
        let grid_col = col / cell_step_cols;
        let row_in_block = row % cell_step_rows;
        if row_in_block >= block_rows {
            return CellView::default();
        }
        let grid_row = row / cell_step_rows;
        if grid_row >= self.tiles.len().div_ceil(self.grid_cols) {
            return CellView::default();
        }
        let tile_index = grid_row * self.grid_cols + grid_col;
        let Some(tile) = self.tiles.get(tile_index) else {
            return CellView::default();
        };
        if self.label_rows == 1 && row_in_block == 0 {
            return tile
                .label
                .chars()
                .nth(tile_col)
                .map(CellView::new)
                .unwrap_or_default();
        }
        let tile_row = row_in_block - self.label_rows;
        let mut cell = tile
            .cells
            .get(tile_row * self.tile_cols + tile_col)
            .copied()
            .unwrap_or_default();
        if tile.cursor_visible && tile_row == tile.cursor_row && tile_col == tile.cursor_col {
            // 与 Renderer 的 cursor 处理一致:交换前景/背景等价于切换 inverse
            cell.attrs.inverse = !cell.attrs.inverse;
        }
        cell
    }

    fn cursor(&self) -> CursorView {
        CursorView::default()
    }
}

fn effective_sheet_cols(cols: usize, count: usize) -> usize {
    // 采样数少于 --cols 时不留空尾列,网格宽度按实际用到的列数收窄
    cols.min(count).max(1)
}

pub(crate) fn sheet_dimensions(
    tile_cols: usize,
    tile_rows: usize,
    cols: usize,
    count: usize,
    no_label: bool,
) -> (usize, usize, usize) {
    let eff_cols = effective_sheet_cols(cols, count);
    let grid_rows = count.div_ceil(eff_cols);
    let label_rows = usize::from(!no_label);
    let block_rows = label_rows + tile_rows;
    let width_cells = eff_cols * tile_cols + (eff_cols.saturating_sub(1)) * SHEET_GAP_COLS;
    let height_cells = grid_rows * block_rows + (grid_rows.saturating_sub(1)) * SHEET_GAP_ROWS;
    (width_cells, height_cells, grid_rows)
}

fn compose_sheet_tile_cells(
    screen: &VtScreen,
    base_size: (usize, usize),
    crop: Option<CellRect>,
    tile_cols: usize,
    tile_rows: usize,
) -> Vec<CellView> {
    let mut cells = Vec::with_capacity(tile_cols * tile_rows);
    if let Some(rect) = crop {
        for row in 0..rect.rows {
            let src_row = rect.row.saturating_add(row);
            for col in 0..rect.cols {
                let src_col = rect.col.saturating_add(col);
                if src_row < base_size.1 && src_col < base_size.0 {
                    cells.push(screen.cell(src_row, src_col));
                } else {
                    cells.push(CellView::default());
                }
            }
        }
    } else {
        for row in 0..base_size.1 {
            for col in 0..base_size.0 {
                cells.push(screen.cell(row, col));
            }
        }
    }
    cells
}

fn crop_cursor_position(
    visible: bool,
    base_col: usize,
    base_row: usize,
    crop: Option<CellRect>,
) -> (bool, usize, usize) {
    match crop {
        None => (visible, base_col, base_row),
        Some(rect) => {
            if visible
                && base_row >= rect.row
                && base_row - rect.row < rect.rows
                && base_col >= rect.col
                && base_col - rect.col < rect.cols
            {
                (true, base_col - rect.col, base_row - rect.row)
            } else {
                (false, 0, 0)
            }
        }
    }
}

pub(crate) fn render_sheet_bytes(
    cast: &Cast,
    times_ms: &[i64],
    cols: usize,
    no_label: bool,
    crop: Option<CellRect>,
    options: vt_render::RenderOptions,
) -> Result<(vt_render::RgbaFrame, SheetOutput), String> {
    if times_ms.is_empty() {
        return Err("no sample times".to_string());
    }
    if cols == 0 {
        return Err("--cols must be >= 1".to_string());
    }
    let mut renderer = vt_render::Renderer::new(options)?;
    let index = TimelineIndex::build(&cast.events, &cast.header)?;
    let mut replay = Replay::new(cast);

    // 所有 tile 固定为第一个采样时刻(按给定顺序)的 Vt 尺寸
    replay
        .seek_with_index(&cast.events, &cast.header, times_ms[0], Some(&index))
        .map_err(|e| format!("replay error: {}", e))?;
    let base_size = replay.vt.size();
    let (tile_cols, tile_rows) = match crop {
        Some(rect) => (rect.cols, rect.rows),
        None => base_size,
    };

    let mut order: Vec<usize> = (0..times_ms.len()).collect();
    order.sort_by_key(|&i| times_ms[i]);
    let mut tiles: Vec<Option<SheetTile>> = (0..times_ms.len()).map(|_| None).collect();

    for i in order {
        let t = times_ms[i];
        replay
            .seek_with_index(&cast.events, &cast.header, t, Some(&index))
            .map_err(|e| format!("replay error: {}", e))?;
        let scale = base_size;
        let screen = VtScreen::with_canvas(&replay.vt, scale.0, scale.1);
        let cells = compose_sheet_tile_cells(&screen, scale, crop, tile_cols, tile_rows);
        let cursor = replay.vt.cursor();
        let cursor_visible = cursor.visible && scale.0 > 0 && scale.1 > 0;
        let mut base_cursor_col = if cursor_visible {
            cursor.col.min(scale.0 - 1)
        } else {
            0
        };
        let base_cursor_row = if cursor_visible {
            cursor.row.min(scale.1 - 1)
        } else {
            0
        };
        if cursor_visible
            && screen.cell(base_cursor_row, base_cursor_col).width == 0
            && base_cursor_col > 0
        {
            base_cursor_col -= 1;
        }
        let (cursor_visible, cursor_col, cursor_row) =
            crop_cursor_position(cursor_visible, base_cursor_col, base_cursor_row, crop);
        tiles[i] = Some(SheetTile {
            cells,
            label: format_duration(t),
            cursor_row,
            cursor_col,
            cursor_visible,
        });
    }

    let tiles: Vec<SheetTile> = tiles
        .into_iter()
        .map(|tile| tile.expect("every sample tile is populated"))
        .collect();
    let screen = SheetScreen::new(tile_cols, tile_rows, cols, no_label, tiles);
    let frame = renderer.render(&screen)?;
    let output = SheetOutput {
        width: frame.width,
        height: frame.height,
        cols: effective_sheet_cols(cols, times_ms.len()),
        times_ms: times_ms.to_vec(),
    };
    Ok((frame, output))
}

pub fn run_sheet(args: &SheetArgs) -> Result<(), String> {
    let cast = Cast::load(&args.cast)?;
    if let Some(recovery) = &cast.recovered {
        eprintln!("{}", recovery.message());
    }
    let format = screenshot_format(&args.output)?;
    let times_ms = select_samples(args, cast.total_ms())?;
    let options = build_render_options(
        args.theme.as_deref(),
        &cast.header,
        args.font_size_px,
        args.font_families.as_deref(),
        args.line_height,
    )?;
    let (frame, output) =
        render_sheet_bytes(&cast, &times_ms, args.cols, args.no_label, args.crop, options)?;
    let bytes = vt_render::encode::encode(&frame, format, None)?;
    atomic_write_bytes(&args.output, &bytes)?;
    let format_label = format_name(format);
    if args.json {
        let summary = json!({
            "output": args.output.display().to_string(),
            "format": format_label,
            "width": output.width,
            "height": output.height,
            "cols": output.cols,
            "count": output.times_ms.len(),
            "times_ms": output.times_ms,
            "crop": crop_json(args.crop),
        });
        print_json(&summary)?;
    } else {
        println!(
            "wrote {} ({}, {}x{}, {} times)",
            args.output.display(),
            format_label,
            output.width,
            output.height,
            output.times_ms.len()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    fn base_args(list: &[&str]) -> SheetArgs {
        parse_sheet_args(&args(list)).unwrap()
    }

    fn cast_with(events: &str) -> Cast {
        let text = format!(
            "{{\"version\":3,\"term\":{{\"cols\":6,\"rows\":2}}}}\n{}",
            events
        );
        Cast::parse(Path::new("sheet.cast"), &text).unwrap()
    }

    #[test]
    fn parse_at_every_and_options() {
        let parsed = base_args(&[
            "demo.cast",
            "--at",
            "0,0.5",
            "--at",
            "1.5",
            "-o",
            "out.PNG",
            "--cols",
            "2",
            "--no-label",
            "--theme",
            "github-dark",
            "--font-size",
            "18",
            "--font-family",
            "DejaVu Sans Mono, Noto Sans Mono",
            "--line-height",
            "1.4",
            "--json",
        ]);
        assert_eq!(parsed.at_ms, Some(vec![0, 500, 1500]));
        assert_eq!(parsed.output, PathBuf::from("out.PNG"));
        assert_eq!(parsed.cols, 2);
        assert!(parsed.no_label);
        assert_eq!(parsed.theme.as_deref(), Some("github-dark"));
        assert_eq!(parsed.font_size_px, Some(18.0));
        assert_eq!(
            parsed.font_families,
            Some(vec![
                "DejaVu Sans Mono".to_string(),
                "Noto Sans Mono".to_string()
            ])
        );
        assert_eq!(parsed.line_height, Some(1.4));
        assert!(parsed.json);

        let parsed = base_args(&[
            "demo.cast",
            "--every",
            "1m",
            "--from",
            "1s",
            "--to",
            "3m",
            "-o",
            "out.jpg",
        ]);
        assert_eq!(parsed.every_ms, Some(60_000));
        assert_eq!(parsed.from_ms, Some(1000));
        assert_eq!(parsed.to_ms, Some(180_000));
        assert_eq!(parsed.cols, DEFAULT_SHEET_COLS);
        assert!(!parsed.no_label);
    }

    #[test]
    fn parse_rejects_invalid_combinations() {
        for list in [
            vec!["a.cast", "-o", "a.png"],
            vec!["a.cast", "--at", "0", "--every", "1s", "-o", "a.png"],
            vec!["a.cast", "--at", "0", "--from", "1s", "-o", "a.png"],
            vec!["a.cast", "--at", "0", "--to", "1s", "-o", "a.png"],
            vec!["a.cast", "--every", "0", "-o", "a.png"],
            vec!["a.cast", "--every", "-1s", "-o", "a.png"],
            vec!["a.cast", "--at", "bad", "-o", "a.png"],
            vec!["a.cast", "--at", "0,", "-o", "a.png"],
            vec!["a.cast", "--at", "0", "-o", "a.png", "--cols", "0"],
            vec!["a.cast", "--at", "0", "-o", "a.png", "--cols", "x"],
            vec!["a.cast", "--at", "0", "-o", "a.png", "--bogus"],
            vec!["a.cast", "--at", "0"],
            vec!["--at", "0", "-o", "a.png"],
            vec!["a.cast", "--at", "0", "-o", "a.gif"],
        ] {
            assert!(
                parse_sheet_args(&args(&list)).is_err(),
                "expected error for {:?}",
                list
            );
        }
    }

    #[test]
    fn at_samples_clamp_and_preserve_order() {
        let parsed = base_args(&["a.cast", "--at", "3,0,1.5", "-o", "a.png"]);
        assert_eq!(select_samples(&parsed, 2000).unwrap(), vec![2000, 0, 1500]);
    }

    #[test]
    fn every_samples_include_from_and_append_to() {
        let parsed = base_args(&[
            "a.cast", "--every", "500ms", "--from", "0", "--to", "2s", "-o", "a.png",
        ]);
        assert_eq!(
            select_samples(&parsed, 5000).unwrap(),
            vec![0, 500, 1000, 1500, 2000]
        );

        let parsed = base_args(&[
            "a.cast", "--every", "600ms", "--from", "100ms", "--to", "1.5s", "-o", "a.png",
        ]);
        assert_eq!(
            select_samples(&parsed, 5000).unwrap(),
            vec![100, 700, 1300, 1500]
        );

        let parsed = base_args(&[
            "a.cast", "--every", "1s", "--from", "1s", "--to", "1.5s", "-o", "a.png",
        ]);
        assert_eq!(select_samples(&parsed, 5000).unwrap(), vec![1000, 1500]);
    }

    #[test]
    fn every_validates_range_and_sample_cap() {
        let bad_range = base_args(&[
            "a.cast", "--every", "1s", "--from", "2s", "--to", "2s", "-o", "a.png",
        ]);
        assert!(select_samples(&bad_range, 5000).is_err());

        let too_long = base_args(&["a.cast", "--every", "1s", "--to", "9s", "-o", "a.png"]);
        assert!(select_samples(&too_long, 5000).is_err());
        let too_far = base_args(&["a.cast", "--every", "1s", "--to", "6s", "-o", "a.png"]);
        assert!(select_samples(&too_far, 5000).is_err());

        // 恰好 256 个采样点允许,再多一个报错。
        let ok = base_args(&["a.cast", "--every", "1ms", "--to", "255ms", "-o", "a.png"]);
        assert_eq!(select_samples(&ok, 1000).unwrap().len(), 256);
        let over = base_args(&["a.cast", "--every", "1ms", "--to", "256ms", "-o", "a.png"]);
        assert!(select_samples(&over, 1000).is_err());

        let many_at: Vec<String> = (0..257).map(|i| i.to_string()).collect();
        let mut at_args = vec![
            "a.cast".to_string(),
            "--at".to_string(),
            many_at.join(","),
            "-o".to_string(),
            "a.png".to_string(),
        ];
        let parsed = parse_sheet_args(&at_args).unwrap();
        assert!(select_samples(&parsed, 1000).is_err());
        at_args.clear();
    }

    #[test]
    fn dimensions_include_labels_and_unit_cell_gaps() {
        // 4 tiles, cols=3 -> rows=2; tile 6x2, label 1
        let (w, h, rows) = sheet_dimensions(6, 2, 3, 4, false);
        assert_eq!(rows, 2);
        assert_eq!(w, 3 * 6 + 2);
        assert_eq!(h, 2 * (2 + 1) + 1);
        let (w, h, _) = sheet_dimensions(6, 2, 3, 4, true);
        assert_eq!(w, 3 * 6 + 2);
        assert_eq!(h, 2 * 2 + 1);
        // 采样数少于 --cols 时不留空尾列
        let (w, h, rows) = sheet_dimensions(6, 2, 4, 1, false);
        assert_eq!(rows, 1);
        assert_eq!(w, 6);
        assert_eq!(h, 3);
        let (w, h, rows) = sheet_dimensions(6, 2, 4, 2, true);
        assert_eq!(rows, 1);
        assert_eq!(w, 2 * 6 + 1);
        assert_eq!(h, 2);
    }

    #[test]
    fn composite_screen_lays_out_labels_tiles_and_gaps() {
        let tiles = vec![
            SheetTile {
                cells: vec![CellView::new('A'); 6 * 2],
                label: "0.000s".to_string(),
                cursor_row: 0,
                cursor_col: 0,
                cursor_visible: false,
            },
            SheetTile {
                cells: vec![CellView::new('B'); 6 * 2],
                label: "1.000s".to_string(),
                cursor_row: 0,
                cursor_col: 0,
                cursor_visible: true,
            },
        ];
        let screen = SheetScreen::new(6, 2, 2, false, tiles);
        assert_eq!(screen.cols(), 2 * 6 + 1);
        assert_eq!(screen.rows(), 1 * 3);
        assert_eq!(screen.cell(0, 0).ch, '0');
        assert_eq!(screen.cell(0, 5).ch, 's');
        assert_eq!(screen.cell(0, 6).ch, ' ');
        assert_eq!(screen.cell(1, 0).ch, 'A');
        assert_eq!(screen.cell(2, 0).ch, 'A');
        assert_eq!(screen.cell(1, 7).ch, 'B');
        assert!(screen.cell(1, 7).attrs.inverse);
        assert!(!screen.cell(1, 0).attrs.inverse);
        assert_eq!(screen.cell(1, 6).ch, ' ');
    }

    #[test]
    fn parse_sheet_crop_and_reject_bad_specs() {
        let parsed = base_args(&[
            "a.cast",
            "--at",
            "0",
            "--crop",
            "1,2,3,4",
            "-o",
            "a.png",
        ]);
        assert_eq!(
            parsed.crop,
            Some(CellRect {
                col: 1,
                row: 2,
                cols: 3,
                rows: 4
            })
        );
        let default = base_args(&["a.cast", "--at", "0", "-o", "a.png"]);
        assert_eq!(default.crop, None);

        for list in [
            vec!["a.cast", "--at", "0", "-o", "a.png", "--crop"],
            vec![
                "a.cast", "--at", "0", "-o", "a.png", "--crop", "1,2,3,4", "--crop",
                "1,2,3,4",
            ],
            vec!["a.cast", "--at", "0", "-o", "a.png", "--crop", "1,2,3"],
            vec!["a.cast", "--at", "0", "-o", "a.png", "--crop", "1,2,0,4"],
        ] {
            assert!(parse_sheet_args(&args(&list)).is_err(), "{:?}", list);
        }
    }

    #[test]
    fn crop_tile_extraction_pads_out_of_base_and_maps_cursor() {
        let mut vt = avt::Vt::builder().size(4, 2).scrollback_limit(0).build();
        vt.feed_str("ABCD\r\nEFGH");
        let screen = VtScreen::with_canvas(&vt, 4, 2);
        let crop = CellRect {
            col: 2,
            row: 1,
            cols: 3,
            rows: 2,
        };
        let cells = compose_sheet_tile_cells(&screen, (4, 2), Some(crop), 3, 2);
        assert_eq!(cells.len(), 6);
        assert_eq!(cells[0].ch, 'G');
        assert_eq!(cells[1].ch, 'H');
        assert_eq!(cells[2].ch, ' ');
        assert!(cells[3..].iter().all(|cell| cell.ch == ' ' && cell.width == 1));

        assert_eq!(crop_cursor_position(true, 2, 1, Some(crop)), (true, 0, 0));
        assert_eq!(crop_cursor_position(true, 4, 1, Some(crop)), (true, 2, 0));
        assert_eq!(crop_cursor_position(true, 1, 1, Some(crop)), (false, 0, 0));
        assert_eq!(crop_cursor_position(true, 2, 0, Some(crop)), (false, 0, 0));
        assert_eq!(crop_cursor_position(false, 2, 1, Some(crop)), (false, 0, 0));
    }

    #[test]
    fn cropped_sheet_uses_crop_tile_dimensions_labels_and_layout() {
        let cast = cast_with(
            "[0, \"o\", \"ABCDEF\\r\\nGHIJKL\"]\n[0.5, \"o\", \"123456\\r\\n7890ab\"]\n",
        );
        let crop = CellRect {
            col: 1,
            row: 1,
            cols: 2,
            rows: 1,
        };
        let options = build_render_options(None, &cast.header, None, None, None).unwrap();
        let (frame, output) =
            render_sheet_bytes(&cast, &[0, 500], 2, false, Some(crop), options).unwrap();
        let (w_cells, h_cells, _) = sheet_dimensions(crop.cols, crop.rows, 2, 2, false);
        let renderer = vt_render::Renderer::new(
            build_render_options(None, &cast.header, None, None, None).unwrap(),
        )
        .unwrap();
        assert_eq!(
            (output.width, output.height),
            renderer.frame_size(w_cells, h_cells)
        );
        assert_eq!((frame.width, frame.height), (output.width, output.height));
        assert_eq!(output.times_ms, vec![0, 500]);

        let tiles = vec![
            SheetTile {
                cells: vec![CellView::new('A'); 2],
                label: "0.000s".to_string(),
                cursor_row: 0,
                cursor_col: 0,
                cursor_visible: false,
            },
            SheetTile {
                cells: vec![CellView::new('B'); 2],
                label: "1.000s".to_string(),
                cursor_row: 0,
                cursor_col: 1,
                cursor_visible: true,
            },
        ];
        let screen = SheetScreen::new(crop.cols, crop.rows, 2, false, tiles);
        assert_eq!(screen.cols(), 2 * 2 + 1);
        assert_eq!(screen.rows(), 2);
        assert_eq!(screen.cell(0, 0).ch, '0');
        assert_eq!(screen.cell(0, 1).ch, '.');
        assert_eq!(screen.cell(0, 2).ch, ' ');
        assert_eq!(screen.cell(1, 0).ch, 'A');
        assert_eq!(screen.cell(1, 1).ch, 'A');
        assert_eq!(screen.cell(1, 2).ch, ' ');
        assert_eq!(screen.cell(1, 3).ch, 'B');
        assert_eq!(screen.cell(1, 4).ch, 'B');
        assert!(screen.cell(1, 4).attrs.inverse);
        assert!(!screen.cell(1, 3).attrs.inverse);
    }

    #[test]
    fn render_sheet_respects_resize_canvas_and_formats() {
        let cast =
            cast_with("[0, \"o\", \"AAAAAA\"]\n[0.5, \"r\", \"3x1\"]\n[0.5, \"o\", \"BC\"]\n");
        let options = build_render_options(None, &cast.header, None, None, None).unwrap();
        let (frame, output) =
            render_sheet_bytes(&cast, &[0, 500, 5000], 2, false, None, options).unwrap();
        let (tile_cols, tile_rows) = (6usize, 2usize);
        let (w_cells, h_cells, _) = sheet_dimensions(tile_cols, tile_rows, 2, 3, false);
        let renderer = vt_render::Renderer::new(
            build_render_options(None, &cast.header, None, None, None).unwrap(),
        )
        .unwrap();
        assert_eq!(
            (output.width, output.height),
            renderer.frame_size(w_cells, h_cells)
        );
        assert_eq!((frame.width, frame.height), (output.width, output.height));
        assert_eq!(output.cols, 2);
        assert_eq!(output.times_ms, vec![0, 500, 5000]);
        assert_eq!(
            frame.pixels.len(),
            frame.width as usize * frame.height as usize * 4
        );

        // 第一个给定采样时刻决定固定 tile 尺寸(这里 500ms 处已 resize 为 3x1)
        let options = build_render_options(None, &cast.header, None, None, None).unwrap();
        let (_, ordered) = render_sheet_bytes(&cast, &[500, 0], 2, true, None, options).unwrap();
        let renderer = vt_render::Renderer::new(
            build_render_options(None, &cast.header, None, None, None).unwrap(),
        )
        .unwrap();
        let (w_cells, h_cells, _) = sheet_dimensions(3, 1, 2, 2, true);
        assert_eq!(
            (ordered.width, ordered.height),
            renderer.frame_size(w_cells, h_cells)
        );
    }
}
