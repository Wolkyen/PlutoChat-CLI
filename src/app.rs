use std::collections::VecDeque;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::api::{
    self, ApiMessage, MODELS, ReasoningEffort, SpeedMode, StreamEvent, StreamUsage, ToolCall,
};
use crate::config::{Config, OneshotWebMode, SpeedStatsMode};
use crate::input::TextInput;
use crate::theme::ThemeId;
use crate::tools;
use crate::undo::{BashUndoSnapshot, UndoReport};

#[derive(Debug, Clone)]
pub struct TurnSnapshot {
    pub user_prompt: String,
    pub messages_len: usize,
    pub api_history_len: usize,
    pub session_cost_usd: f64,
    pub last_top_tps: Option<f64>,
    pub last_low_tps: Option<f64>,
    pub bash_snapshots: Vec<BashUndoSnapshot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Onboarding,
    OnboardingFly,
    PlutoKey,
    FlyKey,
    Settings,
    OneshotSettings,
    Models,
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

#[derive(Debug, Clone)]
pub struct SlashSuggestion {
    pub cmd: String,
    pub desc: String,
    pub needs_arg: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct SlashCommand {
    pub cmd: &'static str,
    pub desc: &'static str,
    pub needs_arg: bool,
}

pub const SLASH_COMMANDS: &[SlashCommand] = &[
    SlashCommand { cmd: "/model", desc: "Switch AI model", needs_arg: false },
    SlashCommand { cmd: "/models", desc: "Switch AI model", needs_arg: false },
    SlashCommand { cmd: "/effort", desc: "Set reasoning effort (low / high)", needs_arg: false },
    SlashCommand { cmd: "/speed", desc: "Set Pluto 1.8 Lite speed (fast / ultrafast)", needs_arg: false },
    SlashCommand { cmd: "/fly answer", desc: "Ask Fly 1.8 Lite directly (ephemeral)", needs_arg: true },
    SlashCommand { cmd: "/theme", desc: "Switch UI theme", needs_arg: false },
    SlashCommand { cmd: "/retry", desc: "Regenerate the last response", needs_arg: false },
    SlashCommand { cmd: "/undo", desc: "Undo last turn & bash changes", needs_arg: false },
    SlashCommand { cmd: "/settings", desc: "Open settings", needs_arg: false },
    SlashCommand { cmd: "/clear", desc: "Clear conversation", needs_arg: false },
    SlashCommand { cmd: "/key", desc: "Update Wolkyen API key", needs_arg: false },
    SlashCommand { cmd: "/fly", desc: "Set Fly API key", needs_arg: false },
    SlashCommand { cmd: "/fly clear", desc: "Remove Fly API key", needs_arg: false },
    SlashCommand { cmd: "/quit", desc: "Exit PlutoChat", needs_arg: false },
    SlashCommand { cmd: "/exit", desc: "Exit PlutoChat", needs_arg: false },
];

pub const SETTINGS_COUNT: usize = 12;

const BASH_TIMEOUT_PRESETS: &[Option<u64>] = &[
    None,
    Some(30),
    Some(60),
    Some(120),
    Some(300),
    Some(900),
    Some(1800),
    Some(3600),
];

const ONESHOT_BASH_ROUND_PRESETS: &[Option<u32>] = &[
    None,
    Some(1),
    Some(2),
    Some(3),
    Some(5),
    Some(8),
    Some(10),
    Some(15),
    Some(20),
    Some(30),
    Some(50),
];

pub struct App {
    pub screen: Screen,
    pub api_key: String,
    pub fly_api_key: Option<String>,
    pub model: String,
    pub reasoning_effort: ReasoningEffort,
    pub lite_speed_mode: SpeedMode,
    pub bash_enabled: bool,
    pub bash_timeout_secs: Option<u64>,
    pub web_search_enabled: bool,
    pub web_search_max_per_turn: u8,
    pub web_fetch_enabled: bool,
    pub theme: ThemeId,
    pub speed_stats_mode: SpeedStatsMode,
    pub cost_calculator_enabled: bool,
    pub oneshot_model: String,
    pub oneshot_reasoning_effort: ReasoningEffort,
    pub oneshot_speed_mode: SpeedMode,
    pub oneshot_max_bash_rounds: Option<u32>,
    pub oneshot_web_mode: OneshotWebMode,
    pub oneshot_web_max_rounds: u8,

    pub key_input: TextInput,
    pub show_key: bool,
    pub key_checking: bool,
    pub key_error: Option<String>,
    key_return_screen: Screen,

    pub settings_index: usize,
    pub oneshot_settings_index: usize,
    pub settings_notice: Option<String>,
    pub models_index: usize,

    pub input: TextInput,
    pub slash_selected: usize,
    pub messages: Vec<ChatItem>,
    api_history: Vec<ApiMessage>,
    pub scroll_from_bottom: usize,
    pub last_total_lines: usize,
    pub last_viewport_height: usize,
    pub last_scrollbar_rect: Option<(u16, u16, u16)>,
    pub scroll_dragging: bool,
    pub update_available: Option<String>,
    undo_stack: Vec<TurnSnapshot>,
    active_bash_undo: Option<BashUndoSnapshot>,

    pub is_streaming: bool,
    pub is_thinking: bool,
    pub thinking_started: Option<Instant>,
    pub stream_started: Option<Instant>,
    pub active_assistant_idx: Option<usize>,

    // Tool execution & approval state
    tool_queue: VecDeque<ToolCall>,
    pub pending_approval: Option<PendingBash>,
    pub approval_view_full: bool,
    pub approval_scroll: usize,
    pub approval_max_scroll: usize,
    active_tool_call_id: Option<String>,
    pub tool_status: Option<String>,
    web_searches_this_turn: u8,
    from_initial_onboarding: bool,

    // Real-time tok/s tracking (sliding window + cumulative fallback)
    token_samples: VecDeque<(Instant, f64)>,
    total_stream_tokens: f64,
    pub current_tps: f64,
    stream_top_tps: Option<f64>,
    stream_low_tps: Option<f64>,
    turn_top_tps: Option<f64>,
    turn_low_tps: Option<f64>,
    pub last_top_tps: Option<f64>,
    pub last_low_tps: Option<f64>,

    // Session cost tracking based on wolkyen.com/docs/wolkyen-api rates
    session_cost_usd: f64,
    active_req_model: String,
    active_req_speed: SpeedMode,
    active_input_tokens: u64,
    active_output_chars: usize,
    active_usage: Option<StreamUsage>,

    pub no_color: bool,
    pub should_quit: bool,

