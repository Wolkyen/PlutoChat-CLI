use std::io::{self, Write};

use tokio::sync::mpsc;

use crate::api::{self, ApiMessage, StreamEvent};
use crate::config::Config;
use crate::tools;
use crate::update::prompt_yes_no;

const ONESHOT_WARNING: &str =
    "This mode has bash ON and DOES NOT have a y/n aproval for commands, continue? [y/n]: ";

pub async fn run_oneshot(prompt: String) -> i32 {
    let prompt = prompt.trim().to_string();
    if prompt.is_empty() {
        eprintln!("Usage: pluto oneshot \"<prompt>\"");
        return 1;
    }

    let Some(cfg) = Config::load() else {
        eprintln!("No Wolkyen API key configured. Run 'pluto' first to set up your key.");
        return 1;
    };

    if !cfg.bash_enabled {
        eprintln!("One-shot mode requires the bash tool to be enabled in /settings.");
        return 1;
    }

    match prompt_yes_no(ONESHOT_WARNING) {
        Ok(true) => {}
        Ok(false) => return 0,
        Err(e) => {
            eprintln!("error: failed to read input: {e}");
            return 1;
        }
    }

    let client = match reqwest::Client::builder()
        .user_agent(concat!("plutochat/", env!("CARGO_PKG_VERSION")))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: failed to initialize HTTP client: {e}");
            return 1;
        }
    };

    let enable_web_search = cfg.web_search_enabled && cfg.fly_api_key.is_some();
    let mut history: Vec<ApiMessage> = vec![ApiMessage::user(prompt)];
    let mut web_searches_used: u8 = 0;

    loop {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let _handle = api::stream_chat(
            client.clone(),
            cfg.api_key.clone(),
            cfg.model.clone(),
            cfg.reasoning_effort,
            history.clone(),
            true,
            enable_web_search,
            cfg.web_fetch_enabled,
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
                StreamEvent::ToolCalls(calls) => {
                    pending_calls = Some(calls);
                    break;
                }
                StreamEvent::Done => {
                    break;
                }
                StreamEvent::Error(err) => {
                    eprintln!("error: {err}");
                    return 1;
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

            for call in calls {
                let args: serde_json::Value = serde_json::from_str(&call.function.arguments)
                    .unwrap_or(serde_json::Value::Null);

                let output = match call.function.name.as_str() {
                    "bash" => {
                        let cmd = args
                            .get("command")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        if cmd.is_empty() {
                            "error: empty command".to_string()
                        } else {
                            tools::run_bash(cmd, cfg.bash_timeout_secs).await
                        }
                    }
                    "web_search" => {
                        if !enable_web_search {
                            "error: web search is disabled or Fly API key is not configured."
                                .to_string()
                        } else if web_searches_used >= cfg.web_search_max_per_turn {
                            format!(
                                "Web search limit reached for this turn (max {}). Answer with the information already gathered.",
                                cfg.web_search_max_per_turn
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
                                web_searches_used += 1;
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
                        if !cfg.web_fetch_enabled {
                            "error: web_fetch tool is disabled in settings.".to_string()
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
                                tools::web_fetch(client.clone(), url).await
                            }
                        }
                    }
                    other => format!("error: unknown tool '{other}'"),
                };

                history.push(ApiMessage::tool_result(call.id, output));
            }
            continue;
        }

        let final_answer = content.trim();
        if !final_answer.is_empty() {
            println!("{final_answer}");
            let _ = io::stdout().flush();
        }
        return 0;
    }
}
