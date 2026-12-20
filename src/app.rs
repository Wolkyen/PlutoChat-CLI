use std::collections::VecDeque;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::api::{self, ApiMessage, StreamEvent, ToolCall};
use crate::config::Config;
use crate::input::TextInput;
use crate::tools;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Onboarding,
    OnboardingFly,
    FlyKey,
    Chat,
}

#[derive(Debug, Clone)]
pub enum ChatItem {
    User(String),
    Assistant(String),
    ToolNote(String),
    Error(String),
}

#[derive(Debug, Clone)]
pub struct PendingBash {
    pub tool_call_id: String,
    pub command: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyTarget {
    Pluto,
    Fly,
}

pub struct App {
    pub screen: Screen,
    pub api_key: String,
    pub fly_api_key: Option<String>,
    pub key_input: TextInput,
    pub show_key: bool,
    pub key_checking: bool,
    pub key_error: Option<String>,

    pub input: TextInput,
    pub messages: Vec<ChatItem>,
    api_history: Vec<ApiMessage>,
    pub scroll_from_bottom: usize,
    pub last_total_lines: usize,
    pub last_viewport_height: usize,

    pub is_streaming: bool,
    pub is_thinking: bool,
    pub thinking_started: Option<Instant>,
    pub stream_started: Option<Instant>,
    pub active_assistant_idx: Option<usize>,

    // Tool execution & approval state
    tool_queue: VecDeque<ToolCall>,
    pub pending_approval: Option<PendingBash>,
    active_tool_call_id: Option<String>,
    pub tool_status: Option<String>,
    web_searches_this_turn: u8,
    from_initial_onboarding: bool,

    // Real-time tok/s tracking (sliding window + cumulative fallback)
    token_samples: VecDeque<(Instant, f64)>,
    total_stream_tokens: f64,
    pub current_tps: f64,

    pub no_color: bool,
    pub should_quit: bool,

