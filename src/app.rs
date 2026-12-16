use crate::cast::{Cast, Event};
use crate::cut;
use crate::replay::Replay;
use std::time::Instant;

const MIN_GAP_MS: i64 = 10;
const MAX_GAP_MS: i64 = 3_600_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Visual,
    // 命令行模式,输入 : 进入
    Command,
}

pub enum Action {
    Continue,
    Quit,
}

#[derive(Debug, Clone)]
pub struct UndoState {
    pub events: Vec<Event>,
}

pub struct App {
    pub mode: Mode,
    pub command: String,
    pub playing: bool,
    pub current_ms: i64,
    pub total_ms: i64,
    pub gap_ms: i64,
    // 播放锚点:开始播放时的位置与对应的单调时钟
    pub play_anchor_ms: i64,
    pub anchor_instant: Option<Instant>,
    // visual 选区端点
    pub visual_anchor_ms: i64,
    pub cursor_ms: i64,
    pub replay: Replay,
    pub undo_stack: Vec<UndoState>,
    pub redo_stack: Vec<UndoState>,
    // 底栏临时消息,下一次按键后清除
    pub message: Option<String>,
    pub exit: bool,
}

impl App {
    pub fn new(cast: &Cast) -> App {
        App {
            mode: Mode::Normal,
            command: String::new(),
            playing: false,
            current_ms: 0,
            total_ms: cast.total_ms(),
            gap_ms: 1000,
            play_anchor_ms: 0,
            anchor_instant: None,
            visual_anchor_ms: 0,
            cursor_ms: 0,
            replay: Replay::new(cast),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            message: None,
            exit: false,
        }
    }

    fn seek_to(&mut self, cast: &Cast, t_ms: i64, now: Instant) -> Result<(), String> {
        self.current_ms = t_ms.clamp(0, self.total_ms);
        self.replay
            .seek(&cast.events, &cast.header, self.current_ms)?;
        if self.playing {
            // 播放中跳转后以新位置重新设置锚点
            self.play_anchor_ms = self.current_ms;
            self.anchor_instant = Some(now);
        }
        Ok(())
    }

    fn cut(&mut self, cast: &mut Cast) -> Result<(), String> {
        let s = self.visual_anchor_ms.min(self.cursor_ms);
        let e = self.visual_anchor_ms.max(self.cursor_ms);
        if s == e {
            // 空选区不改变任何内容,保持 visual 模式
            return Ok(());
        }

        // 修改事件前先独立计算剪切两端的帧状态
        let state_s = cut::frame_state(cast, s)?;
        let state_e = cut::frame_state(cast, e)?;
        let new_events = cut::compute_cut_events(cast, s, e, &state_s, &state_e);

        self.undo_stack.push(UndoState {
            events: cast.events.clone(),
        });
        self.redo_stack.clear();
        cast.events = new_events;

        self.total_ms = cast.total_ms();
        self.current_ms = s.min(self.total_ms);
        self.mode = Mode::Normal;
        self.replay.reset(&cast.header);
        self.replay
            .seek(&cast.events, &cast.header, self.current_ms)?;
        Ok(())
    }

