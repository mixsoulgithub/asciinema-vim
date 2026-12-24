use crate::cast::{Cast, Event, FileIdentity, LiveSeed, ParseCheckpoint};
use crate::complete::{self, CompletionState};
use crate::config::{self, Config};
use crate::cut;
use crate::media::crop::{
    parse_crop_spec, rect_from_clamped_corners, visible_canvas_size, CellRect, CropOverlay,
};
use crate::prompt::{Prompt, PromptEdit, PromptKey};
use crate::replay::Replay;
use crate::search;
use crate::timeline::{self, TimelineIndex};
use crate::verbs::{self, CountMode, Key as VerbKey, KeyContext, VerbId};
use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

const GAP_LADDER_MS: [i64; 6] = [10, 100, 1000, 60_000, 3_600_000, 86_400_000];
const GAP_LADDER_LABELS: [&str; 6] = ["0.01s", "0.1s", "1s", "1m", "1h", "1d"];
const SPEED_LEVELS: [f64; 5] = [0.25, 0.5, 1.0, 2.0, 4.0];
const MIN_SPEED: f64 = 0.1;
const MAX_SPEED: f64 = 16.0;
const LIVE_POLL_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Visual,
    // 命令行模式,输入 : 进入
    Command,
    // 搜索输入模式,输入 / 进入
    Search,
    // 裁剪框交互模式,输入 c 进入
    Crop,
}

pub enum Action {
    Continue,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CropMouseKind {
    Down,
    Drag,
    Up,
}

#[derive(Debug, Clone)]
pub struct UndoState {
    pub events: Vec<Event>,
    pub gaps: Vec<(i64, i64)>,
}

struct SearchState {
    hits: Vec<i64>,
}

#[derive(Debug, Clone)]
struct LiveTailState {
    // live 绑定的文件路径;:w 到其他路径不改变该路径
    path: PathBuf,
    identity: FileIdentity,
    expected_len: u64,
    modified: Option<SystemTime>,
    offset: usize,
    hash: u64,
    checkpoint: ParseCheckpoint,
    last_check: Option<Instant>,
    disabled: bool,
    last_error: Option<String>,
}

impl LiveTailState {
    fn from_seed(path: PathBuf, seed: LiveSeed) -> LiveTailState {
        LiveTailState {
            path,
            identity: seed.identity,
            expected_len: seed.len,
            modified: seed.modified,
            offset: seed.offset,
            hash: seed.hash,
            checkpoint: seed.checkpoint,
            last_check: None,
            disabled: false,
            last_error: None,
        }
    }
}

struct TabState {
    last_pattern: Option<String>,
    search_state: Option<SearchState>,
    current_ms: i64,
    total_ms: i64,
    gap_index: usize,
    visual_anchor_ms: i64,
    cursor_ms: i64,
    replay: Replay,
    gaps: Vec<(i64, i64)>,
    undo_stack: Vec<UndoState>,
    redo_stack: Vec<UndoState>,
    timeline_generation: u64,
    timeline_index: Option<(u64, Arc<TimelineIndex>)>,
    cache_allowed: bool,
    dirty: bool,
    hud_enabled: bool,
    hud_stats: Option<Vec<crate::inspect::FrameStat>>,
    crop_rect: Option<CellRect>,
    live: Option<LiveTailState>,
}

impl TabState {
    fn fresh(cast: &Cast) -> TabState {
        TabState {
            last_pattern: None,
            search_state: None,
            current_ms: 0,
            total_ms: cast.total_ms(),
            gap_index: 2,
            visual_anchor_ms: 0,
            cursor_ms: 0,
            replay: Replay::new(cast),
            gaps: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            timeline_generation: 0,
            timeline_index: None,
            cache_allowed: true,
            dirty: false,
            hud_enabled: false,
            hud_stats: None,
            crop_rect: None,
            live: None,
        }
    }
}

struct ParkedTab {
    cast: Cast,
    state: TabState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExportKind {
    Video,
    Frame,
}

struct ExportTask {
    handle: Option<JoinHandle<Result<(), String>>>,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    kind: ExportKind,
    output: PathBuf,
    // 任务启动时的速度快照,测试可见
    #[allow(dead_code)]
    speed: Option<f64>,
    // 任务启动时的裁剪区域快照,测试可见
    #[allow(dead_code)]
    crop: Option<CellRect>,
}

pub struct App {
    pub mode: Mode,
    pub command: Prompt,
    pub search_input: Prompt,
    pub completion: Option<CompletionState>,
    pub last_pattern: Option<String>,
    search_state: Option<SearchState>,
    pub pending_count: u32,
    pending_g: bool,
    pub playing: bool,
    pub playback_speed: f64,
    pub hud_enabled: bool,
    hud_stats: Option<Vec<crate::inspect::FrameStat>>,
    pub crop_rect: Option<CellRect>,
    pub crop_cursor: (usize, usize),
    pub crop_anchor: Option<(usize, usize)>,
    viewport_cols: usize,
    viewport_rows: usize,
    pub current_ms: i64,
    pub total_ms: i64,
    pub gap_index: usize,
    // 播放锚点:开始播放时的位置与对应的单调时钟
    pub play_anchor_ms: i64,
    pub anchor_instant: Option<Instant>,
    // visual 选区端点
    pub visual_anchor_ms: i64,
    pub cursor_ms: i64,
    pub replay: Replay,
    // 会话级留黑区间 [start, end),仅用于时间线 bar,不写入 cast
    pub gaps: Vec<(i64, i64)>,
    // 单进程 unnamed register,y 写入,p/P 读取
    pub register: Option<cut::Segment>,
    pub undo_stack: Vec<UndoState>,
    pub redo_stack: Vec<UndoState>,
    // 底栏临时消息,下一次按键后清除
    pub message: Option<String>,
    pub status_message: Option<String>,
    pub prefs: Config,
    // 事件序列代;cut/undo/redo 后递增使旧索引失效
    timeline_generation: u64,
    timeline_index: Option<(u64, Arc<TimelineIndex>)>,
    // 仅未经 cut/undo/redo 的磁盘 cast 允许读写时间线缓存
    cache_allowed: bool,
    pub dirty: bool,
    // 当前活动 tab 的 live tail 状态
    live: Option<LiveTailState>,
    live_check_now: bool,
    // 当前活动 tab 的槽为 None,其余槽保存 parked Cast 与文档状态
    tabs: Vec<Option<ParkedTab>>,
    tab_at: usize,
    redraw_requested: bool,
    command_from_visual: bool,
    pub read_only: bool,
    export_task: Option<ExportTask>,
    export_pending_exit: bool,
    pub exit: bool,
}

impl App {
    #[allow(dead_code)]
    pub fn new(cast: &Cast) -> App {
        App::with_config(cast, Config::default())
    }

    pub fn with_config(cast: &Cast, prefs: Config) -> App {
        App::with_config_seed(cast, prefs, None)
    }

    pub fn with_config_seed(cast: &Cast, prefs: Config, seed: Option<LiveSeed>) -> App {
        let live = seed.map(|seed| LiveTailState::from_seed(cast.path.clone(), seed));
        let cache_allowed = live.is_none();
        App {
            mode: Mode::Normal,
            command: Prompt::new(':'),
            search_input: Prompt::new('/'),
            completion: None,
            last_pattern: None,
            search_state: None,
            pending_count: 0,
            pending_g: false,
            playing: false,
            playback_speed: 1.0,
            hud_enabled: false,
            hud_stats: None,
            crop_rect: None,
            crop_cursor: (0, 0),
            crop_anchor: None,
            viewport_cols: 80,
            viewport_rows: 24,
            current_ms: 0,
            total_ms: cast.total_ms(),
            gap_index: 2,
            play_anchor_ms: 0,
            anchor_instant: None,
            visual_anchor_ms: 0,
            cursor_ms: 0,
            replay: Replay::new(cast),
            gaps: Vec::new(),
            register: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            message: None,
            status_message: cast.recovered.as_ref().map(|r| r.message()),
            prefs,
            timeline_generation: 0,
            timeline_index: None,
            cache_allowed,
            dirty: false,
            live,
            live_check_now: false,
            tabs: vec![None],
            tab_at: 0,
            redraw_requested: false,
            command_from_visual: false,
            read_only: false,
            export_task: None,
            export_pending_exit: false,
            exit: false,
        }
    }

    #[allow(dead_code)]
    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    #[allow(dead_code)]
    pub fn tab_index(&self) -> usize {
        self.tab_at
    }

    pub fn take_redraw_requested(&mut self) -> bool {
        let redraw = self.redraw_requested;
        self.redraw_requested = false;
        redraw
    }

    pub fn set_viewport(&mut self, cols: usize, rows: usize) {
        self.viewport_cols = cols;
        self.viewport_rows = rows;
    }

    fn hud_layout_active(&self) -> bool {
        self.hud_enabled && self.hud_stats.is_some()
    }

    pub fn visible_crop_canvas(&self) -> (usize, usize) {
        let (vt_cols, vt_rows) = self.replay.vt.size();
        visible_canvas_size(
            vt_cols,
            vt_rows,
            self.viewport_cols,
            self.viewport_rows,
            self.hud_layout_active(),
        )
    }

    fn crop_canvas_for_host(&self, host_cols: usize, host_rows: usize) -> (usize, usize) {
        let (vt_cols, vt_rows) = self.replay.vt.size();
        visible_canvas_size(
            vt_cols,
            vt_rows,
            host_cols,
            host_rows,
            self.hud_layout_active(),
        )
    }

    pub fn crop_overlay(&self) -> CropOverlay {
        let candidate = if self.mode == Mode::Crop {
            self.crop_anchor.map(|(ac, ar)| {
                CellRect::from_corners(ac, ar, self.crop_cursor.0, self.crop_cursor.1)
            })
        } else {
            None
        };
        let cursor = if self.mode == Mode::Crop {
            Some(self.crop_cursor)
        } else {
            None
        };
        CropOverlay {
            active: self.crop_rect,
            candidate,
            cursor,
        }
    }

    fn enter_crop(&mut self) {
        let (cols, rows) = self.visible_crop_canvas();
        if cols == 0 || rows == 0 {
            self.message = Some("no visible canvas".to_string());
            return;
        }
        self.pause();
        self.mode = Mode::Crop;
        self.crop_anchor = None;
        self.crop_cursor = self.crop_rect.map(|r| (r.col, r.row)).unwrap_or((0, 0));
    }

    fn exit_crop(&mut self) {
        self.mode = Mode::Normal;
        self.crop_cursor = (0, 0);
        self.crop_anchor = None;
    }

    fn clamp_crop_state(&mut self, cols: usize, rows: usize) {
        if cols == 0 || rows == 0 {
            return;
        }
        if let Some((ac, ar)) = self.crop_anchor {
            self.crop_anchor = Some((ac.min(cols - 1), ar.min(rows - 1)));
        }
        self.crop_cursor = (
            self.crop_cursor.0.min(cols - 1),
            self.crop_cursor.1.min(rows - 1),
        );
    }

    fn handle_crop_key(&mut self, code: KeyCodeLike) -> Result<Action, String> {
        let (cols, rows) = self.visible_crop_canvas();
        let has_canvas = cols > 0 && rows > 0;
        match code {
            KeyCodeLike::Left | KeyCodeLike::Char('h') => {
                if has_canvas {
                    self.clamp_crop_state(cols, rows);
                    self.crop_cursor.0 = self.crop_cursor.0.saturating_sub(1);
                }
            }
            KeyCodeLike::Right | KeyCodeLike::Char('l') => {
                if has_canvas {
                    self.clamp_crop_state(cols, rows);
                    self.crop_cursor.0 = (self.crop_cursor.0 + 1).min(cols - 1);
                }
            }
            KeyCodeLike::Up | KeyCodeLike::Char('k') => {
                if has_canvas {
                    self.clamp_crop_state(cols, rows);
                    self.crop_cursor.1 = self.crop_cursor.1.saturating_sub(1);
                }
            }
            KeyCodeLike::Down | KeyCodeLike::Char('j') => {
                if has_canvas {
                    self.clamp_crop_state(cols, rows);
                    self.crop_cursor.1 = (self.crop_cursor.1 + 1).min(rows - 1);
                }
            }
            KeyCodeLike::Char(' ') => {
                if has_canvas {
                    self.clamp_crop_state(cols, rows);
                }
                self.crop_anchor = if self.crop_anchor.is_none() {
                    Some(self.crop_cursor)
                } else {
                    None
                };
            }
            KeyCodeLike::Enter => {
                if self.crop_anchor.is_some() && has_canvas {
                    self.clamp_crop_state(cols, rows);
                    if let Some((ac, ar)) = self.crop_anchor {
                        let (cc, cr) = self.crop_cursor;
                        if let Some(rect) = rect_from_clamped_corners(cols, rows, cc, cr, ac, ar) {
                            self.crop_rect = Some(rect);
                            self.status_message = Some(format!(
                                "crop {},{} {}x{}",
                                rect.col, rect.row, rect.cols, rect.rows
                            ));
                            self.exit_crop();
                        }
                    }
                }
            }
            KeyCodeLike::Esc => self.exit_crop(),
            KeyCodeLike::Char('x') | KeyCodeLike::Delete => {
                self.crop_rect = None;
                self.status_message = Some("crop cleared".to_string());
                self.exit_crop();
            }
            _ => {}
        }
        Ok(Action::Continue)
    }

    pub fn handle_crop_mouse(
        &mut self,
        kind: CropMouseKind,
        col: usize,
        row: usize,
        host_cols: usize,
        host_rows: usize,
    ) {
        if self.mode != Mode::Crop {
            return;
        }
        let (cols, rows) = self.crop_canvas_for_host(host_cols, host_rows);
        if cols == 0 || rows == 0 {
            return;
        }
        let (vt_cols, vt_rows) = self.replay.vt.size();
        let canvas_rows = crate::render::canvas_rows_for_layout(host_rows, self.hud_layout_active());
        let (x_off, y_off) = crate::render::canvas_origin(vt_cols, vt_rows, host_cols, canvas_rows);
        match kind {
            CropMouseKind::Down => {
                if col >= x_off && col < x_off + cols && row >= y_off && row < y_off + rows {
                    let local_col = col - x_off;
                    let local_row = row - y_off;
                    self.crop_anchor = Some((local_col, local_row));
                    self.crop_cursor = (local_col, local_row);
                }
            }
            CropMouseKind::Drag => {
                if self.crop_anchor.is_some() {
                    let clamped_col = col.clamp(x_off, x_off + cols - 1);
                    let clamped_row = row.clamp(y_off, y_off + rows - 1);
                    self.crop_cursor = (clamped_col - x_off, clamped_row - y_off);
                }
            }
            CropMouseKind::Up => {
                if self.crop_anchor.is_some() {
                    let clamped_col = col.clamp(x_off, x_off + cols - 1);
                    let clamped_row = row.clamp(y_off, y_off + rows - 1);
                    let point = (clamped_col - x_off, clamped_row - y_off);
                    self.crop_cursor = point;
                    if let Some((ac, ar)) = self.crop_anchor {
                        if let Some(rect) =
                            rect_from_clamped_corners(cols, rows, point.0, point.1, ac, ar)
                        {
                            self.crop_rect = Some(rect);
                            self.status_message = Some(format!(
                                "crop {},{} {}x{}",
                                rect.col, rect.row, rect.cols, rect.rows
                            ));
                            self.exit_crop();
                        }
                    }
                }
            }
        }
    }

    pub fn ensure_hud(&mut self, cast: &Cast) -> Result<(), String> {
        if self.hud_enabled && self.hud_stats.is_none() {
            self.hud_stats = Some(crate::inspect::compute_frame_stats(
                &cast.events,
                &cast.header,
            )?);
        }
        Ok(())
    }

    pub fn hud_line(&self) -> Option<String> {
        if !self.hud_enabled {
            return None;
        }
        let stats = self.hud_stats.as_ref()?;
        if stats.is_empty() {
            return None;
        }
        let cur = self.current_ms.clamp(0, self.total_ms.max(0));
        let idx = stats
            .partition_point(|stat| stat.start_ms <= cur)
            .saturating_sub(1)
            .min(stats.len() - 1);
        let stat = stats[idx];
        Some(format!(
            "f {}/{}  dt {}ms  changed {}  cells {}",
            idx,
            stats.len(),
            stat.dt_ms,
            stat.changed,
            stat.cells
        ))
    }

    pub fn speed_label(&self) -> Option<String> {
        if (self.playback_speed - 1.0).abs() < 1e-9 {
            None
        } else {
            Some(format_speed(self.playback_speed))
        }
    }

    pub fn set_playback_speed(&mut self, factor: f64, now: Instant) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        if self.playing {
            let current = self.progress_ms(now).clamp(0, self.total_ms.max(0));
            self.playback_speed = factor;
            self.play_anchor_ms = current;
            self.anchor_instant = Some(now);
        } else {
            self.playback_speed = factor;
        }
    }

    pub fn bottom_status(&self) -> Option<String> {
        if let Some(task) = &self.export_task {
            return Some(match task.kind {
                ExportKind::Frame => "exporting frame".to_string(),
                ExportKind::Video => {
                    let (done, total) = task.progress.lock().map(|p| *p).unwrap_or((0, 0));
                    if total > 0 {
                        let pct = ((done as u128 * 100) / total as u128).min(100);
                        format!("exporting video {}%", pct)
                    } else {
                        "exporting video".to_string()
                    }
                }
            });
        }
        self.status_message.clone()
    }

    pub fn poll_export(&mut self) {
        let finished = self
            .export_task
            .as_ref()
            .and_then(|task| task.handle.as_ref())
            .map(|handle| handle.is_finished())
            .unwrap_or(false);
        if !finished {
            return;
        }
        let mut task = self.export_task.take().unwrap();
        let result = match task.handle.take().unwrap().join() {
            Ok(result) => result,
            Err(_) => Err("export worker panicked".to_string()),
        };
        let cancelled = task.cancel.load(Ordering::SeqCst);
        self.read_only = false;
        if cancelled
            || result
                .as_ref()
                .err()
                .map(|err| err == "export cancelled")
                .unwrap_or(false)
        {
            self.status_message = Some("export cancelled".to_string());
        } else {
            match result {
                Ok(()) => {
                    self.status_message = Some(format!("exported {}", task.output.display()));
                }
                Err(err) => {
                    self.message = Some(format!("export failed: {}", err));
                }
            }
        }
        if self.export_pending_exit {
            self.export_pending_exit = false;
            self.exit = true;
        }
    }

    fn live_clean(&self) -> bool {
        !self.dirty
            && self.gaps.is_empty()
            && self.undo_stack.is_empty()
            && self.redo_stack.is_empty()
    }

    pub fn poll_live(&mut self, cast: &mut Cast, now: Instant) {
        let force = std::mem::replace(&mut self.live_check_now, false);
        let Some(mut live) = self.live.take() else {
            return;
        };
        self.poll_live_inner(cast, &mut live, now, force);
        self.live = Some(live);
    }

    fn poll_live_inner(
        &mut self,
        cast: &mut Cast,
        live: &mut LiveTailState,
        now: Instant,
        force: bool,
    ) {
        if live.disabled {
            return;
        }
        if !force {
            if let Some(last) = live.last_check {
                if now.saturating_duration_since(last) < LIVE_POLL_INTERVAL {
                    return;
                }
            }
        }
        live.last_check = Some(now);
        let meta = match std::fs::metadata(&live.path) {
            Ok(meta) => meta,
            Err(_) => {
                live.disabled = true;
                live.last_error = Some("cannot stat file".to_string());
                self.message = Some("live stopped: cannot stat file".to_string());
                return;
            }
        };
        let new_identity = FileIdentity::from_metadata(&meta);
        let new_len = meta.len();
        let new_modified = meta.modified().ok();
        let mtime_changed = new_modified != live.modified;
        let len_changed = new_len != live.expected_len;
        if live.identity.is_replaced(&new_identity) || new_len < live.offset as u64 {
            self.handle_live_rewrite(cast, live, now);
            return;
        }
        if !len_changed && !mtime_changed {
            live.identity = new_identity;
            return;
        }
        match live_header_matches(&live.path, &cast.header.raw) {
            Ok(true) => {}
            Ok(false) => {
                self.handle_live_rewrite(cast, live, now);
                return;
            }
            Err(_) => {
                self.stop_live_read_error(live);
                return;
            }
        }
        if new_len == live.expected_len {
            match live_prefix_hash_matches(&live.path, live.offset, live.hash) {
                Ok(true) => {
                    live.modified = new_modified;
                    live.identity = new_identity;
                    return;
                }
                Ok(false) => {
                    self.handle_live_rewrite(cast, live, now);
                    return;
                }
                Err(_) => {
                    self.stop_live_read_error(live);
                    return;
                }
            }
        }
        if new_len < live.expected_len {
            // 只缩短了未消费的不完整尾行
            if self.live_clean() {
                if let Ok(bytes) = read_file_from(&live.path, live.offset) {
                    let expected_tail = new_len.saturating_sub(live.offset as u64);
                    if bytes.len() as u64 == expected_tail {
                        cast.recovered = cast.live_tail_recovered(&live.checkpoint, &bytes);
                    }
                }
            }
            live.expected_len = new_len;
            live.modified = new_modified;
            live.identity = new_identity;
            return;
        }
        // 文件增长:非干净 tab 停止跟随并保留内存内容
        if !self.live_clean() {
            live.disabled = true;
            live.last_error = Some("edited tab".to_string());
            self.status_message = Some("live paused: edited tab".to_string());
            return;
        }
        let bytes = match read_file_from(&live.path, live.offset) {
            Ok(bytes) => bytes,
            Err(_) => {
                self.stop_live_read_error(live);
                return;
            }
        };
        let mut start = 0usize;
        if !live.checkpoint.ends_with_newline {
            if bytes.starts_with(b"\n") {
                start = 1;
            } else if bytes.starts_with(b"\r\n") {
                start = 2;
            } else if bytes.as_slice() == b"\r" {
                live.expected_len = live.offset as u64 + bytes.len() as u64;
                live.modified = new_modified;
                live.identity = new_identity;
                return;
            } else {
                self.handle_live_rewrite(cast, live, now);
                return;
            }
            live.offset += start;
            live.hash = crate::cast::fnv1a_update(live.hash, &bytes[..start]);
            live.checkpoint.ends_with_newline = true;
        }
        let rest = &bytes[start..];
        let new_file_end = live.offset as u64 + rest.len() as u64;
        let complete_len = match rest.iter().rposition(|&b| b == b'\n') {
            Some(pos) => pos + 1,
            None => {
                cast.recovered = cast.live_tail_recovered(&live.checkpoint, rest);
                live.expected_len = new_file_end;
                live.modified = new_modified;
                live.identity = new_identity;
                return;
            }
        };
        let complete = &rest[..complete_len];
        let batch = match cast.preview_live_lines(&live.checkpoint, complete) {
            Ok(batch) => batch,
            Err(err) => {
                live.disabled = true;
                live.last_error = Some(err.clone());
                self.message = Some(format!("live reload failed: {}", err));
                return;
            }
        };
        let old_total = self.total_ms;
        let old_current = self.current_ms;
        let jump = !self.playing && self.mode == Mode::Normal && old_current >= old_total;
        let reseek = batch.events.iter().any(|event| event.t_ms <= old_current);
        cast.events.extend(batch.events);
        cast.trailing_comments = batch.trailing_comments;
        cast.recovered =
            cast.live_tail_recovered(&batch.checkpoint, &rest[complete_len..]);
        live.checkpoint = batch.checkpoint;
        live.offset += batch.parsed_bytes;
        live.expected_len = live.offset as u64 + (rest.len() - batch.parsed_bytes) as u64;
        live.hash = crate::cast::fnv1a_update(live.hash, complete);
        live.modified = new_modified;
        live.identity = new_identity;
        self.total_ms = cast.total_ms();
        self.invalidate_timeline();
        self.cache_allowed = false;
        self.search_state = None;
        self.hud_stats = None;
        if jump {
            self.current_ms = self.total_ms;
            if let Err(err) = self.replay.seek(&cast.events, &cast.header, self.current_ms) {
                live.disabled = true;
                live.last_error = Some(err.clone());
                self.message = Some(format!("live reload failed: {}", err));
                return;
            }
            self.redraw_requested = true;
        } else if reseek {
            self.current_ms = self.current_ms.clamp(0, self.total_ms);
            if let Err(err) = self.replay.seek(&cast.events, &cast.header, self.current_ms) {
                live.disabled = true;
                live.last_error = Some(err.clone());
                self.message = Some(format!("live reload failed: {}", err));
            }
        }
    }

    fn stop_live_read_error(&mut self, live: &mut LiveTailState) {
        live.disabled = true;
        live.last_error = Some("cannot read file".to_string());
        self.message = Some("live stopped: cannot read file".to_string());
    }

    fn handle_live_rewrite(&mut self, cast: &mut Cast, live: &mut LiveTailState, now: Instant) {
        if !self.live_clean() {
            live.disabled = true;
            live.last_error = Some("edited tab".to_string());
            self.status_message = Some("live paused: edited tab".to_string());
            return;
        }
        match Cast::load_live(&live.path) {
            Ok((loaded, seed)) => {
                cast.header = loaded.header;
                cast.events = loaded.events;
                cast.trailing_comments = loaded.trailing_comments;
                cast.recovered = loaded.recovered;
                cast.from_disk = true;
                // cast.path 保持不变,不因 live 重载改写 :w 设置的路径
                self.total_ms = cast.total_ms();
                self.current_ms = self.current_ms.clamp(0, self.total_ms);
                self.visual_anchor_ms = self.visual_anchor_ms.clamp(0, self.total_ms);
                self.cursor_ms = self.cursor_ms.clamp(0, self.total_ms);
                self.dirty = false;
                self.invalidate_timeline();
                self.cache_allowed = false;
                self.search_state = None;
                self.hud_stats = None;
                self.replay.reset(&cast.header);
                if let Err(err) = self.replay.seek(&cast.events, &cast.header, self.current_ms) {
                    live.disabled = true;
                    live.last_error = Some(err.clone());
                    self.message = Some(format!("live reload failed: {}", err));
                    return;
                }
                if self.playing {
                    self.play_anchor_ms = self.current_ms;
                    self.anchor_instant = Some(now);
                } else {
                    self.anchor_instant = None;
                }
                live.identity = seed.identity;
                live.expected_len = seed.len;
                live.modified = seed.modified;
                live.offset = seed.offset;
                live.hash = seed.hash;
                live.checkpoint = seed.checkpoint;
                live.disabled = false;
                live.last_error = None;
                self.redraw_requested = true;
            }
            Err(err) => {
                live.disabled = true;
                live.last_error = Some(err.clone());
                self.message = Some(format!("live reload failed: {}", err));
            }
        }
    }

    fn cancel_export(&mut self) {
        if let Some(task) = &self.export_task {
            task.cancel.store(true, Ordering::SeqCst);
        } else {
            self.status_message = Some("no export running".to_string());
        }
    }