    http: reqwest::Client,
    stream_tx: mpsc::UnboundedSender<StreamEvent>,
    pub stream_rx: mpsc::UnboundedReceiver<StreamEvent>,
    key_check_tx: mpsc::UnboundedSender<(KeyTarget, String, Result<(), String>)>,
    pub key_check_rx: mpsc::UnboundedReceiver<(KeyTarget, String, Result<(), String>)>,
    tool_tx: mpsc::UnboundedSender<(String, String)>,
    pub tool_rx: mpsc::UnboundedReceiver<(String, String)>,
    active_task: Option<JoinHandle<()>>,
}

impl App {
    pub fn new(existing_config: Option<Config>) -> Self {
        let (stream_tx, stream_rx) = mpsc::unbounded_channel();
        let (key_check_tx, key_check_rx) = mpsc::unbounded_channel();
        let (tool_tx, tool_rx) = mpsc::unbounded_channel();
        let no_color = std::env::var_os("NO_COLOR").is_some();

        let (screen, api_key, fly_api_key, from_initial_onboarding) = match existing_config {
            Some(cfg) => (Screen::Chat, cfg.api_key, cfg.fly_api_key, false),
            None => (Screen::Onboarding, String::new(), None, true),
        };

        let http = reqwest::Client::builder()
            .user_agent(concat!("plutochat/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("failed to initialize HTTP client");

        Self {
            screen,
            api_key,
            fly_api_key,
            key_input: TextInput::new(),
            show_key: false,
            key_checking: false,
            key_error: None,

            input: TextInput::new(),
            messages: Vec::new(),
            api_history: Vec::new(),
            scroll_from_bottom: 0,
            last_total_lines: 0,
            last_viewport_height: 0,

            is_streaming: false,
            is_thinking: false,
            thinking_started: None,
            stream_started: None,
            active_assistant_idx: None,

            tool_queue: VecDeque::new(),
            pending_approval: None,
            active_tool_call_id: None,
            tool_status: None,
            web_searches_this_turn: 0,
            from_initial_onboarding,

            token_samples: VecDeque::new(),
            total_stream_tokens: 0.0,
            current_tps: 0.0,

            no_color,
            should_quit: false,

            http,
            stream_tx,
            stream_rx,
            key_check_tx,
            key_check_rx,
            tool_tx,
            tool_rx,
            active_task: None,
        }
    }

    pub fn cancel_fly_key_prompt(&mut self) {
        self.key_input.clear();
        self.key_error = None;
        self.key_checking = false;
        self.from_initial_onboarding = false;
        self.screen = Screen::Chat;
    }

    pub fn clear_chat(&mut self) {
        self.messages.clear();
        self.api_history.clear();
        self.scroll_from_bottom = 0;
        self.current_tps = 0.0;
    }

    pub fn is_busy(&self) -> bool {
        self.is_streaming || self.tool_status.is_some() || self.pending_approval.is_some()
    }

    pub fn submit_api_key(&mut self, target: KeyTarget) {
        if self.key_checking {
            return;
        }
        let key = self.key_input.text().trim().to_string();
        if key.is_empty() {
            if self.screen == Screen::OnboardingFly {
                // Step 2 of onboarding is optional: empty Enter skips straight to chat
                self.key_input.clear();
                self.key_error = None;
                self.show_key = false;
                self.from_initial_onboarding = false;
                self.screen = Screen::Chat;
                return;
            }
            self.key_error = Some("API key cannot be empty.".to_string());
            return;
        }
        self.key_checking = true;
        self.key_error = None;

        let client = self.http.clone();
        let tx = self.key_check_tx.clone();
        tokio::spawn(async move {
            let res = match target {
                KeyTarget::Pluto => api::validate_api_key(client, key.clone()).await,
                KeyTarget::Fly => api::validate_fly_key(client, key.clone()).await,
            };
            let _ = tx.send((target, key, res));
        });
    }

    pub fn handle_key_check_result(
        &mut self,
        target: KeyTarget,
        key: String,
        result: Result<(), String>,
    ) {
        self.key_checking = false;
        let in_chat = self.screen == Screen::Chat;
        if in_chat {
            self.tool_status = None;
        }
        match result {
            Ok(()) => {
                match target {
                    KeyTarget::Pluto => self.api_key = key,
                    KeyTarget::Fly => self.fly_api_key = Some(key),
                }
                let cfg = Config {
                    api_key: self.api_key.clone(),
                    fly_api_key: self.fly_api_key.clone(),
                };
                match cfg.save() {
                    Ok(_) => {
                        self.key_input.clear();
                        self.key_error = None;
                        self.show_key = false;
                        if target == KeyTarget::Pluto && self.from_initial_onboarding {
                            self.screen = Screen::OnboardingFly;
                        } else {
                            self.from_initial_onboarding = false;
                            self.screen = Screen::Chat;
                            if target == KeyTarget::Fly && in_chat {
                                self.messages.push(ChatItem::ToolNote(
                                    "web search enabled (Fly)".to_string(),
                                ));
                                self.scroll_from_bottom = 0;
                            }
                        }
                    }
                    Err(e) => {
                        let msg = format!("Failed to save key: {e}");
                        if in_chat {
                            self.messages.push(ChatItem::Error(msg));
                        } else {
                            self.key_error = Some(msg);
                        }
                    }
                }
            }
            Err(msg) => {
                if in_chat {
                    self.messages.push(ChatItem::Error(msg));
                    self.scroll_from_bottom = 0;
                } else {
                    self.key_error = Some(msg);
                }
            }
        }
    }

    pub fn submit_message(&mut self) {
        if self.is_busy() {
            return;
        }

        let raw = self.input.take();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }

        match trimmed {
            "/quit" | "/exit" => {
                self.should_quit = true;
                return;
            }
            "/clear" => {
                self.messages.clear();
                self.api_history.clear();
                self.scroll_from_bottom = 0;
                self.current_tps = 0.0;
                return;
            }
            "/key" => {
                self.key_input.clear();
                self.key_error = None;
                self.show_key = false;
                self.screen = Screen::Onboarding;
                return;
            }
            "/fly" => {
                self.key_input.clear();
                self.key_error = None;
                self.show_key = false;
                self.screen = Screen::FlyKey;
                return;
            }
            "/fly clear" => {
                self.fly_api_key = None;
                let cfg = Config {
                    api_key: self.api_key.clone(),
                    fly_api_key: None,
                };
                let _ = cfg.save();
                self.messages
                    .push(ChatItem::ToolNote("web search disabled".to_string()));
                self.scroll_from_bottom = 0;
                return;
            }
            _ => {
                if let Some(rest) = trimmed.strip_prefix("/fly ") {
                    let key = rest.trim().to_string();
                    if !key.is_empty() {
                        self.key_checking = true;
                        self.tool_status = Some("checking Fly key...".to_string());
                        self.scroll_from_bottom = 0;
                        let client = self.http.clone();
                        let tx = self.key_check_tx.clone();
                        tokio::spawn(async move {
                            let res = api::validate_fly_key(client, key.clone()).await;
                            let _ = tx.send((KeyTarget::Fly, key, res));
                        });
                        return;
                    }
                }
            }
        }

        let clean = raw.trim_end().to_string();
        self.messages.push(ChatItem::User(clean.clone()));
        self.api_history.push(ApiMessage::user(clean));
        self.scroll_from_bottom = 0;
        self.web_searches_this_turn = 0;

        self.start_assistant_turn();
    }

    fn start_assistant_turn(&mut self) {
        self.messages.push(ChatItem::Assistant(String::new()));
        self.active_assistant_idx = Some(self.messages.len() - 1);

        let now = Instant::now();
        self.is_streaming = true;
        self.is_thinking = true;
        self.thinking_started = Some(now);
        self.stream_started = Some(now);
        self.token_samples.clear();
        self.total_stream_tokens = 0.0;
        self.current_tps = 0.0;

        let enable_web_search = self.fly_api_key.is_some();
        let handle = api::stream_chat(
            self.http.clone(),
            self.api_key.clone(),
            self.api_history.clone(),
            enable_web_search,
            self.stream_tx.clone(),
        );
        self.active_task = Some(handle);
    }

    pub fn cancel_active(&mut self) {
        if let Some(handle) = self.active_task.take() {
            handle.abort();
        }
        if let Some(id) = self.active_tool_call_id.take() {
            self.api_history
                .push(ApiMessage::tool_result(id, "Cancelled by user.".to_string()));
            self.messages
                .push(ChatItem::ToolNote("cancelled".to_string()));
        }
        if let Some(pb) = self.pending_approval.take() {
            self.api_history.push(ApiMessage::tool_result(
                pb.tool_call_id,
                "Cancelled by user.".to_string(),
            ));
        }
        while let Some(call) = self.tool_queue.pop_front() {
            self.api_history.push(ApiMessage::tool_result(
                call.id,
                "Cancelled by user.".to_string(),
            ));
        }
        if self.is_streaming {
            if let Some(idx) = self.active_assistant_idx {
                if let Some(ChatItem::Assistant(s)) = self.messages.get(idx) {
                    if s.is_empty() {
                        self.messages.remove(idx);
                    } else {
                        self.api_history.push(ApiMessage::assistant(s.clone()));
                    }
                }
            }
            self.finish_stream();
        }
        self.tool_status = None;
    }

    pub fn handle_stream_event(&mut self, ev: StreamEvent) {
        if !self.is_streaming {
            return;
        }
        match ev {
            StreamEvent::Reasoning(chunk) => {
                self.is_thinking = true;
                if self.thinking_started.is_none() {
                    self.thinking_started = Some(Instant::now());
                }
                self.record_tokens(&chunk);
            }
            StreamEvent::Content(chunk) => {
                self.is_thinking = false;
                self.record_tokens(&chunk);
                if let Some(idx) = self.active_assistant_idx {
                    if let Some(ChatItem::Assistant(s)) = self.messages.get_mut(idx) {
                        s.push_str(&chunk);
                    }
                }
            }
            StreamEvent::ToolCalls(calls) => {
                let mut partial_text: Option<String> = None;
                if let Some(idx) = self.active_assistant_idx {
                    if let Some(ChatItem::Assistant(s)) = self.messages.get(idx) {
                        if s.is_empty() {
                            self.messages.remove(idx);
                        } else {
                            partial_text = Some(s.clone());
                        }
                    }
                }
                self.finish_stream();
                self.api_history
                    .push(ApiMessage::assistant_tool_calls(partial_text, calls.clone()));
                self.tool_queue.extend(calls);
                self.process_next_tool();
            }
            StreamEvent::Done => {
                if let Some(idx) = self.active_assistant_idx {
                    if let Some(ChatItem::Assistant(s)) = self.messages.get(idx) {
                        if s.is_empty() {
                            self.messages.remove(idx);
                        } else {
                            self.api_history.push(ApiMessage::assistant(s.clone()));
                        }
                    }
                }
                self.finish_stream();
            }
            StreamEvent::Error(err) => {
                if let Some(idx) = self.active_assistant_idx {
                    if let Some(ChatItem::Assistant(s)) = self.messages.get(idx) {
                        if s.is_empty() {
                            self.messages.remove(idx);
                        }
                    }
                }
                if err.contains("(401)") || err.contains("(403)") {
                    Config::remove();
                }
                self.messages.push(ChatItem::Error(err));
                self.finish_stream();
            }
        }
    }

    fn process_next_tool(&mut self) {
        let Some(call) = self.tool_queue.pop_front() else {
            // All tool calls in this turn finished — let Pluto 1.8 continue
            self.start_assistant_turn();
            return;
        };

        let args: serde_json::Value =
            serde_json::from_str(&call.function.arguments).unwrap_or(serde_json::Value::Null);

        match call.function.name.as_str() {
            "bash" => {
                let cmd = args
                    .get("command")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if cmd.is_empty() {
                    self.api_history.push(ApiMessage::tool_result(
                        call.id,
                        "error: empty command".to_string(),
                    ));
                    self.process_next_tool();
                    return;
                }
                self.pending_approval = Some(PendingBash {
                    tool_call_id: call.id,
                    command: cmd,
                });
                self.scroll_from_bottom = 0;
            }
            "web_search" => {
                if self.web_searches_this_turn >= 2 {
                    self.api_history.push(ApiMessage::tool_result(
                        call.id,
                        "Web search limit reached for this turn (max 2). Answer with the information already gathered.".to_string(),
                    ));
                    self.process_next_tool();
                    return;
                }
                let query = args
                    .get("query")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if query.is_empty() {
                    self.api_history.push(ApiMessage::tool_result(
                        call.id,
                        "error: empty search query".to_string(),
                    ));
                    self.process_next_tool();
                    return;
                }
                let Some(fly_key) = self.fly_api_key.clone() else {
                    self.api_history.push(ApiMessage::tool_result(
                        call.id,
                        "error: Fly API key not configured. User can run /fly to enable web search."
                            .to_string(),
                    ));
                    self.process_next_tool();
                    return;
                };

                self.web_searches_this_turn += 1;
                self.messages
                    .push(ChatItem::ToolNote(format!("search: {query}")));
                self.tool_status = Some("searching...".to_string());
                self.active_tool_call_id = Some(call.id.clone());
                self.scroll_from_bottom = 0;

                let client = self.http.clone();
                let tx = self.tool_tx.clone();
                let id = call.id;
                let handle = tokio::spawn(async move {
                    let out = match api::fly_search(client, fly_key, query).await {
                        Ok(res) => res,
                        Err(err) => format!("search error: {err}"),
                    };
                    let _ = tx.send((id, out));
                });
                self.active_task = Some(handle);
            }
            other => {
                self.api_history.push(ApiMessage::tool_result(
                    call.id,
                    format!("error: unknown tool '{other}'"),
                ));
                self.process_next_tool();
            }
        }
    }

    pub fn approve_bash(&mut self) {
        let Some(pb) = self.pending_approval.take() else {
            return;
        };
        self.messages
            .push(ChatItem::ToolNote(format!("bash: {}", pb.command)));
        self.tool_status = Some("running...".to_string());
        self.active_tool_call_id = Some(pb.tool_call_id.clone());
        self.scroll_from_bottom = 0;

        let tx = self.tool_tx.clone();
        let id = pb.tool_call_id;
        let cmd = pb.command;
        let handle = tokio::spawn(async move {
            let out = tools::run_bash(cmd).await;
            let _ = tx.send((id, out));
        });
        self.active_task = Some(handle);
    }

    pub fn deny_bash(&mut self) {
        let Some(pb) = self.pending_approval.take() else {
            return;
        };
        self.messages
            .push(ChatItem::ToolNote(format!("denied: {}", pb.command)));
        self.api_history.push(ApiMessage::tool_result(
            pb.tool_call_id,
            "User denied command execution.".to_string(),
        ));
        self.scroll_from_bottom = 0;
        self.process_next_tool();
    }

    pub fn handle_tool_result(&mut self, tool_call_id: String, output: String) {
        if self.active_tool_call_id.as_deref() != Some(tool_call_id.as_str()) {
            return;
        }
        self.active_tool_call_id = None;
        self.active_task = None;
        self.tool_status = None;
        self.api_history
            .push(ApiMessage::tool_result(tool_call_id, output));
        self.process_next_tool();
    }

    pub fn on_tick(&mut self) {
        if self.is_streaming {
            self.recompute_tps();
        }
    }

    pub fn thinking_elapsed_secs(&self) -> f64 {
        self.thinking_started
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0)
    }

