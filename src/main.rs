mod api;
mod app;
mod config;
mod input;
mod local;
mod markdown;
mod oneshot;
mod sessions;
mod theme;
mod tools;
mod ui;
mod undo;
mod update;

use std::io::{self, Write};
use std::time::Duration;

use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    BeginSynchronizedUpdate, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
    disable_raw_mode, enable_raw_mode,
};
use futures_util::StreamExt;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::app::{App, KeyTarget, LocalSetupStep, Screen};
use crate::config::Config;

fn restore_terminal() {
    let _ = disable_raw_mode();
    let mut stdout = io::stdout();
    let _ = execute!(
        stdout,
        EndSynchronizedUpdate,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen
    );
    let _ = stdout.flush();
}

#[tokio::main]
async fn main() -> io::Result<()> {
    update::cleanup_old_binary();
    undo::cleanup_stale_undo_dirs();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(first) = args.first().map(String::as_str) {
        match first {
            "update" => {
                let force = args.iter().skip(1).any(|a| a == "--force" || a == "-f");
                let code = update::run_update(force).await;
                if code != 0 {
                    std::process::exit(code);
                }
                return Ok(());
            }
            "oneshot" => {
                let mut json = false;
                let mut assume_yes = false;
                let mut session_name: Option<String> = None;
                let mut save_as: Option<String> = None;
                let mut resume = false;
                let mut prompt_parts: Vec<String> = Vec::new();
                let mut i = 1;
                while i < args.len() {
                    match args[i].as_str() {
                        "--json" => json = true,
                        "--yes" | "-y" => assume_yes = true,
                        "--resume" => resume = true,
                        "-s" | "--session" => {
                            i += 1;
                            if i < args.len() {
                                session_name = Some(args[i].clone());
                            }
                        }
                        "--save-as" => {
                            i += 1;
                            if i < args.len() {
                                save_as = Some(args[i].clone());
                            }
                        }
                        _ => prompt_parts.push(args[i].clone()),
                    }
                    i += 1;
                }
                let prompt = prompt_parts.join(" ");
                let code = oneshot::run_oneshot(prompt, json, assume_yes, session_name, save_as, resume).await;
                if code != 0 {
                    std::process::exit(code);
                }
                return Ok(());
            }
            _ => {}
        }
    }

    let mut reset_key = false;
    for arg in &args {
        match arg.as_str() {
            "-h" | "--help" => {
                println!(
                    "plutochat {} — Minimalist TUI for Wolkyen API & Local Models\n\n\
                     USAGE:\n  pluto [OPTIONS | COMMAND]\n  plutochat [OPTIONS | COMMAND]\n  plutocli [OPTIONS | COMMAND]\n\n\
                     COMMANDS:\n  update               Check for updates and update in-place\n  oneshot [OPTIONS] \"<prompt>\"   Run headlessly with auto-approved bash and print final answer\n\n\
                     ONESHOT OPTIONS:\n  --json               Print the final answer as a JSON object (for scripting)\n  --yes, -y            Skip the y/n confirmation (required when stdin is piped without a TTY)\n  -s, --session <name>  Load a saved session, append the exchange, save back\n  --save-as <name>     Save this exchange as a new session (viewable in /sessions)\n  --resume             Continue the most recent session non-interactively\n\n\
                     ONESHOT STDIN:\n  Piped stdin is appended to the prompt:\n    cat error.log | pluto oneshot \"explain this\"\n    git diff | pluto oneshot --json --yes \"review this\"\n\n\
                     OPTIONS:\n  --reset-key          Re-enter your Wolkyen API key\n  -v, --version        Print version\n  -h, --help           Print help",
                    env!("CARGO_PKG_VERSION")
                );
                return Ok(());
            }
            "-v" | "--version" => {
                println!("plutochat {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--reset-key" => reset_key = true,
            _ => {}
        }
    }

    let existing = if reset_key { None } else { Config::load() };
    let mut app = App::new(existing);

    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        local::emergency_kill_llama_server();
        undo::cleanup_session_undo_dir();
        restore_terminal();
        prev_hook(info);
    }));

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableBracketedPaste,
        EnableMouseCapture
    )?;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let res = run_loop(&mut terminal, &mut app).await;

    app.shutdown_cleanup();
    local::emergency_kill_llama_server();
    undo::cleanup_session_undo_dir();
    restore_terminal();
    res
}

async fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
) -> io::Result<()> {
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(80));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    // Silent non-blocking update check (cached 24h in update_check.json)
    let up_tx = app.update_check_tx.clone();
    tokio::spawn(async move {
        let latest = update::check_latest_version_cached().await;
        let _ = up_tx.send(latest);
    });

    loop {
        execute!(terminal.backend_mut(), BeginSynchronizedUpdate)?;
        terminal.draw(|f| ui::draw(f, app))?;
        execute!(terminal.backend_mut(), EndSynchronizedUpdate)?;

        if app.should_quit {
            break;
        }

        tokio::select! {
            maybe_ev = events.next() => {
                match maybe_ev {
                    Some(Ok(ev)) => handle_terminal_event(app, ev),
                    Some(Err(_)) | None => break,
                }
            }
            maybe_stream = app.stream_rx.recv() => {
                if let Some(ev) = maybe_stream {
                    app.handle_stream_event(ev);
                    while let Ok(next_ev) = app.stream_rx.try_recv() {
                        app.handle_stream_event(next_ev);
                    }
                }
            }
            maybe_key = app.key_check_rx.recv() => {
                if let Some((target, key, res)) = maybe_key {
                    app.handle_key_check_result(target, key, res);
                }
            }
            maybe_tool = app.tool_rx.recv() => {
                if let Some((id, output)) = maybe_tool {
                    app.handle_tool_result(id, output);
                }
            }
            maybe_fly = app.fly_answer_rx.recv() => {
                if let Some(res) = maybe_fly {
                    app.handle_fly_answer_result(res);
                }
            }
            maybe_up = app.update_check_rx.recv() => {
                if let Some(latest) = maybe_up {
                    app.handle_update_check_result(latest);
                }
            }
            maybe_setup = app.local_setup_rx.recv() => {
                if let Some(ev) = maybe_setup {
                    app.handle_local_setup_event(ev);
                    while let Ok(next_ev) = app.local_setup_rx.try_recv() {
                        app.handle_local_setup_event(next_ev);
                    }
                }
            }
            maybe_ready = app.local_ready_rx.recv() => {
                if let Some(res) = maybe_ready {
                    app.handle_local_ready_result(res);
                }
            }
            maybe_compact = app.compact_rx.recv() => {
                if let Some(res) = maybe_compact {
                    app.handle_compact_result(res);
                }
            }
            _ = tick.tick() => {
                app.on_tick();
            }
        }
    }

    app.shutdown_cleanup();
    Ok(())
}

