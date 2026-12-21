mod app;
mod cast;
mod changes;
mod complete;
mod config;
mod cut;
mod inspect;
mod media;
mod prompt;
mod render;
mod replay;
mod search;
mod timeline;
mod verbs;

use app::{App, KeyCodeLike};
use cast::Cast;
use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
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
            KeyCode::Char('t') | KeyCode::Char('T') => KeyCodeLike::CtrlT,
            KeyCode::Char('n') | KeyCode::Char('N') => KeyCodeLike::CtrlN,
            KeyCode::Char('p') | KeyCode::Char('P') => KeyCodeLike::CtrlP,
            KeyCode::Char('w') | KeyCode::Char('W') => KeyCodeLike::CtrlW,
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
        KeyCode::Tab => KeyCodeLike::Tab,
        KeyCode::BackTab => KeyCodeLike::BackTab,
        _ => KeyCodeLike::Other,
    }
}

fn run() -> Result<ExitCode, String> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(
        raw_args.first().map(String::as_str),
        Some("inspect") | Some("dump") | Some("diff") | Some("check")
    ) {
        return inspect::run(&raw_args);
    }
    if matches!(
        raw_args.first().map(String::as_str),
        Some("screenshot") | Some("video") | Some("sheet") | Some("doctor")
    ) {
        media::run(&raw_args)?;
        return Ok(ExitCode::SUCCESS);
    }
    let cli = config::parse_cli(&raw_args)?;
    if cli.help {
        println!(
            "usage: asciinema-vim [flags] <file.cast> [file.cast ...]\n       asciinema-vim screenshot <cast> --at <time> -o <out.png|jpg|jpeg|webp> [options]\n       asciinema-vim video <cast> -o <out.mp4|webm|gif> [options]\n       asciinema-vim sheet <cast> -o <out.png|jpg|jpeg|webp> (--at <t>,... | --every <dur>) [options]\n       asciinema-vim doctor [--json]\n       asciinema-vim inspect <cast> [--json] [--frame-gap-ms <MS>]\n       asciinema-vim dump <cast> --at <t>[,<t>...] [--json] [--format json|text|ansi] [--frame-gap-ms <MS>]\n       asciinema-vim diff <cast> --from <t1> --to <t2> [--json] [--limit <N>]\n       asciinema-vim diff <castA> <castB> --at <t> [--json] [--limit <N>]\n       asciinema-vim check <cast> [--json] [--frame-gap-ms <MS>] [--min-fps <F>] [--max-frame-gap-ms <M>] [--max-changed-cells <N>] [--max-to-blank-cells <N>] [--forbid-blank-frames]\n\n  --config <path>       use an explicit config file\n  --no-config           ignore all config files\n  --print-config        print the default config and exit\n  --init-config [path]  write the default config and exit\n  --force               overwrite an existing config with --init-config\n  -V, --version         print version\n  -h, --help            show this help"
        );
        return Ok(ExitCode::SUCCESS);
    }
    if cli.version {
        println!("asciinema-vim {}", env!("CARGO_PKG_VERSION"));
        return Ok(ExitCode::SUCCESS);
    }
    if cli.print_config {
        print!("{}", config::DEFAULT_CONFIG_TEXT);
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(init_path) = cli.init_config {
        let path = config::write_init_config(init_path.as_deref(), cli.force)?;
        println!("{}", path.display());
        return Ok(ExitCode::SUCCESS);
    }

    if cli.files.is_empty() {
        return Err(format!(
            "usage: {} [flags] <file.cast> [file.cast ...]",
            std::env::args().next().unwrap_or_default()
        ));
    }
    let prefs = config::load_config(cli.config.as_deref(), cli.no_config)?;
    let mut loaded = Vec::with_capacity(cli.files.len());
    for path in &cli.files {
        loaded.push(Cast::load(path)?);
    }
    let mut casts = loaded.into_iter();
    let mut cast = casts.next().unwrap();

    install_panic_hook();
    let _guard = TerminalGuard::enter().map_err(|e| format!("terminal setup failed: {}", e))?;

    let mut app = App::with_config(&cast, prefs);
    for extra in casts {
        app.add_parked_tab(extra);
    }
    let mut renderer = Renderer::new();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    // 启动后停在 0 时刻,渲染 Frame(0) 和底栏
    app.replay
        .seek(&cast.events, &cast.header, 0)
        .map_err(|e| format!("replay error: {}", e))?;
    app.ensure_hud(&cast)
        .map_err(|e| format!("replay error: {}", e))?;
    draw(&mut renderer, &mut out, &app, &cast).map_err(|e| format!("render error: {}", e))?;

    loop {
        app.poll_export();
        if app.exit {
            break;
        }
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
                    if app.take_redraw_requested() {
                        renderer.invalidate();
                    }
                    app.poll_export();
                    if app.exit {
                        break;
                    }
                }
                Event::Resize(_, _) => {}
                _ => {}
            }
        }

        app.tick(&cast, Instant::now())
            .map_err(|e| format!("replay error: {}", e))?;
        app.ensure_hud(&cast)
            .map_err(|e| format!("replay error: {}", e))?;
        draw(&mut renderer, &mut out, &app, &cast).map_err(|e| format!("render error: {}", e))?;
    }

    Ok(ExitCode::SUCCESS)
}

fn draw<W: Write>(renderer: &mut Renderer, out: &mut W, app: &App, cast: &Cast) -> io::Result<()> {
    let title = app.bottom_title(cast);
    let path = title
        .map(PathBuf::from)
        .unwrap_or_else(|| cast.path.clone());
    let path = &path;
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
    let status_owned = app.bottom_status();
    let status = status_owned.as_deref();
    let speed_owned = app.speed_label();
    let hud_owned = app.hud_line();
    let canvas_rows = if hud_owned.is_some() && host_rows >= 4 {
        host_rows - 3
    } else if host_rows >= 3 {
        host_rows - 2
    } else {
        host_rows.saturating_sub(1)
    };
    let popup_lines = if app.mode == app::Mode::Command {
        app.completion
            .as_ref()
            .map(|state| state.popup_lines((canvas_rows as usize).min(8)))
    } else {
        None
    };
    renderer.render_view(
        out,
        &app.replay.vt,
        host_cols as usize,
        host_rows as usize,
        path,
        app.gap_label(),
        app.current_ms,
        app.total_ms,
        &app.gaps,
        command,
        search,
        search_info,
        app.pending_count,
        visual,
        message,
        status,
        popup_lines.as_deref(),
        app.last_pattern.as_deref(),
        speed_owned.as_deref(),
        hud_owned.as_deref(),
    )?;
    out.flush()
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("error: {}", msg);
            ExitCode::FAILURE
        }
    }
}
