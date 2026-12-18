mod app;
mod cast;
mod cut;
mod render;
mod replay;
mod search;
mod verbs;

use app::{App, KeyCodeLike};
use cast::Cast;
use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::execute;
use render::Renderer;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<TerminalGuard> {
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen, Hide)?;
        Ok(TerminalGuard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

fn restore_terminal() {
    // 恢复顺序不重要,失败时尽量继续恢复其他状态
    let _ = disable_raw_mode();
    let mut out = io::stdout();
    let _ = execute!(out, LeaveAlternateScreen, Show);
    let _ = out.flush();
}

fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        prev(info);
    }));
}

fn key_to_like(key: crossterm::event::KeyEvent) -> KeyCodeLike {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') | KeyCode::Char('C') => KeyCodeLike::CtrlC,
            KeyCode::Char('r') | KeyCode::Char('R') => KeyCodeLike::CtrlR,
            _ => KeyCodeLike::Other,
        };
    }
    match key.code {
        KeyCode::Char(c) if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
            KeyCodeLike::Char(c)
        }
        KeyCode::Enter => KeyCodeLike::Enter,
        KeyCode::Esc => KeyCodeLike::Esc,
        KeyCode::Backspace => KeyCodeLike::Backspace,
        _ => KeyCodeLike::Other,
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 2 {
        match args[1].as_str() {
            "--version" | "-V" => {
                println!("asciinema-vim {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--help" | "-h" => {
                println!("usage: asciinema-vim <file.cast>");
                return Ok(());
            }
            _ => {}
        }
    }
    if args.len() != 2 {
        return Err(format!("usage: {} <file.cast>", args[0]));
    }
    let path = PathBuf::from(&args[1]);
    let mut cast = Cast::load(&path)?;

    install_panic_hook();
    let _guard = TerminalGuard::enter().map_err(|e| format!("terminal setup failed: {}", e))?;

    let mut app = App::new(&cast);
    let mut renderer = Renderer::new();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    // 启动后停在 0 时刻,渲染 Frame(0) 和底栏
    app.replay
        .seek(&cast.events, &cast.header, 0)
        .map_err(|e| format!("replay error: {}", e))?;
    draw(&mut renderer, &mut out, &app, &path)
        .map_err(|e| format!("render error: {}", e))?;

    loop {
        let now = Instant::now();
        app.tick(&cast, now)
            .map_err(|e| format!("replay error: {}", e))?;

        let mut timeout = Duration::from_millis(33);
        if let Some(delay) = app.next_event_delay(&cast, Instant::now()) {
            timeout = timeout.min(delay);
        }

        if event::poll(timeout).map_err(|e| format!("event poll error: {}", e))? {
            match event::read().map_err(|e| format!("event read error: {}", e))? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    let like = key_to_like(key);
                    let action = app
                        .handle_key(&mut cast, like, Instant::now())
                        .map_err(|e| format!("replay error: {}", e))?;
                    if matches!(action, app::Action::Quit) {
                        break;
                    }
                }
                Event::Resize(_, _) => {}
                _ => {}
            }
        }

        app.tick(&cast, Instant::now())
            .map_err(|e| format!("replay error: {}", e))?;
        draw(&mut renderer, &mut out, &app, &path)
            .map_err(|e| format!("render error: {}", e))?;
    }

    Ok(())
}

fn draw<W: Write>(
    renderer: &mut Renderer,
    out: &mut W,
    app: &App,
    path: &PathBuf,
) -> io::Result<()> {
    let (host_cols, host_rows) = crossterm::terminal::size()?;
    let command = if app.mode == app::Mode::Command {
        Some(app.command.as_str())
    } else {
        None
    };
    let search = if app.mode == app::Mode::Search {
        Some(app.search_input.as_str())
    } else {
        None
    };
    let search_info = app.search_indicator();
    let visual = app.visual_range();
    let message = app.message.as_deref();
    renderer.render(
        out,
        &app.replay.vt,
        host_cols as usize,
        host_rows as usize,
        path,
        app.gap_label(),
        app.current_ms,
        app.total_ms,
        command,
        search,
        search_info,
        app.pending_count,
        visual,
        message,
    )?;
    out.flush()
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {}", msg);
            ExitCode::FAILURE
        }
    }
}