fn handle_terminal_event(app: &mut App, ev: Event) {
    match ev {
        Event::Key(key) if key.kind == KeyEventKind::Press => match app.screen {
            Screen::Onboarding | Screen::PlutoKey => handle_key_prompt(app, key, KeyTarget::Pluto),
            Screen::OnboardingWolkyenWarn => handle_wolkyen_warn_key(app, key),
            Screen::OnboardingFly | Screen::FlyKey => handle_key_prompt(app, key, KeyTarget::Fly),
            Screen::LocalSetup => handle_local_setup_key(app, key),
            Screen::Settings => handle_settings_key(app, key),
            Screen::OneshotSettings => handle_oneshot_settings_key(app, key),
            Screen::Models => handle_models_key(app, key),
            Screen::Sessions => handle_sessions_key(app, key),
            Screen::Chat => handle_chat_key(app, key),
        },
        Event::Paste(text) => match app.screen {
            Screen::Onboarding | Screen::OnboardingFly | Screen::PlutoKey | Screen::FlyKey => {
                if !app.key_checking {
                    let single = text.replace(['\r', '\n'], "");
                    app.key_input.insert_str(&single);
                    app.key_error = None;
                }
            }
            Screen::LocalSetup => {
                if let Some(st) = app.local_setup.as_mut() {
                    if matches!(st.step, LocalSetupStep::LlamaDir | LocalSetupStep::ModelsDir) {
                        let single = text.replace(['\r', '\n'], "");
                        st.dir_input.insert_str(&single);
                        st.error = None;
                    }
                }
            }
            Screen::Chat => {
                if app.pending_approval.is_none() && app.pending_confirm.is_none() {
                    app.input.insert_str(&text);
                    app.clamp_slash_selection();
                }
            }
            Screen::OnboardingWolkyenWarn
            | Screen::Settings
            | Screen::OneshotSettings
            | Screen::Models
            | Screen::Sessions => {}
        },
        Event::Mouse(mouse) if app.screen == Screen::Chat => match mouse.kind {
            MouseEventKind::ScrollUp => {
                if app.approval_view_full {
                    app.approval_scroll_up(3);
                } else {
                    app.scroll_up(3);
                }
            }
            MouseEventKind::ScrollDown => {
                if app.approval_view_full {
                    app.approval_scroll_down(3);
                } else {
                    app.scroll_down(3);
                }
            }
            MouseEventKind::Down(MouseButton::Left) if !app.approval_view_full => {
                if let Some((sb_x, y_top, sb_h)) = app.last_scrollbar_rect {
                    if mouse.column >= sb_x.saturating_sub(1)
                        && mouse.column <= sb_x
                        && mouse.row >= y_top
                        && mouse.row < y_top + sb_h
                    {
                        app.scroll_dragging = true;
                        app.scroll_to_scrollbar_y(mouse.row);
                    }
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if app.scroll_dragging => {
                app.scroll_to_scrollbar_y(mouse.row);
            }
            MouseEventKind::Up(MouseButton::Left) => {
                app.scroll_dragging = false;
            }
            _ => {}
        },
        _ => {}
    }
}

fn handle_wolkyen_warn_key(app: &mut App, key: KeyEvent) {
    match (key.code, key.modifiers) {
        (KeyCode::Char('y' | 'Y'), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
            app.confirm_skip_wolkyen_key();
        }
        (KeyCode::Char('n' | 'N'), KeyModifiers::NONE | KeyModifiers::SHIFT) | (KeyCode::Esc, _) => {
            app.back_to_wolkyen_key();
        }
        (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
            app.should_quit = true;
        }
        _ => {}
    }
}

fn handle_local_setup_key(app: &mut App, key: KeyEvent) {
    if key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL {
        app.cancel_local_setup();
        app.should_quit = true;
        return;
    }

    let Some(step) = app.local_setup.as_ref().map(|s| s.step) else {
        app.screen = Screen::Chat;
        return;
    };

    match step {
        LocalSetupStep::Intro
        | LocalSetupStep::LlamaConfirm
        | LocalSetupStep::ModelRecommend
        | LocalSetupStep::CpuRamWarning => match (key.code, key.modifiers) {
            (KeyCode::Char('y' | 'Y'), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                app.local_setup_yes();
            }
            (KeyCode::Char('n' | 'N'), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                app.local_setup_no();
            }
            (KeyCode::Esc, _) => {
                app.cancel_local_setup();
            }
            _ => {}
        },
        LocalSetupStep::LlamaDir | LocalSetupStep::ModelsDir => match (key.code, key.modifiers) {
            (KeyCode::Esc, _) => app.cancel_local_setup(),
            (KeyCode::Enter, _) => app.local_setup_submit_input(),
            (KeyCode::Backspace, _) => {
                if let Some(st) = app.local_setup.as_mut() {
                    st.dir_input.backspace();
                    st.error = None;
                }
            }
            (KeyCode::Delete, _) => {
                if let Some(st) = app.local_setup.as_mut() {
                    st.dir_input.delete();
                    st.error = None;
                }
            }
            (KeyCode::Char('u'), KeyModifiers::CONTROL) => {
                if let Some(st) = app.local_setup.as_mut() {
                    st.dir_input.clear();
                    st.error = None;
                }
            }
            (KeyCode::Left, _) => {
                if let Some(st) = app.local_setup.as_mut() {
                    st.dir_input.move_left();
                }
            }
            (KeyCode::Right, _) => {
                if let Some(st) = app.local_setup.as_mut() {
                    st.dir_input.move_right();
                }
            }
            (KeyCode::Home, _) => {
                if let Some(st) = app.local_setup.as_mut() {
                    st.dir_input.move_home();
                }
            }
            (KeyCode::End, _) => {
                if let Some(st) = app.local_setup.as_mut() {
                    st.dir_input.move_end();
                }
            }
            (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                if let Some(st) = app.local_setup.as_mut() {
                    st.dir_input.insert_char(c);
                    st.error = None;
                }
            }
            _ => {}
        },
        LocalSetupStep::ModelManual => match (key.code, key.modifiers) {
            (KeyCode::Esc, _) => app.cancel_local_setup(),
            (KeyCode::Up, _) | (KeyCode::Char('k'), KeyModifiers::NONE) => {
                app.local_setup_move_up()
            }
            (KeyCode::Down, _) | (KeyCode::Char('j'), KeyModifiers::NONE) => {
                app.local_setup_move_down()
            }
            (KeyCode::Enter, _) | (KeyCode::Char(' '), KeyModifiers::NONE) => {
                app.local_setup_submit_input()
            }
            _ => {}
        },
        LocalSetupStep::InstallingLlama | LocalSetupStep::DownloadingModel => {
            if key.code == KeyCode::Esc {
                app.cancel_local_setup();
            }
        }
    }
}

fn handle_key_prompt(app: &mut App, key: KeyEvent, target: KeyTarget) {
    match (key.code, key.modifiers) {
        (KeyCode::Esc, _) => {
            app.cancel_key_prompt();
            return;
        }
        (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
            app.should_quit = true;
            return;
        }
        _ => {}
    }

    if app.key_checking {
        return;
    }

    match (key.code, key.modifiers) {
        (KeyCode::Enter, _) => app.submit_api_key(target),
        (KeyCode::Tab, _) => app.show_key = !app.show_key,
        (KeyCode::Backspace, _) => {
            app.key_input.backspace();
            app.key_error = None;
        }
        (KeyCode::Delete, _) => {
            app.key_input.delete();
            app.key_error = None;
        }
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => {
            app.key_input.clear();
            app.key_error = None;
        }
        (KeyCode::Left, _) => app.key_input.move_left(),
        (KeyCode::Right, _) => app.key_input.move_right(),
        (KeyCode::Home, _) => app.key_input.move_home(),
        (KeyCode::End, _) => app.key_input.move_end(),
        (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
            app.key_input.insert_char(c);
            app.key_error = None;
        }
        _ => {}
    }
}

fn handle_settings_key(app: &mut App, key: KeyEvent) {
    match (key.code, key.modifiers) {
        (KeyCode::Esc, _) | (KeyCode::Char('q'), KeyModifiers::NONE) => {
            app.close_settings_and_save();
        }
        (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
            app.close_settings_and_save();
        }
        (KeyCode::Up, _) | (KeyCode::Char('k'), KeyModifiers::NONE) => app.settings_move_up(),
        (KeyCode::Down, _) | (KeyCode::Char('j'), KeyModifiers::NONE) => app.settings_move_down(),
        (KeyCode::Left, _) | (KeyCode::Char('h'), KeyModifiers::NONE) => app.settings_adjust(-1),
        (KeyCode::Right, _) | (KeyCode::Char('l'), KeyModifiers::NONE) => app.settings_adjust(1),
        (KeyCode::Enter, _) | (KeyCode::Char(' '), KeyModifiers::NONE) => app.settings_activate(),
        (KeyCode::Backspace, _) | (KeyCode::Delete, _) => app.settings_clear_selected(),
        _ => {}
    }
}

fn handle_oneshot_settings_key(app: &mut App, key: KeyEvent) {
    match (key.code, key.modifiers) {
        (KeyCode::Esc, _) | (KeyCode::Char('q'), KeyModifiers::NONE) => {
            app.close_oneshot_settings();
        }
        (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
            app.close_oneshot_settings();
        }
        (KeyCode::Up, _) | (KeyCode::Char('k'), KeyModifiers::NONE) => {
            app.oneshot_settings_move_up()
        }
        (KeyCode::Down, _) | (KeyCode::Char('j'), KeyModifiers::NONE) => {
            app.oneshot_settings_move_down()
        }
        (KeyCode::Left, _) | (KeyCode::Char('h'), KeyModifiers::NONE) => {
            app.oneshot_settings_adjust(-1)
        }
        (KeyCode::Right, _) | (KeyCode::Char('l'), KeyModifiers::NONE) => {
            app.oneshot_settings_adjust(1)
        }
        (KeyCode::Enter, _) | (KeyCode::Char(' '), KeyModifiers::NONE) => {
            app.oneshot_settings_adjust(1)
        }
        (KeyCode::Backspace, _) | (KeyCode::Delete, _) => app.oneshot_settings_clear_selected(),
        _ => {}
    }
}

fn handle_models_key(app: &mut App, key: KeyEvent) {
    match (key.code, key.modifiers) {
        (KeyCode::Esc, _) | (KeyCode::Char('q'), KeyModifiers::NONE) => {
            app.screen = Screen::Chat;
        }
        (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
            app.screen = Screen::Chat;
        }
        (KeyCode::Up, _) | (KeyCode::Char('k'), KeyModifiers::NONE) => app.models_move_up(),
        (KeyCode::Down, _) | (KeyCode::Char('j'), KeyModifiers::NONE) => app.models_move_down(),
        (KeyCode::Enter, _) | (KeyCode::Char(' '), KeyModifiers::NONE) => app.models_confirm(),
        _ => {}
    }
}

fn handle_sessions_key(app: &mut App, key: KeyEvent) {
    if app.sessions_pending_delete {
        match (key.code, key.modifiers) {
            (KeyCode::Char('y' | 'Y'), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                app.sessions_confirm_delete();
            }
            (KeyCode::Char('n' | 'N'), KeyModifiers::NONE | KeyModifiers::SHIFT)
            | (KeyCode::Esc, _) => {
                app.sessions_cancel_delete();
            }
            (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
                app.sessions_cancel_delete();
            }
            _ => {}
        }
        return;
    }

    match (key.code, key.modifiers) {
        (KeyCode::Esc, _) | (KeyCode::Char('q'), KeyModifiers::NONE) => {
            app.close_sessions();
        }
        (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
            app.close_sessions();
        }
        (KeyCode::Up, _) | (KeyCode::Char('k'), KeyModifiers::NONE) => app.sessions_move_up(),
        (KeyCode::Down, _) | (KeyCode::Char('j'), KeyModifiers::NONE) => app.sessions_move_down(),
        (KeyCode::Enter, _) => app.sessions_resume_selected(),
        (KeyCode::Char('b'), KeyModifiers::NONE) => app.sessions_branch_selected(),
        (KeyCode::Char('d'), KeyModifiers::NONE) | (KeyCode::Delete, _) => {
            app.sessions_request_delete()
        }
        (KeyCode::Char('n'), KeyModifiers::NONE) => app.sessions_new(),
        _ => {}
    }
}

fn handle_search_key(app: &mut App, key: KeyEvent) {
    match (key.code, key.modifiers) {
        (KeyCode::Esc, _)
        | (KeyCode::Char('f'), KeyModifiers::CONTROL)
        | (KeyCode::Char('c'), KeyModifiers::CONTROL) => app.close_search(),
        (KeyCode::Enter, m) if m.contains(KeyModifiers::SHIFT) => app.search_prev_match(),
        (KeyCode::Enter, _) => app.search_next_match(),
        (KeyCode::Up, _) => app.search_prev_match(),
        (KeyCode::Down, _) => app.search_next_match(),
        (KeyCode::PageUp, _) => app.scroll_up(10),
        (KeyCode::PageDown, _) => app.scroll_down(10),
        (KeyCode::Backspace, _) => {
            app.search_input.backspace();
            app.on_search_query_changed();
        }
        (KeyCode::Delete, _) => {
            app.search_input.delete();
            app.on_search_query_changed();
        }
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => {
            app.search_input.clear();
            app.on_search_query_changed();
        }
        (KeyCode::Left, _) => app.search_input.move_left(),
        (KeyCode::Right, _) => app.search_input.move_right(),
        (KeyCode::Home, _) => app.search_input.move_home(),
        (KeyCode::End, _) => app.search_input.move_end(),
        (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
            app.search_input.insert_char(c);
            app.on_search_query_changed();
        }
        _ => {}
    }
}

fn handle_chat_key(app: &mut App, key: KeyEvent) {
    if app.pending_approval.is_some() {
        match (key.code, key.modifiers) {
            (KeyCode::Char('y' | 'Y'), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                app.approve_bash()
            }
            (KeyCode::Char('n' | 'N'), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                app.deny_bash()
            }
            (KeyCode::Char('v' | 'V'), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                app.toggle_approval_full()
            }
            (KeyCode::Esc, _) => {
                if app.approval_view_full {
                    app.toggle_approval_full();
                } else {
                    app.deny_bash();
                }
            }
            (KeyCode::Char('c'), KeyModifiers::CONTROL) => app.deny_bash(),
            (KeyCode::Up, _) | (KeyCode::Char('k'), KeyModifiers::NONE) => {
                if app.approval_view_full {
                    app.approval_scroll_up(1);
                } else {
                    app.scroll_up(1);
                }
            }
            (KeyCode::Down, _) | (KeyCode::Char('j'), KeyModifiers::NONE) => {
                if app.approval_view_full {
                    app.approval_scroll_down(1);
                } else {
                    app.scroll_down(1);
                }
            }
            (KeyCode::PageUp, _) => {
                if app.approval_view_full {
                    app.approval_scroll_up(10);
                } else {
                    app.scroll_up(10);
                }
            }
            (KeyCode::PageDown, _) => {
                if app.approval_view_full {
                    app.approval_scroll_down(10);
                } else {
                    app.scroll_down(10);
                }
            }
            _ => {}
        }
        return;
    }

    // Strict y/n confirmation for /retry and /undo
    if app.pending_confirm.is_some() {
        match (key.code, key.modifiers) {
            (KeyCode::Char('y' | 'Y'), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                app.confirm_pending_action();
            }
            (KeyCode::Char('n' | 'N'), KeyModifiers::NONE | KeyModifiers::SHIFT)
            | (KeyCode::Esc, _) => {
                app.cancel_pending_action();
            }
            (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
                app.cancel_pending_action();
            }
            (KeyCode::Up, _) | (KeyCode::PageUp, _) => app.scroll_up(3),
            (KeyCode::Down, _) | (KeyCode::PageDown, _) => app.scroll_down(3),
            _ => {}
        }
        return;
    }

    // Ctrl+F conversation search captures keys while open
    if app.search_active {
        handle_search_key(app, key);
        return;
    }

    let slash_open = !app.filtered_slash_commands().is_empty();

    match (key.code, key.modifiers) {
        (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
            if app.is_busy() {
                app.cancel_active();
            } else {
                app.should_quit = true;
            }
        }
        (KeyCode::Esc, _) => {
            if app.is_busy() {
                app.cancel_active();
            } else if slash_open {
                app.input.clear();
                app.slash_selected = 0;
            }
        }
        (KeyCode::Tab, _) if slash_open => {
            app.slash_autocomplete();
        }
        (KeyCode::Up, _) if slash_open => {
            app.slash_move_up();
        }
        (KeyCode::Down, _) if slash_open => {
            app.slash_move_down();
        }
        (KeyCode::Char('l'), KeyModifiers::CONTROL) => {
            if !app.is_busy() {
                app.clear_chat();
            }
        }
        (KeyCode::Char('f'), KeyModifiers::CONTROL) => {
            app.toggle_search();
        }
        (KeyCode::Enter, m)
            if m.contains(KeyModifiers::SHIFT) || m.contains(KeyModifiers::ALT) =>
        {
            app.input.insert_newline();
            app.clamp_slash_selection();
        }
        (KeyCode::Char('j'), KeyModifiers::CONTROL) => {
            app.input.insert_newline();
            app.clamp_slash_selection();
        }
        (KeyCode::Enter, _) => {
            app.submit_message();
        }
        (KeyCode::Backspace, KeyModifiers::ALT) | (KeyCode::Char('w'), KeyModifiers::CONTROL) => {
            app.input.delete_word_back();
            app.clamp_slash_selection();
        }
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => {
            app.input.clear();
            app.slash_selected = 0;
        }
        (KeyCode::Backspace, _) => {
            app.input.backspace();
            app.clamp_slash_selection();
        }
        (KeyCode::Delete, _) => {
            app.input.delete();
            app.clamp_slash_selection();
        }
        (KeyCode::Left, _) => app.input.move_left(),
        (KeyCode::Right, _) => app.input.move_right(),
        (KeyCode::Home, KeyModifiers::CONTROL) => app.scroll_to_top(),
        (KeyCode::End, KeyModifiers::CONTROL) => app.scroll_to_bottom(),
        (KeyCode::Home, _) | (KeyCode::Char('a'), KeyModifiers::CONTROL) => {
            if app.input.is_empty() {
                app.scroll_to_top();
            } else {
                app.input.move_home();
            }
        }
        (KeyCode::End, _) | (KeyCode::Char('e'), KeyModifiers::CONTROL) => {
            if app.input.is_empty() {
                app.scroll_to_bottom();
            } else {
                app.input.move_end();
            }
        }
        (KeyCode::Up, m) if m.contains(KeyModifiers::ALT) || m.contains(KeyModifiers::CONTROL) => {
            app.scroll_up(3);
        }
        (KeyCode::Down, m) if m.contains(KeyModifiers::ALT) || m.contains(KeyModifiers::CONTROL) => {
            app.scroll_down(3);
        }
        (KeyCode::Up, _) => {
            if !app.input.move_up() {
                app.scroll_up(2);
            }
        }
        (KeyCode::Down, _) => {
            if !app.input.move_down() {
                app.scroll_down(2);
            }
        }
        (KeyCode::PageUp, _) => app.scroll_up(10),
        (KeyCode::PageDown, _) => app.scroll_down(10),
        (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
            app.input.insert_char(c);
            app.clamp_slash_selection();
        }
        _ => {}
    }
}