    fn start_export_video(
        &mut self,
        cast: &Cast,
        output: PathBuf,
        speed: f64,
        crop_override: Option<CellRect>,
        visual: Option<(i64, i64, i64)>,
    ) {
        if self.export_task.is_some() || self.read_only {
            self.message = Some("export already running".to_string());
            return;
        }
        if let Err(err) = crate::media::video::video_format(&output) {
            self.message = Some(err);
            return;
        }
        if !speed.is_finite() || speed <= 0.0 {
            self.message = Some(format!(
                "invalid export speed: must be a positive finite decimal, got {}",
                speed
            ));
            return;
        }
        let (from, to) = match visual {
            Some((start, end, _)) => (start, end),
            None => (0, self.total_ms),
        };
        if visual.is_none() && self.total_ms <= 0 {
            self.message = Some("empty timeline: nothing to export".to_string());
            return;
        }
        if from >= to {
            self.message = Some("invalid export range: from must be less than to".to_string());
            return;
        }
        let fps = crate::media::DEFAULT_VIDEO_FPS;
        let options = match crate::media::build_render_options(None, &cast.header, None, None, None)
        {
            Ok(options) => options,
            Err(err) => {
                self.message = Some(err);
                return;
            }
        };
        let cast_snapshot = cast.clone();
        let crop_snapshot = crop_override.or(self.crop_rect);
        let speed_snapshot = speed;
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0usize, 0usize)));
        let cancel_clone = Arc::clone(&cancel);
        let progress_clone = Arc::clone(&progress);
        let output_clone = output.clone();
        let spawned = std::thread::Builder::new()
            .name("export-video".to_string())
            .spawn(move || {
                let cancel_fn = || cancel_clone.load(Ordering::SeqCst);
                let mut progress_fn = |done: usize, total: usize| {
                    if let Ok(mut state) = progress_clone.lock() {
                        *state = (done, total);
                    }
                };
                crate::media::video::export_video_cast(
                    &cast_snapshot,
                    from,
                    to,
                    fps,
                    speed_snapshot,
                    &output_clone,
                    options,
                    None,
                    crop_snapshot,
                    &cancel_fn,
                    &mut progress_fn,
                )
                .map(|_| ())
            });
        match spawned {
            Ok(handle) => {
                self.export_task = Some(ExportTask {
                    handle: Some(handle),
                    cancel,
                    progress,
                    kind: ExportKind::Video,
                    output,
                    speed: Some(speed),
                    crop: crop_snapshot,
                });
                self.read_only = true;
            }
            Err(err) => {
                self.message = Some(format!("export failed: {}", err));
            }
        }
    }

    fn start_export_frame(
        &mut self,
        cast: &Cast,
        output: PathBuf,
        crop_override: Option<CellRect>,
        visual: Option<(i64, i64, i64)>,
    ) {
        if self.export_task.is_some() || self.read_only {
            self.message = Some("export already running".to_string());
            return;
        }
        if let Err(err) = crate::media::export::screenshot_format(&output) {
            self.message = Some(err);
            return;
        }
        let at_ms = visual
            .map(|(_, _, cursor)| cursor)
            .unwrap_or(self.current_ms);
        let options = match crate::media::build_render_options(None, &cast.header, None, None, None)
        {
            Ok(options) => options,
            Err(err) => {
                self.message = Some(err);
                return;
            }
        };
        let cast_snapshot = cast.clone();
        let crop_snapshot = crop_override.or(self.crop_rect);
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0usize, 0usize)));
        let cancel_clone = Arc::clone(&cancel);
        let progress_clone = Arc::clone(&progress);
        let output_clone = output.clone();
        let spawned = std::thread::Builder::new()
            .name("export-frame".to_string())
            .spawn(move || {
                let cancel_fn = || cancel_clone.load(Ordering::SeqCst);
                let mut progress_fn = |done: usize, total: usize| {
                    if let Ok(mut state) = progress_clone.lock() {
                        *state = (done, total);
                    }
                };
                crate::media::export::export_screenshot_cast(
                    &cast_snapshot,
                    at_ms,
                    &output_clone,
                    options,
                    crop_snapshot,
                    &cancel_fn,
                    &mut progress_fn,
                )
                .map(|_| ())
            });
        match spawned {
            Ok(handle) => {
                self.export_task = Some(ExportTask {
                    handle: Some(handle),
                    cancel,
                    progress,
                    kind: ExportKind::Frame,
                    output,
                    speed: None,
                    crop: crop_snapshot,
                });
                self.read_only = true;
            }
            Err(err) => {
                self.message = Some(format!("export failed: {}", err));
            }
        }
    }

    fn quick_export(&mut self, cast: &Cast) {
        if self.export_task.is_some() || self.read_only {
            self.message = Some("export already running".to_string());
            return;
        }
        if self.mode == Mode::Visual {
            let from = self.visual_anchor_ms.min(self.cursor_ms);
            let to = self.visual_anchor_ms.max(self.cursor_ms);
            let Some(output) = quick_export_video_path(&cast.path, from, to) else {
                self.message = Some("no file path".to_string());
                return;
            };
            self.start_export_video(
                cast,
                output,
                self.playback_speed,
                None,
                Some((from, to, self.cursor_ms)),
            );
        } else {
            let Some(output) = quick_export_frame_path(&cast.path, self.current_ms) else {
                self.message = Some("no file path".to_string());
                return;
            };
            self.start_export_frame(cast, output, None, None);
        }
    }

    pub fn bottom_title(&self, cast: &Cast) -> Option<String> {
        let name = tab_name(cast);
        if self.tabs.len() > 1 {
            let star = if self.dirty { "*" } else { "" };
            Some(format!(
                "[{}/{}] {}{}",
                self.tab_at + 1,
                self.tabs.len(),
                name,
                star
            ))
        } else if cast.path.as_os_str().is_empty() {
            let star = if self.dirty { "*" } else { "" };
            Some(format!("scratch{}", star))
        } else {
            None
        }
    }

    fn take_active_state(&mut self) -> TabState {
        TabState {
            last_pattern: self.last_pattern.take(),
            search_state: self.search_state.take(),
            current_ms: self.current_ms,
            total_ms: self.total_ms,
            gap_index: self.gap_index,
            visual_anchor_ms: self.visual_anchor_ms,
            cursor_ms: self.cursor_ms,
            replay: std::mem::replace(&mut self.replay, Replay::placeholder()),
            gaps: std::mem::take(&mut self.gaps),
            undo_stack: std::mem::take(&mut self.undo_stack),
            redo_stack: std::mem::take(&mut self.redo_stack),
            timeline_generation: std::mem::replace(&mut self.timeline_generation, 0),
            timeline_index: self.timeline_index.take(),
            cache_allowed: std::mem::replace(&mut self.cache_allowed, true),
            dirty: std::mem::replace(&mut self.dirty, false),
            hud_enabled: std::mem::replace(&mut self.hud_enabled, false),
            hud_stats: self.hud_stats.take(),
            crop_rect: self.crop_rect.take(),
            live: self.live.take(),
        }
    }

    fn install_state(&mut self, state: TabState) {
        self.last_pattern = state.last_pattern;
        self.search_state = state.search_state;
        self.current_ms = state.current_ms;
        self.total_ms = state.total_ms;
        self.gap_index = state.gap_index;
        self.visual_anchor_ms = state.visual_anchor_ms;
        self.cursor_ms = state.cursor_ms;
        self.replay = state.replay;
        self.gaps = state.gaps;
        self.undo_stack = state.undo_stack;
        self.redo_stack = state.redo_stack;
        self.timeline_generation = state.timeline_generation;
        self.timeline_index = state.timeline_index;
        self.cache_allowed = state.cache_allowed;
        self.dirty = state.dirty;
        self.hud_enabled = state.hud_enabled;
        self.hud_stats = state.hud_stats;
        self.crop_rect = state.crop_rect;
        self.live = state.live;
        // 切为 active 后立即检查一次 live
        self.live_check_now = self.live.is_some();
        // 切换 tab 时折叠所有临时 UI 状态并暂停播放
        self.playing = false;
        self.anchor_instant = None;
        self.play_anchor_ms = self.current_ms;
        self.mode = Mode::Normal;
        self.crop_cursor = (0, 0);
        self.crop_anchor = None;
        self.command.clear();
        self.search_input.clear();
        self.completion = None;
        self.pending_count = 0;
        self.pending_g = false;
        self.message = None;
        self.status_message = None;
        self.command_from_visual = false;
    }

    #[allow(dead_code)]
    pub fn add_parked_tab(&mut self, cast: Cast) {
        self.add_parked_tab_live(cast, None);
    }

    pub fn add_parked_tab_live(&mut self, cast: Cast, seed: Option<LiveSeed>) {
        let mut state = TabState::fresh(&cast);
        let live = seed.map(|seed| LiveTailState::from_seed(cast.path.clone(), seed));
        if live.is_some() {
            state.cache_allowed = false;
        }
        state.live = live;
        self.tabs.push(Some(ParkedTab { cast, state }));
    }

    fn push_new_tab(
        &mut self,
        cast: &mut Cast,
        new_cast: Cast,
        live: Option<LiveTailState>,
    ) -> Result<(), String> {
        let mut state = TabState::fresh(&new_cast);
        if live.is_some() {
            state.cache_allowed = false;
        }
        state.live = live;
        let old_state = self.take_active_state();
        let old_cast = std::mem::replace(cast, new_cast);
        self.tabs[self.tab_at] = Some(ParkedTab {
            cast: old_cast,
            state: old_state,
        });
        self.tabs.push(None);
        self.tab_at = self.tabs.len() - 1;
        self.install_state(state);
        self.redraw_requested = true;
        self.replay.seek(&cast.events, &cast.header, 0)?;
        self.status_message = cast.recovered.as_ref().map(|r| r.message());
        Ok(())
    }

    pub fn switch_tab(&mut self, cast: &mut Cast, target: usize) -> Result<(), String> {
        if target >= self.tabs.len() || target == self.tab_at {
            return Ok(());
        }
        let parked = self.tabs[target]
            .take()
            .ok_or_else(|| "invalid tab".to_string())?;
        let old_state = self.take_active_state();
        let old_cast = std::mem::replace(cast, parked.cast);
        self.tabs[self.tab_at] = Some(ParkedTab {
            cast: old_cast,
            state: old_state,
        });
        self.tab_at = target;
        self.install_state(parked.state);
        self.redraw_requested = true;
        self.replay
            .seek(&cast.events, &cast.header, self.current_ms)?;
        Ok(())
    }

    fn tab_next(&mut self, cast: &mut Cast, forward: bool) -> Result<(), String> {
        let count = self.tabs.len();
        if count <= 1 {
            return Ok(());
        }
        let target = if forward {
            (self.tab_at + 1) % count
        } else {
            (self.tab_at + count - 1) % count
        };
        self.switch_tab(cast, target)
    }

    fn tab_of_path(&self, cast: &Cast, path: &Path) -> Option<usize> {
        let want = canonical_key(path);
        for index in 0..self.tabs.len() {
            let tab_cast = if index == self.tab_at {
                cast
            } else {
                match self.tabs[index].as_ref() {
                    Some(tab) => &tab.cast,
                    None => continue,
                }
            };
            if tab_cast.path.as_os_str().is_empty() {
                continue;
            }
            if canonical_key(&tab_cast.path) == want {
                return Some(index);
            }
        }
        None
    }

    fn open_tab_path(&mut self, cast: &mut Cast, raw: &str) -> Result<(), String> {
        let path = expand_tilde(raw);
        if let Some(index) = self.tab_of_path(cast, &path) {
            return self.switch_tab(cast, index);
        }
        let (new_cast, live) = if path.exists() {
            let (loaded, seed) = Cast::load_live(&path)?;
            let live = LiveTailState::from_seed(loaded.path.clone(), seed);
            (loaded, Some(live))
        } else {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            if !parent.is_dir() {
                return Err(format!(
                    "parent directory does not exist: {}",
                    parent.display()
                ));
            }
            (Cast::scratch(path), None)
        };
        self.push_new_tab(cast, new_cast, live)
    }

    fn close_tab(&mut self, cast: &mut Cast, force: bool) -> Result<Option<Action>, String> {
        if self.dirty && !force {
            self.message = Some("unsaved changes: use :tabclose! to discard".to_string());
            return Ok(None);
        }
        if self.tabs.len() == 1 {
            self.exit = true;
            return Ok(Some(Action::Quit));
        }
        let index = self.tab_at;
        self.tabs.remove(index);
        let next = index.min(self.tabs.len() - 1);
        let parked = self.tabs[next]
            .take()
            .ok_or_else(|| "invalid tab".to_string())?;
        *cast = parked.cast;
        self.tab_at = next;
        self.install_state(parked.state);
        self.redraw_requested = true;
        self.replay
            .seek(&cast.events, &cast.header, self.current_ms)?;
        Ok(None)
    }

    fn tabs_status(&self, cast: &Cast) -> String {
        let mut parts = Vec::with_capacity(self.tabs.len());
        for index in 0..self.tabs.len() {
            let (name, dirty) = if index == self.tab_at {
                (tab_name(cast), self.dirty)
            } else {
                let Some(tab) = self.tabs[index].as_ref() else {
                    continue;
                };
                (tab_name(&tab.cast), tab.state.dirty)
            };
            let star = if dirty { "*" } else { "" };
            let item = format!("{} {}{}", index + 1, name, star);
            if index == self.tab_at {
                parts.push(format!("> {}", item));
            } else {
                parts.push(item);
            }
        }
        parts.join("  ")
    }

    fn any_dirty(&self) -> bool {
        self.dirty || self.tabs.iter().flatten().any(|tab| tab.state.dirty)
    }

    fn other_tabs_dirty(&self) -> bool {
        self.tabs.iter().enumerate().any(|(index, slot)| {
            index != self.tab_at && slot.as_ref().map(|tab| tab.state.dirty).unwrap_or(false)
        })
    }

    fn save_active(&mut self, cast: &mut Cast, new_path: Option<&str>) -> Result<(), String> {
        save_cast_to(cast, new_path)?;
        self.dirty = false;
        Ok(())
    }

    fn save_all_dirty(&mut self, cast: &mut Cast) -> Result<(), String> {
        for index in 0..self.tabs.len() {
            if index == self.tab_at {
                if self.dirty {
                    self.save_active(cast, None)
                        .map_err(|e| format!("{}: {}", tab_name(cast), e))?;
                }
            } else if self.tabs[index]
                .as_ref()
                .map(|tab| tab.state.dirty)
                .unwrap_or(false)
            {
                let tab = self.tabs[index].as_mut().unwrap();
                save_cast_to(&mut tab.cast, None)
                    .map_err(|e| format!("{}: {}", tab_name(&tab.cast), e))?;
                tab.state.dirty = false;
            }
        }
        Ok(())
    }

    fn invalidate_timeline(&mut self) {
        self.timeline_generation = self.timeline_generation.wrapping_add(1);
        self.timeline_index = None;
    }

    pub fn ensure_index(&mut self, cast: &Cast) -> Result<Arc<TimelineIndex>, String> {
        let valid = self
            .timeline_index
            .as_ref()
            .map(|(generation, _)| *generation == self.timeline_generation)
            .unwrap_or(false);
        if !valid {
            let cache_dir = timeline::default_cache_dir();
            let index = timeline::load_or_build(cast, cache_dir.as_deref(), self.cache_allowed)?;
            self.timeline_index = Some((self.timeline_generation, index));
        }
        Ok(Arc::clone(&self.timeline_index.as_ref().unwrap().1))
    }

    fn seek_to(&mut self, cast: &Cast, t_ms: i64, now: Instant) -> Result<(), String> {
        let index = self.ensure_index(cast)?;
        self.current_ms = t_ms.clamp(0, self.total_ms);
        self.replay.seek_with_index(
            &cast.events,
            &cast.header,
            self.current_ms,
            Some(index.as_ref()),
        )?;
        if self.playing {
            // 播放中跳转后以新位置重新设置锚点
            self.play_anchor_ms = self.current_ms;
            self.anchor_instant = Some(now);
        }
        Ok(())
    }

    fn apply_edit(
        &mut self,
        cast: &mut Cast,
        s: i64,
        new_events: Vec<Event>,
        new_gaps: Vec<(i64, i64)>,
        now: Instant,
    ) -> Result<(), String> {
        let old_events = std::mem::replace(&mut cast.events, new_events);
        let old_gaps = std::mem::replace(&mut self.gaps, new_gaps);
        self.undo_stack.push(UndoState {
            events: old_events,
            gaps: old_gaps,
        });
        self.redo_stack.clear();

        self.total_ms = cast.total_ms();
        self.current_ms = s.clamp(0, self.total_ms);
        self.dirty = true;
        self.mode = Mode::Normal;
        self.search_state = None;
        self.hud_stats = None;
        self.invalidate_timeline();
        self.cache_allowed = false;
        self.replay.reset(&cast.header);
        self.replay
            .seek(&cast.events, &cast.header, self.current_ms)?;
        if self.playing {
            self.play_anchor_ms = self.current_ms;
            self.anchor_instant = Some(now);
        }
        Ok(())
    }

    fn delete_gap_range(
        &mut self,
        cast: &mut Cast,
        s: i64,
        e: i64,
        now: Instant,
    ) -> Result<(), String> {
        let index = self.ensure_index(cast)?;
        let state_s = cut::frame_state_with_index(cast, s, Some(&index))?;
        let state_e = cut::frame_state_with_index(cast, e, Some(&index))?;
        let new_events = cut::compute_gap_delete_events(cast, s, e, &state_s, &state_e);
        let mut new_gaps = self.gaps.clone();
        new_gaps.push((s, e));
        normalize_gaps(&mut new_gaps, cast.total_ms());
        self.apply_edit(cast, s, new_events, new_gaps, now)
    }

    fn delete_gap(&mut self, cast: &mut Cast, now: Instant) -> Result<(), String> {
        let s = self.visual_anchor_ms.min(self.cursor_ms);
        let e = self.visual_anchor_ms.max(self.cursor_ms);
        if s == e {
            // 空选区不改变任何内容,保持 visual 模式
            return Ok(());
        }
        self.delete_gap_range(cast, s, e, now)
    }

    fn cut_range(&mut self, cast: &mut Cast, s: i64, e: i64, now: Instant) -> Result<(), String> {
        // 修改事件前先独立计算剪切两端的帧状态
        let index = self.ensure_index(cast)?;
        let state_s = cut::frame_state_with_index(cast, s, Some(&index))?;
        let state_e = cut::frame_state_with_index(cast, e, Some(&index))?;
        let new_events = cut::compute_cut_events(cast, s, e, &state_s, &state_e);
        let new_total = new_events.last().map(|ev| ev.t_ms).unwrap_or(0);
        let new_gaps = cut_gaps(&self.gaps, s, e, new_total);
        self.apply_edit(cast, s, new_events, new_gaps, now)
    }

    fn cut(&mut self, cast: &mut Cast, now: Instant) -> Result<(), String> {
        let s = self.visual_anchor_ms.min(self.cursor_ms);
        let e = self.visual_anchor_ms.max(self.cursor_ms);
        if s == e {
            // 空选区不改变任何内容,保持 visual 模式
            return Ok(());
        }
        self.cut_range(cast, s, e, now)
    }

    fn yank(&mut self, cast: &Cast) -> Result<(), String> {
        let s = self.visual_anchor_ms.min(self.cursor_ms);
        let e = self.visual_anchor_ms.max(self.cursor_ms);
        if s == e {
            return Ok(());
        }
        let index = self.ensure_index(cast)?;
        let start_state = cut::frame_state_with_index(cast, s, Some(&index))?;
        let end_state = cut::frame_state_with_index(cast, e, Some(&index))?;
        self.register = Some(cut::extract_segment(cast, s, e, start_state, end_state));
        self.mode = Mode::Normal;
        Ok(())
    }

    fn paste_insert(&mut self, cast: &mut Cast, now: Instant) -> Result<(), String> {
        if self.register.is_none() {
            self.message = Some("nothing to paste".to_string());
            return Ok(());
        }
        let cur = self.current_ms;
        let index = self.ensure_index(cast)?;
        let dest_state = cut::frame_state_with_index(cast, cur, Some(&index))?;
        let segment = self.register.as_ref().unwrap();
        let duration = segment.duration_ms;
        let new_events = cut::compute_paste_insert_events(cast, cur, segment, &dest_state);
        let new_total = cast.total_ms().saturating_add(duration);
        let new_gaps = insert_gaps(&self.gaps, cur, duration, new_total);
        self.apply_edit(cast, cur, new_events, new_gaps, now)
    }

    fn paste_overwrite(&mut self, cast: &mut Cast, now: Instant) -> Result<(), String> {
        if self.register.is_none() {
            self.message = Some("nothing to paste".to_string());
            return Ok(());
        }
        let cur = self.current_ms;
        let old_total = cast.total_ms();
        let index = self.ensure_index(cast)?;
        let dest_state = cut::frame_state_with_index(cast, cur, Some(&index))?;
        let segment = self.register.as_ref().unwrap();
        let duration = segment.duration_ms;
        let target_end = cur.saturating_add(duration);
        let target_state = if target_end < old_total {
            Some(cut::frame_state_with_index(cast, target_end, Some(&index))?)
        } else {
            None
        };
        let new_events = cut::compute_paste_overwrite_events(
            cast,
            cur,
            segment,
            &dest_state,
            target_state.as_ref(),
        );
        let new_total = old_total.max(target_end);
        let new_gaps = overwrite_gaps(&self.gaps, cur, target_end, old_total, new_total);
        self.apply_edit(cast, cur, new_events, new_gaps, now)
    }

    fn finish_history_change(&mut self, cast: &mut Cast, now: Instant) -> Result<(), String> {
        self.total_ms = cast.total_ms();
        self.current_ms = self.current_ms.min(self.total_ms);
        self.dirty = true;
        self.search_state = None;
        self.hud_stats = None;
        self.invalidate_timeline();
        self.cache_allowed = false;
        self.replay.reset(&cast.header);
        self.replay
            .seek(&cast.events, &cast.header, self.current_ms)?;
        if self.playing {
            self.play_anchor_ms = self.current_ms;
            self.anchor_instant = Some(now);
        }
        Ok(())
    }

    fn undo(&mut self, cast: &mut Cast, now: Instant) -> Result<(), String> {
        if let Some(state) = self.undo_stack.pop() {
            let current_events = std::mem::replace(&mut cast.events, state.events);
            let current_gaps = std::mem::replace(&mut self.gaps, state.gaps);
            self.redo_stack.push(UndoState {
                events: current_events,
                gaps: current_gaps,
            });
            self.finish_history_change(cast, now)?;
        }
        Ok(())
    }

    fn redo(&mut self, cast: &mut Cast, now: Instant) -> Result<(), String> {
        if let Some(state) = self.redo_stack.pop() {
            let current_events = std::mem::replace(&mut cast.events, state.events);
            let current_gaps = std::mem::replace(&mut self.gaps, state.gaps);
            self.undo_stack.push(UndoState {
                events: current_events,
                gaps: current_gaps,
            });
            self.finish_history_change(cast, now)?;
        }
        Ok(())
    }

    pub fn gap_ms(&self) -> i64 {
        GAP_LADDER_MS[self.gap_index]
    }

    pub fn gap_label(&self) -> &'static str {
        GAP_LADDER_LABELS[self.gap_index]
    }

    fn progress_ms(&self, now: Instant) -> i64 {
        let Some(anchor) = self.anchor_instant else {
            return self.play_anchor_ms;
        };
        let elapsed_ms = now.saturating_duration_since(anchor).as_millis() as i64;
        advance_source_ms(self.play_anchor_ms, elapsed_ms, self.playback_speed)
    }

    fn adjust_gap(&mut self, up: bool, count: u32) {
        let steps = (count as usize).min(GAP_LADDER_MS.len() - 1);
        if up {
            self.gap_index = (self.gap_index + steps).min(GAP_LADDER_MS.len() - 1);
        } else {
            self.gap_index = self.gap_index.saturating_sub(steps);
        }
    }

    pub fn toggle_play(&mut self, cast: &Cast, now: Instant) -> Result<(), String> {
        if self.playing {
            // 暂停:冻结当前时间
            self.playing = false;
            self.anchor_instant = None;
        } else {
            if self.current_ms >= self.total_ms && self.total_ms > 0 {
                // 播放结束后再按空格从头开始
                self.current_ms = 0;
                self.replay.seek(&cast.events, &cast.header, 0)?;
            }
            self.play_anchor_ms = self.current_ms;
            self.anchor_instant = Some(now);
            self.playing = true;
        }
        Ok(())
    }

    pub fn tick(&mut self, cast: &Cast, now: Instant) -> Result<(), String> {
        if !self.playing {
            return Ok(());
        }
        let target_ms = self.progress_ms(now).min(self.total_ms);
        self.replay.seek(&cast.events, &cast.header, target_ms)?;
        self.current_ms = target_ms;
        if target_ms >= self.total_ms {
            self.playing = false;
            self.anchor_instant = None;
        }
        Ok(())
    }

    pub fn next_event_delay(&self, cast: &Cast, now: Instant) -> Option<std::time::Duration> {
        if !self.playing {
            return None;
        }
        let next = cast.events.get(self.replay.applied)?;
        let current = self.progress_ms(now).min(self.total_ms);
        if next.t_ms <= current {
            Some(std::time::Duration::from_millis(0))
        } else {
            Some(std::time::Duration::from_millis(wall_delay_ms(
                next.t_ms - current,
                self.playback_speed,
            )))
        }
    }

    pub fn handle_key(
        &mut self,
        cast: &mut Cast,
        code: KeyCodeLike,
        now: Instant,
    ) -> Result<Action, String> {
        // 下一次按键后恢复普通底栏
        self.message = None;
        self.status_message = None;
        match code {
            KeyCodeLike::CtrlC => {
                if self.export_task.is_some() {
                    self.cancel_export();
                    self.export_pending_exit = true;
                    return Ok(Action::Continue);
                }
                self.exit = true;
                return Ok(Action::Quit);
            }
            KeyCodeLike::CtrlT => {
                if self.read_only {
                    self.message = Some("read-only during export".to_string());
                    return Ok(Action::Continue);
                }
                let scratch = Cast::scratch(PathBuf::new());
                self.push_new_tab(cast, scratch, None)?;
                return Ok(Action::Continue);
            }
            KeyCodeLike::CtrlN => {
                self.tab_next(cast, true)?;
                return Ok(Action::Continue);
            }
            KeyCodeLike::CtrlP => {
                self.tab_next(cast, false)?;
                return Ok(Action::Continue);
            }
            KeyCodeLike::CtrlW => {
                if self.read_only {
                    self.message = Some("read-only during export".to_string());
                    return Ok(Action::Continue);
                }
                if let Some(action) = self.close_tab(cast, false)? {
                    return Ok(action);
                }
                return Ok(Action::Continue);
            }
            _ => {}
        }

        match self.mode {
            Mode::Command => self.handle_command_key(cast, code, now),
            Mode::Search => self.handle_search_key(cast, code),
            Mode::Normal | Mode::Visual => self.handle_motion_key(cast, code, now),
            Mode::Crop => self.handle_crop_key(code),
        }
    }

    fn handle_motion_key(
        &mut self,
        cast: &mut Cast,
        code: KeyCodeLike,
        now: Instant,
    ) -> Result<Action, String> {
        // g 为双键前缀:gg 才触发 goto-start
        if self.pending_g {
            self.pending_g = false;
            self.pending_count = 0;
            if code == KeyCodeLike::Char('g') {
                return self.execute_verb(cast, VerbId::GotoStart, 1, now);
            }
            return Ok(Action::Continue);
        }
        if code == KeyCodeLike::Char('g') {
            self.pending_g = true;
            self.pending_count = 0;
            return Ok(Action::Continue);
        }

        if let KeyCodeLike::Char(c) = code {
            if c.is_ascii_digit() {
                let digit = (c as u8 - b'0') as u32;
                if self.pending_count == 0 && digit == 0 {
                    return Ok(Action::Continue);
                }
                self.pending_count = self.pending_count.saturating_mul(10).saturating_add(digit);
                return Ok(Action::Continue);
            }
        }

        if code == KeyCodeLike::Esc && self.pending_count > 0 {
            self.pending_count = 0;
            return Ok(Action::Continue);
        }

        let count = if self.pending_count > 0 {
            self.pending_count
        } else {
            1
        };
        self.pending_count = 0;

        let context = if self.mode == Mode::Visual {
            KeyContext::Visual
        } else {
            KeyContext::Normal
        };
        let Some(key) = key_to_verb_key(code) else {
            return Ok(Action::Continue);
        };
        let Some(id) = verbs::lookup_key(context, key) else {
            return Ok(Action::Continue);
        };
        self.execute_verb(cast, id, count, now)
    }

    fn goto_target(&mut self, cast: &Cast, target: i64, now: Instant) -> Result<(), String> {
        let target = target.clamp(0, self.total_ms);
        if self.mode == Mode::Visual {
            self.cursor_ms = target;
        }
        self.seek_to(cast, target, now)
    }

    pub fn change_times(&mut self, cast: &Cast) -> Result<&[i64], String> {
        self.ensure_index(cast)?;
        Ok(&self.timeline_index.as_ref().unwrap().1.change_times)
    }

    fn execute_verb(
        &mut self,
        cast: &mut Cast,
        id: VerbId,
        count: u32,
        now: Instant,
    ) -> Result<Action, String> {
        if count == 0 {
            return Ok(Action::Continue);
        }
        if self.read_only && verb_forbidden_during_export(id) {
            self.message = Some("read-only during export".to_string());
            return Ok(Action::Continue);
        }
        match id {
            VerbId::SeekForward => {
                let delta = self.gap_ms().saturating_mul(count as i64);
                let cur = if self.mode == Mode::Visual {
                    self.cursor_ms
                } else {
                    self.current_ms
                };
                self.goto_target(cast, cur.saturating_add(delta), now)?;
            }
            VerbId::SeekBack => {
                let delta = self.gap_ms().saturating_mul(count as i64);
                let cur = if self.mode == Mode::Visual {
                    self.cursor_ms
                } else {
                    self.current_ms
                };
                self.goto_target(cast, cur.saturating_sub(delta), now)?;
            }
            VerbId::FrameNext | VerbId::FramePrev | VerbId::FrameEnd => {
                let total_ms = self.total_ms;
                let cur = if self.mode == Mode::Visual {
                    self.cursor_ms
                } else {
                    self.current_ms
                };
                let target = {
                    let changes = self.change_times(cast)?;
                    let frames = timeline::Frames::new(changes, total_ms);
                    match id {
                        VerbId::FrameNext => frames.next(cur, count),
                        VerbId::FramePrev => frames.prev(cur, count),
                        VerbId::FrameEnd => frames.end(cur, count),
                        _ => unreachable!(),
                    }
                };
                self.goto_target(cast, target, now)?;
            }
            VerbId::QuickExport => self.quick_export(cast),
            VerbId::CropBox => self.enter_crop(),
            VerbId::GapUp => self.adjust_gap(true, count),
            VerbId::GapDown => self.adjust_gap(false, count),
            VerbId::PlayToggle => {
                self.toggle_play(cast, now)?;
            }
            VerbId::InfoToggle => {
                self.hud_enabled = !self.hud_enabled;
                if self.hud_enabled && self.hud_stats.is_none() {
                    self.hud_stats = Some(crate::inspect::compute_frame_stats(
                        &cast.events,
                        &cast.header,
                    )?);
                }
            }
            VerbId::SpeedUp => {
                if let Some(next) = speed_step(self.playback_speed, true) {
                    self.set_playback_speed(next, now);
                }
            }
            VerbId::SpeedDown => {
                if let Some(next) = speed_step(self.playback_speed, false) {
                    self.set_playback_speed(next, now);
                }
            }
            VerbId::VisualToggle => {
                if self.mode == Mode::Visual {
                    self.current_ms = self.cursor_ms;
                    self.mode = Mode::Normal;
                } else {
                    self.pause();
                    self.visual_anchor_ms = self.current_ms;
                    self.cursor_ms = self.current_ms;
                    self.mode = Mode::Visual;
                }
            }
            VerbId::DeleteSelection => {
                self.delete_gap(cast, now)?;
            }
            VerbId::CutSelection => {
                self.cut(cast, now)?;
            }
            VerbId::YankSelection => {
                self.yank(cast)?;
            }
            VerbId::PasteInsert => {
                self.paste_insert(cast, now)?;
            }
            VerbId::PasteOverwrite => {
                self.paste_overwrite(cast, now)?;
            }
            VerbId::Undo => {
                for _ in 0..count {
                    if self.undo_stack.is_empty() {
                        break;
                    }
                    self.undo(cast, now)?;
                }
            }
            VerbId::Redo => {
                for _ in 0..count {
                    if self.redo_stack.is_empty() {
                        break;
                    }
                    self.redo(cast, now)?;
                }
            }
            VerbId::SearchPrompt => {
                self.pause();
                self.search_input.clear();
                self.mode = Mode::Search;
            }
            VerbId::SearchNext => {
                self.navigate_search(cast, true, count)?;
            }
            VerbId::SearchPrev => {
                self.navigate_search(cast, false, count)?;
            }
            VerbId::CommandPrompt => {
                self.command.clear();
                self.completion = None;
                self.command_from_visual = self.mode == Mode::Visual;
                self.mode = Mode::Command;
            }
            VerbId::GotoStart => {
                self.goto_target(cast, 0, now)?;
            }
            VerbId::GotoEnd => {
                self.goto_target(cast, self.total_ms, now)?;
            }
            VerbId::GotoPercent => {
                let percent = (count as i64).clamp(0, 100) as i128;
                let target = ((self.total_ms as i128) * percent / 100) as i64;
                self.goto_target(cast, target, now)?;
            }
            VerbId::Write => {
                if let Err(e) = cast.save() {
                    self.message = Some(e);
                }
            }
            VerbId::Quit => {
                self.exit = true;
                return Ok(Action::Quit);
            }
            VerbId::WriteQuit => match cast.save() {
                Ok(()) => {
                    self.exit = true;
                    return Ok(Action::Quit);
                }
                Err(e) => self.message = Some(e),
            },
            VerbId::Set
            | VerbId::Speed
            | VerbId::Crop
            | VerbId::Seek
            | VerbId::DeleteRange
            | VerbId::CutRange
            | VerbId::ExportVideo
            | VerbId::ExportFrame
            | VerbId::ExportCancel => {}
        }
        Ok(Action::Continue)
    }

    fn jump_to_hit(&mut self, cast: &Cast, t: i64) -> Result<(), String> {
        self.pause();
        self.current_ms = t;
        self.replay.seek(&cast.events, &cast.header, t)?;
        self.mode = Mode::Normal;
        Ok(())
    }

    fn execute_search(&mut self, cast: &Cast, pattern: &str) -> Result<(), String> {
        self.last_pattern = Some(pattern.to_string());
        let index = self.ensure_index(cast)?;
        let hits = search::find_all_hits(&index, &cast.events, &cast.header, pattern)?;
        if hits.is_empty() {
            self.search_state = None;
            self.message = Some("pattern not found".to_string());
            return Ok(());
        }
        let target = hits.iter().copied().find(|&t| t > self.current_ms);
        self.search_state = Some(SearchState { hits });
        match target {
            Some(t) => self.jump_to_hit(cast, t)?,
            None => self.message = Some("pattern not found".to_string()),
        }
        Ok(())
    }

    fn navigate_search(&mut self, cast: &Cast, forward: bool, count: u32) -> Result<(), String> {
        if self.last_pattern.is_none() {
            self.message = Some("no previous search pattern".to_string());
            return Ok(());
        }
        let rebuilt = self.search_state.is_none();
        if rebuilt {
            // 编辑或新一轮搜索后缓存失效,按当前事件重建全部命中
            let pattern = self.last_pattern.clone().unwrap_or_default();
            let index = self.ensure_index(cast)?;
            let hits = search::find_all_hits(&index, &cast.events, &cast.header, &pattern)?;
            if hits.is_empty() {
                self.message = Some("pattern not found".to_string());
                return Ok(());
            }
            self.search_state = Some(SearchState { hits });
        }

        let target = {
            let hits = &self.search_state.as_ref().unwrap().hits;
            let steps = usize::try_from(count).unwrap_or(usize::MAX);
            if forward {
                let start = hits.partition_point(|&t| t <= self.current_ms);
                start
                    .checked_add(steps.saturating_sub(1))
                    .and_then(|idx| hits.get(idx).copied())
            } else {
                let end = hits.partition_point(|&t| t < self.current_ms);
                end.checked_sub(steps)
                    .and_then(|idx| hits.get(idx).copied())
            }
        };

        match target {
            Some(t) => self.jump_to_hit(cast, t)?,
            None => {
                if rebuilt {
                    self.search_state = None;
                }
                self.message = Some("pattern not found".to_string());
            }
        }
        Ok(())
    }

    pub fn search_indicator(&self) -> Option<(Option<usize>, usize)> {
        let state = self.search_state.as_ref()?;
        let total = state.hits.len();
        if total == 0 {
            return None;
        }
        let index = state.hits.iter().position(|&t| t == self.current_ms);
        Some((index, total))
    }

    fn pause(&mut self) {
        self.playing = false;
        self.anchor_instant = None;
    }

    fn execute_crop_command(&mut self, args: &[&str]) {
        match args {
            [] => {
                self.status_message = Some(match self.crop_rect {
                    Some(rect) => format!(
                        "crop {},{} {}x{}",
                        rect.col, rect.row, rect.cols, rect.rows
                    ),
                    None => "no crop".to_string(),
                });
            }
            [arg] if *arg == "clear" => {
                self.crop_rect = None;
                self.status_message = Some("crop cleared".to_string());
            }
            [arg] => match parse_crop_spec(arg) {
                Ok(rect) => {
                    self.crop_rect = Some(rect);
                    self.status_message = Some(format!(
                        "crop {},{} {}x{}",
                        rect.col, rect.row, rect.cols, rect.rows
                    ));
                }
                Err(err) => self.message = Some(err),
            },
            _ => self.message = Some("invalid arguments".to_string()),
        }
    }

    fn execute_seek_command(&mut self, cast: &Cast, args: &[&str]) -> Result<(), String> {
        let [arg] = args else {
            self.message = Some("invalid arguments".to_string());
            return Ok(());
        };
        let target = match config::parse_duration_ms_nonneg(arg) {
            Ok(ms) => ms.clamp(0, self.total_ms),
            Err(_) => {
                self.message = Some("invalid arguments".to_string());
                return Ok(());
            }
        };
        self.pause();
        self.current_ms = target;
        self.visual_anchor_ms = target;
        self.cursor_ms = target;
        self.pending_count = 0;
        self.pending_g = false;
        self.replay.seek(&cast.events, &cast.header, target)?;
        Ok(())
    }

    fn execute_range_command(
        &mut self,
        cast: &mut Cast,
        edit: crate::edit::RangeEdit,
        args: &[&str],
        now: Instant,
    ) -> Result<(), String> {
        let [from_arg, to_arg] = args else {
            self.message = Some("invalid arguments".to_string());
            return Ok(());
        };
        let (Ok(from_ms), Ok(to_ms)) = (
            config::parse_duration_ms_nonneg(from_arg),
            config::parse_duration_ms_nonneg(to_arg),
        ) else {
            self.message = Some("invalid arguments".to_string());
            return Ok(());
        };
        if let Err(err) = crate::edit::validate_edit_range(from_ms, to_ms, self.total_ms) {
            self.message = Some(err);
            return Ok(());
        }
        self.pending_count = 0;
        self.pending_g = false;
        match edit {
            crate::edit::RangeEdit::Delete => self.delete_gap_range(cast, from_ms, to_ms, now),
            crate::edit::RangeEdit::Cut => self.cut_range(cast, from_ms, to_ms, now),
        }
    }

    fn execute_set(&mut self, args: &[&str]) {
        match args.len() {
            0 => {
                self.status_message = Some(config::format_all_options(&self.prefs));
            }
            1 => match config::format_option(&self.prefs, args[0]) {
                Some(text) => self.status_message = Some(text),
                None => self.message = Some(format!("unknown option {:?}", args[0])),
            },
            2 => match config::set_option(&mut self.prefs, args[0], args[1]) {
                Ok(()) => {
                    self.status_message = config::format_option(&self.prefs, args[0]);
                }
                Err(err) => self.message = Some(err),
            },
            _ => self.message = Some("invalid arguments".to_string()),
        }
    }

    fn refresh_completion_after_edit(&mut self) {
        if let Some(state) = self.completion.as_mut() {
            state.refresh(self.command.as_str(), &self.prefs);
            if !state.popup_visible() {
                self.completion = None;
            }
        }
    }

    fn handle_command_tab(&mut self, reverse: bool) {
        if let Some(mut state) = self.completion.take() {
            if state.should_transition() {
                // 完成命令/选项名后,下一次 Tab 进入新的参数上下文
            } else {
                state.cycle_and_apply(&mut self.command.buffer, reverse);
                self.completion = Some(state);
                return;
            }
        }

        let completion = complete::complete_command(self.command.as_str(), &self.prefs);
        if completion.candidates.is_empty() && completion.hint.is_none() {
            return;
        }
        let mut state = CompletionState::new(completion);
        match state.completion.candidates.len() {
            0 => {}
            1 => state.apply_selected(&mut self.command.buffer),
            _ => state.apply_lcp(&mut self.command.buffer),
        }
        self.completion = Some(state);
    }

    fn handle_search_key(&mut self, cast: &Cast, code: KeyCodeLike) -> Result<Action, String> {
        match self.search_input.handle_key(prompt_key(code), false) {
            PromptEdit::Submit => {
                let pattern = self.search_input.take();
                self.mode = Mode::Normal;
                if !pattern.is_empty() {
                    self.execute_search(cast, &pattern)?;
                }
            }
            PromptEdit::Cancel => {
                self.search_input.clear();
                self.mode = Mode::Normal;
            }
            PromptEdit::Edited | PromptEdit::Ignored => {}
        }
        Ok(Action::Continue)
    }

    fn handle_command_key(
        &mut self,
        cast: &mut Cast,
        code: KeyCodeLike,
        now: Instant,
    ) -> Result<Action, String> {
        match code {
            KeyCodeLike::Tab => {
                self.handle_command_tab(false);
                return Ok(Action::Continue);
            }
            KeyCodeLike::BackTab => {
                self.handle_command_tab(true);
                return Ok(Action::Continue);
            }
            _ => {}
        }

        match self.command.handle_key(prompt_key(code), true) {
            PromptEdit::Edited => self.refresh_completion_after_edit(),
            PromptEdit::Cancel => {
                let was_visual = self.command_from_visual;
                self.command.clear();
                self.completion = None;
                self.command_from_visual = false;
                self.mode = if was_visual {
                    Mode::Visual
                } else {
                    Mode::Normal
                };
            }
            PromptEdit::Submit => {
                let raw_line = self.command.take();
                let line = raw_line.trim().to_string();
                let from_visual = self.command_from_visual;
                let visual_selection = if from_visual {
                    Some((
                        self.visual_anchor_ms.min(self.cursor_ms),
                        self.visual_anchor_ms.max(self.cursor_ms),
                        self.cursor_ms,
                    ))
                } else {
                    None
                };
                self.completion = None;
                self.command_from_visual = false;
                if line.is_empty() {
                    self.mode = if from_visual {
                        Mode::Visual
                    } else {
                        Mode::Normal
                    };
                    return Ok(Action::Continue);
                }
                self.mode = Mode::Normal;
                let mut parts = line.split_whitespace();
                let name = parts.next().unwrap_or("");
                let args: Vec<&str> = parts.collect();
                if self.read_only {
                    let quit = matches!(name, "q" | "quit" | "q!");
                    let start_export = matches!(name, "export-video" | "export-frame");
                    let forbidden = matches!(
                        name,
                        "w" | "write"
                            | "wq"
                            | "write-quit"
                            | "wq!"
                            | "wqa"
                            | "tabnew"
                            | "e"
                            | "tabclose"
                            | "tabclose!"
                            | "delete"
                            | "cut"
                    );
                    if quit {
                        self.message = Some("export in progress".to_string());
                        return Ok(Action::Continue);
                    }
                    if start_export {
                        self.message = Some("export already running".to_string());
                        return Ok(Action::Continue);
                    }
                    if forbidden {
                        self.message = Some("read-only during export".to_string());
                        return Ok(Action::Continue);
                    }
                }
                match name {
                    "export-video" => {
                        match parse_export_video_args(&args, self.playback_speed) {
                            Ok((path, speed, crop)) => {
                                self.start_export_video(
                                    cast,
                                    path,
                                    speed,
                                    crop,
                                    visual_selection,
                                );
                            }
                            Err(err) => self.message = Some(err),
                        }
                        return Ok(Action::Continue);
                    }
                    "export-frame" => {
                        match parse_export_frame_args(&args) {
                            Ok((path, crop)) => {
                                self.start_export_frame(
                                    cast,
                                    path,
                                    crop,
                                    visual_selection,
                                );
                            }
                            Err(err) => self.message = Some(err),
                        }
                        return Ok(Action::Continue);
                    }
                    "export-cancel" => {
                        if !args.is_empty() {
                            self.message = Some("invalid arguments".to_string());
                        } else {
                            self.cancel_export();
                        }
                        return Ok(Action::Continue);
                    }
                    "tabnew" => {
                        match args.as_slice() {
                            [] => {
                                let scratch = Cast::scratch(PathBuf::new());
                                if let Err(e) = self.push_new_tab(cast, scratch, None) {
                                    self.message = Some(e);
                                }
                            }
                            [path] => {
                                if let Err(e) = self.open_tab_path(cast, path) {
                                    self.message = Some(e);
                                }
                            }
                            _ => self.message = Some("invalid arguments".to_string()),
                        }
                        return Ok(Action::Continue);
                    }
                    "tabnext" | "tabprev" => {
                        if !args.is_empty() {
                            self.message = Some("invalid arguments".to_string());
                        } else if let Err(e) = self.tab_next(cast, name == "tabnext") {
                            self.message = Some(e);
                        }
                        return Ok(Action::Continue);
                    }
                    "tab" => {
                        if args.len() != 1 {
                            self.message = Some("invalid arguments".to_string());
                        } else {
                            let target = args[0].parse::<usize>().ok();
                            if let Some(index) =
                                target.filter(|n| (1..=self.tabs.len()).contains(n))
                            {
                                if let Err(e) = self.switch_tab(cast, index - 1) {
                                    self.message = Some(e);
                                }
                            } else {
                                self.message =
                                    Some(format!("tab: number must be in 1..={}", self.tabs.len()));
                            }
                        }
                        return Ok(Action::Continue);
                    }
                    "tabs" => {
                        if !args.is_empty() {
                            self.message = Some("invalid arguments".to_string());
                        } else {
                            self.status_message = Some(self.tabs_status(cast));
                        }
                        return Ok(Action::Continue);
                    }
                    "tabclose" | "tabclose!" => {
                        if !args.is_empty() {
                            self.message = Some("invalid arguments".to_string());
                        } else if let Some(action) = self.close_tab(cast, name == "tabclose!")? {
                            return Ok(action);
                        }
                        return Ok(Action::Continue);
                    }
                    "e" => {
                        if args.len() != 1 {
                            self.message = Some("invalid arguments".to_string());
                        } else if let Err(e) = self.open_tab_path(cast, args[0]) {
                            self.message = Some(e);
                        }
                        return Ok(Action::Continue);
                    }
                    "w" | "write" => {
                        let result = match args.as_slice() {
                            [] => self.save_active(cast, None),
                            [path] => self.save_active(cast, Some(path)),
                            _ => {
                                self.message = Some("invalid arguments".to_string());
                                return Ok(Action::Continue);
                            }
                        };
                        if let Err(e) = result {
                            self.message = Some(e);
                        }
                        return Ok(Action::Continue);
                    }
                    "q" | "quit" => {
                        if !args.is_empty() {
                            self.message = Some("invalid arguments".to_string());
                        } else if self.any_dirty() {
                            self.message =
                                Some("unsaved changes: use :q!, :w, or :wqa".to_string());
                        } else {
                            self.exit = true;
                            return Ok(Action::Quit);
                        }
                        return Ok(Action::Continue);
                    }
                    "q!" => {
                        if !args.is_empty() {
                            self.message = Some("invalid arguments".to_string());
                        } else {
                            self.exit = true;
                            return Ok(Action::Quit);
                        }
                        return Ok(Action::Continue);
                    }
                    "wq" | "write-quit" => {
                        if !args.is_empty() {
                            self.message = Some("invalid arguments".to_string());
                        } else {
                            match self.save_active(cast, None) {
                                Ok(()) => {
                                    if self.other_tabs_dirty() {
                                        self.message = Some(
                                            "other tabs have unsaved changes: use :wqa or :wq!"
                                                .to_string(),
                                        );
                                    } else {
                                        self.exit = true;
                                        return Ok(Action::Quit);
                                    }
                                }
                                Err(e) => self.message = Some(e),
                            }
                        }
                        return Ok(Action::Continue);
                    }
                    "wq!" => {
                        if !args.is_empty() {
                            self.message = Some("invalid arguments".to_string());
                        } else {
                            match self.save_active(cast, None) {
                                Ok(()) => {
                                    self.exit = true;
                                    return Ok(Action::Quit);
                                }
                                Err(e) => self.message = Some(e),
                            }
                        }
                        return Ok(Action::Continue);
                    }
                    "wqa" => {
                        if !args.is_empty() {
                            self.message = Some("invalid arguments".to_string());
                        } else {
                            match self.save_all_dirty(cast) {
                                Ok(()) => {
                                    self.exit = true;
                                    return Ok(Action::Quit);
                                }
                                Err(e) => self.message = Some(e),
                            }
                        }
                        return Ok(Action::Continue);
                    }
                    _ => {}
                }
                let Some(spec) = verbs::lookup_colon(name) else {
                    self.message = Some("unknown command".to_string());
                    return Ok(Action::Continue);
                };
                if spec.id == VerbId::Set {
                    self.execute_set(&args);
                    return Ok(Action::Continue);
                }
                if spec.id == VerbId::Speed {
                    match args.as_slice() {
                        [] => {
                            self.status_message = Some(format_speed(self.playback_speed));
                        }
                        [arg] => match parse_speed_factor(arg) {
                            Some(factor) => {
                                self.set_playback_speed(factor, now);
                                self.status_message = Some(format_speed(self.playback_speed));
                            }
                            None => {
                                self.message = Some("invalid arguments".to_string());
                            }
                        },
                        _ => {
                            self.message = Some("invalid arguments".to_string());
                        }
                    }
                    return Ok(Action::Continue);
                }
                match spec.id {
                    VerbId::Crop => {
                        self.execute_crop_command(&args);
                        return Ok(Action::Continue);
                    }
                    VerbId::Seek => {
                        self.execute_seek_command(cast, &args)?;
                        return Ok(Action::Continue);
                    }
                    VerbId::DeleteRange => {
                        self.execute_range_command(
                            cast,
                            crate::edit::RangeEdit::Delete,
                            &args,
                            now,
                        )?;
                        return Ok(Action::Continue);
                    }
                    VerbId::CutRange => {
                        self.execute_range_command(cast, crate::edit::RangeEdit::Cut, &args, now)?;
                        return Ok(Action::Continue);
                    }
                    _ => {}
                }
                let count = match parse_command_count(spec.count_mode, &args) {
                    Ok(count) => count,
                    Err(()) => {
                        self.message = Some("invalid arguments".to_string());
                        return Ok(Action::Continue);
                    }
                };
                return self.execute_verb(cast, spec.id, count, now);
            }
            PromptEdit::Ignored => {}
        }
        Ok(Action::Continue)
    }

    pub fn visual_range(&self) -> Option<(i64, i64, i64)> {
        if self.mode == Mode::Visual || self.command_from_visual {
            let start = self.visual_anchor_ms.min(self.cursor_ms);
            let end = self.visual_anchor_ms.max(self.cursor_ms);
            Some((start, end, self.cursor_ms))
        } else {
            None
        }
    }
}