    http: reqwest::Client,
    stream_tx: mpsc::UnboundedSender<StreamEvent>,
    pub stream_rx: mpsc::UnboundedReceiver<StreamEvent>,
    key_check_tx: mpsc::UnboundedSender<(KeyTarget, String, Result<(), String>)>,
    pub key_check_rx: mpsc::UnboundedReceiver<(KeyTarget, String, Result<(), String>)>,
    tool_tx: mpsc::UnboundedSender<(String, String)>,
    pub tool_rx: mpsc::UnboundedReceiver<(String, String)>,
    fly_answer_tx: mpsc::UnboundedSender<Result<String, String>>,
    pub fly_answer_rx: mpsc::UnboundedReceiver<Result<String, String>>,
    pub update_check_tx: mpsc::UnboundedSender<Option<String>>,
    pub update_check_rx: mpsc::UnboundedReceiver<Option<String>>,
    active_task: Option<JoinHandle<()>>,
}

impl App {
    pub fn new(existing_config: Option<Config>) -> Self {
        let (stream_tx, stream_rx) = mpsc::unbounded_channel();
        let (key_check_tx, key_check_rx) = mpsc::unbounded_channel();
        let (tool_tx, tool_rx) = mpsc::unbounded_channel();
        let (fly_answer_tx, fly_answer_rx) = mpsc::unbounded_channel();
        let (update_check_tx, update_check_rx) = mpsc::unbounded_channel();
        let no_color = std::env::var_os("NO_COLOR").is_some();

        let (screen, cfg, from_initial_onboarding) = match existing_config {
            Some(cfg) => (Screen::Chat, cfg, false),
            None => (Screen::Onboarding, Config::default(), true),
        };

        let models_index = MODELS
            .iter()
            .position(|m| m.id == cfg.model)
            .unwrap_or(0);

        let http = reqwest::Client::builder()
            .user_agent(concat!("plutochat/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("failed to initialize HTTP client");

        Self {
            screen,
            api_key: cfg.api_key,
            fly_api_key: cfg.fly_api_key,
            model: cfg.model.clone(),
            reasoning_effort: cfg.reasoning_effort,
            lite_speed_mode: cfg.lite_speed_mode,
            bash_enabled: cfg.bash_enabled,
            bash_timeout_secs: cfg.bash_timeout_secs,
            web_search_enabled: cfg.web_search_enabled,
            web_search_max_per_turn: cfg.web_search_max_per_turn,
            web_fetch_enabled: cfg.web_fetch_enabled,
            theme: cfg.theme,
            speed_stats_mode: cfg.speed_stats_mode,
            cost_calculator_enabled: cfg.cost_calculator_enabled,
            oneshot_model: cfg.oneshot_model,
            oneshot_reasoning_effort: cfg.oneshot_reasoning_effort,
            oneshot_speed_mode: cfg.oneshot_speed_mode,
            oneshot_max_bash_rounds: cfg.oneshot_max_bash_rounds,
            oneshot_web_mode: cfg.oneshot_web_mode,
            oneshot_web_max_rounds: cfg.oneshot_web_max_rounds,

            key_input: TextInput::new(),
            show_key: false,
            key_checking: false,
            key_error: None,
            key_return_screen: Screen::Chat,

            settings_index: 0,
            oneshot_settings_index: 0,
            settings_notice: None,
            models_index,

            input: TextInput::new(),
            slash_selected: 0,
            messages: Vec::new(),
            api_history: Vec::new(),
            scroll_from_bottom: 0,
            last_total_lines: 0,
            last_viewport_height: 0,
            last_scrollbar_rect: None,
            scroll_dragging: false,
            update_available: None,
            undo_stack: Vec::new(),
            active_bash_undo: None,

            is_streaming: false,
            is_thinking: false,
            thinking_started: None,
            stream_started: None,
            active_assistant_idx: None,

            tool_queue: VecDeque::new(),
            pending_approval: None,
            approval_view_full: false,
            approval_scroll: 0,
            approval_max_scroll: 0,
            active_tool_call_id: None,
            tool_status: None,
            web_searches_this_turn: 0,
            from_initial_onboarding,

            token_samples: VecDeque::new(),
            total_stream_tokens: 0.0,
            current_tps: 0.0,
            stream_top_tps: None,
            stream_low_tps: None,
            turn_top_tps: None,
            turn_low_tps: None,
            last_top_tps: None,
            last_low_tps: None,

            session_cost_usd: 0.0,
            active_req_model: cfg.model.clone(),
            active_req_speed: cfg.lite_speed_mode,
            active_input_tokens: 0,
            active_output_chars: 0,
            active_usage: None,

            no_color,
            should_quit: false,

            http,
            stream_tx,
            stream_rx,
            key_check_tx,
            key_check_rx,
            tool_tx,
            tool_rx,
            fly_answer_tx,
            fly_answer_rx,
            update_check_tx,
            update_check_rx,
            active_task: None,
        }
    }

    pub fn current_config(&self) -> Config {
        Config {
            api_key: self.api_key.clone(),
            fly_api_key: self.fly_api_key.clone(),
            model: self.model.clone(),
            reasoning_effort: self.reasoning_effort,
            lite_speed_mode: self.lite_speed_mode,
            bash_enabled: self.bash_enabled,
            bash_timeout_secs: self.bash_timeout_secs,
            web_search_enabled: self.web_search_enabled,
            web_search_max_per_turn: self.web_search_max_per_turn,
            web_fetch_enabled: self.web_fetch_enabled,
            theme: self.theme,
            speed_stats_mode: self.speed_stats_mode,
            cost_calculator_enabled: self.cost_calculator_enabled,
            oneshot_model: self.oneshot_model.clone(),
            oneshot_reasoning_effort: self.oneshot_reasoning_effort,
            oneshot_speed_mode: self.oneshot_speed_mode,
            oneshot_max_bash_rounds: self.oneshot_max_bash_rounds,
            oneshot_web_mode: self.oneshot_web_mode,
            oneshot_web_max_rounds: self.oneshot_web_max_rounds,
        }
    }

    pub fn save_config(&self) -> Result<(), String> {
        self.current_config()
            .save()
            .map(|_| ())
            .map_err(|e| format!("Failed to save config: {e}"))
    }

    pub fn effective_web_search(&self) -> bool {
        self.web_search_enabled && self.fly_api_key.is_some()
    }

    pub fn model_display(&self) -> String {
        api::model_display_name(&self.model)
    }

    pub fn filtered_slash_commands(&self) -> Vec<SlashSuggestion> {
        if self.screen != Screen::Chat || self.pending_approval.is_some() || self.is_busy() {
            return Vec::new();
        }
        let text = self.input.text();
        if !text.starts_with('/') || text.contains('\n') {
            return Vec::new();
        }

        // Dynamic model completions for `/model <prefix>` and `/models <prefix>`
        let model_prefix = if let Some(rest) = strip_prefix_ci(text, "/models ") {
            Some(("/models ", rest))
        } else if let Some(rest) = strip_prefix_ci(text, "/model ") {
            Some(("/model ", rest))
        } else {
            None
        };

        if let Some((prefix, rest)) = model_prefix {
            let q = rest.trim().to_lowercase();
            return MODELS
                .iter()
                .filter(|m| {
                    q.is_empty()
                        || m.display.to_lowercase().starts_with(&q)
                        || m.id.starts_with(&q)
                        || m.aliases.iter().any(|a| a.starts_with(&q))
                })
                .map(|m| SlashSuggestion {
                    cmd: format!("{prefix}{}", m.display),
                    desc: format!("Use {} ({})", m.display, m.id),
                    needs_arg: false,
                })
                .collect();
        }

        // Dynamic effort completions for `/effort <prefix>` (only when model supports low / high)
        if let Some(rest) = strip_prefix_ci(text, "/effort ") {
            if !api::supports_reasoning_effort(&self.model) {
                return Vec::new();
            }
            let q = rest.trim().to_lowercase();
            let options = [
                ("low", "Low", "Faster responses with lighter reasoning"),
                ("high", "High", "Deeper reasoning (default)"),
            ];
            return options
                .into_iter()
                .filter(|(id, disp, _)| {
                    q.is_empty() || id.starts_with(&q) || disp.to_lowercase().starts_with(&q)
                })
                .map(|(id, _, desc)| SlashSuggestion {
                    cmd: format!("/effort {id}"),
                    desc: desc.to_string(),
                    needs_arg: false,
                })
                .collect();
        }

        // Dynamic theme completions for `/theme <prefix>`
        if let Some(rest) = strip_prefix_ci(text, "/theme ") {
            let q = rest.trim().to_lowercase();
            return ThemeId::ALL
                .iter()
                .filter(|t| {
                    q.is_empty()
                        || t.as_config_str().starts_with(&q)
                        || t.display().to_lowercase().starts_with(&q)
                        || t.as_config_str().contains(&q)
                        || t.display().to_lowercase().contains(&q)
                })
                .map(|t| SlashSuggestion {
                    cmd: format!("/theme {}", t.as_config_str()),
                    desc: format!("Switch to {}", t.display()),
                    needs_arg: false,
                })
                .collect();
        }

        // Dynamic speed completions for `/speed <prefix>` (only when Pluto 1.8 Lite is selected)
        if let Some(rest) = strip_prefix_ci(text, "/speed ") {
            if !api::supports_speed_mode(&self.model) {
                return Vec::new();
            }
            let q = rest.trim().to_lowercase();
            let options = [
                ("fast", "Fast", "Fast mode (default)"),
                ("ultrafast", "Ultrafast", "Ultrafast mode (Wolkyen Pro)"),
            ];
            return options
                .into_iter()
                .filter(|(id, disp, _)| {
                    q.is_empty() || id.starts_with(&q) || disp.to_lowercase().starts_with(&q)
                })
                .map(|(id, _, desc)| SlashSuggestion {
                    cmd: format!("/speed {id}"),
                    desc: desc.to_string(),
                    needs_arg: false,
                })
                .collect();
        }

        let needle = text.to_lowercase();
        let has_effort = api::supports_reasoning_effort(&self.model);
        let has_speed = api::supports_speed_mode(&self.model);
        SLASH_COMMANDS
            .iter()
            .filter(|c| {
                if c.cmd == "/effort" && !has_effort {
                    return false;
                }
                if c.cmd == "/speed" && !has_speed {
                    return false;
                }
                c.cmd.to_lowercase().starts_with(&needle)
            })
            .map(|c| SlashSuggestion {
                cmd: c.cmd.to_string(),
                desc: c.desc.to_string(),
                needs_arg: c.needs_arg,
            })
            .collect()
    }

    pub fn clamp_slash_selection(&mut self) {
        let len = self.filtered_slash_commands().len();
        if len == 0 {
            self.slash_selected = 0;
        } else if self.slash_selected >= len {
            self.slash_selected = len - 1;
        }
    }

    pub fn slash_move_up(&mut self) {
        let len = self.filtered_slash_commands().len();
        if len == 0 {
            return;
        }
        if self.slash_selected == 0 {
            self.slash_selected = len - 1;
        } else {
            self.slash_selected -= 1;
        }
    }

    pub fn slash_move_down(&mut self) {
        let len = self.filtered_slash_commands().len();
        if len == 0 {
            return;
        }
        self.slash_selected = (self.slash_selected + 1) % len;
    }

    pub fn slash_autocomplete(&mut self) -> bool {
        let matches = self.filtered_slash_commands();
        let Some(item) = matches.get(self.slash_selected) else {
            return false;
        };
        let mut completed = item.cmd.clone();
        if item.needs_arg {
            completed.push(' ');
        } else if completed == "/model"
            || completed == "/models"
            || completed == "/effort"
            || completed == "/speed"
            || completed == "/theme"
        {
            // Add trailing space on Tab so argument completions appear immediately
            completed.push(' ');
        }
        self.input.clear();
        self.input.insert_str(&completed);
        self.slash_selected = 0;
        self.clamp_slash_selection();
        true
    }

    pub fn open_models(&mut self) {
        self.models_index = MODELS
            .iter()
            .position(|m| m.id == self.model)
            .unwrap_or(0);
        self.screen = Screen::Models;
    }

    pub fn models_move_up(&mut self) {
        if self.models_index == 0 {
            self.models_index = MODELS.len() - 1;
        } else {
            self.models_index -= 1;
        }
    }

    pub fn models_move_down(&mut self) {
        self.models_index = (self.models_index + 1) % MODELS.len();
    }

    pub fn models_confirm(&mut self) {
        if let Some(spec) = MODELS.get(self.models_index) {
            self.select_model(spec.id, spec.display);
        }
        self.screen = Screen::Chat;
    }

    fn select_model(&mut self, id: &str, display: &str) {
        self.model = id.to_string();
        let _ = self.save_config();
        let mode_str = if api::supports_speed_mode(id) {
            self.lite_speed_mode.display()
        } else {
            self.reasoning_effort.display()
        };
        self.messages.push(ChatItem::ToolNote(format!(
            "model: {display} ({mode_str})"
        )));
        self.scroll_from_bottom = 0;
    }

    fn set_effort(&mut self, effort: ReasoningEffort) {
        if !api::supports_reasoning_effort(&self.model) {
            self.messages.push(ChatItem::Error(
                "Reasoning effort is only supported on Pluto 1.8 and M2.".to_string(),
            ));
            self.scroll_from_bottom = 0;
            return;
        }
        self.reasoning_effort = effort;
        let _ = self.save_config();
        self.messages.push(ChatItem::ToolNote(format!(
            "effort: {} ({})",
            effort.display(),
            self.model_display()
        )));
        self.scroll_from_bottom = 0;
    }

    fn set_speed(&mut self, mode: SpeedMode) {
        if !api::supports_speed_mode(&self.model) {
            self.messages.push(ChatItem::Error(
                "Speed mode is only supported on Pluto 1.8 Lite. Switch with /model Pluto 1.8 Lite"
                    .to_string(),
            ));
            self.scroll_from_bottom = 0;
            return;
        }
        self.lite_speed_mode = mode;
        let _ = self.save_config();
        self.messages.push(ChatItem::ToolNote(format!(
            "speed: {} (Pluto 1.8 Lite)",
            mode.display()
        )));
        self.scroll_from_bottom = 0;
    }

    pub fn open_settings(&mut self) {
        self.settings_notice = None;
        self.screen = Screen::Settings;
    }

    pub fn close_settings_and_save(&mut self) {
        if let Err(err) = self.save_config() {
            self.settings_notice = Some(err);
            return;
        }
        self.settings_notice = None;
        self.screen = Screen::Chat;
    }

    pub fn settings_move_up(&mut self) {
        self.settings_notice = None;
        if self.settings_index == 0 {
            self.settings_index = SETTINGS_COUNT - 1;
        } else {
            self.settings_index -= 1;
        }
    }

    pub fn settings_move_down(&mut self) {
        self.settings_notice = None;
        self.settings_index = (self.settings_index + 1) % SETTINGS_COUNT;
    }

    pub fn settings_activate(&mut self) {
        self.settings_notice = None;
        match self.settings_index {
            0 => {
                self.key_input.clear();
                self.key_error = None;
                self.show_key = false;
                self.key_return_screen = Screen::Settings;
                self.screen = Screen::PlutoKey;
            }
            1 => {
                self.key_input.clear();
                self.key_error = None;
                self.show_key = false;
                self.key_return_screen = Screen::Settings;
                self.screen = Screen::FlyKey;
            }
            2 => {
                if api::supports_speed_mode(&self.model) {
                    self.lite_speed_mode = self.lite_speed_mode.toggled();
                } else {
                    self.reasoning_effort = self.reasoning_effort.toggled();
                }
            }
            3 => {
                if self.fly_api_key.is_none() {
                    self.key_input.clear();
                    self.key_error = None;
                    self.show_key = false;
                    self.key_return_screen = Screen::Settings;
                    self.screen = Screen::FlyKey;
                } else {
                    self.web_search_enabled = !self.web_search_enabled;
                }
            }
            4 => self.settings_adjust(1),
            5 => self.web_fetch_enabled = !self.web_fetch_enabled,
            6 => self.bash_enabled = !self.bash_enabled,
            7 => self.settings_adjust(1),
            8 => self.theme = self.theme.step(1),
            9 => self.speed_stats_mode = self.speed_stats_mode.toggled(),
            10 => self.cost_calculator_enabled = !self.cost_calculator_enabled,
            11 => {
                self.oneshot_settings_index = 0;
                self.screen = Screen::OneshotSettings;
            }
            _ => {}
        }
    }

    pub fn settings_adjust(&mut self, dir: i32) {
        self.settings_notice = None;
        match self.settings_index {
            2 => {
                if api::supports_speed_mode(&self.model) {
                    self.lite_speed_mode = self.lite_speed_mode.toggled();
                } else {
                    self.reasoning_effort = self.reasoning_effort.toggled();
                }
            }
            3 => {
                if self.fly_api_key.is_some() {
                    self.web_search_enabled = !self.web_search_enabled;
                } else {
                    self.settings_notice = Some("Set a Fly API key first".to_string());
                }
            }
            4 => {
                let cur = self.web_search_max_per_turn as i32;
                let next = (cur + dir).clamp(1, 10);
                self.web_search_max_per_turn = next as u8;
            }
            5 => {
                self.web_fetch_enabled = !self.web_fetch_enabled;
            }
            6 => {
                self.bash_enabled = !self.bash_enabled;
            }
            7 => {
                let idx = BASH_TIMEOUT_PRESETS
                    .iter()
                    .position(|&v| v == self.bash_timeout_secs)
                    .unwrap_or(0) as i32;
                let len = BASH_TIMEOUT_PRESETS.len() as i32;
                let next = (idx + dir).rem_euclid(len) as usize;
                self.bash_timeout_secs = BASH_TIMEOUT_PRESETS[next];
            }
            8 => {
                self.theme = self.theme.step(dir);
            }
            9 => {
                self.speed_stats_mode = self.speed_stats_mode.toggled();
            }
            10 => {
                self.cost_calculator_enabled = !self.cost_calculator_enabled;
            }
            11 if dir > 0 => {
                self.oneshot_settings_index = 0;
                self.screen = Screen::OneshotSettings;
            }
            _ => {}
        }
    }

    pub fn settings_clear_selected(&mut self) {
        self.settings_notice = None;
        match self.settings_index {
            1 => {
                self.fly_api_key = None;
                self.settings_notice = Some("Fly API key cleared".to_string());
            }
            2 => {
                if api::supports_speed_mode(&self.model) {
                    self.lite_speed_mode = SpeedMode::Fast;
                } else {
                    self.reasoning_effort = ReasoningEffort::High;
                }
            }
            7 => {
                self.bash_timeout_secs = None;
            }
            8 => {
                self.theme = ThemeId::default();
            }
            9 => {
                self.speed_stats_mode = SpeedStatsMode::default();
            }
            10 => {
                self.cost_calculator_enabled = true;
            }
            _ => {}
        }
    }

    pub fn oneshot_settings_count(&self) -> usize {
        if self.oneshot_web_mode.is_enabled() {
            5
        } else {
            4
        }
    }

    pub fn oneshot_settings_move_up(&mut self) {
        self.settings_notice = None;
        let count = self.oneshot_settings_count();
        if self.oneshot_settings_index == 0 {
            self.oneshot_settings_index = count - 1;
        } else {
            self.oneshot_settings_index -= 1;
        }
    }

    pub fn oneshot_settings_move_down(&mut self) {
        self.settings_notice = None;
        let count = self.oneshot_settings_count();
        self.oneshot_settings_index = (self.oneshot_settings_index + 1) % count;
    }

    pub fn oneshot_settings_adjust(&mut self, dir: i32) {
        self.settings_notice = None;
        match self.oneshot_settings_index {
            0 => {
                let idx = MODELS
                    .iter()
                    .position(|m| m.id == self.oneshot_model)
                    .unwrap_or(0) as i32;
                let len = MODELS.len() as i32;
                let next = (idx + dir).rem_euclid(len) as usize;
                self.oneshot_model = MODELS[next].id.to_string();
            }
            1 => {
                if api::supports_speed_mode(&self.oneshot_model) {
                    self.oneshot_speed_mode = self.oneshot_speed_mode.toggled();
                } else {
                    self.oneshot_reasoning_effort = self.oneshot_reasoning_effort.toggled();
                }
            }
            2 => {
                let idx = ONESHOT_BASH_ROUND_PRESETS
                    .iter()
                    .position(|&v| v == self.oneshot_max_bash_rounds)
                    .unwrap_or(0) as i32;
                let len = ONESHOT_BASH_ROUND_PRESETS.len() as i32;
                let next = (idx + dir).rem_euclid(len) as usize;
                self.oneshot_max_bash_rounds = ONESHOT_BASH_ROUND_PRESETS[next];
            }
            3 => {
                self.oneshot_web_mode = self.oneshot_web_mode.step(dir);
                if !self.oneshot_web_mode.is_enabled() && self.oneshot_settings_index >= 4 {
                    self.oneshot_settings_index = 3;
                }
            }
            4 => {
                let cur = self.oneshot_web_max_rounds as i32;
                let next = (cur + dir).clamp(1, 20);
                self.oneshot_web_max_rounds = next as u8;
            }
            _ => {}
        }
    }

    pub fn oneshot_settings_clear_selected(&mut self) {
        self.settings_notice = None;
        match self.oneshot_settings_index {
            0 => {
                self.oneshot_model = "pluto-1.8".to_string();
            }
            1 => {
                if api::supports_speed_mode(&self.oneshot_model) {
                    self.oneshot_speed_mode = SpeedMode::Fast;
                } else {
                    self.oneshot_reasoning_effort = ReasoningEffort::High;
                }
            }
            2 => {
                self.oneshot_max_bash_rounds = None;
            }
            3 => {
                self.oneshot_web_mode = OneshotWebMode::Both;
            }
            4 => {
                self.oneshot_web_max_rounds = 2;
            }
            _ => {}
        }
    }

    pub fn close_oneshot_settings(&mut self) {
        let _ = self.save_config();
        self.settings_notice = None;
        self.screen = Screen::Settings;
    }

    pub fn cancel_key_prompt(&mut self) {
        self.key_input.clear();
        self.key_error = None;
        self.key_checking = false;
        match self.screen {
            Screen::Onboarding => {
                self.should_quit = true;
            }
            Screen::OnboardingFly => {
                self.from_initial_onboarding = false;
                self.screen = Screen::Chat;
            }
            Screen::PlutoKey | Screen::FlyKey => {
                self.screen = self.key_return_screen;
            }
            Screen::Settings | Screen::OneshotSettings | Screen::Models | Screen::Chat => {}
        }
    }

    pub fn clear_chat(&mut self) {
        self.messages.clear();
        self.api_history.clear();
        self.undo_stack.clear();
        self.active_bash_undo = None;
        self.scroll_from_bottom = 0;
        self.current_tps = 0.0;
        self.stream_top_tps = None;
        self.stream_low_tps = None;
        self.turn_top_tps = None;
        self.turn_low_tps = None;
        self.last_top_tps = None;
        self.last_low_tps = None;
        self.session_cost_usd = 0.0;
        self.active_input_tokens = 0;
        self.active_output_chars = 0;
        self.active_usage = None;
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
                    KeyTarget::Fly => {
                        self.fly_api_key = Some(key);
                        self.web_search_enabled = true;
                    }
                }
                match self.save_config() {
                    Ok(()) => {
                        self.key_input.clear();
                        self.key_error = None;
                        self.show_key = false;
                        if target == KeyTarget::Pluto && self.from_initial_onboarding {
                            self.screen = Screen::OnboardingFly;
                        } else if self.screen == Screen::PlutoKey || self.screen == Screen::FlyKey {
                            let dest = self.key_return_screen;
                            self.screen = dest;
                            if dest == Screen::Chat && target == KeyTarget::Fly {
                                self.messages.push(ChatItem::ToolNote(
                                    "web search enabled (Fly)".to_string(),
                                ));
                                self.scroll_from_bottom = 0;
                            }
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
                    Err(msg) => {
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

        // If the slash command menu is open and user presses Enter:
        // - If selected command needs an argument (e.g. `/fly answer`), autocomplete with space.
        // - Otherwise execute the selected command immediately.
        let matches = self.filtered_slash_commands();
        let raw = if !matches.is_empty() {
            if let Some(sel) = matches.get(self.slash_selected) {
                if sel.needs_arg {
                    let cmd = sel.cmd.clone();
                    self.input.clear();
                    self.input.insert_str(&cmd);
                    self.input.insert_char(' ');
                    self.clamp_slash_selection();
                    return;
                }
                let cmd = sel.cmd.clone();
                self.input.clear();
                self.slash_selected = 0;
                cmd
            } else {
                self.slash_selected = 0;
                self.input.take()
            }
        } else {
            self.slash_selected = 0;
            self.input.take()
        };

        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }

        let lower = trimmed.to_lowercase();

        // Exact slash commands
        match lower.as_str() {
            "/quit" | "/exit" => {
                self.should_quit = true;
                return;
            }
            "/clear" => {
                self.clear_chat();
                return;
            }
            "/settings" => {
                self.open_settings();
                return;
            }
            "/model" | "/models" => {
                self.open_models();
                return;
            }
            "/effort" => {
                self.set_effort(self.reasoning_effort.toggled());
                return;
            }
            "/speed" => {
                self.set_speed(self.lite_speed_mode.toggled());
                return;
            }
            "/theme" => {
                let next = self.theme.step(1);
                self.set_theme(next);
                return;
            }
            "/retry" => {
                self.retry_last_turn();
                return;
            }
            "/undo" => {
                self.undo_last_turn();
                return;
            }
            "/key" => {
                self.key_input.clear();
                self.key_error = None;
                self.show_key = false;
                self.key_return_screen = Screen::Chat;
                self.screen = Screen::PlutoKey;
                return;
            }
            "/fly" => {
                self.key_input.clear();
                self.key_error = None;
                self.show_key = false;
                self.key_return_screen = Screen::Chat;
                self.screen = Screen::FlyKey;
                return;
            }
            "/fly clear" => {
                self.fly_api_key = None;
                let _ = self.save_config();
                self.messages
                    .push(ChatItem::ToolNote("web search disabled".to_string()));
                self.scroll_from_bottom = 0;
                return;
            }
            _ => {}
        }

        // `/model <name>` or `/models <name>`
        if let Some(rest) = strip_prefix_ci(trimmed, "/models ")
            .or_else(|| strip_prefix_ci(trimmed, "/model "))
        {
            let arg = rest.trim();
            if let Some(spec) = api::resolve_model(arg) {
                self.select_model(spec.id, spec.display);
            } else {
                self.messages.push(ChatItem::Error(format!(
                    "Unknown model '{arg}'. Try: Pluto 1.8, Pluto 1.8 Lite, M2"
                )));
                self.scroll_from_bottom = 0;
            }
            return;
        }

        // `/effort <low|high>`
        if let Some(rest) = strip_prefix_ci(trimmed, "/effort ") {
            let arg = rest.trim();
            if let Some(effort) = ReasoningEffort::parse(arg) {
                self.set_effort(effort);
            } else {
                self.messages.push(ChatItem::Error(format!(
                    "Unknown effort '{arg}'. Use: /effort low or /effort high"
                )));
                self.scroll_from_bottom = 0;
            }
            return;
        }

        // `/speed <fast|ultrafast>`
        if let Some(rest) = strip_prefix_ci(trimmed, "/speed ") {
            let arg = rest.trim();
            if let Some(mode) = SpeedMode::parse(arg) {
                self.set_speed(mode);
            } else {
                self.messages.push(ChatItem::Error(format!(
                    "Unknown speed '{arg}'. Use: /speed fast or /speed ultrafast"
                )));
                self.scroll_from_bottom = 0;
            }
            return;
        }

        // `/theme <name>`
        if let Some(rest) = strip_prefix_ci(trimmed, "/theme ") {
            let arg = rest.trim();
            if let Some(theme) = ThemeId::parse(arg) {
                self.set_theme(theme);
            } else {
                let names: Vec<&str> = ThemeId::ALL.iter().map(|t| t.as_config_str()).collect();
                self.messages.push(ChatItem::Error(format!(
                    "Unknown theme '{arg}'. Available: {}",
                    names.join(", ")
                )));
                self.scroll_from_bottom = 0;
            }
            return;
        }

        // `/fly answer "prompt"` or `/fly answer prompt` (uses fly-1.8-lite; NOT added to api_history!)
        if let Some(rest) = strip_prefix_ci(trimmed, "/fly answer") {
            let prompt = unquote(rest.trim());
            if prompt.is_empty() {
                self.messages.push(ChatItem::Error(
                    "Usage: /fly answer \"your question\"".to_string(),
                ));
                self.scroll_from_bottom = 0;
                return;
            }
            let Some(fly_key) = self.fly_api_key.clone() else {
                self.messages.push(ChatItem::Error(
                    "Fly API key not set — run /fly or /settings to add one.".to_string(),
                ));
                self.scroll_from_bottom = 0;
                return;
            };

            // Displayed in chat, intentionally NOT added to `self.api_history`
            self.messages.push(ChatItem::User(prompt.clone()));
            self.messages
                .push(ChatItem::ToolNote("fly 1.8 lite (not in AI memory)".to_string()));
            self.tool_status = Some("searching...".to_string());
            self.scroll_from_bottom = 0;

            let client = self.http.clone();
            let tx = self.fly_answer_tx.clone();
            let handle = tokio::spawn(async move {
                let res = api::fly_answer(client, fly_key, prompt).await;
                let _ = tx.send(res);
            });
            self.active_task = Some(handle);
            return;
        }

        // `/fly <key>`
        if let Some(rest) = strip_prefix_ci(trimmed, "/fly ") {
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

        let clean = raw.trim_end().to_string();
        self.undo_stack.push(TurnSnapshot {
            user_prompt: clean.clone(),
            messages_len: self.messages.len(),
            api_history_len: self.api_history.len(),
            session_cost_usd: self.session_cost_usd,
            last_top_tps: self.last_top_tps,
            last_low_tps: self.last_low_tps,
            bash_snapshots: Vec::new(),
        });
        if self.undo_stack.len() > 25 {
            self.undo_stack.remove(0);
        }
        self.messages.push(ChatItem::User(clean.clone()));
        self.api_history.push(ApiMessage::user(clean));
        self.scroll_from_bottom = 0;
        self.web_searches_this_turn = 0;
        self.turn_top_tps = None;
        self.turn_low_tps = None;

        self.start_assistant_turn();
    }

    pub fn handle_fly_answer_result(&mut self, result: Result<String, String>) {
        self.active_task = None;
        self.tool_status = None;
        match result {
            Ok(answer) => {
                // Printed like an assistant message, but NOT pushed to `self.api_history`
                self.messages.push(ChatItem::Assistant(answer));
            }
            Err(err) => {
                self.messages.push(ChatItem::Error(err));
            }
        }
        self.scroll_from_bottom = 0;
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
        self.stream_top_tps = None;
        self.stream_low_tps = None;

        self.active_req_model = self.model.clone();
        self.active_req_speed = self.lite_speed_mode;
        self.active_input_tokens = estimate_history_tokens(&self.api_history);
        self.active_output_chars = 0;
        self.active_usage = None;

        let handle = api::stream_chat(
            self.http.clone(),
            self.api_key.clone(),
            self.model.clone(),
            self.reasoning_effort,
            self.lite_speed_mode,
            self.api_history.clone(),
            self.bash_enabled,
            self.effective_web_search(),
            self.web_fetch_enabled,
            false,
            self.stream_tx.clone(),
        );
        self.active_task = Some(handle);
    }

    pub fn cancel_active(&mut self) {
        if let Some(handle) = self.active_task.take() {
            handle.abort();
        }
        if let Some(id) = self.active_tool_call_id.take() {
            if let Some(mut snap) = self.active_bash_undo.take() {
                snap.capture_post();
                if let Some(turn) = self.undo_stack.last_mut() {
                    turn.bash_snapshots.push(snap);
                }
            }
            self.api_history
                .push(ApiMessage::tool_result(id, "Cancelled by user.".to_string()));
            self.messages
                .push(ChatItem::ToolNote("cancelled".to_string()));
        }
        if let Some(pb) = self.pending_approval.take() {
            self.approval_view_full = false;
            self.approval_scroll = 0;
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
            self.finish_stream(false, false, false);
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
                self.active_output_chars += chunk.chars().count();
                self.record_tokens(&chunk);
            }
            StreamEvent::Content(chunk) => {
                self.is_thinking = false;
                self.active_output_chars += chunk.chars().count();
                self.record_tokens(&chunk);
                if let Some(idx) = self.active_assistant_idx {
                    if let Some(ChatItem::Assistant(s)) = self.messages.get_mut(idx) {
                        s.push_str(&chunk);
                    }
                }
            }
            StreamEvent::Usage(usage) => {
                self.active_usage = Some(usage);
            }
            StreamEvent::ToolCalls(calls) => {
                for tc in &calls {
                    self.active_output_chars +=
                        tc.function.name.chars().count() + tc.function.arguments.chars().count();
                }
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
                self.finish_stream(false, true, true);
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
                self.finish_stream(true, true, true);
            }
            StreamEvent::Error(err) => {
                if let Some(idx) = self.active_assistant_idx {
                    if let Some(ChatItem::Assistant(s)) = self.messages.get(idx) {
                        if s.is_empty() {
                            self.messages.remove(idx);
                        }
                    }
                }
                self.messages.push(ChatItem::Error(err));
                self.finish_stream(false, false, false);
            }
        }
    }

    fn process_next_tool(&mut self) {
        let Some(call) = self.tool_queue.pop_front() else {
            self.start_assistant_turn();
            return;
        };

        let args: serde_json::Value =
            serde_json::from_str(&call.function.arguments).unwrap_or(serde_json::Value::Null);

        match call.function.name.as_str() {
            "bash" => {
                if !self.bash_enabled {
                    self.api_history.push(ApiMessage::tool_result(
                        call.id,
                        "error: bash tool is disabled in settings.".to_string(),
                    ));
                    self.process_next_tool();
                    return;
                }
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
                self.approval_view_full = false;
                self.approval_scroll = 0;
                self.scroll_from_bottom = 0;
            }
            "web_search" => {
                if !self.effective_web_search() {
                    self.api_history.push(ApiMessage::tool_result(
                        call.id,
                        "error: web search is disabled or Fly API key is not configured."
                            .to_string(),
                    ));
                    self.process_next_tool();
                    return;
                }
                if self.web_searches_this_turn >= self.web_search_max_per_turn {
                    self.api_history.push(ApiMessage::tool_result(
                        call.id,
                        format!(
                            "Web search limit reached for this turn (max {}). Answer with the information already gathered.",
                            self.web_search_max_per_turn
                        ),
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
                        "error: Fly API key not configured. User can run /fly or /settings."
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
            "web_fetch" => {
                if !self.web_fetch_enabled {
                    self.api_history.push(ApiMessage::tool_result(
                        call.id,
                        "error: web_fetch tool is disabled in settings.".to_string(),
                    ));
                    self.process_next_tool();
                    return;
                }
                let url = args
                    .get("url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if url.is_empty() {
                    self.api_history.push(ApiMessage::tool_result(
                        call.id,
                        "error: empty URL".to_string(),
                    ));
                    self.process_next_tool();
                    return;
                }

                self.messages
                    .push(ChatItem::ToolNote(format!("fetch: {url}")));
                self.tool_status = Some("fetching...".to_string());
                self.active_tool_call_id = Some(call.id.clone());
                self.scroll_from_bottom = 0;

                let client = self.http.clone();
                let tx = self.tool_tx.clone();
                let id = call.id;
                let handle = tokio::spawn(async move {
                    let out = tools::web_fetch(client, url).await;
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
        self.approval_view_full = false;
        self.approval_scroll = 0;
        self.messages
            .push(ChatItem::ToolNote(format!("bash: {}", pb.command)));
        self.tool_status = Some("running...".to_string());
        self.active_tool_call_id = Some(pb.tool_call_id.clone());
        self.scroll_from_bottom = 0;

        let tx = self.tool_tx.clone();
        let id = pb.tool_call_id;
        let cmd = pb.command;
        let timeout = self.bash_timeout_secs;
        let pre_snap = BashUndoSnapshot::capture_pre(&cmd);
        self.active_bash_undo = Some(pre_snap);
        let handle = tokio::spawn(async move {
            let out = tools::run_bash(cmd, timeout).await;
            let _ = tx.send((id, out));
        });
        self.active_task = Some(handle);
    }

    pub fn deny_bash(&mut self) {
        let Some(pb) = self.pending_approval.take() else {
            return;
        };
        self.approval_view_full = false;
        self.approval_scroll = 0;
        self.messages
            .push(ChatItem::ToolNote(format!("denied: {}", pb.command)));
        self.api_history.push(ApiMessage::tool_result(
            pb.tool_call_id,
            "User denied command execution.".to_string(),
        ));
        self.scroll_from_bottom = 0;
        self.process_next_tool();
    }

    pub fn toggle_approval_full(&mut self) {
        if self.pending_approval.is_some() {
            self.approval_view_full = !self.approval_view_full;
            self.approval_scroll = 0;
        }
    }

    pub fn approval_scroll_up(&mut self, lines: usize) {
        self.approval_scroll = self.approval_scroll.saturating_sub(lines);
    }

    pub fn approval_scroll_down(&mut self, lines: usize) {
        self.approval_scroll = (self.approval_scroll + lines).min(self.approval_max_scroll);
    }

    pub fn handle_tool_result(&mut self, tool_call_id: String, output: String) {
        if self.active_tool_call_id.as_deref() != Some(tool_call_id.as_str()) {
            return;
        }
        self.active_tool_call_id = None;
        self.active_task = None;
        self.tool_status = None;
        if let Some(mut snap) = self.active_bash_undo.take() {
            snap.capture_post();
            if let Some(turn) = self.undo_stack.last_mut() {
                turn.bash_snapshots.push(snap);
            }
        }
        self.api_history
            .push(ApiMessage::tool_result(tool_call_id, output));
        self.process_next_tool();
    }

    pub fn on_tick(&mut self) {
        if self.is_streaming {
            self.recompute_tps(false);
        }
    }

    pub fn thinking_elapsed_secs(&self) -> f64 {
        self.thinking_started
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0)
    }

    pub fn set_theme(&mut self, theme: ThemeId) {
        self.theme = theme;
        let _ = self.save_config();
        self.messages.push(ChatItem::ToolNote(format!(
            "theme: {} ({})",
            theme.display(),
            theme.as_config_str()
        )));
        self.scroll_from_bottom = 0;
    }

    pub fn handle_update_check_result(&mut self, latest_tag: Option<String>) {
        self.update_available = latest_tag;
    }

    pub fn retry_last_turn(&mut self) {
        let Some(turn) = self.undo_stack.pop() else {
            self.messages
                .push(ChatItem::Error("Nothing to retry yet.".to_string()));
            self.scroll_from_bottom = 0;
            return;
        };

        // Revert any non-read-only bash commands from the turn being retried
        let mut report = UndoReport::default();
        for snap in turn.bash_snapshots.into_iter().rev() {
            snap.revert(&mut report);
        }

        self.messages.truncate(turn.messages_len);
        self.api_history.truncate(turn.api_history_len);
        self.session_cost_usd = turn.session_cost_usd;
        self.last_top_tps = turn.last_top_tps;
        self.last_low_tps = turn.last_low_tps;

        let prompt = turn.user_prompt;
        self.undo_stack.push(TurnSnapshot {
            user_prompt: prompt.clone(),
            messages_len: self.messages.len(),
            api_history_len: self.api_history.len(),
            session_cost_usd: self.session_cost_usd,
            last_top_tps: self.last_top_tps,
            last_low_tps: self.last_low_tps,
            bash_snapshots: Vec::new(),
        });
        if !report.restored.is_empty() || !report.removed.is_empty() {
            self.messages.push(ChatItem::ToolNote(format!(
                "retry reverted previous run: {}",
                report.summary()
            )));
        }
        self.messages.push(ChatItem::User(prompt.clone()));
        self.api_history.push(ApiMessage::user(prompt));
        self.scroll_from_bottom = 0;
        self.web_searches_this_turn = 0;
        self.turn_top_tps = None;
        self.turn_low_tps = None;
        self.start_assistant_turn();
    }

    pub fn undo_last_turn(&mut self) {
        let Some(turn) = self.undo_stack.pop() else {
            self.messages
                .push(ChatItem::Error("Nothing to undo yet.".to_string()));
            self.scroll_from_bottom = 0;
            return;
        };

        let bash_count = turn.bash_snapshots.len();
        let mut report = UndoReport::default();
        for snap in turn.bash_snapshots.into_iter().rev() {
            snap.revert(&mut report);
        }

        self.messages.truncate(turn.messages_len);
        self.api_history.truncate(turn.api_history_len);
        self.session_cost_usd = turn.session_cost_usd;
        self.last_top_tps = turn.last_top_tps;
        self.last_low_tps = turn.last_low_tps;

        let msg = if bash_count > 0 {
            format!("undid last turn · {}", report.summary())
        } else {
            "undid last turn".to_string()
        };
        self.messages.push(ChatItem::ToolNote(msg));
        self.scroll_from_bottom = 0;
    }

    pub fn scroll_up(&mut self, lines: usize) {
        let max_scroll = self.last_total_lines.saturating_sub(self.last_viewport_height);
        self.scroll_from_bottom = (self.scroll_from_bottom + lines).min(max_scroll);
    }

    pub fn scroll_down(&mut self, lines: usize) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(lines);
    }

    pub fn scroll_to_top(&mut self) {
        self.scroll_from_bottom = self.last_total_lines.saturating_sub(self.last_viewport_height);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_from_bottom = 0;
    }

    pub fn scroll_to_scrollbar_y(&mut self, mouse_y: u16) {
        let Some((_, y_top, height)) = self.last_scrollbar_rect else {
            return;
        };
        let max_scroll = self.last_total_lines.saturating_sub(self.last_viewport_height);
        if max_scroll == 0 || height <= 1 {
            self.scroll_from_bottom = 0;
            return;
        }
        let rel = mouse_y.saturating_sub(y_top).min(height - 1) as f64;
        let frac_from_top = rel / (height - 1) as f64;
        let scroll_top = (frac_from_top * max_scroll as f64).round() as usize;
        self.scroll_from_bottom = max_scroll.saturating_sub(scroll_top.min(max_scroll));
    }

    fn record_tokens(&mut self, chunk: &str) {
        let now = Instant::now();
        let est = (chunk.chars().count() as f64 / 4.0).max(1.0);
        self.total_stream_tokens += est;
        self.token_samples.push_back((now, est));
        self.recompute_tps(true);
    }

    fn recompute_tps(&mut self, from_chunk: bool) {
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
                let tps = sum / span;
                self.current_tps = tps;
                self.record_tps_extremes(tps, from_chunk);
                return;
            }
        }

        if let Some(start) = self.stream_started {
            let elapsed = now.duration_since(start).as_secs_f64();
            if elapsed >= 0.05 && self.total_stream_tokens > 0.0 {
                let tps = self.total_stream_tokens / elapsed;
                self.current_tps = tps;
                self.record_tps_extremes(tps, from_chunk);
            } else if self.token_samples.is_empty() {
                self.current_tps = 0.0;
            }
        }
    }

    fn record_tps_extremes(&mut self, tps: f64, from_chunk: bool) {
        if tps <= 0.0 || !tps.is_finite() {
            return;
        }
        // Always track the exact highest realtime tok/s value shown to the user.
        self.stream_top_tps = Some(match self.stream_top_tps {
            Some(prev) => prev.max(tps),
            None => tps,
        });
        // Track lowest active streaming rate on chunk arrivals so idle gaps don't drag it down.
        if from_chunk {
            self.stream_low_tps = Some(match self.stream_low_tps {
                Some(prev) => prev.min(tps),
                None => tps,
            });
        }
    }

    fn active_turn_cost_usd(&self) -> f64 {
        let (in_tok, out_tok) = if let Some(u) = self.active_usage {
            let prompt = if u.prompt_tokens > 0 {
                u.prompt_tokens
            } else {
                self.active_input_tokens
            };
            let completion = if u.completion_tokens > 0 {
                u.completion_tokens
            } else {
                (self.active_output_chars as f64 / 4.0).ceil() as u64
            };
            (prompt, completion)
        } else {
            let out_est = (self.active_output_chars as f64 / 4.0).ceil() as u64;
            (self.active_input_tokens, out_est)
        };
        api::request_cost_usd(&self.active_req_model, self.active_req_speed, in_tok, out_tok)
    }

    pub fn total_cost_usd(&self) -> f64 {
        if self.is_streaming {
            self.session_cost_usd + self.active_turn_cost_usd()
        } else {
            self.session_cost_usd
        }
    }

    fn finish_stream(&mut self, finalize_stats: bool, commit_cost: bool, merge_turn_stats: bool) {
        if commit_cost {
            self.session_cost_usd += self.active_turn_cost_usd();
        }
        if merge_turn_stats {
            if let Some(top) = self.stream_top_tps {
                self.turn_top_tps = Some(match self.turn_top_tps {
                    Some(prev) => prev.max(top),
                    None => top,
                });
            }
            if let Some(low) = self.stream_low_tps {
                self.turn_low_tps = Some(match self.turn_low_tps {
                    Some(prev) => prev.min(low),
                    None => low,
                });
            }
        }
        if finalize_stats {
            if let Some(top) = self.turn_top_tps.or(self.stream_top_tps) {
                self.last_top_tps = Some(top);
                self.last_low_tps = Some(
                    self.turn_low_tps
                        .or(self.stream_low_tps)
                        .unwrap_or(top),
                );
            } else if self.current_tps > 0.0 {
                self.last_top_tps = Some(self.current_tps);
                self.last_low_tps = Some(self.current_tps);
            }
            self.turn_top_tps = None;
            self.turn_low_tps = None;
        } else if !merge_turn_stats {
            self.turn_top_tps = None;
            self.turn_low_tps = None;
        }
        self.is_streaming = false;
        self.is_thinking = false;
        self.thinking_started = None;
        self.active_assistant_idx = None;
        self.active_task = None;
        self.token_samples.clear();
        self.stream_top_tps = None;
        self.stream_low_tps = None;
        self.active_input_tokens = 0;
        self.active_output_chars = 0;
        self.active_usage = None;
    }
}

fn estimate_history_tokens(messages: &[ApiMessage]) -> u64 {
    let mut chars: usize = 0;
    for msg in messages {
        chars += 16; // role + framing overhead estimate
        if let Some(content) = &msg.content {
            chars += content.chars().count();
        }
        if let Some(calls) = &msg.tool_calls {
            for tc in calls {
                chars += tc.function.name.chars().count() + tc.function.arguments.chars().count();
            }
        }
    }
    (chars as f64 / 4.0).ceil() as u64
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() || !s.is_char_boundary(prefix.len()) {
        return None;
    }
    if s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn unquote(s: &str) -> String {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s[1..s.len() - 1].trim().to_string()
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn top_tps_keeps_peak_when_low_is_none() {
        let mut app = App::new(Some(Config::default()));
        app.is_streaming = true;
        app.current_tps = 367.0;
        app.stream_top_tps = Some(680.0);
        app.stream_low_tps = None;
        app.finish_stream(true, false, true);
        assert_eq!(app.last_top_tps, Some(680.0));
        assert_eq!(app.last_low_tps, Some(680.0));
    }

    #[tokio::test]
    async fn top_tps_persists_across_tool_call_subturns() {
        let mut app = App::new(Some(Config::default()));
        // Sub-turn 1 peaks at 690 tok/s then invokes a tool
        app.is_streaming = true;
        app.record_tps_extremes(690.0, true);
        app.record_tps_extremes(420.0, true);
        app.finish_stream(false, false, true);
        assert_eq!(app.last_top_tps, None);

        // Sub-turn 2 finishes at 180 tok/s
        app.is_streaming = true;
        app.record_tps_extremes(180.0, true);
        app.record_tps_extremes(120.0, true);
        app.finish_stream(true, false, true);

        assert_eq!(app.last_top_tps, Some(690.0));
        assert_eq!(app.last_low_tps, Some(120.0));
    }

    #[tokio::test]
    async fn top_tps_captures_burst_spike_before_slow_finish() {
        let mut app = App::new(Some(Config::default()));
        let t0 = Instant::now() - Duration::from_millis(200);
        app.is_streaming = true;
        app.stream_started = Some(t0);
        app.token_samples.push_back((t0, 140.0));
        app.token_samples.push_back((Instant::now(), 0.0));
        app.total_stream_tokens = 140.0;
        app.recompute_tps(true);
        let peak = app.current_tps;
        assert!(peak > 500.0, "expected >500 tok/s peak, got {peak}");

        // Later slow down to ~350 tok/s before ending
        app.current_tps = 350.0;
        app.record_tps_extremes(350.0, true);
        app.finish_stream(true, false, true);

        assert!(app.last_top_tps.unwrap() >= peak - 1e-6);
        assert_eq!(app.last_low_tps, Some(350.0));
    }
}