    fn restore_history(
        &mut self,
        cast: &mut Cast,
        events: Vec<Event>,
        now: Instant,
    ) -> Result<(), String> {
        cast.events = events;
        self.total_ms = cast.total_ms();
        self.current_ms = self.current_ms.min(self.total_ms);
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
            self.redo_stack.push(UndoState {
                events: cast.events.clone(),
            });
            self.restore_history(cast, state.events, now)?;
        }
        Ok(())
    }

    fn redo(&mut self, cast: &mut Cast, now: Instant) -> Result<(), String> {
        if let Some(state) = self.redo_stack.pop() {
            self.undo_stack.push(UndoState {
                events: cast.events.clone(),
            });
            self.restore_history(cast, state.events, now)?;
        }
        Ok(())
    }

    // 播放倍率与跳转步长同步:gap 1000ms 对应 1x
    pub fn speed(&self) -> f64 {
        self.gap_ms as f64 / 1000.0
    }

    fn progress_ms(&self, now: Instant) -> i64 {
        let anchor = self.anchor_instant.unwrap_or(now);
        let elapsed_ms = now.duration_since(anchor).as_millis() as f64;
        self.play_anchor_ms + (elapsed_ms * self.speed()).floor() as i64
    }

    fn adjust_gap(&mut self, key: char, now: Instant) {
        if self.playing {
            // 变速前先把当前位置重新锚定,避免按旧倍率累计的时间产生跳变
            self.current_ms = self.progress_ms(now).min(self.total_ms);
            self.play_anchor_ms = self.current_ms;
            self.anchor_instant = Some(now);
        }
        match key {
            'j' => {
                self.gap_ms = (self.gap_ms / 2).max(MIN_GAP_MS);
            }
            'k' => {
                self.gap_ms = self.gap_ms.saturating_mul(2).min(MAX_GAP_MS);
            }
            _ => {}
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
                self.replay
                    .seek(&cast.events, &cast.header, 0)?;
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
        self.replay
            .seek(&cast.events, &cast.header, target_ms)?;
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
            let remaining = (next.t_ms - current) as f64 / self.speed();
            Some(std::time::Duration::from_millis(remaining.ceil() as u64))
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
        if code == KeyCodeLike::CtrlC {
            self.exit = true;
            return Ok(Action::Quit);
        }

        match self.mode {
            Mode::Command => self.handle_command_key(cast, code),
            Mode::Visual => self.handle_visual_key(cast, code, now),
            Mode::Normal => self.handle_normal_key(cast, code, now),
        }
    }

    fn handle_command_key(&mut self, cast: &Cast, code: KeyCodeLike) -> Result<Action, String> {
        match code {
            KeyCodeLike::Enter => {
                let cmd = self.command.trim().to_string();
                self.command.clear();
                self.mode = Mode::Normal;
                match cmd.as_str() {
                    "q" => {
                        self.exit = true;
                        return Ok(Action::Quit);
                    }
                    "w" => {
                        if let Err(e) = cast.save() {
                            self.message = Some(e);
                        }
                    }
                    "wq" => match cast.save() {
                        Ok(()) => {
                            self.exit = true;
                            return Ok(Action::Quit);
                        }
                        Err(e) => self.message = Some(e),
                    },
                    _ => self.message = Some("unknown command".to_string()),
                }
            }
            KeyCodeLike::Esc => {
                self.command.clear();
                self.mode = Mode::Normal;
            }
            KeyCodeLike::Backspace => {
                self.command.pop();
            }
            KeyCodeLike::Char(c) => {
                // 命令行只接受 ASCII 可见字符
                if c.is_ascii_graphic() || c == ' ' {
                    self.command.push(c);
                }
            }
            _ => {}
        }
        Ok(Action::Continue)
    }

    fn handle_visual_key(
        &mut self,
        cast: &mut Cast,
        code: KeyCodeLike,
        now: Instant,
    ) -> Result<Action, String> {
        match code {
            KeyCodeLike::Char('h') => {
                let target = (self.cursor_ms - self.gap_ms).clamp(0, self.total_ms);
                self.cursor_ms = target;
                self.seek_to(cast, target, now)?;
            }
            KeyCodeLike::Char('l') => {
                let target = (self.cursor_ms + self.gap_ms).clamp(0, self.total_ms);
                self.cursor_ms = target;
                self.seek_to(cast, target, now)?;
            }
            KeyCodeLike::Char('j') | KeyCodeLike::Char('k') => {
                if let KeyCodeLike::Char(c) = code {
                    self.adjust_gap(c, now);
                }
            }
            KeyCodeLike::Char('d') => {
                self.cut(cast)?;
            }
            KeyCodeLike::Esc | KeyCodeLike::Char('v') => {
                self.current_ms = self.cursor_ms;
                self.mode = Mode::Normal;
            }
            // 其余按键(空格、: 等)在 visual 下忽略
            _ => {}
        }
        Ok(Action::Continue)
    }

    fn handle_normal_key(
        &mut self,
        cast: &mut Cast,
        code: KeyCodeLike,
        now: Instant,
    ) -> Result<Action, String> {
        match code {
            KeyCodeLike::Char(':') => {
                self.command.clear();
                self.mode = Mode::Command;
            }
            KeyCodeLike::Char('q') => {
                self.exit = true;
                return Ok(Action::Quit);
            }
            KeyCodeLike::Char(' ') => {
                self.toggle_play(cast, now)?;
            }
            KeyCodeLike::Char('h') => {
                let target = (self.current_ms - self.gap_ms).clamp(0, self.total_ms);
                self.seek_to(cast, target, now)?;
            }
            KeyCodeLike::Char('l') => {
                let target = (self.current_ms + self.gap_ms).clamp(0, self.total_ms);
                self.seek_to(cast, target, now)?;
            }
            KeyCodeLike::Char('j') | KeyCodeLike::Char('k') => {
                if let KeyCodeLike::Char(c) = code {
                    self.adjust_gap(c, now);
                }
            }
            KeyCodeLike::Char('v') => {
                // 进入 visual 前先暂停
                if self.playing {
                    self.playing = false;
                    self.anchor_instant = None;
                }
                self.visual_anchor_ms = self.current_ms;
                self.cursor_ms = self.current_ms;
                self.mode = Mode::Visual;
            }
            KeyCodeLike::Char('u') => {
                self.undo(cast, now)?;
            }
            KeyCodeLike::CtrlR => {
                self.redo(cast, now)?;
            }
            _ => {}
        }
        Ok(Action::Continue)
    }

    pub fn visual_range(&self) -> Option<(i64, i64, i64)> {
        if self.mode == Mode::Visual {
            let start = self.visual_anchor_ms.min(self.cursor_ms);
            let end = self.visual_anchor_ms.max(self.cursor_ms);
            Some((start, end, self.cursor_ms))
        } else {
            None
        }
    }
}

