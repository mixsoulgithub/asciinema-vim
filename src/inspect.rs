use crate::cast::{Cast, Event};
use crate::changes::ChangeTracker;
use crate::replay::{apply_event, new_vt, Replay};
use crate::timeline::TimelineIndex;
use avt::{Cell, Color, Pen, Vt};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const DEFAULT_DIFF_LIMIT: usize = 200;
const TOP_CHARS: usize = 10;

const ATTR_BLINK: u8 = 1 << 0;
const ATTR_BOLD: u8 = 1 << 1;
const ATTR_FAINT: u8 = 1 << 2;
const ATTR_INVERSE: u8 = 1 << 3;
const ATTR_ITALIC: u8 = 1 << 4;
const ATTR_STRIKETHROUGH: u8 = 1 << 5;
const ATTR_UNDERLINE: u8 = 1 << 6;

pub fn run(args: &[String]) -> Result<ExitCode, String> {
    let Some(command) = args.first() else {
        return Err("missing inspect subcommand".to_string());
    };
    let rest = &args[1..];
    if rest.iter().any(|a| a == "-h" || a == "--help") {
        print!("{}", subcommand_usage(command));
        return Ok(ExitCode::SUCCESS);
    }
    match command.as_str() {
        "inspect" => run_inspect(rest),
        "dump" => run_dump(rest),
        "diff" => run_diff(rest),
        "check" => run_check(rest),
        other => Err(format!("unknown inspect subcommand {:?}", other)),
    }
}

fn subcommand_usage(command: &str) -> String {
    match command {
        "inspect" => format!(
            "usage: asciinema-vim inspect <cast> [--json] [--frame-gap-ms <MS>]\n"
        ),
        "dump" => format!(
            "usage: asciinema-vim dump <cast> --at <t>[,<t>...] [--json] [--format json|text|ansi] [--frame-gap-ms <MS>]\n"
        ),
        "diff" => format!(
            "usage: asciinema-vim diff <cast> --from <t1> --to <t2> [--json] [--limit <N>]\n       asciinema-vim diff <castA> <castB> --at <t> [--json] [--limit <N>]\n"
        ),
        "check" => format!(
            "usage: asciinema-vim check <cast> [--json] [--frame-gap-ms <MS>] [--min-fps <F>] [--max-frame-gap-ms <M>] [--max-changed-cells <N>] [--max-to-blank-cells <N>] [--forbid-blank-frames]\n"
        ),
        _ => String::new(),
    }
}

fn print_json(value: &Value) -> Result<(), String> {
    let text = serde_json::to_string(value).map_err(|e| format!("failed to encode json: {}", e))?;
    println!("{}", text);
    Ok(())
}

fn load_cast(path: &Path) -> Result<Cast, String> {
    let cast = Cast::load(path)?;
    if let Some(recovery) = &cast.recovered {
        eprintln!("{}", recovery.message());
    }
    Ok(cast)
}

fn next_value<'a>(args: &'a [String], index: &mut usize, flag: &str) -> Result<&'a str, String> {
    *index += 1;
    args.get(*index)
        .map(String::as_str)
        .ok_or_else(|| format!("{} needs a value", flag))
}

fn parse_nonneg_i64(flag: &str, value: &str) -> Result<i64, String> {
    let parsed: i64 = value
        .parse()
        .map_err(|_| format!("{} must be a non-negative integer, got {:?}", flag, value))?;
    if parsed < 0 {
        return Err(format!("{} must be non-negative, got {:?}", flag, value));
    }
    Ok(parsed)
}

fn parse_nonneg_usize(flag: &str, value: &str) -> Result<usize, String> {
    value
        .parse()
        .map_err(|_| format!("{} must be a non-negative integer, got {:?}", flag, value))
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

fn parse_time_seconds(flag: &str, value: &str) -> Result<i64, String> {
    let seconds = parse_nonneg_f64(flag, value)?;
    let ms = seconds * 1000.0;
    if ms > i64::MAX as f64 {
        return Err(format!("{} is too large: {:?}", flag, value));
    }
    Ok(ms.round() as i64)
}

fn parse_time_list(flag: &str, value: &str, out: &mut Vec<i64>) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("{} needs at least one time", flag));
    }
    for part in value.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            return Err(format!("{} contains an empty time", flag));
        }
        out.push(parse_time_seconds(flag, trimmed)?);
    }
    Ok(())
}

// 单元格规范签名;宽字符尾 width == 0,比较时统一跳过
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
struct CellKey {
    ch: char,
    width: u8,
    fg: Option<Color>,
    bg: Option<Color>,
    attrs: u8,
}

impl CellKey {
    fn blank() -> CellKey {
        CellKey {
            ch: ' ',
            width: 1,
            fg: None,
            bg: None,
            attrs: 0,
        }
    }

    fn is_blank(&self) -> bool {
        self.width != 0
            && self.ch == ' '
            && self.fg.is_none()
            && self.bg.is_none()
            && self.attrs == 0
    }
}

fn attrs_mask(pen: &Pen) -> u8 {
    let mut mask = 0u8;
    if pen.is_blink() {
        mask |= ATTR_BLINK;
    }
    if pen.is_bold() {
        mask |= ATTR_BOLD;
    }
    if pen.is_faint() {
        mask |= ATTR_FAINT;
    }
    if pen.is_inverse() {
        mask |= ATTR_INVERSE;
    }
    if pen.is_italic() {
        mask |= ATTR_ITALIC;
    }
    if pen.is_strikethrough() {
        mask |= ATTR_STRIKETHROUGH;
    }
    if pen.is_underline() {
        mask |= ATTR_UNDERLINE;
    }
    mask
}

// 按字典序输出属性名
fn attr_names(mask: u8) -> Vec<&'static str> {
    let mut names = Vec::new();
    if mask & ATTR_BLINK != 0 {
        names.push("blink");
    }
    if mask & ATTR_BOLD != 0 {
        names.push("bold");
    }
    if mask & ATTR_FAINT != 0 {
        names.push("faint");
    }
    if mask & ATTR_INVERSE != 0 {
        names.push("inverse");
    }
    if mask & ATTR_ITALIC != 0 {
        names.push("italic");
    }
    if mask & ATTR_STRIKETHROUGH != 0 {
        names.push("strikethrough");
    }
    if mask & ATTR_UNDERLINE != 0 {
        names.push("underline");
    }
    names
}

fn cell_key(cell: &Cell) -> CellKey {
    let pen = cell.pen();
    CellKey {
        ch: cell.char(),
        width: cell.width(),
        fg: pen.foreground(),
        bg: pen.background(),
        attrs: attrs_mask(pen),
    }
}

fn color_json(color: Option<Color>) -> Value {
    match color {
        None => Value::Null,
        Some(Color::Indexed(idx)) => Value::String(format!("idx:{}", idx)),
        Some(Color::RGB(rgb)) => Value::String(format!("#{:02x}{:02x}{:02x}", rgb.r, rgb.g, rgb.b)),
    }
}

fn color_text(color: Option<Color>) -> String {
    match color {
        None => "default".to_string(),
        Some(Color::Indexed(idx)) => format!("idx:{}", idx),
        Some(Color::RGB(rgb)) => {
            format!("#{:02x}{:02x}{:02x}", rgb.r, rgb.g, rgb.b)
        }
    }
}

fn cell_json(key: &CellKey) -> Value {
    let ch = if key.width == 0 {
        String::new()
    } else {
        key.ch.to_string()
    };
    json!({
        "ch": ch,
        "width": key.width,
        "fg": color_json(key.fg),
        "bg": color_json(key.bg),
        "attrs": attr_names(key.attrs),
    })
}

