use std::fs;
use std::io::{self, Read, Write};

use tokio::sync::mpsc;

use crate::api::{self, ApiMessage, StreamEvent, StreamUsage};
use crate::app::ChatItem;
use crate::config::Config;
use crate::sessions::{self, SessionMeta};
use crate::tools;
use crate::update;

const ONESHOT_WARNING: &str =
    "This mode has bash ON and DOES NOT have a y/n aproval for commands, continue? [y/n]: ";

/// Cap on piped stdin so a huge dump cannot blow up the model context.
const MAX_STDIN_BYTES: u64 = 512 * 1024;

fn fail(json: bool, msg: &str) -> i32 {
    if json {
        println!(
            "{}",
            serde_json::json!({ "ok": false, "error": msg })
        );
        let _ = io::stdout().flush();
    } else {
        eprintln!("error: {msg}");
    }
    1
}

/// Convert an ApiMessage to a ChatItem for session display purposes.
fn api_msg_to_chat_item(msg: &ApiMessage) -> Option<ChatItem> {
    match msg.role.as_str() {
        "user" => msg.content.as_ref().map(|c| ChatItem::User(c.clone())),
        "assistant" => {
            if let Some(calls) = &msg.tool_calls {
                let names: Vec<&str> = calls.iter().map(|c| c.function.name.as_str()).collect();
                Some(ChatItem::ToolNote(format!("tools: {}", names.join(", "))))
            } else {
                msg.content.as_ref().map(|c| ChatItem::Assistant(c.clone()))
            }
        }
        "tool" => {
            let content = msg.content.as_deref().unwrap_or("");
            let truncated: String = content.chars().take(120).collect();
            Some(ChatItem::ToolNote(format!("tool result: {truncated}")))
        }
        _ => None,
    }
}

/// Reconstruct display messages from API history.
fn api_history_to_display(history: &[ApiMessage]) -> Vec<ChatItem> {
    history.iter().filter_map(api_msg_to_chat_item).collect()
}

#[cfg(unix)]
fn open_tty() -> io::Result<fs::File> {
    fs::File::open("/dev/tty")
}

#[cfg(windows)]
fn open_tty() -> io::Result<fs::File> {
    fs::File::open("CONIN$")
}

#[cfg(not(any(unix, windows)))]
fn open_tty() -> io::Result<fs::File> {
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no controlling terminal on this platform",
    ))
}

/// Read all piped stdin (when stdin is not a TTY), capped at MAX_STDIN_BYTES.
/// Returns `None` when stdin is a terminal or carries no usable text.
fn read_piped_stdin() -> Option<String> {
    let mut buf: Vec<u8> = Vec::new();
    if let Err(e) = io::stdin()
        .lock()
        .take(MAX_STDIN_BYTES + 1)
        .read_to_end(&mut buf)
    {
        eprintln!("warning: failed to read piped stdin: {e}");
        return None;
    }
    if buf.is_empty() {
        return None;
    }
    let truncated = buf.len() as u64 > MAX_STDIN_BYTES;
    buf.truncate(MAX_STDIN_BYTES as usize);
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if text.trim().is_empty() {
        return None;
    }
    if truncated {
        text.push_str(&format!("\n[stdin truncated at {MAX_STDIN_BYTES} bytes]"));
    }
    Some(text)
}