// 抽象按键,便于单元测试不依赖 crossterm 事件类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCodeLike {
    Char(char),
    CtrlC,
    CtrlR,
    Enter,
    Esc,
    Backspace,
    Other,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cast::Cast;
    use std::path::Path;

    fn sample_cast() -> Cast {
        let text = "{\"version\":3,\"term\":{\"cols\":80,\"rows\":20}}\n[1.0, \"o\", \"a\"]\n[4.0, \"o\", \"b\"]\n";
        Cast::parse(Path::new("x.cast"), text).unwrap()
    }

    fn press(app: &mut App, cast: &mut Cast, like: KeyCodeLike) -> Action {
        app.handle_key(cast, like, Instant::now()).unwrap()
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
    fn j_k_adjust_gap_with_limits() {
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        assert_eq!(app.gap_ms, 1000);

        press(&mut app, &mut cast, KeyCodeLike::Char('j'));
        assert_eq!(app.gap_ms, 500);
        press(&mut app, &mut cast, KeyCodeLike::Char('j'));
        assert_eq!(app.gap_ms, 250);

        for _ in 0..20 {
            press(&mut app, &mut cast, KeyCodeLike::Char('j'));
        }
        assert_eq!(app.gap_ms, 10);

        for _ in 0..40 {
            press(&mut app, &mut cast, KeyCodeLike::Char('k'));
        }
        assert_eq!(app.gap_ms, 3_600_000);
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

        // visual 下空格与 : 被忽略
        press(&mut app, &mut cast, KeyCodeLike::Char(' '));
        assert!(!app.playing);
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        assert_eq!(app.mode, Mode::Visual);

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
    fn playback_speed_follows_gap() {
        use std::time::Duration;
        let mut cast = sample_cast();
        let mut app = App::new(&cast);
        let t0 = Instant::now();
        app.handle_key(&mut cast, KeyCodeLike::Char(' '), t0)
            .unwrap();
        assert!(app.playing);
        assert_eq!(app.speed(), 1.0);

        app.tick(&cast, t0 + Duration::from_millis(500))
            .unwrap();
        assert_eq!(app.current_ms, 500);

        // k 使 gap 翻倍,播放倍率同步变为 2x,并从当前时间连续推进
        app.handle_key(&mut cast, KeyCodeLike::Char('k'), t0 + Duration::from_millis(500))
            .unwrap();
        assert_eq!(app.gap_ms, 2000);
        assert_eq!(app.speed(), 2.0);
        assert_eq!(app.current_ms, 500);
        app.tick(&cast, t0 + Duration::from_millis(1000))
            .unwrap();
        assert_eq!(app.current_ms, 1500);

        // j 使 gap 减半,播放倍率回到 1x
        app.handle_key(&mut cast, KeyCodeLike::Char('j'), t0 + Duration::from_millis(1000))
            .unwrap();
        assert_eq!(app.gap_ms, 1000);
        assert_eq!(app.speed(), 1.0);
        app.tick(&cast, t0 + Duration::from_millis(1500))
            .unwrap();
        assert_eq!(app.current_ms, 2000);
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
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));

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
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));

        assert_eq!(app.mode, Mode::Visual);
        assert_eq!(cast.events, original_events);
        assert_eq!(app.total_ms, 2000);
        assert!(app.undo_stack.is_empty());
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
    fn cut_rebuilds_snapshots_and_seek_matches_fresh() {
        let mut cast = timeline_cast();
        let mut app = App::new(&cast);
        // 先触发一次旧时间线的快照构建
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('h'));
        assert!(!app.replay.snapshots.is_empty());

        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));
        assert_eq!(app.total_ms, 1000);

        // 剪切后快照来自新时间线,任意时间点帧与从头回放一致
        for t in [0, 500, 1000] {
            app.current_ms = t;
            app.replay
                .seek(&cast.events, &cast.header, t)
                .unwrap();
            let mut fresh = Replay::new(&cast);
            fresh.seek(&cast.events, &cast.header, t).unwrap();
            assert_eq!(app.replay.vt.dump(), fresh.vt.dump());
            assert_eq!(app.replay.vt.size(), fresh.vt.size());
            assert_eq!(app.replay.vt.cursor(), fresh.vt.cursor());
        }
        assert!(app
            .replay
            .snapshots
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
        std::fs::write(&path, initial.to_v3_string().unwrap()).unwrap();
        let mut cast = Cast::load(&path).unwrap();
        let original_events = cast.events.clone();
        let mut app = App::new(&cast);

        // 剪切 [1000,2000]
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));
        assert_eq!(app.total_ms, 1000);

        // :w 保存
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        let action = press(&mut app, &mut cast, KeyCodeLike::Enter);
        assert!(matches!(action, Action::Continue));
        assert!(app.message.is_none());
        let saved_events = cast.events.clone();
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

        // u 撤销后再保存,文件恢复原始事件
        press(&mut app, &mut cast, KeyCodeLike::Char('u'));
        assert_eq!(cast.events, original_events);
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        press(&mut app, &mut cast, KeyCodeLike::Char('w'));
        press(&mut app, &mut cast, KeyCodeLike::Enter);
        let reloaded_undo = Cast::load(&path).unwrap();
        assert_eq!(reloaded_undo.events, original_events);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn wq_saves_and_exits_while_q_does_not_write() {
        let path = temp_path("wq.cast");
        let initial = timeline_cast();
        let text = initial.to_v3_string().unwrap();
        std::fs::write(&path, &text).unwrap();
        let mut cast = Cast::load(&path).unwrap();

        // 修改内存后 :q 退出不应写盘
        let mut app = App::new(&cast);
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('v'));
        press(&mut app, &mut cast, KeyCodeLike::Char('l'));
        press(&mut app, &mut cast, KeyCodeLike::Char('d'));
        press(&mut app, &mut cast, KeyCodeLike::Char(':'));
        press(&mut app, &mut cast, KeyCodeLike::Char('q'));
        let action = press(&mut app, &mut cast, KeyCodeLike::Enter);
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
}