fn verb_forbidden_during_export(id: VerbId) -> bool {
    matches!(
        id,
        VerbId::DeleteSelection
            | VerbId::CutSelection
            | VerbId::PasteInsert
            | VerbId::PasteOverwrite
            | VerbId::Undo
            | VerbId::Redo
            | VerbId::Write
            | VerbId::Quit
            | VerbId::WriteQuit
    )
}

fn quick_export_path_parts(cast_path: &Path) -> Option<(PathBuf, OsString)> {
    if cast_path.as_os_str().is_empty() {
        return None;
    }
    let stem = cast_path.file_stem()?;
    if stem.is_empty() {
        return None;
    }
    let parent = cast_path.parent().unwrap_or_else(|| Path::new(""));
    Some((parent.to_path_buf(), stem.to_os_string()))
}

fn quick_export_frame_path(cast_path: &Path, at_ms: i64) -> Option<PathBuf> {
    let (parent, mut name) = quick_export_path_parts(cast_path)?;
    name.push(format!("-{}.png", crate::render::format_duration(at_ms)));
    Some(parent.join(name))
}

fn quick_export_video_path(cast_path: &Path, from_ms: i64, to_ms: i64) -> Option<PathBuf> {
    let (parent, mut name) = quick_export_path_parts(cast_path)?;
    name.push(format!(
        "-{}-{}.mp4",
        crate::render::format_duration(from_ms),
        crate::render::format_duration(to_ms)
    ));
    Some(parent.join(name))
}

fn parse_export_video_args(
    args: &[&str],
    default_speed: f64,
) -> Result<(PathBuf, f64, Option<CellRect>), String> {
    let mut path: Option<&str> = None;
    let mut speed: Option<f64> = None;
    let mut crop: Option<CellRect> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "--speed" => {
                if speed.is_some() {
                    return Err("invalid arguments".to_string());
                }
                let Some(value) = args.get(i + 1) else {
                    return Err("invalid arguments".to_string());
                };
                let parsed = crate::media::parse_video_speed(value)
                    .map_err(|err| format!("invalid export speed: {}", err))?;
                speed = Some(parsed);
                i += 2;
            }
            "--crop" => {
                if crop.is_some() {
                    return Err("invalid arguments".to_string());
                }
                let Some(value) = args.get(i + 1) else {
                    return Err("invalid arguments".to_string());
                };
                let parsed = parse_crop_spec(value)
                    .map_err(|err| format!("invalid export crop: {}", err))?;
                crop = Some(parsed);
                i += 2;
            }
            arg if arg.starts_with('-') => {
                return Err("invalid arguments".to_string());
            }
            arg => {
                if path.is_some() {
                    return Err("invalid arguments".to_string());
                }
                path = Some(arg);
                i += 1;
            }
        }
    }
    let path = path.ok_or_else(|| "invalid arguments".to_string())?;
    Ok((expand_tilde(path), speed.unwrap_or(default_speed), crop))
}

fn parse_export_frame_args(args: &[&str]) -> Result<(PathBuf, Option<CellRect>), String> {
    let mut path: Option<&str> = None;
    let mut crop: Option<CellRect> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "--crop" => {
                if crop.is_some() {
                    return Err("invalid arguments".to_string());
                }
                let Some(value) = args.get(i + 1) else {
                    return Err("invalid arguments".to_string());
                };
                let parsed = parse_crop_spec(value)
                    .map_err(|err| format!("invalid export crop: {}", err))?;
                crop = Some(parsed);
                i += 2;
            }
            arg if arg.starts_with('-') => {
                return Err("invalid arguments".to_string());
            }
            arg => {
                if path.is_some() {
                    return Err("invalid arguments".to_string());
                }
                path = Some(arg);
                i += 1;
            }
        }
    }
    let path = path.ok_or_else(|| "invalid arguments".to_string())?;
    Ok((expand_tilde(path), crop))
}

fn tab_name(cast: &Cast) -> String {
    if cast.path.as_os_str().is_empty() {
        return "scratch".to_string();
    }
    cast.path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| cast.path.display().to_string())
}

fn expand_tilde(input: &str) -> PathBuf {
    if input == "~" {
        if let Ok(home) = std::env::var("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home);
            }
        }
    }
    if let Some(rest) = input.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home).join(rest);
            }
        }
    }
    PathBuf::from(input)
}

fn canonical_key(path: &Path) -> PathBuf {
    if let Ok(path) = std::fs::canonicalize(path) {
        return path;
    }
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn read_file_from(path: &Path, offset: usize) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(offset as u64))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn live_header_matches(path: &Path, raw: &str) -> std::io::Result<bool> {
    let expected = raw.as_bytes();
    let mut file = File::open(path)?;
    let mut probe = vec![0u8; expected.len() + 2];
    let mut read = 0usize;
    while read < probe.len() {
        let n = file.read(&mut probe[read..])?;
        if n == 0 {
            break;
        }
        read += n;
    }
    let buf = &probe[..read];
    if buf.len() < expected.len() || &buf[..expected.len()] != expected {
        return Ok(false);
    }
    Ok(matches!(
        buf.get(expected.len()),
        None | Some(b'\n') | Some(b'\r')
    ))
}

fn live_prefix_hash_matches(
    path: &Path,
    prefix_len: usize,
    expected_hash: u64,
) -> std::io::Result<bool> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; prefix_len];
    if prefix_len > 0 {
        file.read_exact(&mut buf)?;
    }
    let hash = crate::cast::fnv1a_update(crate::cast::FNV_OFFSET, &buf);
    Ok(hash == expected_hash)
}

fn save_cast_to(cast: &mut Cast, new_path: Option<&str>) -> Result<(), String> {
    if let Some(raw) = new_path {
        let path = expand_tilde(raw);
        let old_path = std::mem::replace(&mut cast.path, path);
        match cast.save() {
            Ok(()) => Ok(()),
            Err(err) => {
                cast.path = old_path;
                Err(err)
            }
        }
    } else {
        if cast.path.as_os_str().is_empty() {
            return Err("no file name (use :w <path>)".to_string());
        }
        cast.save()
    }
}

fn normalize_gaps(gaps: &mut Vec<(i64, i64)>, total_ms: i64) {
    let total = total_ms.max(0);
    if total == 0 {
        gaps.clear();
        return;
    }
    let mut normalized: Vec<(i64, i64)> = gaps
        .iter()
        .filter_map(|&(a, b)| {
            let a = a.clamp(0, total);
            let b = b.clamp(0, total);
            (a < b).then_some((a, b))
        })
        .collect();
    normalized.sort_unstable_by_key(|&(a, b)| (a, b));
    let mut merged: Vec<(i64, i64)> = Vec::with_capacity(normalized.len());
    for (a, b) in normalized {
        if let Some(last) = merged.last_mut() {
            if a <= last.1 {
                last.1 = last.1.max(b);
                continue;
            }
        }
        merged.push((a, b));
    }
    *gaps = merged;
}

fn cut_gaps(gaps: &[(i64, i64)], s: i64, e: i64, new_total_ms: i64) -> Vec<(i64, i64)> {
    let duration = e - s;
    let mut out = Vec::new();
    for &(a, b) in gaps {
        let left_end = b.min(s);
        if a < left_end {
            out.push((a, left_end));
        }
        let right_start = a.max(e);
        if right_start < b {
            out.push((right_start - duration, b - duration));
        }
    }
    normalize_gaps(&mut out, new_total_ms);
    out
}

fn insert_gaps(gaps: &[(i64, i64)], cur: i64, duration: i64, new_total_ms: i64) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    for &(a, b) in gaps {
        if a < cur {
            let left_end = b.min(cur);
            if a < left_end {
                out.push((a, left_end));
            }
        }
        if b > cur {
            let right_start = a.max(cur);
            out.push((right_start + duration, b + duration));
        }
    }
    normalize_gaps(&mut out, new_total_ms);
    out
}

fn overwrite_gaps(
    gaps: &[(i64, i64)],
    cur: i64,
    target_end: i64,
    old_total_ms: i64,
    new_total_ms: i64,
) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    if target_end > old_total_ms {
        // 覆盖延长总时长时保持原有 session gap 不变
        out.extend_from_slice(gaps);
    } else {
        for &(a, b) in gaps {
            if a < cur {
                let left_end = b.min(cur);
                if a < left_end {
                    out.push((a, left_end));
                }
            }
            if b > target_end {
                out.push((a.max(target_end), b));
            }
        }
    }
    normalize_gaps(&mut out, new_total_ms);
    out
}

// 以锚点为起点按倍速推进源录制时间,返回毫秒整数源时间。
pub(crate) fn advance_source_ms(anchor_ms: i64, elapsed_ms: i64, speed: f64) -> i64 {
    if elapsed_ms <= 0 || !speed.is_finite() || speed <= 0.0 {
        return anchor_ms;
    }
    let delta = elapsed_ms as f64 * speed;
    if !delta.is_finite() || delta >= i64::MAX as f64 {
        return i64::MAX;
    }
    anchor_ms.saturating_add(delta.floor() as i64)
}

// 源时间差转换为主循环等待的墙上毫秒数。
pub(crate) fn wall_delay_ms(source_delta_ms: i64, speed: f64) -> u64 {
    if source_delta_ms <= 0 {
        return 0;
    }
    if !speed.is_finite() || speed <= 0.0 {
        return source_delta_ms as u64;
    }
    let delay = (source_delta_ms as f64 / speed).ceil();
    if delay >= u64::MAX as f64 {
        u64::MAX
    } else if delay <= 0.0 {
        0
    } else {
        delay as u64
    }
}

pub(crate) fn format_speed(factor: f64) -> String {
    format!("{}x", factor)
}

// 在 [0.25, 0.5, 1, 2, 4] 五档阶梯上移动;自定义倍速移动到相邻的严格上/下一档。
pub(crate) fn speed_step(current: f64, up: bool) -> Option<f64> {
    if up {
        SPEED_LEVELS
            .iter()
            .copied()
            .find(|&level| level > current + 1e-9)
    } else {
        SPEED_LEVELS
            .iter()
            .rev()
            .copied()
            .find(|&level| level < current - 1e-9)
    }
}

pub(crate) fn parse_speed_factor(text: &str) -> Option<f64> {
    if text.is_empty() {
        return None;
    }
    let mut dots = 0usize;
    let mut digits = 0usize;
    for byte in text.bytes() {
        if byte.is_ascii_digit() {
            digits += 1;
        } else if byte == b'.' {
            dots += 1;
            if dots > 1 {
                return None;
            }
        } else {
            return None;
        }
    }
    if digits == 0 {
        return None;
    }
    let factor: f64 = text.parse().ok()?;
    if !factor.is_finite() || !(MIN_SPEED..=MAX_SPEED).contains(&factor) {
        return None;
    }
    Some(factor)
}

fn prompt_key(code: KeyCodeLike) -> PromptKey {
    match code {
        KeyCodeLike::Char(c) => PromptKey::Char(c),
        KeyCodeLike::Enter => PromptKey::Enter,
        KeyCodeLike::Esc => PromptKey::Esc,
        KeyCodeLike::Backspace => PromptKey::Backspace,
        KeyCodeLike::Tab => PromptKey::Tab,
        KeyCodeLike::BackTab => PromptKey::BackTab,
        _ => PromptKey::Other,
    }
}

fn key_to_verb_key(code: KeyCodeLike) -> Option<VerbKey> {
    match code {
        KeyCodeLike::Char(' ') => Some(VerbKey::Space),
        KeyCodeLike::Char(c) => Some(VerbKey::Char(c)),
        KeyCodeLike::CtrlR => Some(VerbKey::CtrlR),
        KeyCodeLike::Esc => Some(VerbKey::Esc),
        _ => None,
    }
}

fn parse_decimal_saturating(text: &str) -> Result<u32, ()> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    let mut value = 0u32;
    for b in text.bytes() {
        let digit = (b - b'0') as u32;
        value = match value.checked_mul(10).and_then(|v| v.checked_add(digit)) {
            Some(next) => next,
            None => u32::MAX,
        };
    }
    Ok(value)
}

fn parse_command_count(mode: CountMode, args: &[&str]) -> Result<u32, ()> {
    if mode == CountMode::Ignore {
        return if args.is_empty() { Ok(1) } else { Err(()) };
    }
    match args {
        [] => Ok(1),
        [arg] => parse_decimal_saturating(arg),
        _ => Err(()),
    }
}