pub async fn run_oneshot(
    prompt: String,
    json: bool,
    assume_yes: bool,
    session_name: Option<String>,
    save_as: Option<String>,
    resume: bool,
) -> i32 {
    use std::io::IsTerminal;

    let stdin_is_piped = !io::stdin().is_terminal();
    let stdin_data = if stdin_is_piped {
        read_piped_stdin()
    } else {
        None
    };

    // Combine the argument prompt with piped stdin (fenced so the model treats
    // it as data, e.g. `git diff | pluto oneshot "review this"`).
    let arg_prompt = prompt.trim();
    let prompt = match (arg_prompt.is_empty(), stdin_data) {
        (true, None) => {
            return fail(
                json,
                "usage: pluto oneshot [--json] [--yes] [-s <name>|--resume|--save-as <name>] \"<prompt>\"  (or pipe text via stdin)",
            );
        }
        (true, Some(data)) => data,
        (false, None) => arg_prompt.to_string(),
        (false, Some(data)) => format!("{arg_prompt}\n\n```\n{}\n```", data.trim()),
    };

    let Some(cfg) = Config::load() else {
        return fail(
            json,
            "No Wolkyen API key configured. Run 'pluto' first to set up your key.",
        );
    };

    if cfg.api_key.trim().is_empty() {
        return fail(
            json,
            "No Wolkyen API key configured. Run 'pluto' and use /key to set one.",
        );
    }

    if !cfg.bash_enabled {
        return fail(
            json,
            "One-shot mode requires the bash tool to be enabled in /settings.",
        );
    }

    // ── Session loading ──
    // Determine which session to load (if any) and which to save back to.
    let mut loaded_session_id: Option<String> = None;
    let mut loaded_session_name: Option<String> = None;
    let mut loaded_created_unix: u64 = 0;
    let mut history: Vec<ApiMessage> = Vec::new();

    if resume {
        match sessions::latest_session() {
            Some(meta) => {
                match sessions::load_session(&meta.id) {
                    Ok(Some(data)) => {
                        history = data.api_history;
                        loaded_session_id = Some(data.meta.id.clone());
                        loaded_session_name = data.meta.name.clone();
                        loaded_created_unix = data.meta.created_unix;
                        if !json {
                            eprintln!("resuming session '{}'", data.meta.display_name());
                        }
                    }
                    _ => {
                        return fail(json, "failed to load most recent session");
                    }
                }
            }
            None => {
                return fail(json, "no saved sessions found — run 'pluto' and chat first, or use --save-as");
            }
        }
    } else if let Some(name) = &session_name {
        match sessions::find_session(name) {
            Some(meta) => {
                match sessions::load_session(&meta.id) {
                    Ok(Some(data)) => {
                        history = data.api_history;
                        loaded_session_id = Some(data.meta.id.clone());
                        loaded_session_name = data.meta.name.clone();
                        loaded_created_unix = data.meta.created_unix;
                        if !json {
                            eprintln!("loaded session '{}'", data.meta.display_name());
                        }
                    }
                    _ => {
                        return fail(json, &format!("failed to load session '{name}'"));
                    }
                }
            }
            None => {
                return fail(json, &format!("no session matching '{name}' — see /sessions in the TUI"));
            }
        }
    }

    // Append the new prompt to history
    history.push(ApiMessage::user(prompt.clone()));

    if !assume_yes {
        // When stdin carries piped data it cannot also carry the y/n answer;
        // ask on the controlling terminal instead.
        let confirmed = if stdin_is_piped {
            match open_tty() {
                Ok(f) => {
                    let mut reader = io::BufReader::new(f);
                    update::prompt_yes_no_from(&mut reader, ONESHOT_WARNING)
                }
                Err(_) => {
                    return fail(
                        json,
                        "cannot ask for confirmation: stdin is piped and no controlling terminal is available. Re-run with --yes to skip the check.",
                    );
                }
            }
        } else {
            update::prompt_yes_no(ONESHOT_WARNING)
        };

        match confirmed {
            Ok(true) => {}
            Ok(false) => return 0,
            Err(e) => return fail(json, &format!("failed to read input: {e}")),
        }
    }

    let client = match reqwest::Client::builder()
        .user_agent(concat!("plutochat/", env!("CARGO_PKG_VERSION")))
        .build()
    {
        Ok(c) => c,
        Err(e) => return fail(json, &format!("failed to initialize HTTP client: {e}")),
    };

    let enable_web_search = cfg.oneshot_web_mode.uses_fly() && cfg.fly_api_key.is_some();
    let enable_web_fetch = cfg.oneshot_web_mode.uses_fetch();
    let mut bash_rounds_used: u32 = 0;
    let mut web_rounds_used: u8 = 0;
    let mut blocked_rounds: u8 = 0;
    let mut total_usage = StreamUsage::default();

    loop {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let _handle = api::stream_chat(
            client.clone(),
            cfg.api_key.clone(),
            cfg.oneshot_model.clone(),
            cfg.oneshot_reasoning_effort,
            cfg.oneshot_speed_mode,
            history.clone(),
            true,
            enable_web_search,
            enable_web_fetch,
            true,
            tx,
        );

        let mut content = String::new();
        let mut pending_calls = None;

        while let Some(ev) = rx.recv().await {
            match ev {
                StreamEvent::Reasoning(_) => {
                    // Hidden in oneshot mode; only final model answer is printed
                }
                StreamEvent::Content(chunk) => {
                    content.push_str(&chunk);
                }
                StreamEvent::Usage(usage) => {
                    total_usage.prompt_tokens += usage.prompt_tokens;
                    total_usage.completion_tokens += usage.completion_tokens;
                }
                StreamEvent::ToolCalls(calls) => {
                    pending_calls = Some(calls);
                    break;
                }
                StreamEvent::Done => {
                    break;
                }
                StreamEvent::Error(err) => {
                    return fail(json, &err);
                }
            }
        }

        if let Some(calls) = pending_calls {
            let partial = if content.is_empty() {
                None
            } else {
                Some(content)
            };
            history.push(ApiMessage::assistant_tool_calls(partial, calls.clone()));

            let mut used_bash_this_turn = false;
            let mut any_allowed = false;

            for call in calls {
                let args: serde_json::Value = serde_json::from_str(&call.function.arguments)
                    .unwrap_or(serde_json::Value::Null);

                let output = match call.function.name.as_str() {
                    "bash" => {
                        if let Some(max) = cfg.oneshot_max_bash_rounds {
                            if bash_rounds_used >= max {
                                format!(
                                    "Bash round limit reached for oneshot (max {max}). Answer with the information already gathered."
                                )
                            } else {
                                let cmd = args
                                    .get("command")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .trim()
                                    .to_string();
                                if cmd.is_empty() {
                                    "error: empty command".to_string()
                                } else {
                                    used_bash_this_turn = true;
                                    any_allowed = true;
                                    tools::run_bash(cmd, cfg.bash_timeout_secs).await
                                }
                            }
                        } else {
                            let cmd = args
                                .get("command")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            if cmd.is_empty() {
                                "error: empty command".to_string()
                            } else {
                                used_bash_this_turn = true;
                                any_allowed = true;
                                tools::run_bash(cmd, cfg.bash_timeout_secs).await
                            }
                        }
                    }
                    "web_search" => {
                        if !enable_web_search {
                            "error: web search is disabled for oneshot or Fly API key is not configured."
                                .to_string()
                        } else if web_rounds_used >= cfg.oneshot_web_max_rounds {
                            format!(
                                "Web round limit reached for oneshot (max {}). Answer with the information already gathered.",
                                cfg.oneshot_web_max_rounds
                            )
                        } else {
                            let query = args
                                .get("query")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            if query.is_empty() {
                                "error: empty search query".to_string()
                            } else if let Some(fly_key) = cfg.fly_api_key.clone() {
                                web_rounds_used += 1;
                                any_allowed = true;
                                match api::fly_search(client.clone(), fly_key, query).await {
                                    Ok(res) => res,
                                    Err(err) => format!("search error: {err}"),
                                }
                            } else {
                                "error: Fly API key not configured.".to_string()
                            }
                        }
                    }
                    "web_fetch" => {
                        if !enable_web_fetch {
                            "error: web_fetch tool is disabled for oneshot.".to_string()
                        } else if web_rounds_used >= cfg.oneshot_web_max_rounds {
                            format!(
                                "Web round limit reached for oneshot (max {}). Answer with the information already gathered.",
                                cfg.oneshot_web_max_rounds
                            )
                        } else {
                            let url = args
                                .get("url")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            if url.is_empty() {
                                "error: empty URL".to_string()
                            } else {
                                web_rounds_used += 1;
                                any_allowed = true;
                                tools::web_fetch(client.clone(), url).await
                            }
                        }
                    }
                    other => format!("error: unknown tool '{other}'"),
                };

                history.push(ApiMessage::tool_result(call.id, output));
            }

            if used_bash_this_turn {
                bash_rounds_used += 1;
            }
            if any_allowed {
                blocked_rounds = 0;
            } else {
                blocked_rounds += 1;
                if blocked_rounds >= 3 {
                    return fail(json, "oneshot stopped after repeated tool-limit blocks.");
                }
            }
            continue;
        }

        let final_answer = content.trim();

        // ── Session saving ──
        // Save back to the loaded session, or create a new one with --save-as.
        let should_save = loaded_session_id.is_some() || save_as.is_some();
        if should_save {
            let (session_id, session_name, created_unix) = if let Some(ref name) = save_as {
                // Create a new session
                let id = sessions::new_session_id();
                (id, Some(name.clone()), sessions::now_unix())
            } else {
                (
                    loaded_session_id.clone().unwrap_or_default(),
                    loaded_session_name.clone(),
                    loaded_created_unix,
                )
            };

            // Reconstruct display messages from the full history
            let display_messages = api_history_to_display(&history);

            let meta = SessionMeta {
                id: session_id.clone(),
                name: session_name.clone(),
                created_unix: if created_unix == 0 { sessions::now_unix() } else { created_unix },
                updated_unix: sessions::now_unix(),
                model: cfg.oneshot_model.clone(),
                message_count: display_messages.len(),
            };

            match sessions::save_session(&meta, &display_messages, &history) {
                Ok(()) => {
                    if !json {
                        let label = session_name.as_deref().unwrap_or(&session_id);
                        eprintln!("saved to session '{label}'");
                    }
                }
                Err(e) => {
                    if !json {
                        eprintln!("warning: failed to save session: {e}");
                    }
                }
            }
        }

        if json {
            let out = serde_json::json!({
                "ok": true,
                "model": cfg.oneshot_model,
                "prompt": prompt,
                "answer": final_answer,
                "usage": {
                    "prompt_tokens": total_usage.prompt_tokens,
                    "completion_tokens": total_usage.completion_tokens,
                },
                "tool_rounds": {
                    "bash": bash_rounds_used,
                    "web": web_rounds_used,
                },
            });
            println!(
                "{}",
                serde_json::to_string(&out).unwrap_or_else(|_| "{\"ok\":false,\"error\":\"serialization failed\"}".to_string())
            );
            let _ = io::stdout().flush();
        } else if !final_answer.is_empty() {
            println!("{final_answer}");
            let _ = io::stdout().flush();
        }
        return 0;
    }
}