fn cell_text(key: &CellKey) -> String {
    let ch = if key.width == 0 {
        String::new()
    } else {
        key.ch.escape_default().to_string()
    };
    let attrs = attr_names(key.attrs).join(",");
    format!(
        "ch='{}' width={} fg={} bg={} attrs=[{}]",
        ch,
        key.width,
        color_text(key.fg),
        color_text(key.bg),
        attrs
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ScreenGrid {
    cols: usize,
    rows: usize,
    cells: Vec<CellKey>,
}

impl ScreenGrid {
    fn empty() -> ScreenGrid {
        ScreenGrid {
            cols: 0,
            rows: 0,
            cells: Vec::new(),
        }
    }

    fn get(&self, row: usize, col: usize) -> Option<&CellKey> {
        if row < self.rows && col < self.cols {
            Some(&self.cells[row * self.cols + col])
        } else {
            None
        }
    }

    fn nonempty_count(&self) -> usize {
        self.cells
            .iter()
            .filter(|c| c.width != 0 && !c.is_blank())
            .count()
    }
}

fn capture_screen_into(vt: &Vt, out: &mut ScreenGrid) {
    let (cols, rows) = vt.size();
    out.cols = cols;
    out.rows = rows;
    out.cells.clear();
    out.cells.reserve(cols * rows);
    for row in 0..rows {
        let line_cells = vt.line(row).cells();
        for col in 0..cols {
            let cell = line_cells.get(col).copied().unwrap_or_default();
            out.cells.push(cell_key(&cell));
        }
    }
}

fn capture_screen(vt: &Vt) -> ScreenGrid {
    let mut grid = ScreenGrid::empty();
    capture_screen_into(vt, &mut grid);
    grid
}

fn vt_nonempty_count(vt: &Vt) -> usize {
    let (cols, rows) = vt.size();
    let mut count = 0usize;
    for row in 0..rows {
        let line_cells = vt.line(row).cells();
        for col in 0..cols {
            let cell = line_cells.get(col).copied().unwrap_or_default();
            let key = cell_key(&cell);
            if key.width != 0 && !key.is_blank() {
                count += 1;
            }
        }
    }
    count
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct GridCompare {
    changed_cells: usize,
    changed_rows: usize,
    by_char: usize,
    by_fg: usize,
    by_bg: usize,
    by_attrs: usize,
    nonblank_to_blank: usize,
    blank_to_nonblank: usize,
}

fn compare_grids<F>(a: &ScreenGrid, b: &ScreenGrid, mut visit: F) -> GridCompare
where
    F: FnMut(usize, usize, &CellKey, &CellKey),
{
    let blank = CellKey::blank();
    let rows = a.rows.max(b.rows);
    let cols = a.cols.max(b.cols);
    let mut stats = GridCompare::default();
    for row in 0..rows {
        let mut row_changed = false;
        for col in 0..cols {
            let ka = a.get(row, col).unwrap_or(&blank);
            let kb = b.get(row, col).unwrap_or(&blank);
            // 宽字符尾不参与比较
            if ka.width == 0 || kb.width == 0 {
                continue;
            }
            if ka == kb {
                continue;
            }
            stats.changed_cells += 1;
            row_changed = true;
            if ka.ch != kb.ch {
                stats.by_char += 1;
            }
            if ka.fg != kb.fg {
                stats.by_fg += 1;
            }
            if ka.bg != kb.bg {
                stats.by_bg += 1;
            }
            if ka.attrs != kb.attrs {
                stats.by_attrs += 1;
            }
            let a_blank = ka.is_blank();
            let b_blank = kb.is_blank();
            if !a_blank && b_blank {
                stats.nonblank_to_blank += 1;
            }
            if a_blank && !b_blank {
                stats.blank_to_nonblank += 1;
            }
            visit(row, col, ka, kb);
        }
        if row_changed {
            stats.changed_rows += 1;
        }
    }
    stats
}

fn percentile(sorted: &[i64], p: u32) -> i64 {
    if sorted.is_empty() {
        return 0;
    }
    // nearest-rank: ceil(p*n/100), 至少 1
    let n = sorted.len();
    let rank = ((p as usize * n + 99) / 100).clamp(1, n);
    sorted[rank - 1]
}

fn sorted_percentiles(values: &[i64]) -> (i64, i64, i64, i64) {
    if values.is_empty() {
        return (0, 0, 0, 0);
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let p50 = percentile(&sorted, 50);
    let p95 = percentile(&sorted, 95);
    let p99 = percentile(&sorted, 99);
    let max = *sorted.last().unwrap_or(&0);
    (p50, p95, p99, max)
}

fn rate_per_second(count: usize, duration_ms: i64) -> f64 {
    if duration_ms <= 0 {
        return 0.0;
    }
    let rate = count as f64 / (duration_ms as f64 / 1000.0);
    if rate.is_finite() {
        rate
    } else {
        0.0
    }
}

// 交互 HUD 使用的逐帧指标,与 inspect 共用 cell 规范签名和 blank 定义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameStat {
    pub start_ms: i64,
    pub dt_ms: i64,
    pub changed: usize,
    pub cells: usize,
}

pub(crate) fn compute_frame_stats(
    events: &[Event],
    header: &crate::cast::Header,
) -> Result<Vec<FrameStat>, String> {
    let mut vt = new_vt(header.cols, header.rows);
    let mut tracker = ChangeTracker::new(&vt);
    let mut idx = 0usize;

    // 时间戳 <= 0 的事件属于首帧
    while idx < events.len() && events[idx].t_ms <= 0 {
        let t_ms = events[idx].t_ms;
        let mut changed_lines = Vec::new();
        let mut rebuild_all = false;
        while idx < events.len() && events[idx].t_ms == t_ms {
            let effect = apply_event(&mut vt, &events[idx], idx)
                .map_err(|e| format!("replay error: {}", e))?;
            if effect.rebuild_all {
                rebuild_all = true;
            } else {
                changed_lines.extend(effect.changed_lines);
            }
            idx += 1;
        }
        tracker.observe_group(&vt, &changed_lines, rebuild_all);
    }

    let mut prev_screen = capture_screen(&vt);
    let mut frames = vec![FrameStat {
        start_ms: 0,
        dt_ms: 0,
        changed: 0,
        cells: prev_screen.nonempty_count(),
    }];
    let mut last_start = 0i64;

    while idx < events.len() {
        let t_ms = events[idx].t_ms;
        let mut changed_lines = Vec::new();
        let mut rebuild_all = false;
        while idx < events.len() && events[idx].t_ms == t_ms {
            let effect = apply_event(&mut vt, &events[idx], idx)
                .map_err(|e| format!("replay error: {}", e))?;
            if effect.rebuild_all {
                rebuild_all = true;
            } else {
                changed_lines.extend(effect.changed_lines);
            }
            idx += 1;
        }
        let visible = tracker.observe_group(&vt, &changed_lines, rebuild_all);
        if !visible {
            continue;
        }
        let next_screen = capture_screen(&vt);
        let compare = compare_grids(&prev_screen, &next_screen, |_, _, _, _| {});
        let start_ms = t_ms.max(0);
        frames.push(FrameStat {
            start_ms,
            dt_ms: (start_ms - last_start).max(0),
            changed: compare.changed_cells,
            cells: next_screen.nonempty_count(),
        });
        last_start = start_ms;
        prev_screen = next_screen;
    }
    Ok(frames)
}

#[derive(Debug, Default, Clone, PartialEq)]
struct Thresholds {
    min_fps: Option<f64>,
    max_frame_gap_ms: Option<i64>,
    max_changed_cells: Option<usize>,
    max_to_blank_cells: Option<usize>,
    forbid_blank_frames: bool,
}

impl Thresholds {
    fn to_json(&self) -> Value {
        json!({
            "min_fps": self.min_fps,
            "max_frame_gap_ms": self.max_frame_gap_ms,
            "max_changed_cells": self.max_changed_cells,
            "max_to_blank_cells": self.max_to_blank_cells,
            "forbid_blank_frames": self.forbid_blank_frames,
        })
    }
}

#[derive(Debug, Clone)]
struct Violation {
    rule: &'static str,
    frame: usize,
    time_ms: i64,
    value: Value,
    threshold: Value,
}

impl Violation {
    fn to_json(&self) -> Value {
        json!({
            "rule": self.rule,
            "frame": self.frame,
            "time_ms": self.time_ms,
            "value": self.value,
            "threshold": self.threshold,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
struct CastInfo {
    path: String,
    cols: usize,
    rows: usize,
    duration_ms: i64,
    file_bytes: u64,
    events: usize,
    output_events: usize,
    data_bytes: usize,
    recovered: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct EventInfo {
    per_second: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct FrameGapStats {
    p50: i64,
    p95: i64,
    p99: i64,
    max: i64,
}

#[derive(Debug, Clone, PartialEq)]
struct FrameInfo {
    count: usize,
    avg_fps: f64,
    gap_ms: FrameGapStats,
    max_gap_frame: usize,
    max_gap_time_ms: i64,
}

#[derive(Debug, Clone, PartialEq)]
struct ToBlankInfo {
    max: i64,
    max_frame: usize,
    max_time_ms: i64,
}

#[derive(Debug, Clone, PartialEq)]
struct CellChangeInfo {
    compared: usize,
    median: i64,
    p95: i64,
    p99: i64,
    max: i64,
    max_frame: usize,
    max_time_ms: i64,
    nonzero_frames: usize,
    to_blank: ToBlankInfo,
}

#[derive(Debug, Clone, PartialEq)]
struct ResizeInfo {
    time_ms: i64,
    cols: usize,
    rows: usize,
}

#[derive(Debug, Clone, PartialEq)]
struct ScreenInfo {
    initial_nonempty: usize,
    final_nonempty: usize,
    min_nonempty: usize,
    max_nonempty: usize,
    blank_frames_after_paint: Vec<usize>,
    resizes: Vec<ResizeInfo>,
}

#[derive(Debug, Clone, PartialEq)]
struct CharsInfo {
    distinct: usize,
    top: Vec<(char, usize)>,
}

#[derive(Debug, Clone, PartialEq)]
struct ColorsInfo {
    distinct_fg: usize,
    distinct_bg: usize,
}

#[derive(Debug, Clone, PartialEq)]
struct InspectReport {
    cast: CastInfo,
    events: EventInfo,
    frames: FrameInfo,
    cell_changes: CellChangeInfo,
    screen: ScreenInfo,
    chars: CharsInfo,
    colors: ColorsInfo,
}

impl InspectReport {
    fn metrics_json(&self) -> Value {
        json!({
            "cast": {
                "path": self.cast.path,
                "cols": self.cast.cols,
                "rows": self.cast.rows,
                "duration_ms": self.cast.duration_ms,
                "file_bytes": self.cast.file_bytes,
                "events": self.cast.events,
                "output_events": self.cast.output_events,
                "data_bytes": self.cast.data_bytes,
                "recovered": self.cast.recovered,
            },
            "events": {
                "per_second": self.events.per_second,
            },
            "frames": {
                "count": self.frames.count,
                "avg_fps": self.frames.avg_fps,
                "gap_ms": {
                    "p50": self.frames.gap_ms.p50,
                    "p95": self.frames.gap_ms.p95,
                    "p99": self.frames.gap_ms.p99,
                    "max": self.frames.gap_ms.max,
                },
                "max_gap_frame": self.frames.max_gap_frame,
                "max_gap_time_ms": self.frames.max_gap_time_ms,
            },
            "cell_changes": {
                "compared": self.cell_changes.compared,
                "median": self.cell_changes.median,
                "p95": self.cell_changes.p95,
                "p99": self.cell_changes.p99,
                "max": self.cell_changes.max,
                "max_frame": self.cell_changes.max_frame,
                "max_time_ms": self.cell_changes.max_time_ms,
                "nonzero_frames": self.cell_changes.nonzero_frames,
                "to_blank": {
                    "max": self.cell_changes.to_blank.max,
                    "max_frame": self.cell_changes.to_blank.max_frame,
                    "max_time_ms": self.cell_changes.to_blank.max_time_ms,
                },
            },
            "screen": {
                "initial_nonempty": self.screen.initial_nonempty,
                "final_nonempty": self.screen.final_nonempty,
                "min_nonempty": self.screen.min_nonempty,
                "max_nonempty": self.screen.max_nonempty,
                "blank_frames_after_paint": self.screen.blank_frames_after_paint,
                "resizes": self.screen.resizes.iter().map(|r| json!({
                    "time_ms": r.time_ms,
                    "cols": r.cols,
                    "rows": r.rows,
                })).collect::<Vec<_>>(),
            },
            "chars": {
                "distinct": self.chars.distinct,
                "top": self.chars.top.iter().map(|(ch, count)| json!([ch.to_string(), count])).collect::<Vec<_>>(),
            },
            "colors": {
                "distinct_fg": self.colors.distinct_fg,
                "distinct_bg": self.colors.distinct_bg,
            },
        })
    }

    fn to_json(&self) -> Value {
        let mut value = self.metrics_json();
        if let Some(obj) = value.as_object_mut() {
            obj.insert(
                "schema".to_string(),
                Value::String("asciinema-vim.inspect/1".to_string()),
            );
        }
        value
    }
}

struct Analysis {
    report: InspectReport,
    violations: Vec<Violation>,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
enum ColorKey {
    Indexed(u8),
    Rgb(u8, u8, u8),
}

fn color_key(color: Option<Color>) -> Option<ColorKey> {
    match color {
        None => None,
        Some(Color::Indexed(idx)) => Some(ColorKey::Indexed(idx)),
        Some(Color::RGB(rgb)) => Some(ColorKey::Rgb(rgb.r, rgb.g, rgb.b)),
    }
}

fn analyze_cast(
    cast: &Cast,
    frame_gap_ms: i64,
    thresholds: Option<&Thresholds>,
) -> Result<Analysis, String> {
    let mut vt = new_vt(cast.header.cols, cast.header.rows);
    let duration_ms = cast.total_ms().max(0);
    let file_bytes = std::fs::metadata(&cast.path).map(|m| m.len()).unwrap_or(0);
    let output_events = cast
        .events
        .iter()
        .filter(|e| e.code.as_ref() == "o")
        .count();
    let data_bytes: usize = cast
        .events
        .iter()
        .filter(|e| e.code.as_ref() == "o")
        .map(|e| e.data.len())
        .sum();

    let initial_nonempty = vt_nonempty_count(&vt);
    let mut final_nonempty = initial_nonempty;
    let mut min_nonempty = initial_nonempty;
    let mut max_nonempty = initial_nonempty;
    let mut painted = false;

    let mut blank_frames_after_paint: Vec<usize> = Vec::new();
    let mut resizes: Vec<ResizeInfo> = Vec::new();
    let mut violations: Vec<Violation> = Vec::new();

    let mut frame_gaps: Vec<i64> = Vec::new();
    let mut changed_counts: Vec<i64> = Vec::new();
    let mut to_blank_counts: Vec<i64> = Vec::new();

    let mut frame_count = 0usize;
    let mut prev_frame_time: Option<i64> = None;
    let mut max_gap = 0i64;
    let mut max_gap_frame = 0usize;
    let mut max_gap_time_ms = 0i64;

    let mut max_changed = 0i64;
    let mut max_changed_frame = 0usize;
    let mut max_changed_time_ms = 0i64;
    let mut max_to_blank = 0i64;
    let mut max_to_blank_frame = 0usize;
    let mut max_to_blank_time_ms = 0i64;
    let mut nonzero_frames = 0usize;

    let mut prev_screen = ScreenGrid::empty();
    let mut curr_screen = ScreenGrid::empty();
    let mut has_prev = false;
    let mut idx = 0usize;
    while idx < cast.events.len() {
        let start = idx;
        let mut end = idx + 1;
        while end < cast.events.len()
            && cast.events[end].t_ms - cast.events[end - 1].t_ms <= frame_gap_ms
        {
            end += 1;
        }

        for event_idx in start..end {
            let event = &cast.events[event_idx];
            if event.code.as_ref() == "r" {
                let before = vt.size();
                apply_event(&mut vt, event, event_idx)
                    .map_err(|e| format!("replay error: {}", e))?;
                let after = vt.size();
                if after != before {
                    resizes.push(ResizeInfo {
                        time_ms: event.t_ms,
                        cols: after.0,
                        rows: after.1,
                    });
                }
            } else {
                apply_event(&mut vt, event, event_idx)
                    .map_err(|e| format!("replay error: {}", e))?;
            }
        }

        let frame_time = cast.events[end - 1].t_ms;
        let frame_idx = frame_count;
        frame_count += 1;

        if let Some(prev_t) = prev_frame_time {
            let gap = (frame_time - prev_t).max(0);
            frame_gaps.push(gap);
            if gap > max_gap {
                max_gap = gap;
                max_gap_frame = frame_idx;
                max_gap_time_ms = frame_time;
            }
            if let Some(limit) = thresholds.and_then(|t| t.max_frame_gap_ms) {
                if gap > limit {
                    violations.push(Violation {
                        rule: "max_frame_gap_ms",
                        frame: frame_idx,
                        time_ms: frame_time,
                        value: json!(gap),
                        threshold: json!(limit),
                    });
                }
            }
        }
        prev_frame_time = Some(frame_time);

        capture_screen_into(&vt, &mut curr_screen);
        let nonempty = curr_screen.nonempty_count();
        final_nonempty = nonempty;
        if nonempty < min_nonempty {
            min_nonempty = nonempty;
        }
        if nonempty > max_nonempty {
            max_nonempty = nonempty;
        }
        if nonempty > 0 {
            painted = true;
        } else if painted {
            blank_frames_after_paint.push(frame_idx);
            if thresholds.map_or(false, |t| t.forbid_blank_frames) {
                violations.push(Violation {
                    rule: "forbid_blank_frames",
                    frame: frame_idx,
                    time_ms: frame_time,
                    value: json!(0),
                    threshold: json!(1),
                });
            }
        }

        if has_prev {
            let stats = compare_grids(&prev_screen, &curr_screen, |_, _, _, _| {});
            let changed = stats.changed_cells as i64;
            let to_blank = stats.nonblank_to_blank as i64;
            changed_counts.push(changed);
            to_blank_counts.push(to_blank);
            if changed > 0 {
                nonzero_frames += 1;
            }
            if changed > max_changed {
                max_changed = changed;
                max_changed_frame = frame_idx;
                max_changed_time_ms = frame_time;
            }
            if to_blank > max_to_blank {
                max_to_blank = to_blank;
                max_to_blank_frame = frame_idx;
                max_to_blank_time_ms = frame_time;
            }
            if let Some(limit) = thresholds.and_then(|t| t.max_changed_cells) {
                if stats.changed_cells > limit {
                    violations.push(Violation {
                        rule: "max_changed_cells",
                        frame: frame_idx,
                        time_ms: frame_time,
                        value: json!(stats.changed_cells),
                        threshold: json!(limit),
                    });
                }
            }
            if let Some(limit) = thresholds.and_then(|t| t.max_to_blank_cells) {
                if stats.nonblank_to_blank > limit {
                    violations.push(Violation {
                        rule: "max_to_blank_cells",
                        frame: frame_idx,
                        time_ms: frame_time,
                        value: json!(stats.nonblank_to_blank),
                        threshold: json!(limit),
                    });
                }
            }
        }
        std::mem::swap(&mut prev_screen, &mut curr_screen);
        has_prev = true;
        idx = end;
    }

    let avg_fps = rate_per_second(frame_count, duration_ms);
    if let Some(min_fps) = thresholds.and_then(|t| t.min_fps) {
        if avg_fps < min_fps {
            violations.push(Violation {
                rule: "min_fps",
                frame: frame_count.saturating_sub(1),
                time_ms: duration_ms,
                value: json!(avg_fps),
                threshold: json!(min_fps),
            });
        }
    }

    let (gap_p50, gap_p95, gap_p99, gap_max) = sorted_percentiles(&frame_gaps);
    let (chg_median, chg_p95, chg_p99, chg_max) = sorted_percentiles(&changed_counts);

    let mut char_counts: BTreeMap<char, usize> = BTreeMap::new();
    let mut fg_colors: HashSet<ColorKey> = HashSet::new();
    let mut bg_colors: HashSet<ColorKey> = HashSet::new();
    let (final_cols, final_rows) = vt.size();
    for row in 0..final_rows {
        for cell in vt.line(row).cells().iter().take(final_cols) {
            if cell.width() == 0 {
                continue;
            }
            let key = cell_key(cell);
            if let Some(fg) = color_key(key.fg) {
                fg_colors.insert(fg);
            }
            if let Some(bg) = color_key(key.bg) {
                bg_colors.insert(bg);
            }
            if key.ch != ' ' {
                *char_counts.entry(key.ch).or_insert(0) += 1;
            }
        }
    }
    let distinct_chars = char_counts.len();
    let mut top_chars: Vec<(char, usize)> = char_counts.into_iter().collect();
    top_chars.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top_chars.truncate(TOP_CHARS);

    let report = InspectReport {
        cast: CastInfo {
            path: cast.path.display().to_string(),
            cols: cast.header.cols,
            rows: cast.header.rows,
            duration_ms,
            file_bytes,
            events: cast.events.len(),
            output_events,
            data_bytes,
            recovered: cast.recovered.is_some(),
        },
        events: EventInfo {
            per_second: rate_per_second(cast.events.len(), duration_ms),
        },
        frames: FrameInfo {
            count: frame_count,
            avg_fps,
            gap_ms: FrameGapStats {
                p50: gap_p50,
                p95: gap_p95,
                p99: gap_p99,
                max: gap_max,
            },
            max_gap_frame,
            max_gap_time_ms,
        },
        cell_changes: CellChangeInfo {
            compared: changed_counts.len(),
            median: chg_median,
            p95: chg_p95,
            p99: chg_p99,
            max: max_changed.max(chg_max),
            max_frame: max_changed_frame,
            max_time_ms: max_changed_time_ms,
            nonzero_frames,
            to_blank: ToBlankInfo {
                max: max_to_blank,
                max_frame: max_to_blank_frame,
                max_time_ms: max_to_blank_time_ms,
            },
        },
        screen: ScreenInfo {
            initial_nonempty,
            final_nonempty,
            min_nonempty,
            max_nonempty,
            blank_frames_after_paint,
            resizes,
        },
        chars: CharsInfo {
            distinct: distinct_chars,
            top: top_chars,
        },
        colors: ColorsInfo {
            distinct_fg: fg_colors.len(),
            distinct_bg: bg_colors.len(),
        },
    };

    Ok(Analysis { report, violations })
}

#[derive(Debug, Clone, PartialEq)]
struct InspectArgs {
    cast: PathBuf,
    json: bool,
    frame_gap_ms: i64,
}

fn parse_inspect_args(args: &[String]) -> Result<InspectArgs, String> {
    let mut cast: Option<PathBuf> = None;
    let mut json = false;
    let mut frame_gap_ms: Option<i64> = None;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--json" => json = true,
            "--frame-gap-ms" => {
                let value = next_value(args, &mut i, "--frame-gap-ms")?;
                if frame_gap_ms.is_some() {
                    return Err("duplicate option --frame-gap-ms".to_string());
                }
                frame_gap_ms = Some(parse_nonneg_i64("--frame-gap-ms", value)?);
            }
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
    Ok(InspectArgs {
        cast: cast.ok_or_else(|| "missing <cast> path".to_string())?,
        json,
        frame_gap_ms: frame_gap_ms.unwrap_or(0),
    })
}

fn run_inspect(args: &[String]) -> Result<ExitCode, String> {
    let parsed = parse_inspect_args(args)?;
    let cast = load_cast(&parsed.cast)?;
    let analysis = analyze_cast(&cast, parsed.frame_gap_ms, None)?;
    if parsed.json {
        print_json(&analysis.report.to_json())?;
    } else {
        let r = &analysis.report;
        println!(
            "cast: {} ({}x{}, {} ms)",
            r.cast.path, r.cast.cols, r.cast.rows, r.cast.duration_ms
        );
        println!(
            "events: {} (output {}, {} bytes)",
            r.cast.events, r.cast.output_events, r.cast.data_bytes
        );
        println!("event_rate_per_second: {:.3}", r.events.per_second);
        println!(
            "frames: {} (avg_fps {:.3})",
            r.frames.count, r.frames.avg_fps
        );
        println!(
            "frame_gap_ms: p50={} p95={} p99={} max={}",
            r.frames.gap_ms.p50, r.frames.gap_ms.p95, r.frames.gap_ms.p99, r.frames.gap_ms.max
        );
        println!(
            "cell_changes: compared={} median={} p95={} p99={} max={} nonzero={}",
            r.cell_changes.compared,
            r.cell_changes.median,
            r.cell_changes.p95,
            r.cell_changes.p99,
            r.cell_changes.max,
            r.cell_changes.nonzero_frames
        );
        println!(
            "screen: initial={} final={} min={} max={} blank_after_paint={} resizes={}",
            r.screen.initial_nonempty,
            r.screen.final_nonempty,
            r.screen.min_nonempty,
            r.screen.max_nonempty,
            r.screen.blank_frames_after_paint.len(),
            r.screen.resizes.len()
        );
        println!("chars_distinct: {}", r.chars.distinct);
        println!(
            "colors: fg={} bg={}",
            r.colors.distinct_fg, r.colors.distinct_bg
        );
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DumpFormat {
    Json,
    Text,
    Ansi,
}

#[derive(Debug, Clone, PartialEq)]
struct DumpArgs {
    cast: PathBuf,
    times_ms: Vec<i64>,
    format: DumpFormat,
}

fn parse_dump_format(value: &str) -> Result<DumpFormat, String> {
    match value {
        "json" => Ok(DumpFormat::Json),
        "text" => Ok(DumpFormat::Text),
        "ansi" => Ok(DumpFormat::Ansi),
        other => Err(format!(
            "--format must be json, text or ansi, got {:?}",
            other
        )),
    }
}

fn parse_dump_args(args: &[String]) -> Result<DumpArgs, String> {
    let mut cast: Option<PathBuf> = None;
    let mut times_ms: Vec<i64> = Vec::new();
    let mut json = false;
    let mut format: Option<DumpFormat> = None;
    let mut frame_gap_ms: Option<i64> = None;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--json" => json = true,
            "--at" => {
                let value = next_value(args, &mut i, "--at")?;
                parse_time_list("--at", value, &mut times_ms)?;
            }
            "--format" => {
                let value = next_value(args, &mut i, "--format")?;
                if format.is_some() {
                    return Err("duplicate option --format".to_string());
                }
                format = Some(parse_dump_format(value)?);
            }
            "--frame-gap-ms" => {
                let value = next_value(args, &mut i, "--frame-gap-ms")?;
                if frame_gap_ms.is_some() {
                    return Err("duplicate option --frame-gap-ms".to_string());
                }
                frame_gap_ms = Some(parse_nonneg_i64("--frame-gap-ms", value)?);
            }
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
    let cast = cast.ok_or_else(|| "missing <cast> path".to_string())?;
    if times_ms.is_empty() {
        return Err("--at is required".to_string());
    }
    let format = match (json, format) {
        (true, Some(DumpFormat::Text)) => {
            return Err("--json conflicts with --format text".to_string());
        }
        (true, Some(DumpFormat::Ansi)) => {
            return Err("--json conflicts with --format ansi".to_string());
        }
        (true, _) => DumpFormat::Json,
        (false, Some(f)) => f,
        (false, None) => DumpFormat::Text,
    };
    if format != DumpFormat::Json && times_ms.len() > 1 {
        return Err(format!(
            "--format {} only supports a single --at time",
            match format {
                DumpFormat::Text => "text",
                DumpFormat::Ansi => "ansi",
                DumpFormat::Json => "json",
            }
        ));
    }
    Ok(DumpArgs {
        cast,
        times_ms,
        format,
    })
}

#[derive(Debug, Clone, PartialEq)]
struct DumpFrame {
    at_ms: i64,
    grid: ScreenGrid,
    cursor_row: usize,
    cursor_col: usize,
    cursor_visible: bool,
}

impl DumpFrame {
    fn to_json(&self) -> Value {
        let rows: Vec<Value> = (0..self.grid.rows)
            .map(|row| {
                let cells: Vec<Value> = (0..self.grid.cols)
                    .map(|col| cell_json(self.grid.get(row, col).expect("grid cell in range")))
                    .collect();
                Value::Array(cells)
            })
            .collect();
        json!({
            "schema": "asciinema-vim.dump/1",
            "at_ms": self.at_ms,
            "cols": self.grid.cols,
            "rows": rows,
            "cursor": {
                "row": self.cursor_row,
                "col": self.cursor_col,
                "visible": self.cursor_visible,
            },
        })
    }
}

fn dump_frames(cast: &Cast, times_ms: &[i64]) -> Result<Vec<DumpFrame>, String> {
    let total_ms = cast.total_ms().max(0);
    let clamped: Vec<i64> = times_ms.iter().map(|&t| t.clamp(0, total_ms)).collect();
    let index = TimelineIndex::build(&cast.events, &cast.header)?;
    let mut replay = Replay::new(cast);
    let mut order: Vec<usize> = (0..clamped.len()).collect();
    order.sort_by_key(|&i| clamped[i]);
    let mut out: Vec<Option<DumpFrame>> = vec![None; clamped.len()];
    for i in order {
        let t = clamped[i];
        replay
            .seek_with_index(&cast.events, &cast.header, t, Some(&index))
            .map_err(|e| format!("replay error: {}", e))?;
        let cursor = replay.vt.cursor();
        out[i] = Some(DumpFrame {
            at_ms: t,
            grid: capture_screen(&replay.vt),
            cursor_row: cursor.row,
            cursor_col: cursor.col,
            cursor_visible: cursor.visible,
        });
    }
    Ok(out
        .into_iter()
        .map(|frame| frame.expect("every requested time is populated"))
        .collect())
}

fn run_dump(args: &[String]) -> Result<ExitCode, String> {
    let parsed = parse_dump_args(args)?;
    let cast = load_cast(&parsed.cast)?;
    match parsed.format {
        DumpFormat::Ansi => {
            let total_ms = cast.total_ms().max(0);
            let at_ms = parsed.times_ms[0].clamp(0, total_ms);
            let index = TimelineIndex::build(&cast.events, &cast.header)?;
            let mut replay = Replay::new(&cast);
            replay
                .seek_with_index(&cast.events, &cast.header, at_ms, Some(&index))
                .map_err(|e| format!("replay error: {}", e))?;
            print!("{}", replay.vt.dump());
        }
        DumpFormat::Json => {
            let frames = dump_frames(&cast, &parsed.times_ms)?;
            if frames.len() == 1 {
                print_json(&frames[0].to_json())?;
            } else {
                let array: Vec<Value> = frames.iter().map(DumpFrame::to_json).collect();
                print_json(&Value::Array(array))?;
            }
        }
        DumpFormat::Text => {
            let frames = dump_frames(&cast, &parsed.times_ms)?;
            let grid = &frames[0].grid;
            for row in 0..grid.rows {
                let mut line = String::new();
                for col in 0..grid.cols {
                    let key = grid.get(row, col).expect("grid cell in range");
                    if key.width == 0 {
                        continue;
                    }
                    line.push(key.ch);
                }
                println!("{}", line.trim_end_matches(' '));
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Clone, PartialEq)]
struct DiffArgs {
    casts: Vec<PathBuf>,
    from_ms: Option<i64>,
    to_ms: Option<i64>,
    at_ms: Option<i64>,
    json: bool,
    limit: usize,
}

fn parse_diff_args(args: &[String]) -> Result<DiffArgs, String> {
    let mut casts: Vec<PathBuf> = Vec::new();
    let mut from_ms: Option<i64> = None;
    let mut to_ms: Option<i64> = None;
    let mut at_ms: Option<i64> = None;
    let mut json = false;
    let mut limit: Option<usize> = None;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--json" => json = true,
            "--from" => {
                let value = next_value(args, &mut i, "--from")?;
                if from_ms.is_some() {
                    return Err("duplicate option --from".to_string());
                }
                from_ms = Some(parse_time_seconds("--from", value)?);
            }
            "--to" => {
                let value = next_value(args, &mut i, "--to")?;
                if to_ms.is_some() {
                    return Err("duplicate option --to".to_string());
                }
                to_ms = Some(parse_time_seconds("--to", value)?);
            }
            "--at" => {
                let value = next_value(args, &mut i, "--at")?;
                if at_ms.is_some() {
                    return Err("duplicate option --at".to_string());
                }
                at_ms = Some(parse_time_seconds("--at", value)?);
            }
            "--limit" => {
                let value = next_value(args, &mut i, "--limit")?;
                if limit.is_some() {
                    return Err("duplicate option --limit".to_string());
                }
                limit = Some(parse_nonneg_usize("--limit", value)?);
            }
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("unknown option {}", other));
            }
            other => {
                if casts.len() >= 2 {
                    return Err(format!("unexpected argument {}", other));
                }
                casts.push(PathBuf::from(other));
            }
        }
        i += 1;
    }
    if casts.is_empty() {
        return Err("missing <cast> path".to_string());
    }
    match casts.len() {
        1 => {
            if at_ms.is_some() {
                return Err("--at is only valid with two casts".to_string());
            }
            if from_ms.is_none() || to_ms.is_none() {
                return Err("one-cast diff requires --from and --to".to_string());
            }
        }
        2 => {
            if from_ms.is_some() || to_ms.is_some() {
                return Err("--from/--to are only valid with one cast".to_string());
            }
            if at_ms.is_none() {
                return Err("two-cast diff requires --at".to_string());
            }
        }
        _ => return Err("too many cast paths".to_string()),
    }
    Ok(DiffArgs {
        casts,
        from_ms,
        to_ms,
        at_ms,
        json,
        limit: limit.unwrap_or(DEFAULT_DIFF_LIMIT),
    })
}

struct SideInfo {
    cast: String,
    at_ms: i64,
    grid: ScreenGrid,
}

impl SideInfo {
    fn to_json(&self) -> Value {
        json!({
            "cast": self.cast,
            "at_ms": self.at_ms,
            "cols": self.grid.cols,
            "rows": self.grid.rows,
        })
    }
}

fn seek_grid(
    cast: &Cast,
    index: &TimelineIndex,
    replay: &mut Replay,
    at_ms: i64,
) -> Result<ScreenGrid, String> {
    let total_ms = cast.total_ms().max(0);
    let clamped = at_ms.clamp(0, total_ms);
    replay
        .seek_with_index(&cast.events, &cast.header, clamped, Some(index))
        .map_err(|e| format!("replay error: {}", e))?;
    Ok(capture_screen(&replay.vt))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiffCell {
    row: usize,
    col: usize,
    from: CellKey,
    to: CellKey,
}

impl DiffCell {
    fn to_json(&self) -> Value {
        json!({
            "row": self.row,
            "col": self.col,
            "from": cell_json(&self.from),
            "to": cell_json(&self.to),
        })
    }
}

fn diff_grids(
    from: &SideInfo,
    to: &SideInfo,
    limit: usize,
) -> Result<(GridCompare, Vec<DiffCell>, bool), String> {
    if from.grid.cols != to.grid.cols || from.grid.rows != to.grid.rows {
        return Err(format!(
            "cast dimensions differ: {}x{} vs {}x{}",
            from.grid.cols, from.grid.rows, to.grid.cols, to.grid.rows
        ));
    }
    let max_cells = if limit == 0 { usize::MAX } else { limit };
    let mut cells: Vec<DiffCell> = Vec::new();
    let stats = compare_grids(&from.grid, &to.grid, |row, col, a, b| {
        if cells.len() < max_cells {
            cells.push(DiffCell {
                row,
                col,
                from: *a,
                to: *b,
            });
        }
    });
    let truncated = limit != 0 && stats.changed_cells > cells.len();
    Ok((stats, cells, truncated))
}

fn diff_to_json(
    from: &SideInfo,
    to: &SideInfo,
    stats: &GridCompare,
    cells: &[DiffCell],
    truncated: bool,
) -> Value {
    json!({
        "schema": "asciinema-vim.diff/1",
        "from": from.to_json(),
        "to": to.to_json(),
        "changed_cells": stats.changed_cells,
        "changed_rows": stats.changed_rows,
        "by_kind": {
            "char": stats.by_char,
            "fg": stats.by_fg,
            "bg": stats.by_bg,
            "attrs": stats.by_attrs,
            "nonblank_to_blank": stats.nonblank_to_blank,
            "blank_to_nonblank": stats.blank_to_nonblank,
        },
        "truncated": truncated,
        "cells": cells.iter().map(DiffCell::to_json).collect::<Vec<_>>(),
    })
}

fn run_diff(args: &[String]) -> Result<ExitCode, String> {
    let parsed = parse_diff_args(args)?;
    let (from, to) = if parsed.casts.len() == 1 {
        let cast = load_cast(&parsed.casts[0])?;
        let index = TimelineIndex::build(&cast.events, &cast.header)?;
        let mut replay = Replay::new(&cast);
        let from_ms = parsed.from_ms.unwrap_or(0);
        let to_ms = parsed.to_ms.unwrap_or(0);
        let from_grid = seek_grid(&cast, &index, &mut replay, from_ms)?;
        let to_grid = seek_grid(&cast, &index, &mut replay, to_ms)?;
        let total_ms = cast.total_ms().max(0);
        let path = cast.path.display().to_string();
        (
            SideInfo {
                cast: path.clone(),
                at_ms: from_ms.clamp(0, total_ms),
                grid: from_grid,
            },
            SideInfo {
                cast: path,
                at_ms: to_ms.clamp(0, total_ms),
                grid: to_grid,
            },
        )
    } else {
        let cast_a = load_cast(&parsed.casts[0])?;
        let cast_b = load_cast(&parsed.casts[1])?;
        if cast_a.header.cols != cast_b.header.cols || cast_a.header.rows != cast_b.header.rows {
            return Err(format!(
                "cast dimensions differ: {}x{} vs {}x{}",
                cast_a.header.cols, cast_a.header.rows, cast_b.header.cols, cast_b.header.rows
            ));
        }
        let at_ms = parsed.at_ms.unwrap_or(0);
        let index_a = TimelineIndex::build(&cast_a.events, &cast_a.header)?;
        let index_b = TimelineIndex::build(&cast_b.events, &cast_b.header)?;
        let mut replay_a = Replay::new(&cast_a);
        let mut replay_b = Replay::new(&cast_b);
        let grid_a = seek_grid(&cast_a, &index_a, &mut replay_a, at_ms)?;
        let grid_b = seek_grid(&cast_b, &index_b, &mut replay_b, at_ms)?;
        let total_a = cast_a.total_ms().max(0);
        let total_b = cast_b.total_ms().max(0);
        (
            SideInfo {
                cast: cast_a.path.display().to_string(),
                at_ms: at_ms.clamp(0, total_a),
                grid: grid_a,
            },
            SideInfo {
                cast: cast_b.path.display().to_string(),
                at_ms: at_ms.clamp(0, total_b),
                grid: grid_b,
            },
        )
    };

    let (stats, cells, truncated) = diff_grids(&from, &to, parsed.limit)?;
    if parsed.json {
        print_json(&diff_to_json(&from, &to, &stats, &cells, truncated))?;
    } else {
        println!(
            "from: {} @ {} ms ({}x{})",
            from.cast, from.at_ms, from.grid.cols, from.grid.rows
        );
        println!(
            "to: {} @ {} ms ({}x{})",
            to.cast, to.at_ms, to.grid.cols, to.grid.rows
        );
        println!("changed_cells: {}", stats.changed_cells);
        println!("changed_rows: {}", stats.changed_rows);
        println!(
            "by_kind: char={} fg={} bg={} attrs={} nonblank_to_blank={} blank_to_nonblank={}",
            stats.by_char,
            stats.by_fg,
            stats.by_bg,
            stats.by_attrs,
            stats.nonblank_to_blank,
            stats.blank_to_nonblank
        );
        println!("truncated: {}", truncated);
        for cell in &cells {
            println!(
                "row {} col {}: {} -> {}",
                cell.row,
                cell.col,
                cell_text(&cell.from),
                cell_text(&cell.to)
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Clone, PartialEq)]
struct CheckArgs {
    cast: PathBuf,
    json: bool,
    frame_gap_ms: i64,
    thresholds: Thresholds,
}

fn parse_check_args(args: &[String]) -> Result<CheckArgs, String> {
    let mut cast: Option<PathBuf> = None;
    let mut json = false;
    let mut frame_gap_ms: Option<i64> = None;
    let mut thresholds = Thresholds::default();
    let mut min_fps_seen = false;
    let mut max_gap_seen = false;
    let mut max_changed_seen = false;
    let mut max_to_blank_seen = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--json" => json = true,
            "--forbid-blank-frames" => thresholds.forbid_blank_frames = true,
            "--frame-gap-ms" => {
                let value = next_value(args, &mut i, "--frame-gap-ms")?;
                if frame_gap_ms.is_some() {
                    return Err("duplicate option --frame-gap-ms".to_string());
                }
                frame_gap_ms = Some(parse_nonneg_i64("--frame-gap-ms", value)?);
            }
            "--min-fps" => {
                let value = next_value(args, &mut i, "--min-fps")?;
                if min_fps_seen {
                    return Err("duplicate option --min-fps".to_string());
                }
                min_fps_seen = true;
                thresholds.min_fps = Some(parse_nonneg_f64("--min-fps", value)?);
            }
            "--max-frame-gap-ms" => {
                let value = next_value(args, &mut i, "--max-frame-gap-ms")?;
                if max_gap_seen {
                    return Err("duplicate option --max-frame-gap-ms".to_string());
                }
                max_gap_seen = true;
                thresholds.max_frame_gap_ms = Some(parse_nonneg_i64("--max-frame-gap-ms", value)?);
            }
            "--max-changed-cells" => {
                let value = next_value(args, &mut i, "--max-changed-cells")?;
                if max_changed_seen {
                    return Err("duplicate option --max-changed-cells".to_string());
                }
                max_changed_seen = true;
                thresholds.max_changed_cells =
                    Some(parse_nonneg_usize("--max-changed-cells", value)?);
            }
            "--max-to-blank-cells" => {
                let value = next_value(args, &mut i, "--max-to-blank-cells")?;
                if max_to_blank_seen {
                    return Err("duplicate option --max-to-blank-cells".to_string());
                }
                max_to_blank_seen = true;
                thresholds.max_to_blank_cells =
                    Some(parse_nonneg_usize("--max-to-blank-cells", value)?);
            }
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
    Ok(CheckArgs {
        cast: cast.ok_or_else(|| "missing <cast> path".to_string())?,
        json,
        frame_gap_ms: frame_gap_ms.unwrap_or(0),
        thresholds,
    })
}

fn check_to_json(
    report: &InspectReport,
    thresholds: &Thresholds,
    violations: &[Violation],
) -> Value {
    json!({
        "schema": "asciinema-vim.check/1",
        "ok": violations.is_empty(),
        "thresholds": thresholds.to_json(),
        "violations": violations.iter().map(Violation::to_json).collect::<Vec<_>>(),
        "metrics": report.metrics_json(),
    })
}

fn run_check(args: &[String]) -> Result<ExitCode, String> {
    let parsed = parse_check_args(args)?;
    let cast = load_cast(&parsed.cast)?;
    let analysis = analyze_cast(&cast, parsed.frame_gap_ms, Some(&parsed.thresholds))?;
    if parsed.json {
        print_json(&check_to_json(
            &analysis.report,
            &parsed.thresholds,
            &analysis.violations,
        ))?;
    } else if analysis.violations.is_empty() {
        println!("OK");
    } else {
        for v in &analysis.violations {
            println!(
                "violation: rule={} frame={} time_ms={} value={} threshold={}",
                v.rule, v.frame, v.time_ms, v.value, v.threshold
            );
        }
    }
    if analysis.violations.is_empty() {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempCast {
        dir: PathBuf,
    }

    impl TempCast {
        fn new(tag: &str, text: &str) -> TempCast {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "asciinema-vim-inspect-{}-{}-{}",
                std::process::id(),
                tag,
                id
            ));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("x.cast"), text).unwrap();
            TempCast { dir }
        }

        fn path(&self) -> PathBuf {
            self.dir.join("x.cast")
        }

        fn load(&self) -> Cast {
            Cast::load(&self.path()).unwrap()
        }
    }

    impl Drop for TempCast {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn header(cols: usize, rows: usize) -> String {
        format!(
            "{{\"version\":3,\"term\":{{\"cols\":{},\"rows\":{}}}}}\n",
            cols, rows
        )
    }

    fn parse_cast(text: &str) -> Cast {
        Cast::parse(Path::new("x.cast"), text).unwrap()
    }

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn synthetic_v3_cast_covaries_event_and_frame_metrics() {
        let text = format!(
            "{}[0.1, \"o\", \"A\"]\n[0, \"o\", \"B\"]\n[0.2, \"i\", \"xy\"]\n[0.3, \"o\", \"C\"]\n",
            header(10, 3)
        );
        let tmp = TempCast::new("cover", &text);
        let cast = tmp.load();
        assert_eq!(cast.events.len(), 4);
        assert_eq!(cast.total_ms(), 600);
        let analysis = analyze_cast(&cast, 0, None).unwrap();
        let r = &analysis.report;
        assert_eq!(r.cast.events, 4);
        assert_eq!(r.cast.output_events, 3);
        assert_eq!(r.cast.data_bytes, 3);
        assert_eq!(r.cast.duration_ms, 600);
        assert_eq!(r.cast.file_bytes, text.len() as u64);
        assert!(!r.cast.recovered);
        // 同一时刻两个事件合并为一帧, 事件 3 在 300ms, 4 在 600ms
        assert_eq!(r.frames.count, 3);
        assert_eq!(r.cell_changes.compared, 2);
        assert_eq!(r.frames.gap_ms.max, 300);
    }

    #[test]
    fn frame_gap_merges_adjacent_events() {
        let text = format!(
            "{}[0.100, \"o\", \"A\"]\n[0.005, \"o\", \"B\"]\n[0.010, \"o\", \"C\"]\n[0.200, \"o\", \"D\"]\n",
            header(10, 2)
        );
        let cast = parse_cast(&text);
        let greedy = analyze_cast(&cast, 0, None).unwrap();
        assert_eq!(greedy.report.frames.count, 4);
        // 100->105->115 相邻间隔 5/10 <= 16 合并, 115->315 间隔 200 另起一帧
        let merged = analyze_cast(&cast, 16, None).unwrap();
        assert_eq!(merged.report.frames.count, 2);
        assert_eq!(merged.report.frames.max_gap_time_ms, 315);
        assert_eq!(merged.report.frames.gap_ms.max, 200);
        assert_eq!(merged.report.screen.final_nonempty, 4);
    }

    #[test]
    fn change_percentiles_and_peak_frame_tracking() {
        // 构造变化格数序列: 10, 20, 30, 40
        let mut text = header(20, 2);
        text.push_str("[0.1, \"o\", \"0123456789\"]\n");
        text.push_str("[0.1, \"o\", \"0123456789ABCDEFGHIJ\"]\n");
        text.push_str("[0.1, \"o\", \"0123456789ABCDEFGHIJ0123456789\"]\n");
        // 追加 40 个格子的变化: 清屏后写 40 个点(两行各 20)
        text.push_str("[0.1, \"o\", \"\\u001b[2J\\u001b[H\"]\n");
        text.push_str("[0.1, \"o\", \"................................\"]\n");
        let cast = parse_cast(&text);
        let analysis = analyze_cast(&cast, 0, None).unwrap();
        let r = &analysis.report;
        assert_eq!(r.frames.count, 5);
        assert_eq!(r.cell_changes.compared, 4);
        // 前 3 次变化: 10, 20, 30 个非空新增; 第 4 次: 清屏+覆盖导致较多变化, max 指向第 4 帧
        assert!(r.cell_changes.median > 0);
        assert!(r.cell_changes.p95 >= r.cell_changes.median);
        assert!(r.cell_changes.max >= r.cell_changes.p99);
        assert_eq!(r.cell_changes.max_frame, 3);
        assert_eq!(r.cell_changes.max_time_ms, 400);
        assert_eq!(r.frames.max_gap_frame, 1);
        assert_eq!(r.frames.max_gap_time_ms, 200);
    }

    #[test]
    fn to_blank_and_blank_frame_rules_detect_flash() {
        let text = format!(
            "{}[0.1, \"o\", \"\\u001b[2J\\u001b[H\"]\n[0.1, \"o\", \"{}\"]\n[0.1, \"o\", \"\\u001b[2J\\u001b[H\"]\n[0.1, \"o\", \"{}\"]\n",
            header(20, 2),
            "X".repeat(25),
            "Y".repeat(10)
        );
        let cast = parse_cast(&text);
        let analysis = analyze_cast(&cast, 0, None).unwrap();
        let r = &analysis.report;
        assert_eq!(r.frames.count, 4);
        assert_eq!(r.cell_changes.to_blank.max, 25);
        assert_eq!(r.cell_changes.to_blank.max_frame, 2);
        assert_eq!(r.cell_changes.to_blank.max_time_ms, 300);
        assert_eq!(r.screen.blank_frames_after_paint, vec![2]);

        let mut thresholds = Thresholds::default();
        thresholds.max_to_blank_cells = Some(10);
        thresholds.forbid_blank_frames = true;
        let checked = analyze_cast(&cast, 0, Some(&thresholds)).unwrap();
        let rules: Vec<&str> = checked.violations.iter().map(|v| v.rule).collect();
        assert!(rules.contains(&"max_to_blank_cells"));
        assert!(rules.contains(&"forbid_blank_frames"));
        let v = checked
            .violations
            .iter()
            .find(|v| v.rule == "forbid_blank_frames")
            .unwrap();
        assert_eq!(v.frame, 2);
        assert_eq!(v.time_ms, 300);
        assert_eq!(v.value, json!(0));
        assert_eq!(v.threshold, json!(1));
    }

    #[test]
    fn inspect_json_has_schema_and_no_nan() {
        let text = format!("{}[0.1, \"o\", \"hi\"]\n", header(5, 2));
        let cast = parse_cast(&text);
        let analysis = analyze_cast(&cast, 0, None).unwrap();
        let value = analysis.report.to_json();
        assert_eq!(value["schema"], "asciinema-vim.inspect/1");
        let encoded = serde_json::to_string(&value).unwrap();
        assert!(!encoded.contains("NaN"));
        let parsed: Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(parsed["cast"]["cols"], 5);
        assert_eq!(parsed["chars"]["distinct"], 2);
    }

    #[test]
    fn empty_cast_metrics_are_finite() {
        let cast = parse_cast(&header(5, 2));
        let analysis = analyze_cast(&cast, 0, None).unwrap();
        let r = &analysis.report;
        assert_eq!(r.frames.count, 0);
        assert_eq!(r.frames.avg_fps, 0.0);
        assert_eq!(r.cell_changes.compared, 0);
        assert_eq!(r.screen.final_nonempty, 0);
        let encoded = serde_json::to_string(&r.to_json()).unwrap();
        assert!(serde_json::from_str::<Value>(&encoded).is_ok());
    }

    #[test]
    fn dump_frames_json_text_ansi_and_properties() {
        let text = format!(
            "{}[0.5, \"o\", \"\\u001b[1;3;4;38;5;39mA\\u001b[0m\\u001b[48;2;1;2;3mB\"]\n[0.5, \"o\", \"\"]\n[1.0, \"o\", \"\\u001b[?25l\u{4f60}\u{597d}\"]\n[0.0, \"r\", \"6x3\"]\n",
            header(5, 2)
        );
        let cast = parse_cast(&text);
        let frames = dump_frames(&cast, &[500, 1500, 99999]).unwrap();
        assert_eq!(frames.len(), 3);
        let first = frames[0].to_json();
        assert_eq!(first["schema"], "asciinema-vim.dump/1");
        assert_eq!(first["at_ms"], 500);
        assert_eq!(first["cols"], 5);
        let rows = first["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].as_array().unwrap().len(), 5);
        let a = &rows[0][0];
        assert_eq!(a["ch"], "A");
        assert_eq!(a["width"], 1);
        assert_eq!(a["fg"], "idx:39");
        assert_eq!(a["attrs"], json!(["bold", "italic", "underline"]));
        let b = &rows[0][1];
        assert_eq!(b["bg"], "#010203");
        assert_eq!(b["fg"], Value::Null);

        // clamp 到末尾, 最后一帧为 6x3 且有宽字符
        let last = frames[2].to_json();
        assert_eq!(last["at_ms"], 2000);
        assert_eq!(last["cols"], 6);
        assert_eq!(last["cursor"]["visible"], false);
        let last_rows = last["rows"].as_array().unwrap();
        assert_eq!(last_rows.len(), 3);
        let wide_head = &last_rows[0][2];
        assert_eq!(wide_head["ch"], "\u{4f60}");
        assert_eq!(wide_head["width"], 2);
        let wide_tail = &last_rows[0][3];
        assert_eq!(wide_tail["ch"], "");
        assert_eq!(wide_tail["width"], 0);
        // 行尾容不下的宽字符换到下一行
        assert_eq!(last_rows[1][0]["ch"], "\u{597d}");
        assert_eq!(last_rows[1][0]["width"], 2);

        // JSON 多时间点为数组, 每项带 at_ms; text/ansi 仅允许单时间点
        let parsed = parse_dump_args(&args(&["x.cast", "--at", "0.5,1.5", "--json"])).unwrap();
        assert_eq!(parsed.format, DumpFormat::Json);
        assert_eq!(parsed.times_ms, vec![500, 1500]);
        assert!(
            parse_dump_args(&args(&["x.cast", "--at", "0.5,1.5", "--format", "text"])).is_err()
        );
        assert!(parse_dump_args(&args(&["x.cast", "--at", "0.5", "--format", "ansi"])).is_ok());

        // 宽字符占两列: 头 width 2, 尾 width 0
        let grid = &frames[2].grid;
        assert_eq!(grid.get(0, 2).unwrap().width, 2);
        assert_eq!(grid.get(0, 3).unwrap().width, 0);
    }

    #[test]
    fn dump_later_time_seek_reuses_index() {
        let text = format!(
            "{}[1.0, \"o\", \"A\"]\n[1.0, \"o\", \"B\"]\n[1.0, \"o\", \"C\"]\n",
            header(4, 1)
        );
        let cast = parse_cast(&text);
        // 请求顺序打乱, 输出仍按给定顺序
        let frames = dump_frames(&cast, &[3000, 1000]).unwrap();
        assert_eq!(frames[0].at_ms, 3000);
        assert_eq!(frames[0].grid.cells[0].ch, 'A');
        assert_eq!(frames[0].grid.cells[1].ch, 'B');
        assert_eq!(frames[0].grid.cells[2].ch, 'C');
        assert_eq!(frames[1].at_ms, 1000);
        assert_eq!(frames[1].grid.cells[0].ch, 'A');
        assert_eq!(frames[1].grid.cells[1].ch, ' ');
    }

    #[test]
    fn diff_same_cast_and_two_cast_modes() {
        let text_a = format!(
            "{}[0.1, \"o\", \"AB\"]\n[0.1, \"o\", \"\\u001b[38;5;1mCD\"]\n",
            header(4, 2)
        );
        let cast_a = parse_cast(&text_a);
        let index = TimelineIndex::build(&cast_a.events, &cast_a.header).unwrap();
        let mut replay = Replay::new(&cast_a);
        let grid_from = seek_grid(&cast_a, &index, &mut replay, 100).unwrap();
        let grid_to = seek_grid(&cast_a, &index, &mut replay, 200).unwrap();
        let from = SideInfo {
            cast: "a.cast".to_string(),
            at_ms: 100,
            grid: grid_from,
        };
        let to = SideInfo {
            cast: "a.cast".to_string(),
            at_ms: 200,
            grid: grid_to,
        };
        let (stats, cells, truncated) = diff_grids(&from, &to, 1).unwrap();
        assert_eq!(stats.changed_cells, 2);
        assert_eq!(stats.changed_rows, 1);
        assert_eq!(stats.by_char, 2);
        assert_eq!(stats.by_fg, 2);
        assert!(truncated);
        assert_eq!(cells.len(), 1);
        let json = diff_to_json(&from, &to, &stats, &cells, truncated);
        assert_eq!(json["schema"], "asciinema-vim.diff/1");
        assert_eq!(json["changed_cells"], 2);
        assert_eq!(json["by_kind"]["char"], 2);
        assert_eq!(json["by_kind"]["fg"], 2);
        assert_eq!(json["truncated"], true);
        assert_eq!(json["cells"].as_array().unwrap().len(), 1);

        // limit 0 表示不限
        let (_, all_cells, truncated_all) = diff_grids(&from, &to, 0).unwrap();
        assert_eq!(all_cells.len(), 2);
        assert!(!truncated_all);

        // 两 cast 尺寸不同直接报错
        let text_b = format!("{}[0.1, \"o\", \"A\"]\n", header(6, 2));
        let cast_b = parse_cast(&text_b);
        let index_b = TimelineIndex::build(&cast_b.events, &cast_b.header).unwrap();
        let mut replay_b = Replay::new(&cast_b);
        let grid_b = seek_grid(&cast_b, &index_b, &mut replay_b, 100).unwrap();
        let other = SideInfo {
            cast: "b.cast".to_string(),
            at_ms: 100,
            grid: grid_b,
        };
        assert!(diff_grids(&from, &other, 200).is_err());

        // parse 两模式
        let p_same = parse_diff_args(&args(&["a.cast", "--from", "1", "--to", "2"])).unwrap();
        assert_eq!(p_same.limit, 200);
        let p_two =
            parse_diff_args(&args(&["a.cast", "b.cast", "--at", "1.5", "--limit", "0"])).unwrap();
        assert_eq!(p_two.limit, 0);
        assert!(parse_diff_args(&args(&["a.cast", "--at", "1"])).is_err());
        assert!(parse_diff_args(&args(&["a.cast", "b.cast", "--from", "1", "--to", "2"])).is_err());
    }

    #[test]
    fn diff_by_kind_reports_blank_transitions() {
        let text = format!(
            "{}[0.1, \"o\", \"A B\"]\n[0.1, \"o\", \"\\u001b[2J\\u001b[H\"]\n",
            header(5, 1)
        );
        let cast = parse_cast(&text);
        let index = TimelineIndex::build(&cast.events, &cast.header).unwrap();
        let mut replay = Replay::new(&cast);
        let g1 = seek_grid(&cast, &index, &mut replay, 100).unwrap();
        let g2 = seek_grid(&cast, &index, &mut replay, 200).unwrap();
        let from = SideInfo {
            cast: "x.cast".to_string(),
            at_ms: 100,
            grid: g1,
        };
        let to = SideInfo {
            cast: "x.cast".to_string(),
            at_ms: 200,
            grid: g2,
        };
        let (stats, _, _) = diff_grids(&from, &to, 0).unwrap();
        assert_eq!(stats.changed_cells, 2);
        assert_eq!(stats.blank_to_nonblank, 0);
        assert_eq!(stats.nonblank_to_blank, 2);
        assert_eq!(stats.by_char, 2);
        assert_eq!(stats.by_fg, 0);
    }

    #[test]
    fn check_thresholds_and_json_shape() {
        // 三帧: 0ms 空, 300ms 写 10 格, 600ms 清空
        let text = format!(
            "{}[0.3, \"o\", \"0123456789\"]\n[0.3, \"o\", \"\\u001b[2J\\u001b[H\"]\n",
            header(10, 1)
        );
        let cast = parse_cast(&text);
        // 无阈值通过
        let none = analyze_cast(&cast, 0, Some(&Thresholds::default())).unwrap();
        assert!(none.violations.is_empty());

        let thresholds = Thresholds {
            min_fps: Some(10.0),
            max_frame_gap_ms: Some(100),
            max_changed_cells: Some(5),
            max_to_blank_cells: Some(4),
            forbid_blank_frames: true,
        };
        let checked = analyze_cast(&cast, 0, Some(&thresholds)).unwrap();
        assert!(!checked.violations.is_empty());
        let rules: Vec<&str> = checked.violations.iter().map(|v| v.rule).collect();
        assert!(rules.contains(&"min_fps"));
        assert!(rules.contains(&"max_frame_gap_ms"));
        assert!(rules.contains(&"max_changed_cells"));
        assert!(rules.contains(&"max_to_blank_cells"));
        assert!(rules.contains(&"forbid_blank_frames"));
        let gap_v = checked
            .violations
            .iter()
            .find(|v| v.rule == "max_frame_gap_ms")
            .unwrap();
        assert_eq!(gap_v.value, json!(300));
        assert_eq!(gap_v.threshold, json!(100));
        assert_eq!(gap_v.time_ms, 600);
        let json = check_to_json(&checked.report, &thresholds, &checked.violations);
        assert_eq!(json["schema"], "asciinema-vim.check/1");
        assert_eq!(json["ok"], false);
        assert_eq!(json["thresholds"]["min_fps"], 10.0);
        let encoded = serde_json::to_string(&json).unwrap();
        let parsed: Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(parsed["metrics"]["frames"]["count"], 2);
        assert!(parsed["violations"].as_array().unwrap().len() >= 5);
    }

    #[test]
    fn resize_is_reported_in_screen_metrics() {
        let text = format!(
            "{}[0.2, \"r\", \"8x3\"]\n[0.2, \"o\", \"Z\"]\n",
            header(4, 2)
        );
        let cast = parse_cast(&text);
        let analysis = analyze_cast(&cast, 0, None).unwrap();
        let resizes = &analysis.report.screen.resizes;
        assert_eq!(resizes.len(), 1);
        assert_eq!(resizes[0].time_ms, 200);
        assert_eq!(resizes[0].cols, 8);
        assert_eq!(resizes[0].rows, 3);
    }

    #[test]
    fn cli_parsing_rejects_bad_inputs_and_accepts_valid_flags() {
        let ok = parse_inspect_args(&args(&["a.cast", "--json", "--frame-gap-ms", "16"])).unwrap();
        assert!(ok.json);
        assert_eq!(ok.frame_gap_ms, 16);
        assert!(parse_inspect_args(&args(&[])).is_err());
        assert!(parse_inspect_args(&args(&["a.cast", "--frame-gap-ms", "-1"])).is_err());
        assert!(parse_inspect_args(&args(&["a.cast", "--bogus"])).is_err());
        assert!(parse_dump_args(&args(&["a.cast", "--at", "-1"])).is_err());
        assert!(parse_dump_args(&args(&["a.cast", "--at", "1", "--format", "xml"])).is_err());
        assert!(parse_diff_args(&args(&["a.cast", "--from", "1"])).is_err());
        assert!(
            parse_diff_args(&args(&["a.cast", "--from", "1", "--to", "2", "--bogus"])).is_err()
        );
        let check = parse_check_args(&args(&[
            "a.cast",
            "--json",
            "--min-fps",
            "30",
            "--max-frame-gap-ms",
            "50",
            "--max-changed-cells",
            "256",
            "--max-to-blank-cells",
            "40",
            "--forbid-blank-frames",
        ]))
        .unwrap();
        assert_eq!(check.thresholds.min_fps, Some(30.0));
        assert_eq!(check.thresholds.max_frame_gap_ms, Some(50));
        assert_eq!(check.thresholds.max_changed_cells, Some(256));
        assert_eq!(check.thresholds.max_to_blank_cells, Some(40));
        assert!(check.thresholds.forbid_blank_frames);
        assert!(parse_check_args(&args(&["a.cast", "--max-changed-cells", "-1"])).is_err());
        assert!(parse_check_args(&args(&["a.cast", "--min-fps", "nan"])).is_err());
    }

    #[test]
    fn text_dump_output_shape_helper() {
        // 间接验证 text 行构造: 宽字符占两列, 行尾空格去掉
        let text = format!("{}[0.1, \"o\", \"A \u{4f60}\u{597d}  \"]\n", header(8, 1));
        let cast = parse_cast(&text);
        let frames = dump_frames(&cast, &[100]).unwrap();
        let grid = &frames[0].grid;
        let mut line = String::new();
        for col in 0..grid.cols {
            let key = grid.get(0, col).unwrap();
            if key.width == 0 {
                continue;
            }
            line.push(key.ch);
        }
        assert_eq!(line.trim_end_matches(' '), "A \u{4f60}\u{597d}");
    }

    #[test]
    fn sequential_replay_smoke_test() {
        // 160x48 上多帧顺序扫描, 只验证指标正确且不爆炸
        let cols = 160usize;
        let rows = 48usize;
        let mut text = header(cols, rows);
        for i in 0..300 {
            let ch = char::from(b'a' + (i % 26) as u8);
            let payload = ch.to_string().repeat(80);
            text.push_str(&format!("[{:.3}, \"o\", \"{}\"]\n", 0.016, payload));
        }
        let cast = parse_cast(&text);
        let analysis = analyze_cast(&cast, 0, None).unwrap();
        let r = &analysis.report;
        assert_eq!(r.frames.count, 300);
        assert_eq!(r.cell_changes.compared, 299);
        assert!(r.screen.max_nonempty <= cols * rows);
        assert!(r.frames.avg_fps > 0.0);
    }

    #[test]
    fn frame_stats_match_visible_change_points_and_inspect_counts() {
        let text = format!(
            "{}[0, \"o\", \"AA\"]\n[0.5, \"o\", \"\\r\\nBB\"]\n[0.5, \"o\", \"\\u001b[31m\"]\n[0, \"o\", \"C\"]\n",
            header(10, 3)
        );
        let cast = parse_cast(&text);
        let stats = compute_frame_stats(&cast.events, &cast.header).unwrap();
        assert_eq!(stats.len(), 3);
        assert_eq!(
            stats
                .iter()
                .map(|s| (s.start_ms, s.dt_ms, s.changed, s.cells))
                .collect::<Vec<_>>(),
            vec![(0, 0, 0, 2), (500, 500, 2, 4), (1000, 500, 1, 5)]
        );

        // 与 inspect 的相邻帧 changed 统计口径一致
        let analysis = analyze_cast(&cast, 0, None).unwrap();
        assert_eq!(analysis.report.frames.count as usize, stats.len());
        assert_eq!(
            analysis.report.cell_changes.max as usize,
            stats.iter().skip(1).map(|s| s.changed).max().unwrap()
        );
        assert_eq!(
            analysis.report.screen.final_nonempty,
            stats.last().unwrap().cells
        );
    }
}