    pub fn scroll_up(&mut self, lines: usize) {
        let max_scroll = self.last_total_lines.saturating_sub(self.last_viewport_height);
        self.scroll_from_bottom = (self.scroll_from_bottom + lines).min(max_scroll);
    }

    pub fn scroll_down(&mut self, lines: usize) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(lines);
    }

    fn record_tokens(&mut self, chunk: &str) {
        let now = Instant::now();
        let est = (chunk.chars().count() as f64 / 4.0).max(1.0);
        self.total_stream_tokens += est;
        self.token_samples.push_back((now, est));
        self.recompute_tps();
    }

    fn recompute_tps(&mut self) {
        let now = Instant::now();
        let window = Duration::from_millis(1500);
        while let Some(&(ts, _)) = self.token_samples.front() {
            if now.duration_since(ts) > window {
                self.token_samples.pop_front();
            } else {
                break;
            }
        }

        if self.token_samples.len() >= 2 {
            let oldest = self.token_samples.front().unwrap().0;
            let span = now.duration_since(oldest).as_secs_f64();
            let sum: f64 = self.token_samples.iter().map(|(_, n)| *n).sum();
            if span >= 0.15 {
                self.current_tps = sum / span;
                return;
            }
        }

        if let Some(start) = self.stream_started {
            let elapsed = now.duration_since(start).as_secs_f64();
            if elapsed >= 0.05 && self.total_stream_tokens > 0.0 {
                self.current_tps = self.total_stream_tokens / elapsed;
            } else if self.token_samples.is_empty() {
                self.current_tps = 0.0;
            }
        }
    }

    fn finish_stream(&mut self) {
        self.is_streaming = false;
        self.is_thinking = false;
        self.thinking_started = None;
        self.active_assistant_idx = None;
        self.active_task = None;
        self.token_samples.clear();
    }
}