// 抽象按键,便于单元测试不依赖 crossterm 事件类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCodeLike {
    Char(char),
    CtrlC,
    CtrlR,
    CtrlT,
    CtrlN,
    CtrlP,
    CtrlW,
    Enter,
    Esc,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Tab,
    BackTab,
    Other,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cast::Cast;
    use image::GenericImageView;
    use std::path::Path;

    fn sample_cast() -> Cast {
        let text = "{\"version\":3,\"term\":{\"cols\":80,\"rows\":20}}\n[1.0, \"o\", \"a\"]\n[4.0, \"o\", \"b\"]\n";
        Cast::parse(Path::new("x.cast"), text).unwrap()
    }

    fn press(app: &mut App, cast: &mut Cast, like: KeyCodeLike) -> Action {
        app.handle_key(cast, like, Instant::now()).unwrap()
    }

    fn wait_export(app: &mut App) {
        for _ in 0..1000 {
            app.poll_export();
            if app.export_task.is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("export task did not finish in time");
    }

    fn decode_gif_frames(path: &Path) -> Vec<(u16, Vec<u8>)> {
        let bytes = std::fs::read(path).unwrap();
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = options.read_info(std::io::Cursor::new(bytes)).unwrap();
        let mut frames = Vec::new();
        while let Some(frame) = decoder.read_next_frame().unwrap() {
            frames.push((frame.delay, frame.buffer.to_vec()));
        }
        frames
    }

    #[test]
    fn colon_q_enter_quits() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        assert!(matches!(
            press(&mut app, &mut cast, KeyCodeLike::Char(':')),
            Action::Continue
        ));
        assert_eq!(app.mode, Mode::Command);
        assert!(matches!(
            press(&mut app, &mut cast, KeyCodeLike::Char('q')),
            Action::Continue
        ));
        assert!(matches!(
            press(&mut app, &mut cast, KeyCodeLike::Enter),
            Action::Quit
        ));
        assert!(app.exit);
    }

    #[test]
    fn esc_cancels_command() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        press(&mut app, &mut cast, KeyCodeLike::Char('q'));
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.command.is_empty());
        assert!(!app.exit);
    }

    #[test]
    fn h_l_seek_and_clamp() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        assert_eq!(app.total_ms, 5000);
        assert_eq!(app.current_ms, 0);

        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 1000);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 2000);
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        assert_eq!(app.current_ms, 1000);

        for _ in 0..10 {
            press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        }
        assert_eq!(app.current_ms, 0);

        for _ in 0..10 {
            press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        }
        assert_eq!(app.current_ms, 5000);
    }

    #[test]
    fn gap_ladder_is_exact_and_reversible() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        assert_eq!(app.gap_index, 2);
        assert_eq!(app.gap_ms(), 1000);
        assert_eq!(app.gap_label(), "1s");

        let expected = [
            (0, 10, "0.01s"),
            (1, 100, "0.1s"),
            (2, 1000, "1s"),
            (3, 60_000, "1m"),
            (4, 3_600_000, "1h"),
            (5, 86_400_000, "1d"),
        ];
        for (index, ms, label) in expected {
            app.gap_index = index;
            assert_eq!(app.gap_ms(), ms);
            assert_eq!(app.gap_label(), label);
        }

        let mut app = App::new(&cast);
        for expected_label in ["1m", "1h", "1d", "1d"] {
            press(&mut app, &mut cast, KeyCodeLike::Char('k'));
            assert_eq!(app.gap_label(), expected_label);
        }
        assert_eq!(app.gap_index, 5);
        press(&mut app, &mut cast, KeyCodeLike::Char('j'));
        assert_eq!(app.gap_index, 4);
        press(&mut app, &mut cast, KeyCodeLike::Char('k'));
        assert_eq!(app.gap_index, 5);

        let mut app = App::new(&cast);
        for expected_label in ["0.1s", "0.01s", "0.01s"] {
            press(&mut app, &mut cast, KeyCodeLike::Char('j'));
            assert_eq!(app.gap_label(), expected_label);
        }
        assert_eq!(app.gap_index, 0);
        press(&mut app, &mut cast, KeyCodeLike::Char('k'));
        assert_eq!(app.gap_index, 1);
        press(&mut app, &mut cast, KeyCodeLike::Char('j'));
        assert_eq!(app.gap_index, 0);

        // 内部级别 k 后 j、j 后 k 严格互逆
        for index in 1..=4 {
            let mut a = App::new(&cast);
            a.gap_index = index;
            press(&mut a, &mut cast, KeyCodeLike::Char('k'));
            press(&mut a, &mut cast, KeyCodeLike::Char('j'));
            assert_eq!(a.gap_index, index);

            let mut b = App::new(&cast);
            b.gap_index = index;
            press(&mut b, &mut cast, KeyCodeLike::Char('j'));
            press(&mut b, &mut cast, KeyCodeLike::Char('k'));
            assert_eq!(b.gap_index, index);
        }
    }

    #[test]
    fn visual_select_and_exit() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 1000);

        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        assert_eq!(app.mode, Mode::Visual);
        assert_eq!(app.visual_range(), Some((1000, 1000, 1000)));

        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.cursor_ms, 2000);
        assert_eq!(app.current_ms, 2000);
        assert_eq!(app.visual_range(), Some((1000, 2000, 2000)));

        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        assert_eq!(app.cursor_ms, 0);
        assert_eq!(app.visual_range(), Some((0, 1000, 0)));

        // visual 下空格被忽略; : 打开命令,Esc 回到原 Visual 选区
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        assert!(!app.playing);
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        assert_eq!(app.mode, Mode::Command);
        assert_eq!(app.visual_range(), Some((0, 1000, 0)));
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Visual);
        assert_eq!(app.visual_range(), Some((0, 1000, 0)));

        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.current_ms, 0);
        assert_eq!(app.visual_range(), None);
    }

    #[test]
    fn visual_pauses_playback() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        assert!(app.playing);
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        assert!(!app.playing);
        assert_eq!(app.mode, Mode::Visual);
    }

    #[test]
    fn seek_while_playing_keeps_playing() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        assert!(app.playing);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert!(app.playing);
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.play_anchor_ms, 1000);
    }

    #[test]
    fn playback_is_fixed_1x_and_gap_change_does_not_reanchor() {
        use std::time::Duration;
        let mut cast = sample_cast();
        let t0 = Instant::now();

        // gap=0.01s 时仍按 1x 推进
        let mut app = App::new(&cast);
        for _ in 0..2 {
            press(&mut app, &mut cast, KeyCodeLike::Char('j'));
        }
        assert_eq!(app.gap_ms(), 10);
        app.handle_key(&mut cast, KeyCodeLike::Char(' '), t0)
            .unwrap();
        assert!(app.playing);
        assert_eq!(
            app.next_event_delay(&cast, t0),
            Some(Duration::from_millis(1000))
        );
        app.tick(&cast, t0 + Duration::from_millis(1000)).unwrap();
        assert_eq!(app.current_ms, 1000);

        // 播放中改 gap 不改变位置、锚点或速度
        let anchor_ms = app.play_anchor_ms;
        let anchor_instant = app.anchor_instant;
        app.handle_key(
            &mut cast,
            KeyCodeLike::Char('k'),
            t0 + Duration::from_millis(1000),
        )
        .unwrap();
        assert_eq!(app.gap_ms(), 100);
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.play_anchor_ms, anchor_ms);
        assert_eq!(app.anchor_instant, anchor_instant);
        assert_eq!(
            app.next_event_delay(&cast, t0 + Duration::from_millis(1000)),
            Some(Duration::from_millis(4000))
        );
        app.tick(&cast, t0 + Duration::from_millis(2000)).unwrap();
        assert_eq!(app.current_ms, 2000);

        // gap=1d 时同样按 1x 推进
        let mut app2 = App::new(&cast);
        for _ in 0..3 {
            press(&mut app2, &mut cast, KeyCodeLike::Char('k'));
        }
        assert_eq!(app2.gap_ms(), 86_400_000);
        app2.handle_key(&mut cast, KeyCodeLike::Char(' '), t0)
            .unwrap();
        app2.tick(&cast, t0 + Duration::from_millis(1000)).unwrap();
        assert_eq!(app2.current_ms, 1000);
    }

    fn timeline_cast() -> Cast {
        let text = concat!(
            "{\"version\":3,\"term\":{\"cols\":20,\"rows\":4}}\n",
            "[0, \"o\", \"a\\r\\n\"]\n",
            "[0.5, \"o\", \"b\\r\\n\"]\n",
            "[0.5, \"o\", \"c\\r\\n\"]\n",
            "[0.5, \"o\", \"d\\r\\n\"]\n",
            "[0.5, \"o\", \"e\\r\\n\"]\n",
        );
        Cast::parse(Path::new("x.cast"), text).unwrap()
    }

    #[test]
    fn visual_cut_compresses_timeline_and_undo_redo() {
        let mut cast = timeline_cast();
        let original_events = cast.events.clone();
        let mut app = App::new(&cast);
        assert_eq!(app.total_ms, 2000);

        // 跳到 1000,进入 visual,再选到 2000,剪切
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.visual_range(), Some((1000, 2000, 2000)));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));

        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.total_ms, 1000);
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.undo_stack.len(), 1);
        assert!(app.redo_stack.is_empty());
        let cut_events = cast.events.clone();
        assert_ne!(cut_events, original_events);

        // 撤销恢复原事件与总时长
        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        assert_eq!(cast.events, original_events);
        assert_eq!(app.total_ms, 2000);
        assert_eq!(app.current_ms, 1000);
        assert!(app.undo_stack.is_empty());
        assert_eq!(app.redo_stack.len(), 1);

        // 重做恢复剪切结果
        press(&mut app, &mut cast, KeyCodeLike::CtrlR);
        assert_eq!(cast.events, cut_events);
        assert_eq!(app.total_ms, 1000);
        assert_eq!(app.current_ms, 1000);

        // 多次交替后仍一致
        for _ in 0..3 {
            press(&mut app, &mut cast, KeyCodeLike::Char('u'));
            assert_eq!(cast.events, original_events);
            press(&mut app, &mut cast, KeyCodeLike::CtrlR);
            assert_eq!(cast.events, cut_events);
        }
    }

    #[test]
    fn empty_selection_cut_is_noop() {
        let mut cast = timeline_cast();
        let original_events = cast.events.clone();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));

        assert_eq!(app.mode, Mode::Visual);
        assert_eq!(cast.events, original_events);
        assert_eq!(app.total_ms, 2000);
        assert!(app.undo_stack.is_empty());
    }

    #[test]
    fn gap_delete_keeps_duration_and_gaps_with_undo_redo() {
        let mut cast = timeline_cast();
        let original_events = cast.events.clone();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.current_ms, 500);
        assert!(app.timeline_index.is_some());
        app.search_state = Some(SearchState { hits: vec![500] });
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.visual_range(), Some((500, 1000, 1000)));
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));

        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.total_ms, 2000);
        assert_eq!(app.current_ms, 500);
        assert_eq!(app.gaps, vec![(500, 1000)]);
        assert_eq!(app.undo_stack.len(), 1);
        assert!(app.redo_stack.is_empty());
        assert!(app.timeline_index.is_none());
        assert!(app.search_state.is_none());
        assert!(!app.cache_allowed);
        let gap_events = cast.events.clone();
        assert_ne!(gap_events, original_events);

        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        assert_eq!(cast.events, original_events);
        assert!(app.gaps.is_empty());
        assert_eq!(app.total_ms, 2000);
        assert_eq!(app.current_ms, 500);
        assert!(app.undo_stack.is_empty());
        assert_eq!(app.redo_stack.len(), 1);

        press(&mut app, &mut cast, KeyCodeLike::CtrlR);
        assert_eq!(cast.events, gap_events);
        assert_eq!(app.gaps, vec![(500, 1000)]);
        assert_eq!(app.total_ms, 2000);
    }

    #[test]
    fn gap_delete_empty_selection_is_noop() {
        let mut cast = timeline_cast();
        let original_events = cast.events.clone();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));
        assert_eq!(app.mode, Mode::Visual);
        assert_eq!(cast.events, original_events);
        assert!(app.gaps.is_empty());
        assert_eq!(app.total_ms, 2000);
        assert!(app.undo_stack.is_empty());
    }

    #[test]
    fn gap_delete_merges_adjacent_gaps() {
        let mut cast = timeline_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));
        assert_eq!(app.gaps, vec![(500, 1000)]);
        assert_eq!(app.current_ms, 500);

        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        assert_eq!(app.current_ms, 0);
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.visual_range(), Some((0, 500, 500)));
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));
        assert_eq!(app.gaps, vec![(0, 1000)]);
        assert_eq!(app.total_ms, 2000);
        assert_eq!(app.current_ms, 0);
    }

    #[test]
    fn yank_copies_selection_without_editing_or_clearing_search() {
        let mut cast = timeline_cast();
        let original_events = cast.events.clone();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.visual_range(), Some((500, 1000, 1000)));
        app.search_state = Some(SearchState { hits: vec![500] });
        press(&mut app, &mut cast, KeyCodeLike::Char('y'));

        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.current_ms, 1000);
        assert_eq!(cast.events, original_events);
        assert!(app.undo_stack.is_empty());
        assert!(app.redo_stack.is_empty());
        assert!(app.gaps.is_empty());
        assert!(app.search_state.is_some());
        assert!(app.cache_allowed);
        let segment = app.register.as_ref().unwrap();
        assert_eq!(segment.duration_ms, 500);
        let times: Vec<i64> = segment.events.iter().map(|ev| ev.t_ms).collect();
        assert_eq!(times, vec![500]);

        // 空选区 y 保持 Visual,不覆盖已有寄存器
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('y'));
        assert_eq!(app.mode, Mode::Visual);
        assert_eq!(app.register.as_ref().unwrap().duration_ms, 500);
        assert_eq!(cast.events, original_events);
        press(&mut app, &mut cast, KeyCodeLike::Esc);
    }

    #[test]
    fn paste_keys_errors_visual_ignore_and_count() {
        let mut cast = timeline_cast();
        let original_events = cast.events.clone();
        let mut app = App::new(&cast);

        for key in [KeyCodeLike::Char('p'), KeyCodeLike::Char('P')] {
            press(&mut app, &mut cast, key);
            assert_eq!(app.message.as_deref(), Some("nothing to paste"));
            assert_eq!(cast.events, original_events);
            assert!(app.gaps.is_empty());
            assert!(app.undo_stack.is_empty());
        }

        // Visual 下 p/P 不绑定
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        let before_range = app.visual_range();
        let before_ms = app.current_ms;
        press(&mut app, &mut cast, KeyCodeLike::Char('p'));
        press(&mut app, &mut cast, KeyCodeLike::Char('P'));
        assert_eq!(app.mode, Mode::Visual);
        assert_eq!(app.visual_range(), before_range);
        assert_eq!(app.current_ms, before_ms);
        press(&mut app, &mut cast, KeyCodeLike::Esc);

        // y 后 count 被忽略,仍只粘贴一次
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('y'));
        let before_paste = cast.events.clone();
        press(&mut app, &mut cast, KeyCodeLike::Char('3'));
        press(&mut app, &mut cast, KeyCodeLike::Char('p'));
        assert_eq!(app.total_ms, 2500);
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.undo_stack.len(), 1);
        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        assert_eq!(cast.events, before_paste);
        assert_eq!(app.total_ms, 2000);

        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::Char('P'));
        assert_eq!(app.total_ms, 2000);
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.undo_stack.len(), 1);
    }

    #[test]
    fn paste_insert_lifecycle_gaps_history_and_invalidation() {
        let mut cast = timeline_cast();
        let original_events = cast.events.clone();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('y'));
        app.gaps = vec![(0, 250), (800, 1200), (1500, 2000)];
        app.search_state = Some(SearchState { hits: vec![500] });

        press(&mut app, &mut cast, KeyCodeLike::Char('p'));
        assert_eq!(app.total_ms, 2500);
        assert_eq!(app.current_ms, 1000);
        assert_eq!(
            app.gaps,
            vec![(0, 250), (800, 1000), (1500, 1700), (2000, 2500)]
        );
        assert!(app.search_state.is_none());
        assert!(app.timeline_index.is_none());
        assert!(!app.cache_allowed);
        assert_eq!(app.undo_stack.len(), 1);
        let pasted_events = cast.events.clone();
        assert_ne!(pasted_events, original_events);

        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        assert_eq!(cast.events, original_events);
        assert_eq!(app.gaps, vec![(0, 250), (800, 1200), (1500, 2000)]);
        assert_eq!(app.total_ms, 2000);
        assert_eq!(app.current_ms, 1000);
        press(&mut app, &mut cast, KeyCodeLike::CtrlR);
        assert_eq!(cast.events, pasted_events);
        assert_eq!(
            app.gaps,
            vec![(0, 250), (800, 1000), (1500, 1700), (2000, 2500)]
        );
        assert_eq!(app.total_ms, 2500);
    }

    #[test]
    fn paste_overwrite_middle_gaps_and_undo_redo() {
        let mut cast = timeline_cast();
        let original_events = cast.events.clone();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('y'));
        press(&mut app, &mut cast, KeyCodeLike::Char('b'));
        assert_eq!(app.current_ms, 500);
        app.gaps = vec![(0, 250), (400, 800), (1200, 1600), (1800, 2000)];
        app.search_state = Some(SearchState { hits: vec![500] });

        press(&mut app, &mut cast, KeyCodeLike::Char('P'));
        assert_eq!(app.total_ms, 2000);
        assert_eq!(app.current_ms, 500);
        assert_eq!(
            app.gaps,
            vec![(0, 250), (400, 500), (1200, 1600), (1800, 2000)]
        );
        assert!(app.search_state.is_none());
        assert!(app.timeline_index.is_none());
        assert!(!app.cache_allowed);
        let overwritten_events = cast.events.clone();
        assert_ne!(overwritten_events, original_events);

        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        assert_eq!(cast.events, original_events);
        assert_eq!(
            app.gaps,
            vec![(0, 250), (400, 800), (1200, 1600), (1800, 2000)]
        );
        assert_eq!(app.total_ms, 2000);
        assert_eq!(app.current_ms, 500);
        press(&mut app, &mut cast, KeyCodeLike::CtrlR);
        assert_eq!(cast.events, overwritten_events);
        assert_eq!(
            app.gaps,
            vec![(0, 250), (400, 500), (1200, 1600), (1800, 2000)]
        );
    }

    #[test]
    fn paste_overwrite_into_gap_and_extend_with_gaps() {
        // 先 d 留黑,再把 yank 片段 P 覆盖进空白 gap
        let mut cast = timeline_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('y'));
        assert_eq!(app.current_ms, 500);
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));
        assert_eq!(app.gaps, vec![(0, 500)]);
        press(&mut app, &mut cast, KeyCodeLike::Char('P'));
        assert_eq!(app.gaps, vec![]);
        assert_eq!(app.total_ms, 2000);
        assert_eq!(app.current_ms, 0);

        // 覆盖延长总时长时原有 gaps 不变,新总时长为 cur + duration
        let mut cast = timeline_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('y'));
        press(&mut app, &mut cast, KeyCodeLike::Char('G'));
        app.gaps = vec![(0, 400), (1800, 2000)];
        press(&mut app, &mut cast, KeyCodeLike::Char('P'));
        assert_eq!(app.total_ms, 2500);
        assert_eq!(app.current_ms, 2000);
        assert_eq!(app.gaps, vec![(0, 400), (1800, 2000)]);
    }

    #[test]
    fn consecutive_paste_undo_restores_each_step() {
        let mut cast = timeline_cast();
        let original_events = cast.events.clone();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('y'));
        press(&mut app, &mut cast, KeyCodeLike::Char('p'));
        let after_insert = cast.events.clone();
        assert_eq!(app.total_ms, 2500);
        press(&mut app, &mut cast, KeyCodeLike::Char('P'));
        let after_overwrite = cast.events.clone();
        assert_eq!(app.total_ms, 2500);
        assert_eq!(app.undo_stack.len(), 2);

        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        assert_eq!(cast.events, after_insert);
        assert_eq!(app.total_ms, 2500);
        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        assert_eq!(cast.events, original_events);
        assert_eq!(app.total_ms, 2000);
        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::CtrlR);
        assert_eq!(cast.events, after_overwrite);
        assert_eq!(app.total_ms, 2500);
    }

    #[test]
    fn paste_save_reloads_frames_without_register_or_gaps() {
        let path = temp_path("paste_save.cast");
        let initial = timeline_cast();
        std::fs::write(&path, initial.to_v3_string().unwrap()).unwrap();
        let mut cast = Cast::load(&path).unwrap();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('y'));
        press(&mut app, &mut cast, KeyCodeLike::Char('p'));
        app.gaps = vec![(0, 500)];
        run_command(&mut app, &mut cast, "write");

        let saved_events = cast.events.clone();
        let reloaded = Cast::load(&path).unwrap();
        assert_eq!(reloaded.events, saved_events);
        let reloaded_app = App::new(&reloaded);
        assert!(reloaded_app.register.is_none());
        assert!(reloaded_app.gaps.is_empty());
        for t in [0, 500, 1000, 1500, 2500] {
            let mut in_mem = Replay::new(&cast);
            in_mem.seek(&cast.events, &cast.header, t).unwrap();
            let mut from_disk = Replay::new(&reloaded);
            from_disk
                .seek(&reloaded.events, &reloaded.header, t)
                .unwrap();
            assert_eq!(in_mem.vt.dump(), from_disk.vt.dump(), "t={}", t);
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn tab_new_cycle_number_duplicate_and_close() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        assert_eq!(app.tab_count(), 1);
        assert_eq!(app.tab_index(), 0);

        press(&mut app, &mut cast, KeyCodeLike::CtrlT);
        assert_eq!(app.tab_count(), 2);
        assert_eq!(app.tab_index(), 1);
        assert!(cast.path.as_os_str().is_empty());
        assert!(cast.events.is_empty());
        assert_eq!(app.total_ms, 0);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.bottom_title(&cast).as_deref(), Some("[2/2] scratch"));

        press(&mut app, &mut cast, KeyCodeLike::CtrlT);
        assert_eq!(app.tab_count(), 3);
        assert_eq!(app.tab_index(), 2);
        press(&mut app, &mut cast, KeyCodeLike::CtrlP);
        assert_eq!(app.tab_index(), 1);
        press(&mut app, &mut cast, KeyCodeLike::CtrlN);
        assert_eq!(app.tab_index(), 2);
        press(&mut app, &mut cast, KeyCodeLike::CtrlN);
        assert_eq!(app.tab_index(), 0);
        press(&mut app, &mut cast, KeyCodeLike::CtrlP);
        assert_eq!(app.tab_index(), 2);

        run_command(&mut app, &mut cast, "tab 1");
        assert_eq!(app.tab_index(), 0);
        run_command(&mut app, &mut cast, "tab 99");
        assert!(app.message.as_deref().unwrap_or("").contains("1..=3"));
        assert_eq!(app.tab_index(), 0);
        run_command(&mut app, &mut cast, "tab x");
        assert!(app.message.as_deref().unwrap_or("").contains("1..=3"));

        run_command(&mut app, &mut cast, "tabs");
        let status = app.status_message.as_deref().unwrap_or("");
        assert!(status.contains("> 1 "), "status: {}", status);
        assert!(status.contains("2 scratch"), "status: {}", status);

        // 关闭最后一个 tab 时退出
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        let action = press(&mut app, &mut cast, KeyCodeLike::CtrlW);
        assert!(matches!(action, Action::Quit));
        assert!(app.exit);
    }

    #[test]
    fn tab_duplicate_paths_and_tabclose_dirty_guard() {
        let path = temp_path("tab_dup.cast");
        std::fs::write(&path, timeline_cast().to_v3_string().unwrap()).unwrap();
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        run_command(&mut app, &mut cast, &format!("tabnew {}", path.display()));
        assert_eq!(app.tab_count(), 2);
        assert_eq!(app.tab_index(), 1);
        assert_eq!(cast.path, path);
        assert_eq!(cast.events.len(), timeline_cast().events.len());

        run_command(&mut app, &mut cast, "tab 1");
        assert_eq!(app.tab_index(), 0);
        run_command(&mut app, &mut cast, &format!("e {}", path.display()));
        assert_eq!(app.tab_count(), 2);
        assert_eq!(app.tab_index(), 1);
        run_command(&mut app, &mut cast, &format!("tabnew {}", path.display()));
        assert_eq!(app.tab_count(), 2);
        assert_eq!(app.tab_index(), 1);

        // 当前 tab 修改后 :tabclose 拒绝,:tabclose! 丢弃并切回另一 tab
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));
        assert!(app.dirty);
        run_command(&mut app, &mut cast, "tabclose");
        assert!(app.message.as_deref().unwrap_or("").contains(":tabclose!"));
        assert_eq!(app.tab_count(), 2);
        assert_eq!(app.tab_index(), 1);
        run_command(&mut app, &mut cast, "tabclose!");
        assert_eq!(app.tab_count(), 1);
        assert_eq!(app.tab_index(), 0);
        assert_eq!(cast.path, Path::new("x.cast"));
        assert!(!app.dirty);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn tab_switch_isolates_state_and_shared_register() {
        let cast_a = timeline_cast();
        let cast_b = timeline_cast();
        let mut cast = cast_a;
        let mut app = App::new(&cast);
        app.add_parked_tab(cast_b);
        let a_events = cast.events.clone();

        // A yank 片段并保留 pattern/位置
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('y'));
        app.last_pattern = Some("needle".to_string());
        assert_eq!(app.register.as_ref().unwrap().duration_ms, 500);
        assert_eq!(app.current_ms, 1000);
        let a_index = app.timeline_index.clone();
        assert!(a_index.is_some() || app.cache_allowed);

        // 切到 B:位置、pattern、undo、dirty 独立;register 共享
        run_command(&mut app, &mut cast, "tab 2");
        assert_eq!(app.tab_index(), 1);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(cast.events, a_events);
        assert_eq!(app.current_ms, 0);
        assert_eq!(app.total_ms, 2000);
        assert!(app.gaps.is_empty());
        assert!(app.undo_stack.is_empty());
        assert!(app.last_pattern.is_none());
        assert!(!app.dirty);
        assert!(app.register.is_some());
        assert_eq!(app.register.as_ref().unwrap().duration_ms, 500);

        // B paste 修改不影响 A
        press(&mut app, &mut cast, KeyCodeLike::Char('p'));
        assert_eq!(app.total_ms, 2500);
        assert!(app.dirty);
        assert_eq!(app.undo_stack.len(), 1);
        let b_events = cast.events.clone();
        assert_ne!(b_events, a_events);

        // 切回 A:原文档/状态/位置保留,修改隔离
        run_command(&mut app, &mut cast, "tab 1");
        assert_eq!(app.tab_index(), 0);
        assert_eq!(cast.events, a_events);
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.total_ms, 2000);
        assert!(app.undo_stack.is_empty());
        assert!(app.gaps.is_empty());
        assert_eq!(app.last_pattern.as_deref(), Some("needle"));
        assert!(!app.dirty);
        assert_eq!(app.register.as_ref().unwrap().duration_ms, 500);
        assert_eq!(app.tab_count(), 2);

        run_command(&mut app, &mut cast, "tab 2");
        assert_eq!(cast.events, b_events);
        assert_eq!(app.total_ms, 2500);
        assert_eq!(app.undo_stack.len(), 1);

        // 播放中切换会暂停,切回后帧正确
        let mut cast = timeline_cast();
        let mut app = App::new(&cast);
        app.add_parked_tab(timeline_cast());
        let t0 = Instant::now();
        app.handle_key(&mut cast, KeyCodeLike::Char(' '), t0)
            .unwrap();
        app.tick(&cast, t0 + std::time::Duration::from_millis(1000))
            .unwrap();
        assert!(app.playing);
        assert_eq!(app.current_ms, 1000);
        run_command(&mut app, &mut cast, "tab 2");
        assert!(!app.playing);
        assert!(app.anchor_instant.is_none());
        assert_eq!(app.current_ms, 0);
        run_command(&mut app, &mut cast, "tab 1");
        assert!(!app.playing);
        assert_eq!(app.current_ms, 1000);
        let mut expected = Replay::new(&cast);
        expected.seek(&cast.events, &cast.header, 1000).unwrap();
        assert_eq!(app.replay.vt.dump(), expected.vt.dump());
    }

    #[test]
    fn tab_dirty_and_quit_guards() {
        let path_a = temp_path("guard_a.cast");
        let path_b = temp_path("guard_b.cast");
        let text = timeline_cast().to_v3_string().unwrap();
        std::fs::write(&path_a, &text).unwrap();
        std::fs::write(&path_b, &text).unwrap();

        // 单 tab dirty 时 :q 拒绝,:wq 保存后退出
        let mut cast = Cast::load(&path_a).unwrap();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        assert!(app.dirty);
        run_command(&mut app, &mut cast, "q");
        assert!(app.message.as_deref().unwrap_or("").contains(":q!"));
        assert!(!app.exit);
        let action = run_command(&mut app, &mut cast, "wq");
        assert!(matches!(action, Action::Quit));
        assert!(!app.dirty);
        assert_ne!(std::fs::read_to_string(&path_a).unwrap(), text);

        // 两个 tab 都 dirty: :wq 保存当前但拒绝退出,:wqa 保存全部后退出
        std::fs::write(&path_a, &text).unwrap();
        let mut cast = Cast::load(&path_a).unwrap();
        let mut app = App::new(&cast);
        app.add_parked_tab(Cast::load(&path_b).unwrap());
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        run_command(&mut app, &mut cast, "tab 2");
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));
        assert!(app.dirty);
        run_command(&mut app, &mut cast, "tab 1");
        assert!(app.dirty);
        run_command(&mut app, &mut cast, "wq");
        assert!(!app.exit);
        assert!(app.message.as_deref().unwrap_or("").contains(":wqa"));
        assert!(app.message.as_deref().unwrap_or("").contains(":wq!"));
        assert!(!app.dirty);
        let action = run_command(&mut app, &mut cast, "wqa");
        assert!(matches!(action, Action::Quit));
        assert_ne!(std::fs::read_to_string(&path_a).unwrap(), text);
        assert_ne!(std::fs::read_to_string(&path_b).unwrap(), text);

        // :wq! 只保存当前 tab 并丢弃其他 tab 的改动
        std::fs::write(&path_a, &text).unwrap();
        std::fs::write(&path_b, &text).unwrap();
        let mut cast = Cast::load(&path_a).unwrap();
        let mut app = App::new(&cast);
        app.add_parked_tab(Cast::load(&path_b).unwrap());
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        run_command(&mut app, &mut cast, "tab 2");
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));
        let action = run_command(&mut app, &mut cast, "wq!");
        assert!(matches!(action, Action::Quit));
        assert_eq!(std::fs::read_to_string(&path_a).unwrap(), text);
        assert_ne!(std::fs::read_to_string(&path_b).unwrap(), text);

        // :q! 丢弃所有改动且不写盘
        std::fs::write(&path_b, &text).unwrap();
        let mut cast = Cast::load(&path_a).unwrap();
        let mut app = App::new(&cast);
        app.add_parked_tab(Cast::load(&path_b).unwrap());
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        let action = run_command(&mut app, &mut cast, "q!");
        assert!(matches!(action, Action::Quit));
        assert_eq!(std::fs::read_to_string(&path_a).unwrap(), text);
        assert_eq!(std::fs::read_to_string(&path_b).unwrap(), text);

        // 保存失败保持 dirty
        let mut cast = sample_cast();
        cast.path = PathBuf::from(&path_a).join("missing_dir");
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        run_command(&mut app, &mut cast, "w");
        assert!(app.message.as_deref().unwrap_or("").contains("save failed"));
        assert!(app.dirty);
        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
    }

    #[test]
    fn scratch_tab_paste_workflow_and_save_as() {
        let cast_a = timeline_cast();
        let cast_b = timeline_cast();
        let mut cast = cast_a;
        let mut app = App::new(&cast);
        app.add_parked_tab(cast_b);

        // A yank (0,500],B yank (500,1000]
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('y'));
        assert_eq!(app.register.as_ref().unwrap().duration_ms, 500);
        run_command(&mut app, &mut cast, "tab 2");
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('y'));
        assert_eq!(app.register.as_ref().unwrap().duration_ms, 500);

        // scratch 中先 p 再 P,再 save-as
        run_command(&mut app, &mut cast, "tabnew");
        assert_eq!(app.tab_count(), 3);
        assert_eq!(app.tab_index(), 2);
        press(&mut app, &mut cast, KeyCodeLike::Char('p'));
        assert_eq!(app.total_ms, 500);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 500);
        press(&mut app, &mut cast, KeyCodeLike::Char('P'));
        assert_eq!(app.total_ms, 1000);
        assert!(app.dirty);
        assert_eq!(app.bottom_title(&cast).as_deref(), Some("[3/3] scratch*"));

        // scratch 无路径 :w 报错
        run_command(&mut app, &mut cast, "w");
        assert!(app.message.as_deref().unwrap_or("").contains(":w <path>"));
        assert!(app.dirty);

        let out_path = temp_path("scratch_out.cast");
        let cmd = format!("w {}", out_path.display());
        run_command(&mut app, &mut cast, &cmd);
        assert!(app.message.is_none(), "message={:?}", app.message);
        assert!(!app.dirty);
        assert_eq!(cast.path, out_path);
        let saved_events = cast.events.clone();
        let reloaded = Cast::load(&out_path).unwrap();
        assert_eq!(reloaded.events, saved_events);
        for t in [0, 250, 500, 750, 1000] {
            let mut in_mem = Replay::new(&cast);
            in_mem.seek(&cast.events, &cast.header, t).unwrap();
            let mut from_disk = Replay::new(&reloaded);
            from_disk
                .seek(&reloaded.events, &reloaded.header, t)
                .unwrap();
            assert_eq!(in_mem.vt.dump(), from_disk.vt.dump(), "t={}", t);
        }
        let _ = std::fs::remove_file(&out_path);
    }

    #[test]
    fn tabnew_nonexistent_path_and_parent_error() {
        let dir = temp_path("newtabs");
        std::fs::create_dir_all(&dir).unwrap();
        let new_path = dir.join("new.cast");
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        run_command(
            &mut app,
            &mut cast,
            &format!("tabnew {}", new_path.display()),
        );
        assert_eq!(app.tab_count(), 2);
        assert_eq!(app.tab_index(), 1);
        assert_eq!(cast.path, new_path);
        assert!(cast.events.is_empty());
        assert_eq!(app.total_ms, 0);
        assert!(!new_path.exists());
        run_command(&mut app, &mut cast, "w");
        assert!(new_path.exists());
        assert!(!app.dirty);

        let missing_parent = dir.join("missing").join("x.cast");
        run_command(
            &mut app,
            &mut cast,
            &format!("tabnew {}", missing_parent.display()),
        );
        assert!(app
            .message
            .as_deref()
            .unwrap_or("")
            .contains("parent directory"));
        assert_eq!(app.tab_count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compressed_cut_transforms_gaps() {
        let mut cast = timeline_cast();
        let mut app = App::new(&cast);
        app.gaps = vec![(100, 300), (500, 700), (900, 1100), (1800, 1900)];
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.current_ms, 500);
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.visual_range(), Some((500, 1000, 1000)));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));

        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.total_ms, 1500);
        assert_eq!(app.current_ms, 500);
        assert_eq!(app.gaps, vec![(100, 300), (500, 600), (1300, 1400)]);

        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        assert_eq!(
            app.gaps,
            vec![(100, 300), (500, 700), (900, 1100), (1800, 1900)]
        );
        assert_eq!(app.total_ms, 2000);
        press(&mut app, &mut cast, KeyCodeLike::CtrlR);
        assert_eq!(app.gaps, vec![(100, 300), (500, 600), (1300, 1400)]);
    }

    #[test]
    fn gap_delete_save_reloads_frames_without_gap_metadata() {
        let path = temp_path("gap_save.cast");
        let initial = timeline_cast();
        std::fs::write(&path, initial.to_v3_string().unwrap()).unwrap();
        let mut cast = Cast::load(&path).unwrap();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));
        assert_eq!(app.gaps, vec![(500, 1000)]);
        run_command(&mut app, &mut cast, "write");

        let saved_events = cast.events.clone();
        let reloaded = Cast::load(&path).unwrap();
        assert_eq!(reloaded.events, saved_events);
        let reloaded_app = App::new(&reloaded);
        assert!(reloaded_app.gaps.is_empty());

        let mut reloaded_replay = Replay::new(&reloaded);
        reloaded_replay
            .seek(&reloaded.events, &reloaded.header, 500)
            .unwrap();
        assert_eq!(reloaded_replay.vt.dump(), app.replay.vt.dump());
        let mut original_replay = Replay::new(&initial);
        original_replay
            .seek(&initial.events, &initial.header, 1000)
            .unwrap();
        let mut restored_replay = Replay::new(&reloaded);
        restored_replay
            .seek(&reloaded.events, &reloaded.header, 1000)
            .unwrap();
        assert_eq!(restored_replay.vt.dump(), original_replay.vt.dump());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn undo_redo_ignored_in_visual_and_command() {
        let mut cast = timeline_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        press(&mut app, &mut cast, KeyCodeLike::CtrlR);
        assert_eq!(app.mode, Mode::Visual);
        assert!(app.undo_stack.is_empty());
        assert!(app.redo_stack.is_empty());

        press(&mut app, &mut cast, KeyCodeLike::Esc);
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        press(&mut app, &mut cast, KeyCodeLike::CtrlR);
        assert_eq!(app.mode, Mode::Command);
        assert!(app.undo_stack.is_empty());
        assert!(app.redo_stack.is_empty());
    }

    #[test]
    fn cut_invalidates_index_and_seek_matches_fresh() {
        let mut cast = timeline_cast();
        let mut app = App::new(&cast);
        // 先触发一次旧时间线的索引构建
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        assert!(!app.ensure_index(&cast).unwrap().checkpoints.is_empty());

        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        assert_eq!(app.total_ms, 1000);
        assert!(app.timeline_index.is_none());

        // 剪切后索引来自新时间线,任意时间点帧与从头回放一致
        let index = app.ensure_index(&cast).unwrap();
        for t in [0, 500, 1000] {
            app.current_ms = t;
            app.replay
                .seek_with_index(&cast.events, &cast.header, t, Some(&index))
                .unwrap();
            let mut fresh = Replay::new(&cast);
            fresh.seek(&cast.events, &cast.header, t).unwrap();
            assert_eq!(app.replay.vt.dump(), fresh.vt.dump());
            assert_eq!(app.replay.vt.size(), fresh.vt.size());
            assert_eq!(app.replay.vt.cursor(), fresh.vt.cursor());
        }
        assert!(index
            .checkpoints
            .iter()
            .all(|s| s.applied <= cast.events.len()));
    }

    fn temp_path(tag: &str) -> std::path::PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "asciinema_vim_app_{}_{}_{}",
            tag,
            std::process::id(),
            unique
        ))
    }

    #[test]
    fn command_unknown_sets_message_and_next_key_clears() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        for c in "bad".chars() {
            press(&mut app, &mut cast, KeyCodeLike::Char(c));
        }
        let action = press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert!(matches!(action, Action::Continue));
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.message.as_deref(), Some("unknown command"));

        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert!(app.message.is_none());
        assert_eq!(app.current_ms, 1000);
    }

    #[test]
    fn command_accepts_only_ascii_visible_chars() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('\u{4e2d}'));
        press(&mut app, &mut cast, KeyCodeLike::Char('\u{1}'));
        press(&mut app, &mut cast, KeyCodeLike::Char('q'));
        assert_eq!(app.command, "wq");
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.command.is_empty());
    }

    #[test]
    fn save_command_after_cut_and_undo_roundtrips() {
        let path = temp_path("cut_save.cast");
        let initial = timeline_cast();
        let initial_text = initial.to_v3_string().unwrap();
        std::fs::write(&path, &initial_text).unwrap();
        let mut cast = Cast::load(&path).unwrap();
        let original_events = cast.events.clone();
        // clone 只复制事件结构,code/data payload 共享同一分配
        for (a, b) in cast.events.iter().zip(&original_events) {
            assert!(Arc::ptr_eq(&a.code, &b.code));
            assert!(Arc::ptr_eq(&a.data, &b.data));
        }
        let mut app = App::new(&cast);

        // 剪切 [1000,2000]
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        assert_eq!(app.total_ms, 1000);

        // :w 保存
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        let action = press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert!(matches!(action, Action::Continue));
        assert!(app.message.is_none());
        let saved_events = cast.events.clone();
        let cut_text = std::fs::read_to_string(&path).unwrap();
        let reloaded = Cast::load(&path).unwrap();
        assert_eq!(reloaded.events, saved_events);
        assert_eq!(reloaded.header.raw, cast.header.raw);

        // 读回后各时间点帧与原内存状态一致
        for t in [0, 500, 1000] {
            let mut in_mem = Replay::new(&cast);
            in_mem.seek(&cast.events, &cast.header, t).unwrap();
            let mut from_disk = Replay::new(&reloaded);
            from_disk
                .seek(&reloaded.events, &reloaded.header, t)
                .unwrap();
            assert_eq!(in_mem.vt.dump(), from_disk.vt.dump());
            assert_eq!(in_mem.vt.size(), from_disk.vt.size());
            assert_eq!(in_mem.vt.cursor(), from_disk.vt.cursor());
        }

        // u 撤销后再保存,文件逐字节恢复原始内容且共享旧 payload
        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        assert_eq!(cast.events, original_events);
        for (a, b) in cast.events.iter().zip(&original_events) {
            assert!(Arc::ptr_eq(&a.code, &b.code));
            assert!(Arc::ptr_eq(&a.data, &b.data));
        }
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), initial_text);
        let reloaded_undo = Cast::load(&path).unwrap();
        assert_eq!(reloaded_undo.events, original_events);

        // Ctrl+R 重做后保存,内容与剪切后保存结果逐字节一致
        press(&mut app, &mut cast, KeyCodeLike::CtrlR);
        assert_eq!(cast.events, saved_events);
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), cut_text);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn wq_saves_and_exits_while_q_does_not_write() {
        let path = temp_path("wq.cast");
        let initial = timeline_cast();
        let text = initial.to_v3_string().unwrap();
        std::fs::write(&path, &text).unwrap();
        let mut cast = Cast::load(&path).unwrap();

        // 修改内存后 :q 被 dirty 保护拒绝,:q! 丢弃改动退出且不写盘
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        assert!(app.dirty);
        run_command(&mut app, &mut cast, "q");
        assert!(app.message.as_deref().unwrap_or("").contains(":q!"));
        assert!(!app.exit);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        let action = run_command(&mut app, &mut cast, "q!");
        assert!(matches!(action, Action::Quit));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);

        // :wq 保存成功后退出
        let mut app2 = App::new(&cast);
        press(&mut app2, &mut cast, KeyCodeLike::Char(':'));
        press(&mut app2, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app2, &mut cast, KeyCodeLike::Char('q'));
        let action = press(&mut app2, &mut cast, KeyCodeLike::Enter);
        assert!(matches!(action, Action::Quit));
        let reloaded = Cast::load(&path).unwrap();
        assert_eq!(reloaded.events, cast.events);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn save_failure_shows_temporary_message() {
        let dir = temp_path("save_fail");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = sample_cast();
        cast.path = dir.clone();
        let mut app = App::new(&cast);

        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        let action = press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert!(matches!(action, Action::Continue));
        assert_eq!(app.mode, Mode::Normal);
        assert!(app
            .message
            .as_deref()
            .map(|m| m.contains("save failed"))
            .unwrap_or(false));
        assert!(!app.exit);

        press(&mut app, &mut cast, KeyCodeLike::Char('j'));
        assert!(app.message.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn search_cast() -> Cast {
        let text = concat!(
            "{\"version\":3,\"term\":{\"cols\":20,\"rows\":4}}\n",
            "[1.0, \"o\", \"needle\\r\\n\"]\n",
            "[1.0, \"o\", \"other\\r\\n\"]\n",
            "[1.0, \"o\", \"needle\\r\\n\"]\n",
        );
        Cast::parse(Path::new("x.cast"), text).unwrap()
    }

    fn type_pattern(app: &mut App, cast: &mut Cast, pattern: &str) {
        press(app, cast, KeyCodeLike::Char('/'));
        for c in pattern.chars() {
            press(app, cast, KeyCodeLike::Char(c));
        }
        press(app, cast, KeyCodeLike::Enter);
    }

    #[test]
    fn n_without_previous_pattern_shows_error() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('n'));
        assert_eq!(app.message.as_deref(), Some("no previous search pattern"));
        press(&mut app, &mut cast, KeyCodeLike::Char('N'));
        assert_eq!(app.message.as_deref(), Some("no previous search pattern"));
        assert_eq!(app.current_ms, 0);
    }

    #[test]
    fn search_prompt_cancel_empty_unicode_and_pause() {
        let mut cast = search_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        assert!(app.playing);
        press(&mut app, &mut cast, KeyCodeLike::Char('/'));
        assert!(!app.playing);
        assert_eq!(app.mode, Mode::Search);

        // 空输入 Enter 取消,不报错
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.message.is_none());
        assert_eq!(app.current_ms, 0);

        // Esc 取消并清空输入
        press(&mut app, &mut cast, KeyCodeLike::Char('/'));
        press(&mut app, &mut cast, KeyCodeLike::Char('n'));
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.search_input.is_empty());
        assert!(app.last_pattern.is_none());

        // Unicode 字符可进入输入缓冲
        press(&mut app, &mut cast, KeyCodeLike::Char('/'));
        press(&mut app, &mut cast, KeyCodeLike::Char('\u{4e2d}'));
        press(&mut app, &mut cast, KeyCodeLike::Char('\u{6587}'));
        press(&mut app, &mut cast, KeyCodeLike::Backspace);
        assert_eq!(app.search_input, "\u{4e2d}");
        press(&mut app, &mut cast, KeyCodeLike::Esc);
    }

    #[test]
    fn slash_n_upper_n_search_sequence_and_boundaries() {
        let mut cast = search_cast();
        let mut app = App::new(&cast);
        assert_eq!(app.total_ms, 3000);

        type_pattern(&mut app, &mut cast, "needle");
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.last_pattern.as_deref(), Some("needle"));

        press(&mut app, &mut cast, KeyCodeLike::Char('n'));
        assert_eq!(app.current_ms, 3000);

        // 到末尾后报错且状态不变
        let before_dump = app.replay.vt.dump();
        press(&mut app, &mut cast, KeyCodeLike::Char('n'));
        assert_eq!(app.message.as_deref(), Some("pattern not found"));
        assert_eq!(app.current_ms, 3000);
        assert_eq!(app.replay.vt.dump(), before_dump);

        // N 回到前一个匹配
        press(&mut app, &mut cast, KeyCodeLike::Char('N'));
        assert_eq!(app.current_ms, 1000);

        // 到开头后报错且状态不变
        let before_dump = app.replay.vt.dump();
        press(&mut app, &mut cast, KeyCodeLike::Char('N'));
        assert_eq!(app.message.as_deref(), Some("pattern not found"));
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.replay.vt.dump(), before_dump);
    }

    #[test]
    fn missing_pattern_keeps_state() {
        let mut cast = search_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 1000);
        let before_dump = app.replay.vt.dump();
        let before_applied = app.replay.applied;

        type_pattern(&mut app, &mut cast, "zzz");
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.message.as_deref(), Some("pattern not found"));
        assert_eq!(app.last_pattern.as_deref(), Some("zzz"));
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.replay.vt.dump(), before_dump);
        assert_eq!(app.replay.applied, before_applied);

        // 下次按键清除消息
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        assert!(app.message.is_none());
    }

    #[test]
    fn search_uses_events_after_cut_and_undo() {
        let text = concat!(
            "{\"version\":3,\"term\":{\"cols\":20,\"rows\":4}}\n",
            "[1.0, \"o\", \"needle\\r\\n\"]\n",
            "[1.0, \"o\", \"tail\\r\\n\"]\n",
        );
        let mut cast = Cast::parse(Path::new("x.cast"), text).unwrap();
        let mut app = App::new(&cast);
        assert_eq!(app.total_ms, 2000);

        // 剪掉 [0, 2000] 的全部事件
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        assert_eq!(app.total_ms, 0);

        type_pattern(&mut app, &mut cast, "needle");
        assert_eq!(app.message.as_deref(), Some("pattern not found"));
        assert_eq!(app.current_ms, 0);

        // 撤销恢复事件后可再次搜索到
        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        assert_eq!(app.total_ms, 2000);
        press(&mut app, &mut cast, KeyCodeLike::Char('n'));
        assert_eq!(app.current_ms, 1000);
    }

    #[test]
    fn highlight_pattern_follows_last_search_including_failed_search() {
        let mut cast = search_cast();
        let mut app = App::new(&cast);
        assert!(app.last_pattern.is_none());

        type_pattern(&mut app, &mut cast, "needle");
        assert_eq!(app.last_pattern.as_deref(), Some("needle"));
        let masks = search::highlight_masks(&app.replay.vt, app.last_pattern.as_deref().unwrap());
        assert_eq!(masks[0][..6].iter().filter(|&&on| on).count(), 6);

        // 失败搜索也会更新 last_pattern;当前帧无匹配时高亮为空
        type_pattern(&mut app, &mut cast, "zzz");
        assert_eq!(app.last_pattern.as_deref(), Some("zzz"));
        let masks = search::highlight_masks(&app.replay.vt, app.last_pattern.as_deref().unwrap());
        assert!(masks.iter().all(|row| row.iter().all(|&on| !on)));
    }

    #[test]
    fn highlight_recomputes_after_cut_and_undo_when_cache_is_cleared() {
        let mut cast = search_cast();
        let mut app = App::new(&cast);
        type_pattern(&mut app, &mut cast, "needle");
        assert_eq!(app.current_ms, 1000);
        assert!(app.search_state.is_some());

        // 手动 seek 到无匹配的帧后,高亮随当前帧消失
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        assert_eq!(app.current_ms, 0);
        let masks = search::highlight_masks(&app.replay.vt, app.last_pattern.as_deref().unwrap());
        assert!(masks.iter().all(|row| row.iter().all(|&on| !on)));

        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 1000);
        let masks = search::highlight_masks(&app.replay.vt, app.last_pattern.as_deref().unwrap());
        assert_eq!(masks[0][..6].iter().filter(|&&on| on).count(), 6);

        // cut 清空命中缓存但保留 last_pattern,高亮仍按当前帧计算
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        assert!(app.search_state.is_none());
        assert_eq!(app.current_ms, 1000);
        let masks = search::highlight_masks(&app.replay.vt, app.last_pattern.as_deref().unwrap());
        assert_eq!(masks[0][..6].iter().filter(|&&on| on).count(), 6);

        // undo 同样清空缓存,恢复后的当前帧仍按 last_pattern 高亮
        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        assert!(app.search_state.is_none());
        assert_eq!(app.current_ms, 1000);
        let masks = search::highlight_masks(&app.replay.vt, app.last_pattern.as_deref().unwrap());
        assert_eq!(masks[0][..6].iter().filter(|&&on| on).count(), 6);
    }

    fn three_hit_cast() -> Cast {
        let text = concat!(
            "{\"version\":3,\"term\":{\"cols\":20,\"rows\":4}}\n",
            "[1.0, \"o\", \"needle a\\r\\n\"]\n",
            "[1.0, \"o\", \"plain\\r\\n\"]\n",
            "[1.0, \"o\", \"needle b\\r\\n\"]\n",
            "[1.0, \"o\", \"plain\\r\\n\"]\n",
            "[1.0, \"o\", \"needle c\\r\\n\"]\n",
        );
        Cast::parse(Path::new("x.cast"), text).unwrap()
    }

    #[test]
    fn search_indicator_tracks_hit_index() {
        let mut cast = three_hit_cast();
        let mut app = App::new(&cast);
        type_pattern(&mut app, &mut cast, "needle");
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.search_indicator(), Some((Some(0), 3)));

        press(&mut app, &mut cast, KeyCodeLike::Char('n'));
        assert_eq!(app.current_ms, 3000);
        assert_eq!(app.search_indicator(), Some((Some(1), 3)));

        press(&mut app, &mut cast, KeyCodeLike::Char('n'));
        assert_eq!(app.current_ms, 5000);
        assert_eq!(app.search_indicator(), Some((Some(2), 3)));

        // 手动跳到非命中时刻后不再显示当前命中序号
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        assert_eq!(app.current_ms, 4000);
        assert_eq!(app.search_indicator(), Some((None, 3)));

        press(&mut app, &mut cast, KeyCodeLike::Char('N'));
        assert_eq!(app.current_ms, 3000);
        assert_eq!(app.search_indicator(), Some((Some(1), 3)));
    }

    #[test]
    fn visual_ignores_unlisted_keys_and_clears_count() {
        let mut cast = three_hit_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        let before = app.visual_range();
        let before_ms = app.current_ms;

        for key in [
            KeyCodeLike::Char('/'),
            KeyCodeLike::Char('n'),
            KeyCodeLike::Char('N'),
            KeyCodeLike::Char('u'),
            KeyCodeLike::CtrlR,
            KeyCodeLike::Char(' '),
        ] {
            press(&mut app, &mut cast, KeyCodeLike::Char('5'));
            assert_eq!(app.pending_count, 5);
            press(&mut app, &mut cast, key);
            assert_eq!(app.mode, Mode::Visual);
            assert_eq!(app.pending_count, 0);
            assert_eq!(app.current_ms, before_ms);
            assert_eq!(app.visual_range(), before);
        }
    }

    fn run_command(app: &mut App, cast: &mut Cast, line: &str) -> Action {
        press(app, cast, KeyCodeLike::Char(':'));
        for c in line.chars() {
            press(app, cast, KeyCodeLike::Char(c));
        }
        press(app, cast, KeyCodeLike::Enter)
    }

    fn long_cast(total_ms: i64) -> Cast {
        let text = format!(
            "{{\"version\":3,\"term\":{{\"cols\":80,\"rows\":20}}}}\n[{:.3}, \"o\", \"x\"]\n",
            total_ms as f64 / 1000.0
        );
        Cast::parse(Path::new("x.cast"), &text).unwrap()
    }

    fn hits_cast(count: usize) -> Cast {
        let mut text = format!(
            "{{\"version\":3,\"term\":{{\"cols\":20,\"rows\":{}}}}}\n",
            count + 2
        );
        for i in 0..count {
            text.push_str(&format!("[1.0, \"o\", \"needle {}\\r\\n\"]\n", i));
        }
        Cast::parse(Path::new("x.cast"), &text).unwrap()
    }

    #[test]
    fn count_parsing_display_and_clearing() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);

        // 没有 pending count 时 0 忽略
        press(&mut app, &mut cast, KeyCodeLike::Char('0'));
        assert_eq!(app.pending_count, 0);

        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        assert_eq!(app.pending_count, 5);
        press(&mut app, &mut cast, KeyCodeLike::Char('0'));
        assert_eq!(app.pending_count, 50);

        // Esc 只清 count
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.pending_count, 0);
        assert_eq!(app.mode, Mode::Normal);

        // 执行 verb 后 count 清零
        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        assert_eq!(app.pending_count, 2);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.pending_count, 0);
        assert_eq!(app.current_ms, 2000);

        // 未绑定按键丢弃 count
        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('x'));
        assert_eq!(app.pending_count, 0);
        assert_eq!(app.current_ms, 2000);

        // 进入 : 和 / 清除 count
        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        assert_eq!(app.pending_count, 0);
        assert_eq!(app.mode, Mode::Command);
        press(&mut app, &mut cast, KeyCodeLike::Esc);

        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('/'));
        assert_eq!(app.pending_count, 0);
        assert_eq!(app.mode, Mode::Search);
        press(&mut app, &mut cast, KeyCodeLike::Esc);

        // Command / Search 中数字是普通文本
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.command, "5l");
        press(&mut app, &mut cast, KeyCodeLike::Esc);

        press(&mut app, &mut cast, KeyCodeLike::Char('/'));
        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('0'));
        assert_eq!(app.search_input, "50");
        press(&mut app, &mut cast, KeyCodeLike::Esc);

        // 极大数字饱和到 u32::MAX,不溢出
        for _ in 0..20 {
            press(&mut app, &mut cast, KeyCodeLike::Char('9'));
        }
        assert_eq!(app.pending_count, u32::MAX);
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.pending_count, 0);

        // Visual 下 Esc 仅清除 count
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('3'));
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Visual);
        assert_eq!(app.pending_count, 0);
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Normal);
    }

    #[test]
    fn count_seek_and_gap_semantics() {
        let mut cast = long_cast(10_000_000);
        let mut app = App::new(&cast);
        assert_eq!(app.gap_ms(), 1000);

        // 5l = 5s, 3h = 3s
        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 5000);
        press(&mut app, &mut cast, KeyCodeLike::Char('3'));
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        assert_eq!(app.current_ms, 2000);

        // gap=1m 时 5l = 5m
        let mut app = App::new(&cast);
        app.gap_index = 3;
        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 300_000);

        // gap count 越界 clamp
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('3'));
        press(&mut app, &mut cast, KeyCodeLike::Char('j'));
        assert_eq!(app.gap_index, 0);
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::Char('k'));
        assert_eq!(app.gap_index, 4);

        // 非越界 Nj + Nk 回到原 index
        let mut app = App::new(&cast);
        app.gap_index = 4;
        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::Char('j'));
        assert_eq!(app.gap_index, 2);
        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::Char('k'));
        assert_eq!(app.gap_index, 4);

        // 大 count 乘法饱和并 clamp
        let mut app = App::new(&cast);
        app.gap_index = 5;
        app.current_ms = 0;
        press(&mut app, &mut cast, KeyCodeLike::Char('9'));
        press(&mut app, &mut cast, KeyCodeLike::Char('9'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 10_000_000);
    }

    #[test]
    fn visual_count_moves_selection_and_cut_ignores_count() {
        let mut cast = long_cast(10_000_000);
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('3'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.visual_range(), Some((0, 3000, 3000)));
        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        assert_eq!(app.visual_range(), Some((0, 1000, 1000)));

        let mut cast = timeline_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.visual_range(), Some((0, 1000, 1000)));
        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        assert_eq!(app.pending_count, 0);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.undo_stack.len(), 1);
        assert_eq!(app.total_ms, 1000);
    }

    #[test]
    fn count_search_navigation() {
        let mut cast = hits_cast(8);
        let mut app = App::new(&cast);
        type_pattern(&mut app, &mut cast, "needle");
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.search_indicator(), Some((Some(0), 8)));

        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('n'));
        assert_eq!(app.current_ms, 6000);
        assert_eq!(app.search_indicator(), Some((Some(5), 8)));

        let before_dump = app.replay.vt.dump();
        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('n'));
        assert_eq!(app.message.as_deref(), Some("pattern not found"));
        assert_eq!(app.current_ms, 6000);
        assert_eq!(app.replay.vt.dump(), before_dump);

        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::Char('N'));
        assert_eq!(app.current_ms, 4000);
        assert_eq!(app.search_indicator(), Some((Some(3), 8)));

        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('N'));
        assert_eq!(app.message.as_deref(), Some("pattern not found"));
        assert_eq!(app.current_ms, 4000);
    }

    #[test]
    fn count_undo_redo_repeats_and_stops_when_empty() {
        let mut cast = timeline_cast();
        let initial_events = cast.events.clone();
        let mut app = App::new(&cast);

        // 两次剪切
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        let first_cut_events = cast.events.clone();
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        let second_cut_events = cast.events.clone();
        assert_eq!(app.undo_stack.len(), 2);

        // 2u 撤销两步
        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        assert_eq!(cast.events, initial_events);
        assert!(app.undo_stack.is_empty());
        assert_eq!(app.redo_stack.len(), 2);

        // 2 Ctrl+R 重做两步
        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::CtrlR);
        assert_eq!(cast.events, second_cut_events);
        assert_ne!(second_cut_events, first_cut_events);
        assert!(app.redo_stack.is_empty());

        // 超出栈长度安全停止
        press(&mut app, &mut cast, KeyCodeLike::Char('1'));
        press(&mut app, &mut cast, KeyCodeLike::Char('0'));
        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        assert_eq!(cast.events, initial_events);
        assert!(app.undo_stack.is_empty());
        press(&mut app, &mut cast, KeyCodeLike::Char('9'));
        press(&mut app, &mut cast, KeyCodeLike::Char('9'));
        press(&mut app, &mut cast, KeyCodeLike::CtrlR);
        assert_eq!(cast.events, second_cut_events);
    }

    #[test]
    fn ignore_verbs_execute_once_with_count() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        assert!(app.playing);
        assert_eq!(app.pending_count, 0);
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        assert!(!app.playing);

        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        assert_eq!(app.mode, Mode::Visual);
        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        assert_eq!(app.mode, Mode::Normal);

        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        assert_eq!(app.mode, Mode::Command);
        assert_eq!(app.pending_count, 0);
        press(&mut app, &mut cast, KeyCodeLike::Esc);

        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('/'));
        assert_eq!(app.mode, Mode::Search);
        assert_eq!(app.pending_count, 0);
        press(&mut app, &mut cast, KeyCodeLike::Esc);
    }

    #[test]
    fn command_names_aliases_and_invalid_arguments() {
        let mut cast = long_cast(10_000_000);
        let mut key_app = App::new(&cast);
        press(&mut key_app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut key_app, &mut cast, KeyCodeLike::Char('l'));

        let mut cmd_app = App::new(&cast);
        run_command(&mut cmd_app, &mut cast, "seek-forward 5");
        assert_eq!(cmd_app.current_ms, key_app.current_ms);
        assert!(cmd_app.message.is_none());

        run_command(&mut cmd_app, &mut cast, "gap-down 2");
        let mut key_app2 = App::new(&cast);
        press(&mut key_app2, &mut cast, KeyCodeLike::Char('2'));
        press(&mut key_app2, &mut cast, KeyCodeLike::Char('j'));
        assert_eq!(cmd_app.gap_index, key_app2.gap_index);

        // 默认 count=1 与非法参数
        let mut app = App::new(&cast);
        run_command(&mut app, &mut cast, "seek-forward");
        assert_eq!(app.current_ms, 1000);
        for invalid in [
            "seek-forward x",
            "seek-forward -1",
            "seek-forward 1 2",
            "undo -1",
            "next abc",
            "write 1 2",
            "quit extra",
        ] {
            let mut app = App::new(&cast);
            run_command(&mut app, &mut cast, invalid);
            assert_eq!(
                app.message.as_deref(),
                Some("invalid arguments"),
                "command {}",
                invalid
            );
            assert_eq!(app.mode, Mode::Normal);
        }
        for unknown in [
            "play-toggle",
            "visual-toggle",
            "delete-selection",
            "cut-selection",
            "search-prompt",
            "bad",
        ] {
            let mut app = App::new(&cast);
            run_command(&mut app, &mut cast, unknown);
            assert_eq!(
                app.message.as_deref(),
                Some("unknown command"),
                "command {}",
                unknown
            );
        }
    }

    #[test]
    fn command_search_next_matches_count_keys() {
        let mut cast = hits_cast(8);
        let mut key_cast = cast.clone();
        let mut key_app = App::new(&key_cast);
        type_pattern(&mut key_app, &mut key_cast, "needle");
        press(&mut key_app, &mut key_cast, KeyCodeLike::Char('3'));
        press(&mut key_app, &mut key_cast, KeyCodeLike::Char('n'));

        let mut cmd_app = App::new(&cast);
        type_pattern(&mut cmd_app, &mut cast, "needle");
        run_command(&mut cmd_app, &mut cast, "next 3");
        assert_eq!(cmd_app.current_ms, key_app.current_ms);
        assert_eq!(cmd_app.current_ms, 4000);

        run_command(&mut cmd_app, &mut cast, "prev 2");
        assert_eq!(cmd_app.current_ms, 2000);

        let mut app = App::new(&cast);
        type_pattern(&mut app, &mut cast, "needle");
        run_command(&mut app, &mut cast, "undo 0");
        assert_eq!(app.current_ms, 1000);
        assert!(app.message.is_none());
    }

    #[test]
    fn command_undo_count_matches_key_count() {
        let mut cast = timeline_cast();
        let mut key_cast = cast.clone();
        let mut key_app = App::new(&key_cast);
        press(&mut key_app, &mut key_cast, KeyCodeLike::Char('l'));
        press(&mut key_app, &mut key_cast, KeyCodeLike::Char('v'));
        press(&mut key_app, &mut key_cast, KeyCodeLike::Char('l'));
        press(&mut key_app, &mut key_cast, KeyCodeLike::Char('D'));
        press(&mut key_app, &mut key_cast, KeyCodeLike::Char('h'));
        press(&mut key_app, &mut key_cast, KeyCodeLike::Char('v'));
        press(&mut key_app, &mut key_cast, KeyCodeLike::Char('l'));
        press(&mut key_app, &mut key_cast, KeyCodeLike::Char('D'));
        press(&mut key_app, &mut key_cast, KeyCodeLike::Char('2'));
        press(&mut key_app, &mut key_cast, KeyCodeLike::Char('u'));

        let mut cmd_app = App::new(&cast);
        press(&mut cmd_app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut cmd_app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut cmd_app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut cmd_app, &mut cast, KeyCodeLike::Char('D'));
        press(&mut cmd_app, &mut cast, KeyCodeLike::Char('h'));
        press(&mut cmd_app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut cmd_app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut cmd_app, &mut cast, KeyCodeLike::Char('D'));
        run_command(&mut cmd_app, &mut cast, "undo 2");
        assert_eq!(cast.events, key_cast.events);
        assert_eq!(cmd_app.total_ms, key_app.total_ms);
    }

    #[test]
    fn goto_end_start_and_percent() {
        let mut cast = long_cast(10_000_000);
        let mut app = App::new(&cast);

        press(&mut app, &mut cast, KeyCodeLike::Char('G'));
        assert_eq!(app.current_ms, 10_000_000);
        press(&mut app, &mut cast, KeyCodeLike::Char('g'));
        assert_eq!(app.current_ms, 10_000_000);
        press(&mut app, &mut cast, KeyCodeLike::Char('g'));
        assert_eq!(app.current_ms, 0);

        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('0'));
        press(&mut app, &mut cast, KeyCodeLike::Char('%'));
        assert_eq!(app.current_ms, 5_000_000);

        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('%'));
        assert_eq!(app.current_ms, 2_500_000);

        // 超过 100% clamp 到末尾
        press(&mut app, &mut cast, KeyCodeLike::Char('1'));
        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('0'));
        press(&mut app, &mut cast, KeyCodeLike::Char('%'));
        assert_eq!(app.current_ms, 10_000_000);

        // 无 count 时按默认 1%
        press(&mut app, &mut cast, KeyCodeLike::Char('%'));
        assert_eq!(app.current_ms, 100_000);

        // count 对 gg/G 忽略
        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('g'));
        press(&mut app, &mut cast, KeyCodeLike::Char('g'));
        assert_eq!(app.current_ms, 0);

        // g 后非 g 键取消前缀并清零 count
        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 2000);
        press(&mut app, &mut cast, KeyCodeLike::Char('g'));
        assert!(app.pending_g);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert!(!app.pending_g);
        assert_eq!(app.pending_count, 0);
        assert_eq!(app.current_ms, 2000);

        // g 前缀在 Esc 下只取消,不退出 visual
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('g'));
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Visual);
        assert!(!app.pending_g);
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Normal);
    }

    #[test]
    fn goto_moves_visual_cursor_keeping_anchor() {
        let mut cast = long_cast(10_000_000);
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        assert_eq!(app.visual_range(), Some((1000, 1000, 1000)));

        press(&mut app, &mut cast, KeyCodeLike::Char('G'));
        assert_eq!(app.mode, Mode::Visual);
        assert_eq!(app.current_ms, 10_000_000);
        assert_eq!(app.cursor_ms, 10_000_000);
        assert_eq!(app.visual_anchor_ms, 1000);
        assert_eq!(app.visual_range(), Some((1000, 10_000_000, 10_000_000)));

        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('0'));
        press(&mut app, &mut cast, KeyCodeLike::Char('%'));
        assert_eq!(app.cursor_ms, 5_000_000);
        assert_eq!(app.visual_range(), Some((1000, 5_000_000, 5_000_000)));

        press(&mut app, &mut cast, KeyCodeLike::Char('g'));
        press(&mut app, &mut cast, KeyCodeLike::Char('g'));
        assert_eq!(app.current_ms, 0);
        assert_eq!(app.cursor_ms, 0);
        assert_eq!(app.visual_range(), Some((0, 1000, 0)));
    }

    fn idle_cast() -> Cast {
        let text = concat!(
            "{\"version\":3,\"term\":{\"cols\":20,\"rows\":4}}\n",
            "[0, \"o\", \"A\"]\n",
            "[1.0, \"o\", \"B\"]\n",
            "[1.0, \"i\", \"x\"]\n",
            "[1.0, \"m\", \"mark\"]\n",
            "[1.0, \"o\", \"C\"]\n",
            "[2.0, \"x\", \"0\"]\n",
            "[4.0, \"m\", \"end\"]\n",
        );
        Cast::parse(Path::new("idle.cast"), text).unwrap()
    }

    #[test]
    fn h_l_gap_steps_ignore_change_points() {
        let mut cast = idle_cast();
        assert_eq!(cast.total_ms(), 10_000);
        let mut app = App::new(&cast);
        for expected in [1000, 2000, 3000, 4000, 5000] {
            press(&mut app, &mut cast, KeyCodeLike::Char('l'));
            assert_eq!(app.current_ms, expected);
        }
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        assert_eq!(app.current_ms, 4000);
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        assert_eq!(app.current_ms, 3000);

        // count 按 gap 线性叠加,并 clamp 到首尾
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 2000);
        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        assert_eq!(app.current_ms, 0);
        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::Char('0'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 10_000);
        press(&mut app, &mut cast, KeyCodeLike::Char('9'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 10_000);
    }

    #[test]
    fn frame_keys_step_by_visible_changes() {
        let mut cast = idle_cast();
        let mut app = App::new(&cast);
        assert!(app.timeline_index.is_none());
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert!(app.timeline_index.is_some());
        assert_eq!(app.current_ms, 1000);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.current_ms, 4000);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.current_ms, 10_000);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.current_ms, 10_000);

        // b 在当前帧基础上回退,最后一帧起点是 4000
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('G'));
        press(&mut app, &mut cast, KeyCodeLike::Char('b'));
        assert_eq!(app.current_ms, 1000);
        press(&mut app, &mut cast, KeyCodeLike::Char('b'));
        assert_eq!(app.current_ms, 0);
        press(&mut app, &mut cast, KeyCodeLike::Char('b'));
        assert_eq!(app.current_ms, 0);

        // e 停在各帧最后一毫秒,末帧终点为 total_ms
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('e'));
        assert_eq!(app.current_ms, 999);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.current_ms, 1000);
        press(&mut app, &mut cast, KeyCodeLike::Char('e'));
        assert_eq!(app.current_ms, 3999);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.current_ms, 4000);
        press(&mut app, &mut cast, KeyCodeLike::Char('e'));
        assert_eq!(app.current_ms, 10_000);

        // count:2w / 3b / 2e
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.current_ms, 4000);
        press(&mut app, &mut cast, KeyCodeLike::Char('3'));
        press(&mut app, &mut cast, KeyCodeLike::Char('b'));
        assert_eq!(app.current_ms, 0);
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::Char('e'));
        assert_eq!(app.current_ms, 3999);

        // 0 无 pending count 时被忽略,10e 为 count 10
        for (keys, expected) in [
            (vec![KeyCodeLike::Char('0'), KeyCodeLike::Char('e')], 999),
            (vec![KeyCodeLike::Char('0'), KeyCodeLike::Char('w')], 1000),
            (
                vec![
                    KeyCodeLike::Char('w'),
                    KeyCodeLike::Char('0'),
                    KeyCodeLike::Char('b'),
                ],
                0,
            ),
            (
                vec![
                    KeyCodeLike::Char('1'),
                    KeyCodeLike::Char('0'),
                    KeyCodeLike::Char('e'),
                ],
                10_000,
            ),
        ] {
            let mut app = App::new(&cast);
            for key in keys {
                press(&mut app, &mut cast, key);
            }
            assert_eq!(app.current_ms, expected);
        }
    }

    #[test]
    fn frame_commands_match_keys() {
        let mut cast = idle_cast();
        let mut key_app = App::new(&cast);
        press(&mut key_app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut key_app, &mut cast, KeyCodeLike::Char('w'));

        let mut cmd_app = App::new(&cast);
        run_command(&mut cmd_app, &mut cast, "frame-next 2");
        assert_eq!(cmd_app.current_ms, key_app.current_ms);
        assert_eq!(cmd_app.current_ms, 4000);

        run_command(&mut cmd_app, &mut cast, "frame-prev");
        assert_eq!(cmd_app.current_ms, 1000);
        run_command(&mut cmd_app, &mut cast, "frame-end");
        assert_eq!(cmd_app.current_ms, 3999);
        run_command(&mut cmd_app, &mut cast, "frame-end 2");
        assert_eq!(cmd_app.current_ms, 10_000);
    }

    #[test]
    fn frame_keys_move_visual_cursor_and_keep_anchor() {
        let mut cast = timeline_cast();
        let original_events = cast.events.clone();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.current_ms, 500);
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        assert_eq!(app.visual_range(), Some((500, 500, 500)));
        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.visual_range(), Some((500, 1500, 1500)));
        assert_eq!(app.visual_anchor_ms, 500);
        press(&mut app, &mut cast, KeyCodeLike::Char('e'));
        assert_eq!(app.cursor_ms, 1999);
        assert_eq!(app.visual_range(), Some((500, 1999, 1999)));
        press(&mut app, &mut cast, KeyCodeLike::Char('b'));
        assert_eq!(app.cursor_ms, 1000);
        assert_eq!(app.visual_range(), Some((500, 1000, 1000)));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.undo_stack.len(), 1);
        assert_ne!(cast.events, original_events);

        // 帧按键选区后的 cut 与原有 l 选区行为一致
        let mut cut_cast = timeline_cast();
        let mut cut_app = App::new(&cut_cast);
        press(&mut cut_app, &mut cut_cast, KeyCodeLike::Char('l'));
        press(&mut cut_app, &mut cut_cast, KeyCodeLike::Char('v'));
        press(&mut cut_app, &mut cut_cast, KeyCodeLike::Char('l'));
        press(&mut cut_app, &mut cut_cast, KeyCodeLike::Char('D'));

        let mut frame_cast = timeline_cast();
        let mut frame_app = App::new(&frame_cast);
        press(&mut frame_app, &mut frame_cast, KeyCodeLike::Char('w'));
        press(&mut frame_app, &mut frame_cast, KeyCodeLike::Char('w'));
        press(&mut frame_app, &mut frame_cast, KeyCodeLike::Char('v'));
        press(&mut frame_app, &mut frame_cast, KeyCodeLike::Char('w'));
        press(&mut frame_app, &mut frame_cast, KeyCodeLike::Char('w'));
        press(&mut frame_app, &mut frame_cast, KeyCodeLike::Char('D'));
        assert_eq!(frame_app.mode, Mode::Normal);
        assert_eq!(frame_app.undo_stack.len(), cut_app.undo_stack.len());
        assert_eq!(frame_app.total_ms, cut_app.total_ms);
        assert_eq!(frame_app.current_ms, cut_app.current_ms);
        assert_eq!(frame_cast.events, cut_cast.events);
    }

    #[test]
    fn frame_keys_reanchor_while_playing() {
        use std::time::Duration;
        let mut cast = idle_cast();
        let mut app = App::new(&cast);
        let t0 = Instant::now();
        app.handle_key(&mut cast, KeyCodeLike::Char(' '), t0)
            .unwrap();
        app.tick(&cast, t0 + Duration::from_millis(500)).unwrap();
        assert_eq!(app.current_ms, 500);
        let t1 = t0 + Duration::from_millis(500);

        app.handle_key(&mut cast, KeyCodeLike::Char('w'), t1)
            .unwrap();
        assert!(app.playing);
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.play_anchor_ms, 1000);
        assert_eq!(app.anchor_instant, Some(t1));

        app.handle_key(&mut cast, KeyCodeLike::Char('b'), t1)
            .unwrap();
        assert!(app.playing);
        assert_eq!(app.current_ms, 0);
        assert_eq!(app.play_anchor_ms, 0);
        assert_eq!(app.anchor_instant, Some(t1));

        app.handle_key(&mut cast, KeyCodeLike::Char('e'), t1)
            .unwrap();
        assert!(app.playing);
        assert_eq!(app.current_ms, 999);
        assert_eq!(app.play_anchor_ms, 999);
        assert_eq!(app.anchor_instant, Some(t1));

        app.tick(&cast, t1 + Duration::from_millis(1)).unwrap();
        assert!(app.playing);
        assert_eq!(app.current_ms, 1000);
    }

    #[test]
    fn frame_index_rebuilds_after_history_change() {
        let mut cast = timeline_cast();
        let mut app = App::new(&cast);
        assert_eq!(
            app.change_times(&cast).unwrap(),
            &[0, 500, 1000, 1500, 2000]
        );
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        assert!(app.timeline_index.is_none());
        let expected = crate::changes::compute_change_times(&cast.events, &cast.header).unwrap();
        assert_eq!(app.change_times(&cast).unwrap(), expected.as_slice());

        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        assert!(app.timeline_index.is_none());
        assert_eq!(
            app.change_times(&cast).unwrap(),
            &[0, 500, 1000, 1500, 2000]
        );
        press(&mut app, &mut cast, KeyCodeLike::CtrlR);
        assert!(app.timeline_index.is_none());
    }

    #[test]
    fn visual_command_prompt_cancel_empty_and_execute() {
        let mut cast = timeline_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        let range = app.visual_range();
        assert_eq!(range, Some((1000, 2000, 2000)));

        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        assert_eq!(app.mode, Mode::Command);
        assert_eq!(app.visual_range(), range);
        press(&mut app, &mut cast, KeyCodeLike::Tab);
        assert!(app.completion.is_some());
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Visual);
        assert_eq!(app.visual_range(), range);
        assert!(app.completion.is_none());

        // 空输入 Enter 同 Esc,回到原 Visual
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert_eq!(app.mode, Mode::Visual);
        assert_eq!(app.visual_range(), range);

        // 非空命令执行后退出 Normal
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        type_chars(&mut app, &mut cast, "frame-prev");
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.visual_range(), None);
    }

    #[test]
    fn export_command_validation_and_visual_ranges() {
        let dir = temp_path("export_validate");
        std::fs::create_dir_all(&dir).unwrap();

        let mut cast = Cast::scratch(PathBuf::new());
        let mut app = App::new(&cast);
        let gif = dir.join("empty.gif");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-video {}", gif.display()),
        );
        assert!(app
            .message
            .as_deref()
            .unwrap_or("")
            .contains("empty timeline"));
        assert!(!app.read_only);
        assert!(app.export_task.is_none());
        assert!(!gif.exists());

        let mut cast = timeline_cast();
        let mut app = App::new(&cast);
        let bad = dir.join("bad.mkv");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-video {}", bad.display()),
        );
        assert!(app.message.as_deref().unwrap_or("").contains("unsupported"));
        assert!(!app.read_only);
        assert!(!bad.exists());

        let bad_frame = dir.join("bad.txt");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-frame {}", bad_frame.display()),
        );
        assert!(app.message.as_deref().unwrap_or("").contains("unsupported"));
        assert!(!app.read_only);
        assert!(!bad_frame.exists());

        // Visual 空选区拒绝 video
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        type_chars(
            &mut app,
            &mut cast,
            &format!("export-video {}", gif.display()),
        );
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert!(app.message.as_deref().unwrap_or("").contains("range"));
        assert!(!app.read_only);
        assert!(app.export_task.is_none());
        assert!(!gif.exists());

        // Visual 非空选区启动 GIF 导出
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        type_chars(
            &mut app,
            &mut cast,
            &format!("export-video {}", gif.display()),
        );
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert!(app.read_only);
        assert!(app.export_task.is_some());
        wait_export(&mut app);
        assert!(!app.read_only);
        assert!(app
            .status_message
            .as_deref()
            .unwrap_or("")
            .contains("exported"));
        assert!(gif.exists());
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert!(entries.iter().all(|name| !name.ends_with(".tmp")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_read_only_allows_navigation_and_blocks_edits() {
        let dir = temp_path("export_ro");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = long_cast(3_600_000);
        let mut app = App::new(&cast);
        app.add_parked_tab(long_cast(3_600_000));

        // 先 yank 一个片段供 p/P 拒绝测试
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('y'));
        assert!(app.register.is_some());

        let out = dir.join("long.gif");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-video {}", out.display()),
        );
        assert!(app.read_only);
        assert!(app.export_task.is_some());
        assert!(app
            .bottom_status()
            .as_deref()
            .unwrap_or("")
            .contains("exporting video"));
        let events_before = cast.events.clone();
        let gaps_before = app.gaps.clone();
        let undo_before = app.undo_stack.len();
        let tabs_before = app.tab_count();
        let dirty_before = app.dirty;

        for key in [
            KeyCodeLike::Char('p'),
            KeyCodeLike::Char('P'),
            KeyCodeLike::Char('u'),
            KeyCodeLike::CtrlR,
        ] {
            press(&mut app, &mut cast, key);
            assert_eq!(app.message.as_deref(), Some("read-only during export"));
            assert_eq!(cast.events, events_before);
            assert_eq!(app.gaps, gaps_before);
            assert_eq!(app.undo_stack.len(), undo_before);
            assert_eq!(app.tab_count(), tabs_before);
            assert_eq!(app.dirty, dirty_before);
            assert!(app.read_only);
        }

        // Visual 下 d/D 被拒且状态不变;允许移动与 y
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        assert_eq!(app.mode, Mode::Visual);
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));
        assert_eq!(app.message.as_deref(), Some("read-only during export"));
        assert_eq!(app.mode, Mode::Visual);
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        assert_eq!(app.message.as_deref(), Some("read-only during export"));
        assert_eq!(cast.events, events_before);
        assert_eq!(app.gaps, gaps_before);
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.mode, Mode::Visual);
        press(&mut app, &mut cast, KeyCodeLike::Char('y'));
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.read_only);

        // 允许 seek/播放/切换 tab;tab 2 也保持只读
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        assert!(app.playing);
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        assert!(!app.playing);
        run_command(&mut app, &mut cast, "tab 2");
        assert_eq!(app.tab_index(), 1);
        assert!(app.read_only);
        let tab2_events = cast.events.clone();
        press(&mut app, &mut cast, KeyCodeLike::Char('p'));
        assert_eq!(app.message.as_deref(), Some("read-only during export"));
        assert_eq!(cast.events, tab2_events);
        run_command(&mut app, &mut cast, "tab 1");
        assert_eq!(app.tab_index(), 0);
        assert!(app.read_only);

        let png = dir.join("blocked.png");
        for (cmd, needle) in [
            ("w".to_string(), "read-only during export"),
            ("q".to_string(), "export in progress"),
            ("q!".to_string(), "export in progress"),
            ("tabnew".to_string(), "read-only during export"),
            (
                format!("e {}", dir.join("x.cast").display()),
                "read-only during export",
            ),
            ("tabclose".to_string(), "read-only during export"),
            ("wqa".to_string(), "read-only during export"),
            (
                format!("export-frame {}", png.display()),
                "export already running",
            ),
        ] {
            run_command(&mut app, &mut cast, &cmd);
            assert!(
                app.message.as_deref().unwrap_or("").contains(needle),
                "cmd {} message {:?}",
                cmd,
                app.message
            );
            assert_eq!(cast.events, events_before);
            assert_eq!(app.gaps, gaps_before);
            assert_eq!(app.undo_stack.len(), undo_before);
            assert_eq!(app.tab_count(), tabs_before);
            assert_eq!(app.dirty, dirty_before);
            assert!(app.read_only);
            assert!(!png.exists());
        }

        run_command(&mut app, &mut cast, "export-cancel");
        wait_export(&mut app);
        assert!(!app.read_only);
        assert_eq!(app.status_message.as_deref(), Some("export cancelled"));
        assert!(!out.exists());
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert!(entries.iter().all(|name| !name.ends_with(".tmp")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_frame_completion_failure_and_ctrl_c_cancel() {
        let dir = temp_path("export_life");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = timeline_cast();
        cast.path = dir.join("nonexistent-source.cast");
        let mut app = App::new(&cast);
        // 内存中留黑编辑后导出当前空白帧
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));
        assert_eq!(app.current_ms, 500);
        let png = dir.join("frame.png");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-frame {}", png.display()),
        );
        assert!(app.read_only);
        assert!(app
            .bottom_status()
            .as_deref()
            .unwrap_or("")
            .contains("exporting frame"));
        wait_export(&mut app);
        assert!(!app.read_only);
        assert!(app.message.is_none());
        assert!(app
            .status_message
            .as_deref()
            .unwrap_or("")
            .contains("exported"));
        assert!(png.exists());
        assert!(std::fs::metadata(&png).unwrap().len() > 0);

        // 失败导出清理临时文件并解除只读
        let missing = dir.join("missing").join("out.png");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-frame {}", missing.display()),
        );
        assert!(app.read_only);
        wait_export(&mut app);
        assert!(!app.read_only);
        assert!(app
            .message
            .as_deref()
            .unwrap_or("")
            .contains("export failed:"));
        assert!(!missing.exists());

        // Ctrl+C 取消正在进行的导出,join 后退出
        let mut cast = long_cast(3_600_000);
        let mut app = App::new(&cast);
        let gif = dir.join("ctrl_c.gif");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-video {}", gif.display()),
        );
        assert!(app.read_only);
        let action = press(&mut app, &mut cast, KeyCodeLike::CtrlC);
        assert!(matches!(action, Action::Continue));
        assert!(app.export_pending_exit);
        assert!(app.read_only);
        wait_export(&mut app);
        assert!(app.exit);
        assert!(!app.read_only);
        assert_eq!(app.status_message.as_deref(), Some("export cancelled"));
        assert!(!gif.exists());
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert!(entries.iter().all(|name| !name.ends_with(".tmp")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_export_paths_follow_cast_stem_and_duration() {
        assert_eq!(
            quick_export_frame_path(Path::new("/data/demo.cast"), 11_123),
            Some(PathBuf::from("/data/demo-11.123s.png"))
        );
        assert_eq!(
            quick_export_frame_path(Path::new("/data/a.b.cast"), 0),
            Some(PathBuf::from("/data/a.b-0.000s.png"))
        );
        assert_eq!(
            quick_export_frame_path(Path::new("demo.cast"), 65_000),
            Some(PathBuf::from("demo-1m5.000s.png"))
        );
        assert_eq!(
            quick_export_frame_path(Path::new("/data/demo.cast"), 86_400_000),
            Some(PathBuf::from("/data/demo-1d.png"))
        );
        assert_eq!(
            quick_export_video_path(Path::new("/data/demo.cast"), 65_000, 75_000),
            Some(PathBuf::from("/data/demo-1m5.000s-1m15.000s.mp4"))
        );
        assert_eq!(
            quick_export_video_path(Path::new("clips/demo.v2.cast"), 0, 86_400_000),
            Some(PathBuf::from("clips/demo.v2-0.000s-1d.mp4"))
        );
        assert_eq!(
            quick_export_frame_path(Path::new("/data/~demo.cast"), 1_000),
            Some(PathBuf::from("/data/~demo-1.000s.png"))
        );
        assert_eq!(quick_export_frame_path(Path::new(""), 1_000), None);
        assert_eq!(quick_export_video_path(Path::new(""), 0, 1_000), None);
        assert_eq!(quick_export_frame_path(Path::new("/"), 1_000), None);
        assert_eq!(quick_export_frame_path(Path::new(".."), 1_000), None);

        let frame = quick_export_frame_path(Path::new("demo.cast"), 65_000).unwrap();
        let frame_name = frame.file_name().unwrap().to_string_lossy();
        assert!(frame_name.contains(&format!("-{}.png", crate::render::format_duration(65_000))));
        let video = quick_export_video_path(Path::new("demo.cast"), 65_000, 75_000).unwrap();
        let video_name = video.file_name().unwrap().to_string_lossy();
        assert!(video_name.contains(&format!(
            "-{}-{}.mp4",
            crate::render::format_duration(65_000),
            crate::render::format_duration(75_000)
        )));
        assert!(!frame_name.contains(':'));
        assert!(!video_name.contains(':'));
    }

    #[test]
    fn quick_export_normal_frame_uses_memory_cast_and_atomic_replace() {
        let dir = temp_path("quick_frame");
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("demo.cast");
        let source_bytes = b"disk bytes are not a valid cast";
        std::fs::write(&source, source_bytes).unwrap();

        let mut cast = timeline_cast();
        cast.path = source.clone();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 1000);
        let out = dir.join("demo-1.000s.png");
        std::fs::write(&out, b"old target").unwrap();

        press(&mut app, &mut cast, KeyCodeLike::Char('2'));
        assert_eq!(app.pending_count, 2);
        press(&mut app, &mut cast, KeyCodeLike::Char('E'));
        assert_eq!(app.pending_count, 0);
        assert!(app.read_only);
        let task = app.export_task.as_ref().unwrap();
        assert_eq!(task.kind, ExportKind::Frame);
        assert_eq!(task.output, out);
        assert!(app
            .bottom_status()
            .as_deref()
            .unwrap_or("")
            .contains("exporting frame"));

        wait_export(&mut app);
        assert!(!app.read_only);
        assert!(app.message.is_none());
        let expected = format!("exported {}", out.display());
        assert_eq!(app.status_message.as_deref(), Some(expected.as_str()));
        let written = std::fs::read(&out).unwrap();
        assert_ne!(written.as_slice(), b"old target");
        assert!(written.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(std::fs::read(&source).unwrap(), source_bytes);
        assert!(!app.dirty);
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert!(entries.iter().all(|name| !name.ends_with(".tmp")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_export_visual_video_cancels_without_clobbering_target() {
        let dir = temp_path("quick_video");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = long_cast(3_600_000);
        cast.path = dir.join("demo.cast");
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.visual_range(), Some((0, 3_600_000, 3_600_000)));
        let out = dir.join("demo-0.000s-1h.mp4");
        std::fs::write(&out, b"old target").unwrap();

        press(&mut app, &mut cast, KeyCodeLike::Char('E'));
        assert!(app.read_only);
        let task = app.export_task.as_ref().unwrap();
        assert_eq!(task.kind, ExportKind::Video);
        assert_eq!(task.output, out);
        assert!(app
            .bottom_status()
            .as_deref()
            .unwrap_or("")
            .contains("exporting video"));

        run_command(&mut app, &mut cast, "export-cancel");
        wait_export(&mut app);
        assert!(!app.read_only);
        assert_eq!(app.status_message.as_deref(), Some("export cancelled"));
        assert_eq!(std::fs::read(&out).unwrap(), b"old target");
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert!(entries.iter().all(|name| !name.ends_with(".tmp")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_export_rejects_empty_selection_missing_path_and_colon() {
        let dir = temp_path("quick_errors");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = timeline_cast();
        cast.path = dir.join("demo.cast");
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        let range = app.visual_range();
        let events = cast.events.clone();
        let gaps = app.gaps.clone();
        let undo_len = app.undo_stack.len();
        let dirty = app.dirty;

        press(&mut app, &mut cast, KeyCodeLike::Char('E'));
        assert_eq!(
            app.message.as_deref(),
            Some("invalid export range: from must be less than to")
        );
        assert_eq!(app.mode, Mode::Visual);
        assert_eq!(app.visual_range(), range);
        assert_eq!(app.current_ms, 1000);
        assert!(!app.read_only);
        assert!(app.export_task.is_none());
        assert_eq!(cast.events, events);
        assert_eq!(app.gaps, gaps);
        assert_eq!(app.undo_stack.len(), undo_len);
        assert_eq!(app.dirty, dirty);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

        run_command(&mut app, &mut cast, "quick-export");
        assert_eq!(app.message.as_deref(), Some("unknown command"));
        assert!(!app.read_only);
        assert!(app.export_task.is_none());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

        // 命令和搜索输入中的 E 是普通字符
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        press(&mut app, &mut cast, KeyCodeLike::Char('E'));
        assert_eq!(app.mode, Mode::Command);
        assert_eq!(app.command.as_str(), "E");
        assert!(app.export_task.is_none());
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        press(&mut app, &mut cast, KeyCodeLike::Char('/'));
        press(&mut app, &mut cast, KeyCodeLike::Char('E'));
        assert_eq!(app.mode, Mode::Search);
        assert_eq!(app.search_input.as_str(), "E");
        assert!(app.export_task.is_none());
        press(&mut app, &mut cast, KeyCodeLike::Esc);

        let mut scratch = Cast::scratch(PathBuf::new());
        let mut scratch_app = App::new(&scratch);
        press(&mut scratch_app, &mut scratch, KeyCodeLike::Char('E'));
        assert_eq!(scratch_app.message.as_deref(), Some("no file path"));
        assert_eq!(scratch_app.mode, Mode::Normal);
        assert!(!scratch_app.read_only);
        assert!(scratch_app.export_task.is_none());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_export_rejects_second_task_including_after_tab_switch() {
        let dir = temp_path("quick_running");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = long_cast(3_600_000);
        cast.path = dir.join("one.cast");
        let mut app = App::new(&cast);
        let mut second = long_cast(3_600_000);
        second.path = dir.join("two.cast");
        app.add_parked_tab(second);

        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('E'));
        assert!(app.read_only);
        let first_output = dir.join("one-0.000s-1h.mp4");
        assert_eq!(
            app.export_task.as_ref().map(|task| task.output.clone()),
            Some(first_output)
        );

        press(&mut app, &mut cast, KeyCodeLike::Char('E'));
        assert_eq!(app.message.as_deref(), Some("export already running"));
        assert_eq!(
            app.export_task.as_ref().map(|task| task.output.clone()),
            Some(dir.join("one-0.000s-1h.mp4"))
        );

        run_command(&mut app, &mut cast, "tab 2");
        assert_eq!(app.tab_index(), 1);
        assert!(app.read_only);
        press(&mut app, &mut cast, KeyCodeLike::Char('E'));
        assert_eq!(app.message.as_deref(), Some("export already running"));
        assert_eq!(
            app.export_task.as_ref().map(|task| task.output.clone()),
            Some(dir.join("one-0.000s-1h.mp4"))
        );
        assert!(!dir.join("two-0.000s-1h.mp4").exists());
        assert!(!dir.join("two-0.000s.png").exists());

        run_command(&mut app, &mut cast, "export-cancel");
        wait_export(&mut app);
        assert!(!app.read_only);
        assert_eq!(app.status_message.as_deref(), Some("export cancelled"));
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert!(entries.iter().all(|name| !name.ends_with(".tmp")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_video_command_speed_parsing_and_errors() {
        let dir = temp_path("export_speed_args");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = timeline_cast();
        let mut app = App::new(&cast);
        app.set_playback_speed(2.0, Instant::now());
        let events = cast.events.clone();
        let gaps = app.gaps.clone();
        let undo_len = app.undo_stack.len();
        let current = app.current_ms;
        let crop = app.crop_rect;
        let dirty = app.dirty;
        let out = dir.join("out.gif");

        assert_eq!(
            parse_export_video_args(&["--speed", "1", "clip.mp4"], 4.0).unwrap(),
            (PathBuf::from("clip.mp4"), 1.0, None)
        );
        assert_eq!(
            parse_export_video_args(&["clip.mp4", "--speed", "1"], 4.0).unwrap(),
            (PathBuf::from("clip.mp4"), 1.0, None)
        );
        assert_eq!(
            parse_export_video_args(&["clip.mp4"], 4.0).unwrap(),
            (PathBuf::from("clip.mp4"), 4.0, None)
        );

        for (cmd, needle) in [
            ("export-video".to_string(), "invalid arguments"),
            ("export-video --speed".to_string(), "invalid arguments"),
            (
                format!("export-video --speed 2 --speed 3 {}", out.display()),
                "invalid arguments",
            ),
            (
                format!("export-video --bogus {}", out.display()),
                "invalid arguments",
            ),
            (
                format!("export-video {} extra.gif", out.display()),
                "invalid arguments",
            ),
            (
                format!("export-video --speed 0 {}", out.display()),
                "invalid export speed",
            ),
            (
                format!("export-video --speed -1 {}", out.display()),
                "invalid export speed",
            ),
            (
                format!("export-video --speed nan {}", out.display()),
                "invalid export speed",
            ),
            (
                format!("export-video --speed inf {}", out.display()),
                "invalid export speed",
            ),
            (
                format!("export-video --speed abc {}", out.display()),
                "invalid export speed",
            ),
        ] {
            run_command(&mut app, &mut cast, &cmd);
            assert!(
                app.message.as_deref().unwrap_or("").contains(needle),
                "cmd {} message {:?}",
                cmd,
                app.message
            );
            assert!(!app.read_only);
            assert!(app.export_task.is_none());
            assert!(matches!(app.mode, Mode::Normal));
            assert_eq!(app.current_ms, current);
            assert_eq!(app.crop_rect, crop);
            assert_eq!(app.dirty, dirty);
            assert_eq!(cast.events, events);
            assert_eq!(app.gaps, gaps);
            assert_eq!(app.undo_stack.len(), undo_len);
            assert!(!out.exists());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_video_speed_defaults_to_playback_speed_and_gif_output() {
        let dir = temp_path("export_speed_gif");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = timeline_cast();
        cast.path = dir.join("demo.cast");
        let mut app = App::new(&cast);
        app.set_playback_speed(4.0, Instant::now());

        let out4 = dir.join("out4.gif");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-video {}", out4.display()),
        );
        assert_eq!(app.export_task.as_ref().unwrap().speed, Some(4.0));
        wait_export(&mut app);
        let frames4 = decode_gif_frames(&out4);
        assert_eq!(frames4.len(), 8);
        let delay4: u32 = frames4.iter().map(|(d, _)| *d as u32).sum();
        assert_eq!(delay4, 53);

        // 显式 --speed 1 在播放倍速 4x 时覆盖为正常速度
        let out1 = dir.join("out1.gif");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-video --speed 1 {}", out1.display()),
        );
        assert_eq!(app.export_task.as_ref().unwrap().speed, Some(1.0));
        wait_export(&mut app);
        let frames1 = decode_gif_frames(&out1);
        assert_eq!(frames1.len(), 30);
        let delay1: u32 = frames1.iter().map(|(d, _)| *d as u32).sum();
        assert_eq!(delay1, 200);

        // --speed 在 path 后也接受
        let out2 = dir.join("out2.gif");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-video {} --speed 2", out2.display()),
        );
        assert_eq!(app.export_task.as_ref().unwrap().speed, Some(2.0));
        wait_export(&mut app);
        let frames2 = decode_gif_frames(&out2);
        assert_eq!(frames2.len(), 15);
        let delay2: u32 = frames2.iter().map(|(d, _)| *d as u32).sum();
        assert_eq!(delay2, 100);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn playback_speed_snapshot_is_fixed_for_running_export() {
        let dir = temp_path("export_speed_snapshot");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = long_cast(3_600_000);
        cast.path = dir.join("demo.cast");
        let mut app = App::new(&cast);
        app.set_playback_speed(4.0, Instant::now());

        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('E'));
        assert!(app.read_only);
        let task = app.export_task.as_ref().unwrap();
        assert_eq!(task.kind, ExportKind::Video);
        assert_eq!(task.speed, Some(4.0));

        // 只读期间允许改播放倍速,但不影响当前任务快照
        run_command(&mut app, &mut cast, "speed 0.5");
        assert!((app.playback_speed - 0.5).abs() < 1e-12);
        assert_eq!(app.export_task.as_ref().unwrap().speed, Some(4.0));
        assert!(app.read_only);
        run_command(&mut app, &mut cast, "export-cancel");
        wait_export(&mut app);
        assert!(!app.read_only);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn normal_quick_export_and_export_frame_ignore_playback_speed() {
        let dir = temp_path("export_frame_speed");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = timeline_cast();
        cast.path = dir.join("demo.cast");
        let mut app = App::new(&cast);
        app.set_playback_speed(4.0, Instant::now());
        press(&mut app, &mut cast, KeyCodeLike::Char('E'));
        assert_eq!(app.export_task.as_ref().unwrap().kind, ExportKind::Frame);
        assert_eq!(app.export_task.as_ref().unwrap().speed, None);
        wait_export(&mut app);
        assert!(dir.join("demo-0.000s.png").exists());

        let out = dir.join("frame.png");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-frame {}", out.display()),
        );
        assert_eq!(app.export_task.as_ref().unwrap().kind, ExportKind::Frame);
        assert_eq!(app.export_task.as_ref().unwrap().speed, None);
        wait_export(&mut app);
        assert!(out.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_video_speed_frame_limit_fails_in_worker() {
        let dir = temp_path("export_speed_limit");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = timeline_cast();
        cast.path = dir.join("demo.cast");
        let mut app = App::new(&cast);
        let out = dir.join("huge.gif");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-video --speed 0.0000001 {}", out.display()),
        );
        assert!(app.read_only);
        assert!(app.export_task.is_some());
        wait_export(&mut app);
        assert!(!app.read_only);
        let msg = app.message.clone().unwrap_or_default();
        assert!(msg.contains("export failed:"), "{}", msg);
        assert!(msg.contains("limit"), "{}", msg);
        assert!(msg.contains("--speed"), "{}", msg);
        assert!(!out.exists());
        assert!(!app.dirty);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_command_rejects_removed_options() {
        let mut cast = sample_cast();
        let original_events = cast.events.clone();
        let mut app = App::new(&cast);

        for cmd in [
            "set smart_seek off",
            "set smart_seek",
            "set smart_seek_margin 50ms",
        ] {
            run_command(&mut app, &mut cast, cmd);
            let msg = app.message.as_deref().unwrap_or("");
            assert!(
                msg.contains("unknown option"),
                "cmd {} message {}",
                cmd,
                msg
            );
            assert!(app.status_message.is_none());
            assert_eq!(app.current_ms, 0);
            assert_eq!(cast.events, original_events);
            assert!(app.undo_stack.is_empty());
        }

        for (cmd, needle) in [
            ("set unknown_opt on", "unknown option"),
            ("set smart_seek on extra", "invalid arguments"),
        ] {
            run_command(&mut app, &mut cast, cmd);
            let msg = app.message.as_deref().unwrap_or("");
            assert!(msg.contains(needle), "cmd {} message {}", cmd, msg);
            assert!(app.status_message.is_none());
        }

        run_command(&mut app, &mut cast, "set");
        assert_eq!(app.status_message.as_deref(), Some(""));
        assert!(app.message.is_none());

        // 下一次按键清除状态消息
        press(&mut app, &mut cast, KeyCodeLike::Char('x'));
        assert!(app.status_message.is_none());
    }

    fn type_chars(app: &mut App, cast: &mut Cast, text: &str) {
        for c in text.chars() {
            press(app, cast, KeyCodeLike::Char(c));
        }
    }

    #[test]
    fn command_completion_lcp_cycle_and_set_flow() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);

        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        assert_eq!(app.mode, Mode::Command);
        assert!(app.completion.is_none());

        // 首次 Tab:多候选补最长公共前缀(空),打开列表选中第一项
        press(&mut app, &mut cast, KeyCodeLike::Tab);
        assert!(app.command.is_empty());
        let state = app.completion.as_ref().unwrap();
        assert_eq!(state.selected, 0);
        assert!(!state.selection_applied);
        assert_eq!(state.completion.candidates[0].value, "seek-forward");

        // 第二次 Tab 应用当前选中项并追加空格
        press(&mut app, &mut cast, KeyCodeLike::Tab);
        assert_eq!(app.command, "seek-forward ");
        // 再 Tab 循环到下一候选并改写当前 token
        press(&mut app, &mut cast, KeyCodeLike::Tab);
        assert_eq!(app.command, "seek-back ");
        // Shift-Tab 反向循环
        press(&mut app, &mut cast, KeyCodeLike::BackTab);
        assert_eq!(app.command, "seek-forward ");

        // Esc 关闭 popup 并取消 command
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.completion.is_none());
        assert!(app.command.is_empty());

        // 完整命令名 + Tab 补空格;选项表为空,再 Tab 不打开候选
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        type_chars(&mut app, &mut cast, "set");
        press(&mut app, &mut cast, KeyCodeLike::Tab);
        assert_eq!(app.command, "set ");
        assert!(app.completion.as_ref().unwrap().should_transition());
        press(&mut app, &mut cast, KeyCodeLike::Tab);
        assert_eq!(app.command, "set ");
        assert!(app.completion.is_none());

        // smart_ 前缀不再有选项候选
        type_chars(&mut app, &mut cast, "smart_");
        press(&mut app, &mut cast, KeyCodeLike::Tab);
        assert_eq!(app.command, "set smart_");
        assert!(app.completion.is_none());
        press(&mut app, &mut cast, KeyCodeLike::Esc);
    }

    #[test]
    fn command_completion_verb_hint_and_unknown_close() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        type_chars(&mut app, &mut cast, "seek-forward ");
        press(&mut app, &mut cast, KeyCodeLike::Tab);
        let state = app.completion.as_ref().unwrap();
        assert!(state.completion.candidates.is_empty());
        assert!(state
            .completion
            .hint
            .as_deref()
            .unwrap_or("")
            .contains("count gaps"));
        assert!(!state.popup_lines(8).is_empty());
        // 继续 Tab 不改变 buffer
        press(&mut app, &mut cast, KeyCodeLike::Tab);
        assert_eq!(app.command, "seek-forward ");
        press(&mut app, &mut cast, KeyCodeLike::Esc);

        // 未知前缀 Tab 不打开 popup
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        type_chars(&mut app, &mut cast, "zzz");
        press(&mut app, &mut cast, KeyCodeLike::Tab);
        assert_eq!(app.command, "zzz");
        assert!(app.completion.is_none());
        press(&mut app, &mut cast, KeyCodeLike::Esc);

        // 输入/Backspace 后刷新候选,失去匹配后关闭 popup
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        press(&mut app, &mut cast, KeyCodeLike::Tab);
        assert!(app.completion.is_some());
        type_chars(&mut app, &mut cast, "q");
        assert_eq!(app.command, "q");
        assert!(app.completion.is_some());
        press(&mut app, &mut cast, KeyCodeLike::Backspace);
        assert_eq!(app.command, "");
        assert!(app.completion.is_some());
        type_chars(&mut app, &mut cast, "zzz");
        assert!(app.completion.is_none());
        press(&mut app, &mut cast, KeyCodeLike::Esc);
    }

    #[test]
    fn completed_alias_executes_and_search_tab_is_ignored() {
        let mut cast = hits_cast(4);
        let mut app = App::new(&cast);
        type_pattern(&mut app, &mut cast, "needle");
        assert_eq!(app.current_ms, 1000);

        // 别名 next 通过 Tab 唯一补全并执行
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        type_chars(&mut app, &mut cast, "ne");
        press(&mut app, &mut cast, KeyCodeLike::Tab);
        assert_eq!(app.command, "next ");
        let candidate = app
            .completion
            .as_ref()
            .unwrap()
            .selected_candidate()
            .unwrap();
        assert_eq!(candidate.value, "next");
        assert_eq!(candidate.canonical, "search-next");
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert_eq!(app.current_ms, 2000);

        // Search 模式 Tab/BackTab 不补全、不改变缓冲
        press(&mut app, &mut cast, KeyCodeLike::Char('/'));
        type_chars(&mut app, &mut cast, "\u{4e2d}");
        let before = app.search_input.as_str().to_string();
        press(&mut app, &mut cast, KeyCodeLike::Tab);
        press(&mut app, &mut cast, KeyCodeLike::BackTab);
        assert_eq!(app.search_input, before.as_str());
        assert!(app.completion.is_none());
        assert_eq!(app.mode, Mode::Search);
        press(&mut app, &mut cast, KeyCodeLike::Esc);
    }

    #[test]
    fn long_command_names_write_and_quit() {
        let path = temp_path("longcmd.cast");
        let initial = timeline_cast();
        std::fs::write(&path, initial.to_v3_string().unwrap()).unwrap();
        let mut cast = Cast::load(&path).unwrap();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('D'));
        let cut_events = cast.events.clone();

        run_command(&mut app, &mut cast, "write");
        let reloaded = Cast::load(&path).unwrap();
        assert_eq!(reloaded.events, cut_events);

        let action = run_command(&mut app, &mut cast, "write-quit");
        assert!(matches!(action, Action::Quit));
        let reloaded = Cast::load(&path).unwrap();
        assert_eq!(reloaded.events, cut_events);

        let mut app2 = App::new(&cast);
        let action = run_command(&mut app2, &mut cast, "quit");
        assert!(matches!(action, Action::Quit));

        let _ = std::fs::remove_file(&path);
    }

    fn crop_cast() -> Cast {
        let text = concat!(
            "{\"version\":3,\"term\":{\"cols\":10,\"rows\":4}}\n",
            "[0, \"o\", \"0123456789\\r\\nABCDEFGHIJ\\r\\nklmnopqrst\\r\\nUVWXYZabcd\"]\n",
            "[1.0, \"x\", \"0\"]\n",
        );
        Cast::parse(Path::new("crop.cast"), text).unwrap()
    }

    #[test]
    fn crop_enter_pauses_requires_canvas_and_initializes_cursor() {
        let mut cast = crop_cast();
        let mut app = App::new(&cast);
        let t0 = Instant::now();
        app.handle_key(&mut cast, KeyCodeLike::Char(' '), t0)
            .unwrap();
        assert!(app.playing);
        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        assert_eq!(app.mode, Mode::Crop);
        assert!(!app.playing);
        assert_eq!(app.anchor_instant, None);
        assert_eq!(app.pending_count, 0);
        assert_eq!(app.crop_cursor, (0, 0));
        assert_eq!(app.crop_anchor, None);
        assert_eq!(app.crop_rect, None);
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Normal);

        // 有 active crop 时从左上角开始
        app.crop_rect = Some(CellRect {
            col: 3,
            row: 2,
            cols: 2,
            rows: 2,
        });
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        assert_eq!(app.mode, Mode::Crop);
        assert_eq!(app.crop_cursor, (3, 2));
        assert_eq!(app.crop_anchor, None);
        press(&mut app, &mut cast, KeyCodeLike::Esc);

        // 无可见画布报错,不暂停也不切换模式
        let mut no_canvas = crop_cast();
        let mut app2 = App::new(&no_canvas);
        app2.handle_key(&mut no_canvas, KeyCodeLike::Char(' '), t0)
            .unwrap();
        app2.set_viewport(0, 24);
        press(&mut app2, &mut no_canvas, KeyCodeLike::Char('c'));
        assert_eq!(app2.mode, Mode::Normal);
        assert_eq!(app2.message.as_deref(), Some("no visible canvas"));
        assert!(app2.playing);
        app2.set_viewport(10, 1);
        press(&mut app2, &mut no_canvas, KeyCodeLike::Char('c'));
        assert_eq!(app2.mode, Mode::Normal);
        assert_eq!(app2.message.as_deref(), Some("no visible canvas"));
        assert!(app2.playing);
    }

    #[test]
    fn crop_keyboard_moves_anchor_confirm_esc_clear_and_ignores_keys() {
        let mut cast = crop_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        assert_eq!(app.mode, Mode::Crop);

        // 移动与边界 clamp
        press(&mut app, &mut cast, KeyCodeLike::Left);
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        press(&mut app, &mut cast, KeyCodeLike::Up);
        press(&mut app, &mut cast, KeyCodeLike::Char('k'));
        assert_eq!(app.crop_cursor, (0, 0));
        press(&mut app, &mut cast, KeyCodeLike::Down);
        press(&mut app, &mut cast, KeyCodeLike::Char('j'));
        press(&mut app, &mut cast, KeyCodeLike::Right);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Up);
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        assert_eq!(app.crop_cursor, (1, 1));

        // anchor 设置/取消,Enter 归一化
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        assert_eq!(app.crop_anchor, Some((1, 1)));
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        assert_eq!(app.crop_anchor, None);
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        press(&mut app, &mut cast, KeyCodeLike::Char('j'));
        assert_eq!(app.crop_cursor, (0, 2));
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert_eq!(app.mode, Mode::Normal);
        let rect = app.crop_rect.unwrap();
        assert_eq!(
            rect,
            CellRect {
                col: 0,
                row: 1,
                cols: 2,
                rows: 2
            }
        );
        assert_eq!(app.status_message.as_deref(), Some("crop 0,1 2x2"));
        assert_eq!(app.crop_anchor, None);
        assert_eq!(app.crop_cursor, (0, 0));

        // Enter 无 anchor 为 no-op
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert_eq!(app.mode, Mode::Crop);
        assert_eq!(app.crop_rect, Some(rect));

        // Esc 保留旧 active
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.crop_rect, Some(rect));
        assert_eq!(app.crop_anchor, None);

        // 单列/1x1 合法
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(
            app.crop_rect,
            Some(CellRect {
                col: 0,
                row: 1,
                cols: 1,
                rows: 1
            })
        );

        // 未列出的普通键全部忽略
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        let before_cursor = app.crop_cursor;
        let before_rect = app.crop_rect;
        for key in [
            KeyCodeLike::Char('v'),
            KeyCodeLike::Char('i'),
            KeyCodeLike::Char('/'),
            KeyCodeLike::Char(':'),
            KeyCodeLike::Char('g'),
            KeyCodeLike::Char('p'),
            KeyCodeLike::Char('P'),
            KeyCodeLike::Char('d'),
            KeyCodeLike::Char('D'),
            KeyCodeLike::Char('y'),
            KeyCodeLike::Char('n'),
            KeyCodeLike::Char('N'),
            KeyCodeLike::Char(']'),
            KeyCodeLike::Char('['),
            KeyCodeLike::Char('5'),
            KeyCodeLike::Char('c'),
        ] {
            press(&mut app, &mut cast, key);
            assert_eq!(app.mode, Mode::Crop, "key={:?}", key);
            assert_eq!(app.crop_cursor, before_cursor);
            assert_eq!(app.crop_anchor, None);
            assert_eq!(app.crop_rect, before_rect);
            assert_eq!(app.pending_count, 0);
        }
        press(&mut app, &mut cast, KeyCodeLike::Char('x'));
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.crop_rect, None);
        assert_eq!(app.status_message.as_deref(), Some("crop cleared"));

        // Delete 同样清除
        app.crop_rect = Some(CellRect {
            col: 1,
            row: 1,
            cols: 2,
            rows: 2,
        });
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        press(&mut app, &mut cast, KeyCodeLike::Delete);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.crop_rect, None);
        assert_eq!(app.status_message.as_deref(), Some("crop cleared"));
    }

    #[test]
    fn crop_resize_clamps_cursor_and_confirm_to_visible_grid() {
        let mut cast = crop_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        for _ in 0..5 {
            press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        }
        for _ in 0..2 {
            press(&mut app, &mut cast, KeyCodeLike::Char('j'));
        }
        assert_eq!(app.crop_cursor, (5, 2));
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        assert_eq!(app.crop_anchor, Some((5, 2)));
        for _ in 0..4 {
            press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        }
        press(&mut app, &mut cast, KeyCodeLike::Char('k'));
        assert_eq!(app.crop_cursor, (1, 1));

        // 宿主 4x4 -> 无 HUD 时 canvas_rows=2,可见区域 4x2
        app.set_viewport(4, 4);
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(
            app.crop_rect,
            Some(CellRect {
                col: 1,
                row: 1,
                cols: 3,
                rows: 1
            })
        );

        // resize 后先移动:先把旧光标 clamp 到新可见区域再移动
        app.crop_rect = Some(CellRect {
            col: 5,
            row: 3,
            cols: 1,
            rows: 1,
        });
        app.set_viewport(10, 24);
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        assert_eq!(app.crop_cursor, (5, 3));
        app.set_viewport(3, 4);
        press(&mut app, &mut cast, KeyCodeLike::Right);
        assert_eq!(app.crop_cursor, (2, 1));
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert_eq!(
            app.crop_rect,
            Some(CellRect {
                col: 2,
                row: 1,
                cols: 1,
                rows: 1
            })
        );
    }

    #[test]
    fn crop_mouse_flow_ignores_outside_and_clamps_drag_up() {
        let mut cast = crop_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));

        // Down 在画布外:不设置 anchor,之后 Up/Drag 忽略
        app.handle_crop_mouse(CropMouseKind::Down, 20, 0, 10, 6);
        assert_eq!(app.crop_anchor, None);
        app.handle_crop_mouse(CropMouseKind::Up, 2, 2, 10, 6);
        assert_eq!(app.mode, Mode::Crop);
        app.handle_crop_mouse(CropMouseKind::Drag, 2, 2, 10, 6);
        assert_eq!(app.crop_cursor, (0, 0));

        // 底栏/非画布行视为画布外
        app.set_viewport(10, 4);
        app.handle_crop_mouse(CropMouseKind::Down, 1, 2, 10, 4);
        assert_eq!(app.crop_anchor, None);
        app.set_viewport(10, 24);

        // 正常 Down/Drag/Up,Up 越界 clamp 到可见画布
        app.handle_crop_mouse(CropMouseKind::Down, 2, 1, 10, 6);
        assert_eq!(app.crop_anchor, Some((2, 1)));
        assert_eq!(app.crop_cursor, (2, 1));
        app.handle_crop_mouse(CropMouseKind::Drag, 5, 3, 10, 6);
        assert_eq!(app.crop_cursor, (5, 3));
        assert_eq!(app.crop_anchor, Some((2, 1)));
        app.handle_crop_mouse(CropMouseKind::Up, 99, 99, 10, 6);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(
            app.crop_rect,
            Some(CellRect {
                col: 2,
                row: 1,
                cols: 8,
                rows: 3
            })
        );
        assert_eq!(app.status_message.as_deref(), Some("crop 2,1 8x3"));
        assert_eq!(app.crop_anchor, None);

        // 键盘 Space 设 anchor 后可鼠标 Drag/Up 确认
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        assert_eq!(app.crop_cursor, (2, 1));
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        app.handle_crop_mouse(CropMouseKind::Drag, 4, 2, 10, 6);
        assert_eq!(app.crop_cursor, (4, 2));
        app.handle_crop_mouse(CropMouseKind::Up, 4, 2, 10, 6);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(
            app.crop_rect,
            Some(CellRect {
                col: 2,
                row: 1,
                cols: 3,
                rows: 2
            })
        );
    }

    #[test]
    fn crop_state_is_per_tab_and_reset_on_new_or_reloaded_document() {
        let dir = temp_path("crop_tabs");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = crop_cast();
        cast.path = dir.join("one.cast");
        let mut second = crop_cast();
        second.path = dir.join("two.cast");
        let mut app = App::new(&cast);
        app.add_parked_tab(second);

        // tab1 建立 crop
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        let tab1_crop = CellRect {
            col: 1,
            row: 0,
            cols: 2,
            rows: 1,
        };
        assert_eq!(app.crop_rect, Some(tab1_crop));

        // 切到 tab2:自身 crop 为空
        press(&mut app, &mut cast, KeyCodeLike::CtrlN);
        assert_eq!(app.tab_index(), 1);
        assert_eq!(app.crop_rect, None);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.crop_anchor, None);
        assert_eq!(app.crop_cursor, (0, 0));

        // tab2 建立 crop 并留下未确认候选,切回 tab1 应清理临时状态
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        press(&mut app, &mut cast, KeyCodeLike::Char('j'));
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        let tab2_crop = CellRect {
            col: 0,
            row: 1,
            cols: 2,
            rows: 1,
        };
        assert_eq!(app.crop_rect, Some(tab2_crop));
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        assert_eq!(app.mode, Mode::Crop);
        assert!(app.crop_anchor.is_some());
        press(&mut app, &mut cast, KeyCodeLike::CtrlP);
        assert_eq!(app.tab_index(), 0);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.crop_anchor, None);
        assert_eq!(app.crop_cursor, (0, 0));
        assert_eq!(app.crop_rect, Some(tab1_crop));
        press(&mut app, &mut cast, KeyCodeLike::CtrlN);
        assert_eq!(app.crop_rect, Some(tab2_crop));

        // CtrlT 新建 scratch tab: crop 为 None,临时状态清空
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        press(&mut app, &mut cast, KeyCodeLike::CtrlT);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.crop_rect, None);
        assert_eq!(app.crop_anchor, None);
        assert_eq!(app.crop_cursor, (0, 0));

        // :e 打开新文档为新 tab 且 crop None;再 :e 旧路径切回保留原 crop
        let new_path = dir.join("new.cast");
        run_command(&mut app, &mut cast, &format!("e {}", new_path.display()));
        assert_eq!(app.crop_rect, None);
        assert_eq!(app.mode, Mode::Normal);
        let current_tab = app.tab_index();
        let old_path = dir.join("one.cast");
        run_command(&mut app, &mut cast, &format!("e {}", old_path.display()));
        assert_eq!(app.tab_index(), 0);
        assert_eq!(app.crop_rect, Some(tab1_crop));
        assert_ne!(app.tab_index(), current_tab);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn colon_crop_queries_sets_clears_and_rejects_invalid_arguments() {
        let mut cast = crop_cast();
        let mut app = App::new(&cast);
        let events = cast.events.clone();
        app.current_ms = 250;

        run_command(&mut app, &mut cast, "crop");
        assert_eq!(app.status_message.as_deref(), Some("no crop"));
        assert!(app.message.is_none());
        assert_eq!(app.crop_rect, None);

        run_command(&mut app, &mut cast, "crop 2,1,3,2");
        assert_eq!(
            app.crop_rect,
            Some(CellRect {
                col: 2,
                row: 1,
                cols: 3,
                rows: 2
            })
        );
        assert_eq!(app.status_message.as_deref(), Some("crop 2,1 3x2"));
        assert!(app.message.is_none());
        assert_eq!(app.current_ms, 250);
        assert_eq!(app.mode, Mode::Normal);
        assert!(!app.dirty);
        assert!(app.undo_stack.is_empty());
        assert!(app.redo_stack.is_empty());
        assert_eq!(cast.events, events);

        run_command(&mut app, &mut cast, "crop");
        assert_eq!(app.status_message.as_deref(), Some("crop 2,1 3x2"));

        let saved = app.crop_rect;
        for (cmd, needle) in [
            ("crop 2,1,0,2", "crop must be"),
            ("crop 2,1,3", "crop must be"),
            ("crop Clear", "crop must be"),
            ("crop 2,1,3,2 extra", "invalid arguments"),
            ("crop clear extra", "invalid arguments"),
        ] {
            run_command(&mut app, &mut cast, cmd);
            assert!(
                app.message.as_deref().unwrap_or("").contains(needle),
                "cmd {} message {:?}",
                cmd,
                app.message
            );
            assert_eq!(app.crop_rect, saved);
        }

        // 允许超出当前 Vt 尺寸
        run_command(&mut app, &mut cast, "crop 8,3,5,3");
        assert_eq!(
            app.crop_rect,
            Some(CellRect {
                col: 8,
                row: 3,
                cols: 5,
                rows: 3
            })
        );
        assert_eq!(app.status_message.as_deref(), Some("crop 8,3 5x3"));

        run_command(&mut app, &mut cast, "crop clear");
        assert_eq!(app.crop_rect, None);
        assert_eq!(app.status_message.as_deref(), Some("crop cleared"));
        assert!(!app.dirty);
        assert!(app.undo_stack.is_empty());
    }

    #[test]
    fn colon_crop_is_allowed_during_readonly_without_changing_task_snapshot() {
        let dir = temp_path("colon_crop_readonly");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = long_cast(3_600_000);
        cast.path = dir.join("demo.cast");
        let mut app = App::new(&cast);
        let initial = CellRect {
            col: 0,
            row: 0,
            cols: 2,
            rows: 1,
        };
        app.crop_rect = Some(initial);
        let out = dir.join("long.mp4");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-video {}", out.display()),
        );
        assert!(app.read_only);
        assert_eq!(app.export_task.as_ref().unwrap().crop, Some(initial));

        run_command(&mut app, &mut cast, "crop 3,1,4,2");
        let updated = CellRect {
            col: 3,
            row: 1,
            cols: 4,
            rows: 2,
        };
        assert_eq!(app.crop_rect, Some(updated));
        assert_eq!(app.status_message.as_deref(), Some("crop 3,1 4x2"));
        assert_eq!(app.export_task.as_ref().unwrap().crop, Some(initial));
        assert!(!app.dirty);

        run_command(&mut app, &mut cast, "export-cancel");
        wait_export(&mut app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn colon_seek_parses_clamps_pauses_and_preserves_editing_state() {
        let mut cast = timeline_cast();
        let mut app = App::new(&cast);
        app.crop_rect = Some(CellRect {
            col: 0,
            row: 0,
            cols: 2,
            rows: 1,
        });
        app.set_playback_speed(2.0, Instant::now());
        app.search_state = Some(SearchState { hits: vec![500, 1000] });
        let events = cast.events.clone();
        let gaps = app.gaps.clone();
        let crop = app.crop_rect;
        let speed = app.playback_speed;
        let undo_len = app.undo_stack.len();
        let gen = app.timeline_generation;
        let index = app.ensure_index(&cast).unwrap();
        let _ = index;

        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        assert!(app.playing);
        run_command(&mut app, &mut cast, "seek 1.5s");
        assert!(!app.playing);
        assert_eq!(app.anchor_instant, None);
        assert_eq!(app.current_ms, 1500);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.pending_count, 0);
        assert!(!app.pending_g);
        assert!(app.search_state.is_some());
        assert_eq!(app.timeline_generation, gen);
        assert!(app.timeline_index.is_some());
        assert_eq!(cast.events, events);
        assert_eq!(app.gaps, gaps);
        assert_eq!(app.crop_rect, crop);
        assert_eq!(app.playback_speed, speed);
        assert_eq!(app.undo_stack.len(), undo_len);
        assert!(!app.dirty);
        let mut fresh = crate::replay::Replay::new(&cast);
        fresh.seek(&cast.events, &cast.header, 1500).unwrap();
        assert_eq!(app.replay.vt.dump(), fresh.vt.dump());

        // Visual 中执行后退出 Normal 并清空 Visual 端点
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        run_command(&mut app, &mut cast, "seek 500ms");
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.visual_range().is_none());
        assert_eq!(app.current_ms, 500);
        assert_eq!(app.cursor_ms, 500);
        assert_eq!(app.visual_anchor_ms, 500);

        run_command(&mut app, &mut cast, "seek 99s");
        assert_eq!(app.current_ms, 2000);

        let current = app.current_ms;
        for cmd in ["seek", "seek -1s", "seek bad", "seek 1s 2s"] {
            run_command(&mut app, &mut cast, cmd);
            assert_eq!(app.message.as_deref(), Some("invalid arguments"), "{}", cmd);
            assert_eq!(app.current_ms, current, "{}", cmd);
            assert_eq!(app.crop_rect, crop);
            assert!(!app.dirty);
        }
    }

    #[test]
    fn colon_delete_and_cut_match_visual_semantics_and_validate_ranges() {
        // Visual d 与 :delete
        let mut visual_cast = timeline_cast();
        let mut visual_app = App::new(&visual_cast);
        press(&mut visual_app, &mut visual_cast, KeyCodeLike::Char('v'));
        press(&mut visual_app, &mut visual_cast, KeyCodeLike::Char('l'));
        press(&mut visual_app, &mut visual_cast, KeyCodeLike::Char('d'));
        let mut colon_cast = timeline_cast();
        let mut colon_app = App::new(&colon_cast);
        run_command(&mut colon_app, &mut colon_cast, "delete 0 1s");
        assert_eq!(colon_cast.events, visual_cast.events);
        assert_eq!(colon_app.gaps, visual_app.gaps);
        assert_eq!(colon_app.current_ms, visual_app.current_ms);
        assert_eq!(colon_app.total_ms, visual_app.total_ms);
        assert_eq!(colon_app.mode, Mode::Normal);
        assert_eq!(colon_app.dirty, visual_app.dirty);
        assert!(colon_app.dirty);
        assert_eq!(colon_app.undo_stack.len(), visual_app.undo_stack.len());
        assert_eq!(colon_app.redo_stack.len(), visual_app.redo_stack.len());
        assert!(colon_app.timeline_index.is_none());
        assert!(!colon_app.cache_allowed);
        assert_eq!(colon_app.replay.vt.dump(), visual_app.replay.vt.dump());

        // Visual D 与 :cut
        let mut visual_cast = timeline_cast();
        let mut visual_app = App::new(&visual_cast);
        press(&mut visual_app, &mut visual_cast, KeyCodeLike::Char('l'));
        press(&mut visual_app, &mut visual_cast, KeyCodeLike::Char('v'));
        press(&mut visual_app, &mut visual_cast, KeyCodeLike::Char('l'));
        press(&mut visual_app, &mut visual_cast, KeyCodeLike::Char('D'));
        let mut colon_cast = timeline_cast();
        let mut colon_app = App::new(&colon_cast);
        run_command(&mut colon_app, &mut colon_cast, "cut 1s 2s");
        assert_eq!(colon_cast.events, visual_cast.events);
        assert_eq!(colon_app.gaps, visual_app.gaps);
        assert_eq!(colon_app.current_ms, visual_app.current_ms);
        assert_eq!(colon_app.total_ms, visual_app.total_ms);
        assert_eq!(colon_app.mode, Mode::Normal);
        assert_eq!(colon_app.dirty, visual_app.dirty);
        assert_eq!(colon_app.undo_stack.len(), visual_app.undo_stack.len());
        assert!(colon_app.timeline_index.is_none());
        assert_eq!(colon_app.replay.vt.dump(), visual_app.replay.vt.dump());

        // undo/redo 通过 colon 可恢复
        let cut_events = colon_cast.events.clone();
        let cut_gaps = colon_app.gaps.clone();
        run_command(&mut colon_app, &mut colon_cast, "undo");
        assert_eq!(colon_cast.events, timeline_cast().events);
        assert!(colon_app.gaps.is_empty());
        run_command(&mut colon_app, &mut colon_cast, "redo");
        assert_eq!(colon_cast.events, cut_events);
        assert_eq!(colon_app.gaps, cut_gaps);

        // 失败不改状态,且退出 Visual 回 Normal
        let mut bad_cast = timeline_cast();
        let mut bad_app = App::new(&bad_cast);
        press(&mut bad_app, &mut bad_cast, KeyCodeLike::Char('v'));
        press(&mut bad_app, &mut bad_cast, KeyCodeLike::Char('l'));
        let before_events = bad_cast.events.clone();
        let before_gaps = bad_app.gaps.clone();
        let before_undo = bad_app.undo_stack.len();
        let before_current = bad_app.current_ms;
        for (cmd, needle) in [
            ("delete", "invalid arguments"),
            ("delete 0", "invalid arguments"),
            ("delete 0 1s extra", "invalid arguments"),
            ("delete -1s 1s", "invalid arguments"),
            ("delete bad 1s", "invalid arguments"),
            ("delete 1s 1s", "invalid range: from must be less than to"),
            ("delete 2s 1s", "invalid range: from must be less than to"),
            ("delete 0 3s", "invalid range: to exceeds recording duration"),
            ("cut 0 3s", "invalid range: to exceeds recording duration"),
        ] {
            run_command(&mut bad_app, &mut bad_cast, cmd);
            assert!(
                bad_app.message.as_deref().unwrap_or("").contains(needle),
                "cmd {} message {:?}",
                cmd,
                bad_app.message
            );
            assert_eq!(bad_cast.events, before_events);
            assert_eq!(bad_app.gaps, before_gaps);
            assert_eq!(bad_app.undo_stack.len(), before_undo);
            assert_eq!(bad_app.current_ms, before_current);
            assert!(!bad_app.dirty);
            assert_eq!(bad_app.mode, Mode::Normal);
        }
    }

    #[test]
    fn colon_delete_and_cut_rejected_during_readonly_export() {
        let dir = temp_path("colon_edit_readonly");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = long_cast(3_600_000);
        cast.path = dir.join("demo.cast");
        let mut app = App::new(&cast);
        let out = dir.join("long.mp4");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-video {}", out.display()),
        );
        assert!(app.read_only);
        let before_events = cast.events.clone();
        for cmd in ["delete 0 1s", "cut 0 1s"] {
            run_command(&mut app, &mut cast, cmd);
            assert_eq!(app.message.as_deref(), Some("read-only during export"));
            assert_eq!(cast.events, before_events);
            assert!(!app.dirty);
            assert!(app.undo_stack.is_empty());
            assert!(app.read_only);
        }
        run_command(&mut app, &mut cast, "export-cancel");
        wait_export(&mut app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crop_changes_do_not_affect_document_state_or_dirty() {
        let mut cast = crop_cast();
        let mut app = App::new(&cast);
        let events = cast.events.clone();
        let header = cast.header.clone();
        let gaps = app.gaps.clone();
        let undo_len = app.undo_stack.len();
        let redo_len = app.redo_stack.len();

        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('j'));
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert!(app.crop_rect.is_some());
        assert!(!app.dirty);
        assert_eq!(cast.events, events);
        assert_eq!(cast.header.raw, header.raw);
        assert_eq!(app.gaps, gaps);
        assert_eq!(app.undo_stack.len(), undo_len);
        assert_eq!(app.redo_stack.len(), redo_len);

        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        press(&mut app, &mut cast, KeyCodeLike::Char('x'));
        assert_eq!(app.crop_rect, None);
        assert!(!app.dirty);
        assert_eq!(cast.events, events);
        assert_eq!(app.undo_stack.len(), undo_len);
        assert_eq!(app.redo_stack.len(), redo_len);
    }

    #[test]
    fn crop_applies_to_tui_frame_and_video_export_dimensions() {
        let dir = temp_path("crop_exports");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = crop_cast();
        cast.path = dir.join("demo.cast");
        let mut app = App::new(&cast);
        let rect = CellRect {
            col: 1,
            row: 0,
            cols: 3,
            rows: 2,
        };
        app.crop_rect = Some(rect);

        let options =
            crate::media::build_render_options(None, &cast.header, None, None, None).unwrap();
        let renderer = vt_render::Renderer::new(options).unwrap();
        let full_size = renderer.frame_size(cast.header.cols as usize, cast.header.rows as usize);
        let pixels = crate::media::crop::cell_rect_pixels(
            rect,
            renderer.cell_size(),
            renderer.options().padding_px,
            full_size.0,
            full_size.1,
        )
        .unwrap();
        let expected = (pixels.width(), pixels.height());

        // Normal E quick export 当前帧 PNG 使用 crop 尺寸
        press(&mut app, &mut cast, KeyCodeLike::Char('E'));
        wait_export(&mut app);
        let quick_path = dir.join("demo-0.000s.png");
        assert_eq!(
            app.status_message.as_deref(),
            Some(format!("exported {}", quick_path.display()).as_str())
        );
        let img = image::open(&quick_path).unwrap();
        assert_eq!(img.dimensions(), expected);

        // :export-frame 同样使用 crop
        let frame_path = dir.join("colon.png");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-frame {}", frame_path.display()),
        );
        wait_export(&mut app);
        let img = image::open(&frame_path).unwrap();
        assert_eq!(img.dimensions(), expected);

        // :export-video 用 GIF 实际编码裁剪尺寸
        let gif_path = dir.join("colon.gif");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-video {}", gif_path.display()),
        );
        wait_export(&mut app);
        let bytes = std::fs::read(&gif_path).unwrap();
        let gif_w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let gif_h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        assert_eq!((gif_w, gif_h), expected);
        assert_eq!(
            app.status_message.as_deref(),
            Some(format!("exported {}", gif_path.display()).as_str())
        );
        assert!(!app.dirty);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn colon_export_crop_override_combines_with_speed_and_rejects_bad_args() {
        let dir = temp_path("colon_export_crop");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = crop_cast();
        cast.path = dir.join("demo.cast");
        let mut app = App::new(&cast);
        let active = CellRect {
            col: 0,
            row: 0,
            cols: 2,
            rows: 1,
        };
        let explicit = CellRect {
            col: 2,
            row: 1,
            cols: 4,
            rows: 2,
        };
        app.crop_rect = Some(active);
        let options =
            crate::media::build_render_options(None, &cast.header, None, None, None).unwrap();
        let renderer = vt_render::Renderer::new(options).unwrap();
        let full_size = renderer.frame_size(cast.header.cols as usize, cast.header.rows as usize);
        let pixel_size = |rect: CellRect| {
            let px = crate::media::crop::cell_rect_pixels(
                rect,
                renderer.cell_size(),
                renderer.options().padding_px,
                full_size.0,
                full_size.1,
            )
            .unwrap();
            (px.width(), px.height())
        };
        let active_size = pixel_size(active);
        let explicit_size = pixel_size(explicit);

        assert_eq!(parse_export_frame_args(&["frame.png", "--crop", "2,1,4,2"]).unwrap(), (
            PathBuf::from("frame.png"),
            Some(explicit)
        ));
        assert_eq!(parse_export_frame_args(&["--crop", "2,1,4,2", "frame.png"]).unwrap(), (
            PathBuf::from("frame.png"),
            Some(explicit)
        ));

        let frame = dir.join("frame.png");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-frame --crop 2,1,4,2 {}", frame.display()),
        );
        assert_eq!(app.export_task.as_ref().unwrap().crop, Some(explicit));
        assert_eq!(app.export_task.as_ref().unwrap().speed, None);
        assert_eq!(app.crop_rect, Some(active));
        wait_export(&mut app);
        assert_eq!(image::open(&frame).unwrap().dimensions(), explicit_size);
        assert_eq!(app.crop_rect, Some(active));

        // path 在 options 之前,且与 --speed 组合
        let gif = dir.join("clip.gif");
        run_command(
            &mut app,
            &mut cast,
            &format!(
                "export-video {} --crop 2,1,4,2 --speed 2",
                gif.display()
            ),
        );
        assert_eq!(app.export_task.as_ref().unwrap().crop, Some(explicit));
        assert_eq!(app.export_task.as_ref().unwrap().speed, Some(2.0));
        assert_eq!(app.crop_rect, Some(active));
        wait_export(&mut app);
        let bytes = std::fs::read(&gif).unwrap();
        let gif_w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let gif_h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        assert_eq!((gif_w, gif_h), explicit_size);
        assert_eq!(app.crop_rect, Some(active));

        // 不带 --crop 时使用 active crop 快照
        let frame_active = dir.join("active.png");
        run_command(
            &mut app,
            &mut cast,
            &format!("export-frame {}", frame_active.display()),
        );
        assert_eq!(app.export_task.as_ref().unwrap().crop, Some(active));
        wait_export(&mut app);
        assert_eq!(
            image::open(&frame_active).unwrap().dimensions(),
            active_size
        );

        let before_events = cast.events.clone();
        for (cmd, needle) in [
            ("export-frame".to_string(), "invalid arguments"),
            (
                format!("export-frame {} --crop", dir.join("x1.png").display()),
                "invalid arguments",
            ),
            (
                format!(
                    "export-frame --crop 1,2,3,0 {}",
                    dir.join("x2.png").display()
                ),
                "invalid export crop",
            ),
            (
                format!(
                    "export-frame --crop 1,2,3,4 --crop 1,2,3,4 {}",
                    dir.join("x3.png").display()
                ),
                "invalid arguments",
            ),
            (
                format!("export-frame --bogus {}", dir.join("x4.png").display()),
                "invalid arguments",
            ),
            (
                format!(
                    "export-frame {} {}",
                    dir.join("x5.png").display(),
                    dir.join("x6.png").display()
                ),
                "invalid arguments",
            ),
            (
                format!(
                    "export-video --crop 1,2,3 {}",
                    dir.join("x7.gif").display()
                ),
                "invalid export crop",
            ),
            (
                format!("export-video --bogus {}", dir.join("x8.gif").display()),
                "invalid arguments",
            ),
            (
                format!(
                    "export-video --speed 2 --crop 1,2,0,4 {}",
                    dir.join("x9.gif").display()
                ),
                "invalid export crop",
            ),
        ] {
            run_command(&mut app, &mut cast, &cmd);
            assert!(
                app.message.as_deref().unwrap_or("").contains(needle),
                "cmd {} message {:?}",
                cmd,
                app.message
            );
            assert!(!app.read_only);
            assert!(app.export_task.is_none());
            assert_eq!(app.crop_rect, Some(active));
            assert_eq!(cast.events, before_events);
            assert!(!app.dirty);
        }
        for name in ["x1.png", "x2.png", "x3.png", "x4.png", "x5.png", "x6.png", "x7.gif", "x8.gif", "x9.gif"] {
            assert!(!dir.join(name).exists(), "{} should not exist", name);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crop_is_allowed_during_readonly_export_and_affects_only_new_tasks() {
        let dir = temp_path("crop_readonly");
        std::fs::create_dir_all(&dir).unwrap();
        let mut cast = long_cast(3_600_000);
        cast.path = dir.join("demo.cast");
        let mut app = App::new(&cast);
        app.crop_rect = Some(CellRect {
            col: 0,
            row: 0,
            cols: 2,
            rows: 1,
        });

        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('E'));
        assert!(app.read_only);
        let task_output = app.export_task.as_ref().unwrap().output.clone();
        assert_eq!(task_output, dir.join("demo-0.000s-1h.mp4"));

        // 退出 Visual 回到 Normal 后,只读期间进入 Crop
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Normal);
        // 只读期间进入 Crop 并确认/清除都允许,不改 dirty/undo
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        assert_eq!(app.mode, Mode::Crop);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('j'));
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(
            app.crop_rect,
            Some(CellRect {
                col: 1,
                row: 0,
                cols: 2,
                rows: 2
            })
        );
        assert!(!app.dirty);
        assert!(app.undo_stack.is_empty());

        // 运行中的任务保持原输出路径;新导出仍被拒绝
        press(&mut app, &mut cast, KeyCodeLike::Char('E'));
        assert_eq!(app.message.as_deref(), Some("export already running"));
        assert_eq!(
            app.export_task.as_ref().map(|task| task.output.clone()),
            Some(task_output)
        );

        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        press(&mut app, &mut cast, KeyCodeLike::Char('x'));
        assert_eq!(app.crop_rect, None);
        assert_eq!(app.status_message.as_deref(), Some("crop cleared"));

        run_command(&mut app, &mut cast, "export-cancel");
        wait_export(&mut app);
        assert!(!app.read_only);
        assert_eq!(app.status_message.as_deref(), Some("export cancelled"));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn speed_ladder_keys_ignore_count_and_clamp_ends() {
        let mut cast = long_cast(10_000);
        let mut app = App::new(&cast);
        assert_eq!(app.playback_speed, 1.0);
        assert_eq!(app.speed_label(), None);

        press(&mut app, &mut cast, KeyCodeLike::Char(']'));
        assert_eq!(app.playback_speed, 2.0);
        assert_eq!(app.speed_label().as_deref(), Some("2x"));
        press(&mut app, &mut cast, KeyCodeLike::Char(']'));
        assert_eq!(app.playback_speed, 4.0);
        press(&mut app, &mut cast, KeyCodeLike::Char(']'));
        assert_eq!(app.playback_speed, 4.0);

        press(&mut app, &mut cast, KeyCodeLike::Char('['));
        press(&mut app, &mut cast, KeyCodeLike::Char('['));
        press(&mut app, &mut cast, KeyCodeLike::Char('['));
        press(&mut app, &mut cast, KeyCodeLike::Char('['));
        assert!((app.playback_speed - 0.25).abs() < 1e-12);
        press(&mut app, &mut cast, KeyCodeLike::Char('['));
        assert!((app.playback_speed - 0.25).abs() < 1e-12);

        // count 被忽略,只移动一档
        press(&mut app, &mut cast, KeyCodeLike::Char('5'));
        press(&mut app, &mut cast, KeyCodeLike::Char(']'));
        assert!((app.playback_speed - 0.5).abs() < 1e-12);

        // 自定义倍速移动到相邻的严格上/下档
        app.playback_speed = 3.0;
        press(&mut app, &mut cast, KeyCodeLike::Char(']'));
        assert_eq!(app.playback_speed, 4.0);
        app.playback_speed = 3.0;
        press(&mut app, &mut cast, KeyCodeLike::Char('['));
        assert_eq!(app.playback_speed, 2.0);
        app.playback_speed = 16.0;
        press(&mut app, &mut cast, KeyCodeLike::Char(']'));
        assert_eq!(app.playback_speed, 16.0);
        app.playback_speed = 0.1;
        press(&mut app, &mut cast, KeyCodeLike::Char('['));
        assert!((app.playback_speed - 0.1).abs() < 1e-12);
    }

    #[test]
    fn speed_colon_command_queries_sets_and_rejects_invalid() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        let events = cast.events.clone();

        run_command(&mut app, &mut cast, "speed");
        assert_eq!(app.status_message.as_deref(), Some("1x"));
        assert_eq!(app.message, None);

        run_command(&mut app, &mut cast, "speed 0.5");
        assert_eq!(app.status_message.as_deref(), Some("0.5x"));
        assert!((app.playback_speed - 0.5).abs() < 1e-12);
        assert_eq!(app.current_ms, 0);
        assert_eq!(cast.events, events);
        assert!(app.undo_stack.is_empty());

        for (arg, expect) in [("0.1", 0.1), ("16", 16.0)] {
            let line = format!("speed {}", arg);
            run_command(&mut app, &mut cast, &line);
            assert!((app.playback_speed - expect).abs() < 1e-12);
        }
        for arg in ["0", "0.09", "16.1", "-1", "1e0", "abc", "1.2.3", "NaN"] {
            let line = format!("speed {}", arg);
            run_command(&mut app, &mut cast, &line);
            assert_eq!(
                app.message.as_deref(),
                Some("invalid arguments"),
                "arg={}",
                arg
            );
            assert!((app.playback_speed - 16.0).abs() < 1e-12);
        }
        run_command(&mut app, &mut cast, "speed 2 3");
        assert_eq!(app.message.as_deref(), Some("invalid arguments"));

        // 暂停时改倍速不移动当前位置
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 1000);
        let before = app.current_ms;
        run_command(&mut app, &mut cast, "speed 1");
        assert_eq!(app.current_ms, before);
        assert_eq!(app.playback_speed, 1.0);
    }

    #[test]
    fn playback_speed_reanchors_and_clamps_and_pause_only_updates_setting() {
        use std::time::Duration;
        let mut cast = long_cast(5000);
        let mut app = App::new(&cast);
        let t0 = Instant::now();

        app.handle_key(&mut cast, KeyCodeLike::Char(' '), t0)
            .unwrap();
        assert!(app.playing);
        assert_eq!(
            app.next_event_delay(&cast, t0),
            Some(Duration::from_millis(5000))
        );
        app.tick(&cast, t0 + Duration::from_millis(1000)).unwrap();
        assert_eq!(app.current_ms, 1000);

        // 播放中改为 2x:以当前显示源时间为新锚点,当前位置不跳
        app.handle_key(
            &mut cast,
            KeyCodeLike::Char(']'),
            t0 + Duration::from_millis(1000),
        )
        .unwrap();
        assert_eq!(app.playback_speed, 2.0);
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.play_anchor_ms, 1000);
        assert_eq!(app.anchor_instant, Some(t0 + Duration::from_millis(1000)));
        assert_eq!(
            app.next_event_delay(&cast, t0 + Duration::from_millis(1000)),
            Some(Duration::from_millis(2000))
        );
        app.tick(&cast, t0 + Duration::from_millis(1500)).unwrap();
        assert_eq!(app.current_ms, 2000);

        // 播放中改为 0.5x 再次重锚
        app.handle_key(
            &mut cast,
            KeyCodeLike::Char('['),
            t0 + Duration::from_millis(1500),
        )
        .unwrap();
        assert_eq!(app.playback_speed, 1.0);
        assert_eq!(app.play_anchor_ms, 2000);
        app.tick(&cast, t0 + Duration::from_millis(2500)).unwrap();
        assert_eq!(app.current_ms, 3000);

        // 暂停后改倍速只更新设置
        app.handle_key(
            &mut cast,
            KeyCodeLike::Char(' '),
            t0 + Duration::from_millis(2500),
        )
        .unwrap();
        assert!(!app.playing);
        assert_eq!(app.current_ms, 3000);
        run_command(&mut app, &mut cast, "speed 2");
        assert_eq!(app.current_ms, 3000);
        assert_eq!(app.playback_speed, 2.0);
        app.tick(&cast, t0 + Duration::from_millis(9000)).unwrap();
        assert_eq!(app.current_ms, 3000);

        // 末端钳制并暂停;再次播放从 0 开始
        app.handle_key(
            &mut cast,
            KeyCodeLike::Char(' '),
            t0 + Duration::from_millis(9000),
        )
        .unwrap();
        app.tick(&cast, t0 + Duration::from_millis(10_000)).unwrap();
        assert_eq!(app.current_ms, 5000);
        assert!(!app.playing);
        assert_eq!(app.anchor_instant, None);
        app.handle_key(
            &mut cast,
            KeyCodeLike::Char(' '),
            t0 + Duration::from_millis(10_000),
        )
        .unwrap();
        assert!(app.playing);
        assert_eq!(app.current_ms, 0);
        assert_eq!(app.playback_speed, 2.0);
    }

    #[test]
    fn advance_and_wall_delay_are_pure_and_boundary_safe() {
        assert_eq!(advance_source_ms(1000, 1000, 2.0), 3000);
        assert_eq!(advance_source_ms(1000, 1000, 0.5), 1500);
        assert_eq!(advance_source_ms(1000, 1, 0.25), 1000);
        assert_eq!(advance_source_ms(1000, 3, 0.25), 1000);
        assert_eq!(advance_source_ms(1000, 4, 0.25), 1001);
        assert_eq!(advance_source_ms(1000, 0, 2.0), 1000);
        assert_eq!(advance_source_ms(i64::MAX - 10, 1000, 4.0), i64::MAX);
        assert_eq!(wall_delay_ms(1000, 2.0), 500);
        assert_eq!(wall_delay_ms(1000, 0.5), 2000);
        assert_eq!(wall_delay_ms(3, 2.0), 2);
        assert_eq!(wall_delay_ms(0, 2.0), 0);
        assert_eq!(format_speed(1.0), "1x");
        assert_eq!(format_speed(0.5), "0.5x");
        assert_eq!(format_speed(0.1), "0.1x");
        assert_eq!(format_speed(16.0), "16x");
        assert_eq!(parse_speed_factor("0.1"), Some(0.1));
        assert_eq!(parse_speed_factor("16"), Some(16.0));
        assert_eq!(parse_speed_factor("0.09"), None);
        assert_eq!(parse_speed_factor("16.01"), None);
        assert_eq!(parse_speed_factor("-1"), None);
        assert_eq!(parse_speed_factor("1e0"), None);
        assert_eq!(parse_speed_factor(""), None);
    }

    fn hud_cast() -> Cast {
        let text = concat!(
            "{\"version\":3,\"term\":{\"cols\":10,\"rows\":2}}\n",
            "[0, \"o\", \"AA\"]\n",
            "[0.5, \"o\", \"\\r\\nBB\"]\n",
            "[1.5, \"o\", \"C\"]\n",
        );
        Cast::parse(Path::new("x.cast"), text).unwrap()
    }

    #[test]
    fn hud_toggle_line_matches_frame_model_and_per_tab_state() {
        let mut cast = hud_cast();
        let other = sample_cast();
        let mut app = App::new(&cast);
        app.add_parked_tab(other);
        assert_eq!(app.hud_line(), None);

        // 首次开启同步计算
        press(&mut app, &mut cast, KeyCodeLike::Char('i'));
        assert!(app.hud_enabled);
        assert!(app.hud_stats.is_some());
        assert_eq!(
            app.hud_line().as_deref(),
            Some("f 0/3  dt 0ms  changed 0  cells 2")
        );

        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.current_ms, 500);
        assert_eq!(
            app.hud_line().as_deref(),
            Some("f 1/3  dt 500ms  changed 2  cells 4")
        );
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        assert_eq!(app.current_ms, 2000);
        assert_eq!(
            app.hud_line().as_deref(),
            Some("f 2/3  dt 1500ms  changed 1  cells 5")
        );

        // 关闭隐藏但保留缓存;重新开启不重算也可恢复
        press(&mut app, &mut cast, KeyCodeLike::Char('i'));
        assert!(!app.hud_enabled);
        assert_eq!(app.hud_line(), None);
        press(&mut app, &mut cast, KeyCodeLike::Char('i'));
        assert!(app.hud_line().is_some());

        // Visual 模式仍按 current_ms 所在帧显示
        press(&mut app, &mut cast, KeyCodeLike::Char('b'));
        assert_eq!(app.current_ms, 500);
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        assert_eq!(app.mode, Mode::Visual);
        assert_eq!(
            app.hud_line().as_deref(),
            Some("f 1/3  dt 500ms  changed 2  cells 4")
        );
        press(&mut app, &mut cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Normal);

        // 每个 tab 独立开关与缓存
        press(&mut app, &mut cast, KeyCodeLike::CtrlN);
        assert!(app.hud_enabled == false);
        press(&mut app, &mut cast, KeyCodeLike::Char('i'));
        assert!(app.hud_enabled);
        assert_eq!(
            app.hud_line().as_deref(),
            Some("f 0/3  dt 0ms  changed 0  cells 0")
        );
        press(&mut app, &mut cast, KeyCodeLike::CtrlN);
        assert!(app.hud_enabled);
        assert_eq!(
            app.hud_line().as_deref(),
            Some("f 1/3  dt 500ms  changed 2  cells 4")
        );
    }

    #[test]
    fn hud_cache_invalidates_after_edit_and_recomputes() {
        let mut cast = hud_cast();
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('i'));
        let before = app.hud_line().unwrap();
        assert_eq!(before, "f 0/3  dt 0ms  changed 0  cells 2");

        // Visual 选中 [0, 500] 后 d 留黑删除
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.current_ms, 0);
        assert!(app.hud_enabled);
        assert!(app.hud_stats.is_none());
        app.ensure_hud(&cast).unwrap();
        assert!(app.hud_stats.is_some());
        let after = app.hud_line().unwrap();
        assert_ne!(after, before);
        // 删除区间起始清屏,首帧 cells 变为 0
        assert!(after.contains("cells 0"), "line={}", after);
    }

    fn live_header() -> &'static str {
        "{\"version\":3,\"term\":{\"cols\":10,\"rows\":3}}"
    }

    fn live_file(tag: &str, body: &str) -> PathBuf {
        let path = temp_path(tag).with_extension("cast");
        std::fs::write(&path, format!("{}\n{}", live_header(), body)).unwrap();
        path
    }

    fn open_live_app(path: &Path) -> (Cast, App) {
        let (cast, seed) = Cast::load_live(path).unwrap();
        let app = App::with_config_seed(&cast, Config::default(), Some(seed));
        (cast, app)
    }

    fn append_live(path: &Path, bytes: &[u8]) {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap();
        file.write_all(bytes).unwrap();
    }

    fn live_time(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    fn vt_text(app: &App) -> Vec<String> {
        crate::replay::row_text_of_vt(&app.replay.vt)
    }

    #[test]
    fn crop_mouse_flow_uses_centered_canvas_and_hud_offset() {
        let mut cast = crop_cast();
        let mut app = App::new(&cast);
        app.set_viewport(80, 24);
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        // 10x4 cast 在 80x24 宿主:canvas_rows=22,origin=(35,9)
        app.handle_crop_mouse(CropMouseKind::Down, 34, 9, 80, 24);
        assert_eq!(app.crop_anchor, None);
        app.handle_crop_mouse(CropMouseKind::Down, 35, 8, 80, 24);
        assert_eq!(app.crop_anchor, None);
        app.handle_crop_mouse(CropMouseKind::Down, 45, 9, 80, 24);
        assert_eq!(app.crop_anchor, None);

        app.handle_crop_mouse(CropMouseKind::Down, 35, 9, 80, 24);
        assert_eq!(app.crop_anchor, Some((0, 0)));
        assert_eq!(app.crop_cursor, (0, 0));
        app.handle_crop_mouse(CropMouseKind::Drag, 1, 1, 80, 24);
        assert_eq!(app.crop_cursor, (0, 0));
        app.handle_crop_mouse(CropMouseKind::Drag, 99, 99, 80, 24);
        assert_eq!(app.crop_cursor, (9, 3));
        app.handle_crop_mouse(CropMouseKind::Up, 99, 99, 80, 24);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(
            app.crop_rect,
            Some(CellRect {
                col: 0,
                row: 0,
                cols: 10,
                rows: 4
            })
        );

        // 开启 HUD 后 canvas_rows=21,垂直 origin 变为 8
        press(&mut app, &mut cast, KeyCodeLike::Char('i'));
        assert!(app.hud_enabled);
        press(&mut app, &mut cast, KeyCodeLike::Char('c'));
        app.handle_crop_mouse(CropMouseKind::Down, 35, 7, 80, 24);
        assert_eq!(app.crop_anchor, None);
        app.handle_crop_mouse(CropMouseKind::Down, 35, 8, 80, 24);
        assert_eq!(app.crop_anchor, Some((0, 0)));
    }

    #[test]
    fn live_tail_jumps_at_paused_end_keeps_lookback_and_playing() {
        let path = live_file("live_jump", "[1.0, \"o\", \"A\"]\n");
        let (mut cast, mut app) = open_live_app(&path);
        let base = Instant::now();
        press(&mut app, &mut cast, KeyCodeLike::Char('G'));
        assert_eq!(app.current_ms, 1000);

        // 暂停 Normal 停在旧末尾:追加后跳到新末尾
        append_live(&path, b"[1.0, \"o\", \"B\"]\n");
        app.poll_live(&mut cast, base);
        assert_eq!(cast.events.len(), 2);
        assert_eq!(app.total_ms, 2000);
        assert_eq!(app.current_ms, 2000);
        assert!(vt_text(&app)[0].contains("AB"), "{:?}", vt_text(&app));

        // 回看旧位置:保持当前位置与画面,只增长 total
        app.seek_to(&cast, 1500, base).unwrap();
        let applied_before = app.replay.applied;
        append_live(&path, b"[0.5, \"o\", \"C\"]\n");
        app.poll_live(&mut cast, live_time(base, 300));
        assert_eq!(cast.events.len(), 3);
        assert_eq!(app.total_ms, 2500);
        assert_eq!(app.current_ms, 1500);
        assert_eq!(app.replay.applied, applied_before);
        assert!(vt_text(&app)[0].contains('A'));
        assert!(!vt_text(&app)[0].contains('C'));

        // 播放中追加不强制跳转,后续 tick 到达新时长
        app.pause();
        app.playing = true;
        app.play_anchor_ms = 1500;
        app.anchor_instant = Some(base);
        append_live(&path, b"[0.5, \"o\", \"D\"]\n");
        app.poll_live(&mut cast, live_time(base, 600));
        assert_eq!(app.total_ms, 3000);
        assert_eq!(app.current_ms, 1500);
        assert!(app.playing);
        app.tick(&cast, live_time(base, 1500)).unwrap();
        assert_eq!(app.current_ms, 3000);
        assert!(vt_text(&app)[0].contains('D'));
        assert!(!app.playing);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn live_tail_does_not_move_in_non_normal_modes() {
        for (index, key) in ['v', 'c', ':', '/'].into_iter().enumerate() {
            let path = live_file(
                &format!("live_mode_{}", index),
                "[1.0, \"o\", \"A\"]\n",
            );
            let (mut cast, mut app) = open_live_app(&path);
            let base = Instant::now();
            press(&mut app, &mut cast, KeyCodeLike::Char('G'));
            press(&mut app, &mut cast, KeyCodeLike::Char(key));
            let mode = app.mode.clone();
            let current = app.current_ms;
            let anchor = app.visual_anchor_ms;
            let cursor = app.cursor_ms;
            let crop_cursor = app.crop_cursor;
            let applied = app.replay.applied;

            append_live(&path, b"[1.0, \"o\", \"B\"]\n");
            app.poll_live(&mut cast, base);
            assert_eq!(cast.events.len(), 2);
            assert_eq!(app.total_ms, 2000);
            assert_eq!(app.current_ms, current);
            assert_eq!(app.mode, mode);
            assert_eq!(app.visual_anchor_ms, anchor);
            assert_eq!(app.cursor_ms, cursor);
            assert_eq!(app.crop_cursor, crop_cursor);
            assert_eq!(app.replay.applied, applied);
            assert!(!app.playing);
            let _ = std::fs::remove_file(&path);
        }
    }

    #[test]
    fn live_tail_reseeks_when_appended_event_is_at_or_before_current() {
        let path = live_file("live_reseek", "[1.0, \"o\", \"A\"]\n");
        let (mut cast, mut app) = open_live_app(&path);
        let base = Instant::now();
        press(&mut app, &mut cast, KeyCodeLike::Char('G'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        assert_eq!(app.mode, Mode::Visual);
        assert_eq!(app.current_ms, 1000);

        // 同时间戳事件 <= current:不追尾跳转但重放 seek 更新当前帧
        append_live(&path, b"[0, \"o\", \"B\"]\n");
        app.poll_live(&mut cast, base);
        assert_eq!(cast.events.len(), 2);
        assert_eq!(app.total_ms, 1000);
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.cursor_ms, 1000);
        assert_eq!(app.replay.applied, 2);
        assert!(vt_text(&app)[0].contains("AB"));

        // 纯未来事件不重放,屏幕保持不变
        append_live(&path, b"[1.0, \"o\", \"C\"]\n");
        app.poll_live(&mut cast, live_time(base, 300));
        assert_eq!(cast.events.len(), 3);
        assert_eq!(app.total_ms, 2000);
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.cursor_ms, 1000);
        assert_eq!(app.replay.applied, 2);
        assert!(vt_text(&app)[0].contains("AB"));
        assert!(!vt_text(&app)[0].contains('C'));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn live_tail_rejects_growth_on_non_clean_tabs() {
        for case in 0..4 {
            let path = live_file(
                &format!("live_non_clean_{}", case),
                "[1.0, \"o\", \"A\"]\n",
            );
            let (mut cast, mut app) = open_live_app(&path);
            let base = Instant::now();
            press(&mut app, &mut cast, KeyCodeLike::Char('G'));
            let events_before = cast.events.clone();
            let current_before = app.current_ms;
            match case {
                0 => app.dirty = true,
                1 => app.gaps = vec![(0, 100)],
                2 => app.undo_stack.push(UndoState {
                    events: Vec::new(),
                    gaps: Vec::new(),
                }),
                _ => app.redo_stack.push(UndoState {
                    events: Vec::new(),
                    gaps: Vec::new(),
                }),
            }
            append_live(&path, b"[1.0, \"o\", \"B\"]\n");
            app.poll_live(&mut cast, base);
            assert_eq!(cast.events, events_before);
            assert_eq!(app.current_ms, current_before);
            assert_eq!(app.gaps, if case == 1 { vec![(0, 100)] } else { Vec::new() });
            let live = app.live.as_ref().unwrap();
            assert!(live.disabled);
            assert_eq!(live.last_error.as_deref(), Some("edited tab"));
            assert_eq!(
                app.status_message.as_deref(),
                Some("live paused: edited tab")
            );
            assert!(app.message.is_none());

            // 已禁用后不再读取或重复提示
            app.status_message = None;
            append_live(&path, b"[1.0, \"o\", \"C\"]\n");
            app.poll_live(&mut cast, live_time(base, 300));
            assert_eq!(cast.events, events_before);
            assert!(app.status_message.is_none());
            assert!(app.message.is_none());
            let _ = std::fs::remove_file(&path);
        }

        // crop、speed、register、HUD 不影响 live 资格
        let path = live_file("live_clean_periph", "[1.0, \"o\", \"A\"]\n");
        let (mut cast, mut app) = open_live_app(&path);
        let base = Instant::now();
        press(&mut app, &mut cast, KeyCodeLike::Char('G'));
        let crop = CellRect {
            col: 0,
            row: 0,
            cols: 2,
            rows: 2,
        };
        app.crop_rect = Some(crop);
        app.playback_speed = 2.0;
        app.register = Some(crate::cut::Segment {
            duration_ms: 0,
            start_state: crate::cut::FrameState {
                cols: 10,
                rows: 3,
                dump: String::new(),
            },
            end_state: crate::cut::FrameState {
                cols: 10,
                rows: 3,
                dump: String::new(),
            },
            events: Vec::new(),
        });
        app.hud_enabled = true;
        app.hud_stats = Some(Vec::new());
        append_live(&path, b"[1.0, \"o\", \"B\"]\n");
        app.poll_live(&mut cast, base);
        assert_eq!(cast.events.len(), 2);
        assert!(!app.live.as_ref().unwrap().disabled);
        assert_eq!(app.current_ms, 2000);
        assert_eq!(app.crop_rect, Some(crop));
        assert_eq!(app.playback_speed, 2.0);
        assert!(app.register.is_some());
        assert!(app.hud_enabled);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn live_tail_invalidates_derived_state_and_disables_cache() {
        let path = live_file("live_invalidate", "[1.0, \"o\", \"A\"]\n");
        let (mut cast, mut app) = open_live_app(&path);
        let base = Instant::now();
        press(&mut app, &mut cast, KeyCodeLike::Char('G'));
        app.last_pattern = Some("A".to_string());
        app.search_state = Some(SearchState { hits: vec![1000] });
        app.hud_stats = Some(Vec::new());
        let _ = app.ensure_index(&cast).unwrap();
        assert!(app.timeline_index.is_some());
        assert!(!app.cache_allowed);

        append_live(&path, b"[1.0, \"o\", \"B\"]\n");
        app.poll_live(&mut cast, base);
        assert!(app.timeline_index.is_none());
        assert!(app.hud_stats.is_none());
        assert!(app.search_state.is_none());
        assert_eq!(app.last_pattern.as_deref(), Some("A"));
        assert!(!app.cache_allowed);
        assert!(!app.live.as_ref().unwrap().disabled);

        let index = app.ensure_index(&cast).unwrap();
        assert!(!index.change_times.is_empty());
        assert!(app.timeline_index.is_some());
        assert!(!app.cache_allowed);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn live_tail_throttles_and_defers_partial_utf8_tail() {
        let path = live_file("live_poll", "[1.0, \"o\", \"A\"]\n");
        let (mut cast, mut app) = open_live_app(&path);
        let base = Instant::now();
        app.poll_live(&mut cast, base);
        assert_eq!(app.live.as_ref().unwrap().last_check, Some(base));
        let initial_len = app.live.as_ref().unwrap().offset;

        let line = b"[0.5, \"o\", \"\xe4\xb8\xad\"]\n";
        let split = line.iter().position(|&b| b == 0xe4).unwrap() + 1;
        append_live(&path, &line[..split]);

        // 200ms 节流内不读文件
        app.poll_live(&mut cast, live_time(base, 100));
        assert_eq!(app.live.as_ref().unwrap().last_check, Some(base));
        assert_eq!(cast.events.len(), 1);

        // 节流后读取不完整尾行,但不消费也不报错
        app.poll_live(&mut cast, live_time(base, 200));
        assert_eq!(cast.events.len(), 1);
        assert_eq!(app.live.as_ref().unwrap().offset, initial_len);
        assert!(app.message.is_none());

        // 补齐多字节字符与换行后整行解析一次
        append_live(&path, &line[split..]);
        app.poll_live(&mut cast, live_time(base, 400));
        assert_eq!(cast.events.len(), 2);
        assert_eq!(cast.events[1].data.as_ref(), "中");
        assert_eq!(app.total_ms, 1500);
        assert!(app.message.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn live_tail_parse_error_disables_once_without_partial_apply() {
        let path = live_file("live_parse_err", "[1.0, \"o\", \"A\"]\n");
        let (mut cast, mut app) = open_live_app(&path);
        let base = Instant::now();
        press(&mut app, &mut cast, KeyCodeLike::Char('G'));
        let events_before = cast.events.clone();
        let offset_before = app.live.as_ref().unwrap().offset;

        append_live(
            &path,
            b"[0.5, \"o\", \"B\"]\nnot json\n[0.5, \"o\", \"C\"]\n",
        );
        app.poll_live(&mut cast, base);
        assert_eq!(cast.events, events_before);
        assert_eq!(app.total_ms, 1000);
        assert_eq!(app.live.as_ref().unwrap().offset, offset_before);
        assert!(app.live.as_ref().unwrap().disabled);
        let message = app.message.clone().unwrap();
        assert!(message.starts_with("live reload failed: line 4:"), "{}", message);

        app.message = None;
        append_live(&path, b"[0.5, \"o\", \"D\"]\n");
        app.poll_live(&mut cast, live_time(base, 300));
        assert_eq!(cast.events, events_before);
        assert!(app.message.is_none());
        assert!(app.live.as_ref().unwrap().disabled);
        let _ = std::fs::remove_file(&path);

        // 无换行的非法尾行先延迟,出现换行后才整批失败并禁用
        let path = live_file("live_parse_err_tail", "[1.0, \"o\", \"A\"]\n");
        let (mut cast, mut app) = open_live_app(&path);
        let base = Instant::now();
        append_live(&path, b"bad");
        app.poll_live(&mut cast, base);
        assert_eq!(cast.events.len(), 1);
        assert!(!app.live.as_ref().unwrap().disabled);
        assert!(app.message.is_none());
        append_live(&path, b"\n");
        app.poll_live(&mut cast, live_time(base, 300));
        assert_eq!(cast.events.len(), 1);
        assert!(app.live.as_ref().unwrap().disabled);
        let message = app.message.clone().unwrap();
        assert!(message.starts_with("live reload failed: line 3:"), "{}", message);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn live_tail_completes_initial_recovered_tail_once() {
        let path = temp_path("live_recover_init").with_extension("cast");
        let prefix = format!("{}\n[0.5, \"o\", \"A\"]\n", live_header());
        let tail = "[1.0, \"o\", \"B";
        std::fs::write(&path, format!("{}{}", prefix, tail)).unwrap();
        let (mut cast, mut app) = open_live_app(&path);
        assert_eq!(cast.events.len(), 1);
        assert!(cast.recovered.is_some());
        assert!(app
            .status_message
            .as_deref()
            .unwrap_or("")
            .starts_with("recovered:"));
        let base = Instant::now();
        press(&mut app, &mut cast, KeyCodeLike::Char('G'));
        assert_eq!(app.current_ms, 500);

        append_live(&path, b"\"]\n[0, \"x\", \"0\"]\n");
        app.poll_live(&mut cast, base);
        let data: Vec<&str> = cast.events.iter().map(|e| e.data.as_ref()).collect();
        assert_eq!(data, vec!["A", "B", "0"]);
        assert_eq!(data.iter().filter(|&&d| d == "B").count(), 1);
        assert_eq!(cast.events[1].t_ms, 1500);
        assert_eq!(app.total_ms, 1500);
        assert_eq!(app.current_ms, 1500);
        assert!(cast.recovered.is_none());
        assert!(app.message.is_none());
        let _ = std::fs::remove_file(&path);

        // 初始末尾事件无换行:后续补上的换行作为该行终止符而非空行
        let path = temp_path("live_no_nl_cont").with_extension("cast");
        std::fs::write(
            &path,
            format!("{}\n[0.5, \"o\", \"A\"]", live_header()),
        )
        .unwrap();
        let (mut cast, mut app) = open_live_app(&path);
        let base = Instant::now();
        press(&mut app, &mut cast, KeyCodeLike::Char('G'));
        append_live(&path, b"\n[0.5, \"o\", \"B\"]\n");
        app.poll_live(&mut cast, base);
        assert_eq!(cast.events.len(), 2);
        assert_eq!(cast.events[1].data.as_ref(), "B");
        assert_eq!(app.total_ms, 1000);
        assert_eq!(app.current_ms, 1000);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn live_tail_clean_rewrite_reloads_and_non_clean_stops() {
        // 截断/缩短:干净 tab 完整重载并 clamp current
        let path = live_file(
            "live_truncate",
            "[1.0, \"o\", \"A\"]\n[1.0, \"o\", \"B\"]\n",
        );
        let (mut cast, mut app) = open_live_app(&path);
        let base = Instant::now();
        press(&mut app, &mut cast, KeyCodeLike::Char('G'));
        assert_eq!(app.current_ms, 2000);
        std::fs::write(
            &path,
            format!("{}\n[0.5, \"o\", \"C\"]\n", live_header()),
        )
        .unwrap();
        app.poll_live(&mut cast, base);
        assert_eq!(cast.events.len(), 1);
        assert_eq!(cast.events[0].data.as_ref(), "C");
        assert_eq!(app.total_ms, 500);
        assert_eq!(app.current_ms, 500);
        assert!(!app.live.as_ref().unwrap().disabled);
        let _ = std::fs::remove_file(&path);

        // 同大小重写(相同 header 与长度,内容不同)
        let text1 = format!("{}\n[1.0, \"o\", \"AAAA\"]\n", live_header());
        let text2 = format!("{}\n[1.0, \"o\", \"BBBB\"]\n", live_header());
        assert_eq!(text1.len(), text2.len());
        let path = temp_path("live_same_size").with_extension("cast");
        std::fs::write(&path, &text1).unwrap();
        let (mut cast, mut app) = open_live_app(&path);
        let base = Instant::now();
        std::fs::write(&path, &text2).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(std::time::SystemTime::now() + Duration::from_secs(5))
            .unwrap();
        app.poll_live(&mut cast, base);
        assert_eq!(cast.events.len(), 1);
        assert_eq!(cast.events[0].data.as_ref(), "BBBB");
        assert_eq!(app.total_ms, 1000);
        assert!(!app.live.as_ref().unwrap().disabled);
        let _ = std::fs::remove_file(&path);

        // rename 替换 inode 变化
        let path = live_file("live_inode", "[1.0, \"o\", \"A\"]\n");
        let (mut cast, mut app) = open_live_app(&path);
        let base = Instant::now();
        let replacement = path.with_extension("new.cast");
        std::fs::write(
            &replacement,
            format!("{}\n[0.5, \"o\", \"R\"]\n", live_header()),
        )
        .unwrap();
        std::fs::rename(&replacement, &path).unwrap();
        app.poll_live(&mut cast, base);
        assert_eq!(cast.events.len(), 1);
        assert_eq!(cast.events[0].data.as_ref(), "R");
        assert_eq!(app.total_ms, 500);
        assert!(!app.live.as_ref().unwrap().disabled);
        let _ = std::fs::remove_file(&path);

        // 非干净 tab 外部重写:停止 live 并保留内存内容
        let path = live_file("live_dirty_rewrite", "[1.0, \"o\", \"A\"]\n");
        let (mut cast, mut app) = open_live_app(&path);
        let base = Instant::now();
        press(&mut app, &mut cast, KeyCodeLike::Char('G'));
        let events_before = cast.events.clone();
        app.dirty = true;
        std::fs::write(
            &path,
            format!("{}\n[0.5, \"o\", \"C\"]\n", live_header()),
        )
        .unwrap();
        app.poll_live(&mut cast, base);
        assert_eq!(cast.events, events_before);
        assert_eq!(app.total_ms, 1000);
        assert!(app.live.as_ref().unwrap().disabled);
        assert_eq!(
            app.status_message.as_deref(),
            Some("live paused: edited tab")
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn live_tail_write_as_keeps_original_binding_path() {
        let path_a = live_file("live_write_a", "[1.0, \"o\", \"A\"]\n");
        let path_b = temp_path("live_write_b").with_extension("cast");
        let (mut cast, mut app) = open_live_app(&path_a);
        let base = Instant::now();
        run_command(
            &mut app,
            &mut cast,
            &format!("w {}", path_b.display()),
        );
        assert_eq!(cast.path, path_b);
        assert_eq!(app.live.as_ref().unwrap().path, path_a);

        // 写到其他路径后追加 B 不应被跟随
        append_live(&path_b, b"[1.0, \"o\", \"X\"]\n");
        app.poll_live(&mut cast, base);
        assert_eq!(cast.events.len(), 1);

        // 原绑定路径 A 的增长仍然跟随
        append_live(&path_a, b"[1.0, \"o\", \"Y\"]\n");
        app.poll_live(&mut cast, live_time(base, 300));
        assert_eq!(cast.events.len(), 2);
        assert_eq!(cast.events[1].data.as_ref(), "Y");
        assert_eq!(cast.path, path_b);
        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
    }

    #[test]
    fn live_tail_tab_switch_isolates_state_and_catches_up_immediately() {
        let path_a = live_file("live_tab_a", "[1.0, \"o\", \"A\"]\n");
        let path_b = live_file("live_tab_b", "[1.0, \"o\", \"B\"]\n");
        let (mut cast, seed_a) = Cast::load_live(&path_a).unwrap();
        let (cast_b, seed_b) = Cast::load_live(&path_b).unwrap();
        let mut app = App::with_config_seed(&cast, Config::default(), Some(seed_a));
        app.add_parked_tab_live(cast_b, Some(seed_b));
        let base = Instant::now();
        app.poll_live(&mut cast, base);
        assert_eq!(cast.events[0].data.as_ref(), "A");

        // 切到 B 后不等待 200ms 节流立即检查
        append_live(&path_b, b"[1.0, \"o\", \"B2\"]\n");
        press(&mut app, &mut cast, KeyCodeLike::CtrlN);
        assert_eq!(app.tab_index(), 1);
        assert_eq!(cast.events[0].data.as_ref(), "B");
        app.poll_live(&mut cast, live_time(base, 1));
        assert_eq!(cast.events.len(), 2);
        assert_eq!(cast.events[1].data.as_ref(), "B2");

        // 隐藏期间 A 增长不被后台读取
        append_live(&path_a, b"[1.0, \"o\", \"A2\"]\n");
        app.poll_live(&mut cast, live_time(base, 2));
        press(&mut app, &mut cast, KeyCodeLike::CtrlP);
        assert_eq!(app.tab_index(), 0);
        assert_eq!(cast.events.len(), 1);

        // A 上次检查在 base,切回后不等节流立即追平
        app.poll_live(&mut cast, live_time(base, 3));
        assert_eq!(cast.events.len(), 2);
        assert_eq!(cast.events[1].data.as_ref(), "A2");

        // 关闭 B 后删除其文件,不再有来自已关闭 tab 的读取/错误
        press(&mut app, &mut cast, KeyCodeLike::CtrlN);
        assert_eq!(app.tab_index(), 1);
        press(&mut app, &mut cast, KeyCodeLike::CtrlW);
        assert_eq!(app.tab_count(), 1);
        let _ = std::fs::remove_file(&path_b);
        append_live(&path_a, b"[0, \"o\", \"A3\"]\n");
        app.poll_live(&mut cast, live_time(base, 500));
        assert_eq!(cast.events.len(), 3);
        assert!(app.message.is_none());
        let _ = std::fs::remove_file(&path_a);
    }

    #[test]
    fn live_tail_stat_failure_disables_once_and_scratch_is_not_live() {
        let path = live_file("live_stat_fail", "[1.0, \"o\", \"A\"]\n");
        let (mut cast, mut app) = open_live_app(&path);
        let base = Instant::now();
        std::fs::remove_file(&path).unwrap();
        app.poll_live(&mut cast, base);
        assert!(app.live.as_ref().unwrap().disabled);
        assert_eq!(
            app.message.as_deref(),
            Some("live stopped: cannot stat file")
        );
        assert_eq!(cast.events.len(), 1);
        app.message = None;
        app.poll_live(&mut cast, live_time(base, 300));
        assert!(app.message.is_none());
        assert!(app.live.as_ref().unwrap().disabled);

        let mut scratch = Cast::scratch(PathBuf::new());
        let mut scratch_app = App::new(&scratch);
        scratch_app.poll_live(&mut scratch, base);
        assert!(scratch_app.live.is_none());
        assert!(scratch_app.message.is_none());
        assert!(scratch_app.status_message.is_none());
    }

    #[test]
    fn live_tail_appends_clean_tab_during_export_without_cancelling() {
        let dir = temp_path("live_export");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rec.cast");
        std::fs::write(
            &path,
            format!("{}\n[1.0, \"o\", \"A\"]\n", live_header()),
        )
        .unwrap();
        let (mut cast, seed) = Cast::load_live(&path).unwrap();
        let mut app = App::with_config_seed(&cast, Config::default(), Some(seed));
        app.set_viewport(80, 24);
        let out = dir.join("frame.png");
        app.start_export_frame(&cast, out.clone(), None, None);
        assert!(app.export_task.is_some());
        assert!(app.read_only);

        let base = Instant::now();
        append_live(&path, b"[1.0, \"o\", \"B\"]\n");
        app.poll_live(&mut cast, base);
        assert_eq!(cast.events.len(), 2);
        assert!(app.export_task.is_some());
        assert!(app.read_only);
        wait_export(&mut app);
        assert!(out.exists());
        assert!(app
            .status_message
            .as_deref()
            .unwrap_or("")
            .starts_with("exported"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
