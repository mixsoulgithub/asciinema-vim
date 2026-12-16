use crate::cast::Cast;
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

    fn adjust_gap(&mut self, key: char) {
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
        let anchor = self.anchor_instant.unwrap_or(now);
        let elapsed_ms = now.duration_since(anchor).as_millis() as i64;
        let target_ms = (self.play_anchor_ms + elapsed_ms).min(self.total_ms);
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
        let anchor = self.anchor_instant.unwrap_or(now);
        let elapsed_ms = now.duration_since(anchor).as_millis() as i64;
        let current = (self.play_anchor_ms + elapsed_ms).min(self.total_ms);
        if next.t_ms <= current {
            Some(std::time::Duration::from_millis(0))
        } else {
            Some(std::time::Duration::from_millis((next.t_ms - current) as u64))
        }
    }

    pub fn handle_key(
        &mut self,
        cast: &Cast,
        code: KeyCodeLike,
        now: Instant,
    ) -> Result<Action, String> {
        if code == KeyCodeLike::CtrlC {
            self.exit = true;
            return Ok(Action::Quit);
        }

        match self.mode {
            Mode::Command => self.handle_command_key(code),
            Mode::Visual => self.handle_visual_key(cast, code, now),
            Mode::Normal => self.handle_normal_key(cast, code, now),
        }
    }

    fn handle_command_key(&mut self, code: KeyCodeLike) -> Result<Action, String> {
        match code {
            KeyCodeLike::Enter => {
                let cmd = self.command.trim().to_string();
                self.command.clear();
                self.mode = Mode::Normal;
                if cmd == "q" {
                    self.exit = true;
                    return Ok(Action::Quit);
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
                self.command.push(c);
            }
            _ => {}
        }
        Ok(Action::Continue)
    }

    fn handle_visual_key(
        &mut self,
        cast: &Cast,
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
                    self.adjust_gap(c);
                }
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
        cast: &Cast,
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
                    self.adjust_gap(c);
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

    fn press(app: &mut App, cast: &Cast, like: KeyCodeLike) -> Action {
        app.handle_key(cast, like, Instant::now()).unwrap()
    }

    #[test]
    fn colon_q_enter_quits() {
        let cast = sample_cast();
        let mut app = App::new(&cast);
        assert!(matches!(
            press(&mut app, &cast, KeyCodeLike::Char(':')),
            Action::Continue
        ));
        assert_eq!(app.mode, Mode::Command);
        assert!(matches!(
            press(&mut app, &cast, KeyCodeLike::Char('q')),
            Action::Continue
        ));
        assert!(matches!(
            press(&mut app, &cast, KeyCodeLike::Enter),
            Action::Quit
        ));
        assert!(app.exit);
    }

    #[test]
    fn esc_cancels_command() {
        let cast = sample_cast();
        let mut app = App::new(&cast);
        press(&mut app, &cast, KeyCodeLike::Char(':'));
        press(&mut app, &cast, KeyCodeLike::Char('q'));
        press(&mut app, &cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.command.is_empty());
        assert!(!app.exit);
    }

    #[test]
    fn h_l_seek_and_clamp() {
        let cast = sample_cast();
        let mut app = App::new(&cast);
        assert_eq!(app.total_ms, 5000);
        assert_eq!(app.current_ms, 0);

        press(&mut app, &cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 1000);
        press(&mut app, &cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 2000);
        press(&mut app, &cast, KeyCodeLike::Char('h'));
        assert_eq!(app.current_ms, 1000);

        for _ in 0..10 {
            press(&mut app, &cast, KeyCodeLike::Char('h'));
        }
        assert_eq!(app.current_ms, 0);

        for _ in 0..10 {
            press(&mut app, &cast, KeyCodeLike::Char('l'));
        }
        assert_eq!(app.current_ms, 5000);
    }

    #[test]
    fn j_k_adjust_gap_with_limits() {
        let cast = sample_cast();
        let mut app = App::new(&cast);
        assert_eq!(app.gap_ms, 1000);

        press(&mut app, &cast, KeyCodeLike::Char('j'));
        assert_eq!(app.gap_ms, 500);
        press(&mut app, &cast, KeyCodeLike::Char('j'));
        assert_eq!(app.gap_ms, 250);

        for _ in 0..20 {
            press(&mut app, &cast, KeyCodeLike::Char('j'));
        }
        assert_eq!(app.gap_ms, 10);

        for _ in 0..40 {
            press(&mut app, &cast, KeyCodeLike::Char('k'));
        }
        assert_eq!(app.gap_ms, 3_600_000);
    }

    #[test]
    fn visual_select_and_exit() {
        let cast = sample_cast();
        let mut app = App::new(&cast);
        press(&mut app, &cast, KeyCodeLike::Char('l'));
        assert_eq!(app.current_ms, 1000);

        press(&mut app, &cast, KeyCodeLike::Char('v'));
        assert_eq!(app.mode, Mode::Visual);
        assert_eq!(app.visual_range(), Some((1000, 1000, 1000)));

        press(&mut app, &cast, KeyCodeLike::Char('l'));
        assert_eq!(app.cursor_ms, 2000);
        assert_eq!(app.current_ms, 2000);
        assert_eq!(app.visual_range(), Some((1000, 2000, 2000)));

        press(&mut app, &cast, KeyCodeLike::Char('h'));
        press(&mut app, &cast, KeyCodeLike::Char('h'));
        assert_eq!(app.cursor_ms, 0);
        assert_eq!(app.visual_range(), Some((0, 1000, 0)));

        // visual 下空格与 : 被忽略
        press(&mut app, &cast, KeyCodeLike::Char(' '));
        assert!(!app.playing);
        press(&mut app, &cast, KeyCodeLike::Char(':'));
        assert_eq!(app.mode, Mode::Visual);

        press(&mut app, &cast, KeyCodeLike::Esc);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.current_ms, 0);
        assert_eq!(app.visual_range(), None);
    }

    #[test]
    fn visual_pauses_playback() {
        let cast = sample_cast();
        let mut app = App::new(&cast);
        press(&mut app, &cast, KeyCodeLike::Char(' '));
        assert!(app.playing);
        press(&mut app, &cast, KeyCodeLike::Char('v'));
        assert!(!app.playing);
        assert_eq!(app.mode, Mode::Visual);
    }

    #[test]
    fn seek_while_playing_keeps_playing() {
        let cast = sample_cast();
        let mut app = App::new(&cast);
        press(&mut app, &cast, KeyCodeLike::Char(' '));
        assert!(app.playing);
        press(&mut app, &cast, KeyCodeLike::Char('l'));
        assert!(app.playing);
        assert_eq!(app.current_ms, 1000);
        assert_eq!(app.play_anchor_ms, 1000);
    }
}
