use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::api::{
    self, ApiMessage, LOCAL_MODEL_ID, MODELS, ReasoningEffort, SpeedMode, StreamEvent,
    StreamUsage, ToolCall,
};
use crate::config::{Config, OneshotWebMode, SpeedStatsMode};
use crate::input::TextInput;
use crate::local::{
    self, HardwareInfo, LOCAL_MODELS, LlamaServerManager, LocalBackend, LocalEffortSupport,
    LocalModelSpec, LocalSetupEvent,
};
use crate::theme::ThemeId;
use crate::tools;
use crate::sessions::{self, SessionMeta};
use crate::undo::{self, BashUndoSnapshot, MAX_AGGREGATE_DISK_BYTES, UndoReport};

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

impl TurnSnapshot {
    fn disk_bytes(&self) -> u64 {
        self.bash_snapshots.iter().map(|s| s.disk_bytes()).sum()
    }

    fn cleanup_blobs(&mut self) {
        for snap in &mut self.bash_snapshots {
            snap.remove_blobs();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Onboarding,
    OnboardingWolkyenWarn,
    OnboardingFly,
    LocalSetup,
    PlutoKey,
    FlyKey,
    Settings,
    OneshotSettings,
    Models,
    Sessions,
    Chat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalSetupMode {
    Onboarding,
    ResetModel,
    InstallCpuForToggle,
    CpuRamFallbackPick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalSetupStep {
    Intro,
    LlamaDir,
    LlamaConfirm,
    InstallingLlama,
    ModelsDir,
    ModelRecommend,
    ModelManual,
    DownloadingModel,
    CpuRamWarning,
}

#[derive(Debug, Clone)]
pub struct LocalProgressState {
    pub phase: String,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub speed_bps: f64,
}

pub struct LocalSetupState {
    pub mode: LocalSetupMode,
    pub step: LocalSetupStep,
    pub hardware: HardwareInfo,
    pub target_backend: LocalBackend,
    pub dir_input: TextInput,
    pub chosen_llama_dir: PathBuf,
    pub chosen_models_dir: PathBuf,
    pub recommended_model: Option<&'static LocalModelSpec>,
    pub manual_index: usize,
    pub progress: Option<LocalProgressState>,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub return_to_chat_on_cancel: bool,
}

#[derive(Debug, Clone)]
pub enum PendingConfirm {
    Retry { summary: String },
    Undo { summary: String },
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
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
    SlashCommand { cmd: "/local", desc: "Switch to your configured local model", needs_arg: false },
    SlashCommand { cmd: "/local reset", desc: "Pick a new local model & delete old one", needs_arg: false },
    SlashCommand { cmd: "/local cpu", desc: "Run local model on CPU/RAM instead of GPU", needs_arg: false },
    SlashCommand { cmd: "/local gpu", desc: "Run local model on GPU", needs_arg: false },
    SlashCommand { cmd: "/model", desc: "Switch AI model", needs_arg: false },
    SlashCommand { cmd: "/models", desc: "Switch AI model", needs_arg: false },
    SlashCommand { cmd: "/effort", desc: "Set reasoning effort (low / high)", needs_arg: false },
    SlashCommand { cmd: "/speed", desc: "Set Pluto 1.8 Lite speed (fast / ultrafast)", needs_arg: false },
    SlashCommand { cmd: "/fly answer", desc: "Ask Fly 1.8 Lite directly (ephemeral)", needs_arg: true },
    SlashCommand { cmd: "/theme", desc: "Switch UI theme", needs_arg: false },
    SlashCommand { cmd: "/retry", desc: "Regenerate the last response", needs_arg: false },
    SlashCommand { cmd: "/undo", desc: "Undo last turn & bash changes", needs_arg: false },
    SlashCommand { cmd: "/sessions", desc: "Browse saved sessions (resume / branch / delete)", needs_arg: false },
    SlashCommand { cmd: "/save", desc: "Name & save the current session", needs_arg: true },
    SlashCommand { cmd: "/load", desc: "Load a saved session by name or id", needs_arg: true },
    SlashCommand { cmd: "/compact", desc: "Summarize conversation via local model (frees context)", needs_arg: false },
    SlashCommand { cmd: "/settings", desc: "Open settings", needs_arg: false },
    SlashCommand { cmd: "/clear", desc: "Clear conversation", needs_arg: false },
    SlashCommand { cmd: "/key", desc: "Update Wolkyen API key", needs_arg: false },
    SlashCommand { cmd: "/fly", desc: "Set Fly API key", needs_arg: false },
    SlashCommand { cmd: "/fly clear", desc: "Remove Fly API key", needs_arg: false },
    SlashCommand { cmd: "/quit", desc: "Exit PlutoChat", needs_arg: false },
    SlashCommand { cmd: "/exit", desc: "Exit PlutoChat", needs_arg: false },
];

pub const SETTINGS_COUNT: usize = 15;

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
    pub wolkyen_key_skipped: bool,
    pub fly_api_key: Option<String>,
    api_key_decrypt_failed: bool,
    fly_api_key_decrypt_failed: bool,
    raw_api_key_enc: Option<String>,
    raw_fly_api_key_enc: Option<String>,
    pub model: String,
    pub reasoning_effort: ReasoningEffort,
    pub lite_speed_mode: SpeedMode,
    pub bash_enabled: bool,
    pub bash_timeout_secs: Option<u64>,
    pub undo_snapshots_enabled: bool,
    pub web_search_enabled: bool,
    pub web_search_max_per_turn: u8,
    pub web_fetch_enabled: bool,
    pub theme: ThemeId,
    pub speed_stats_mode: SpeedStatsMode,
    pub cost_calculator_enabled: bool,
    pub session_persistence_enabled: bool,
    pub session_resume_on_launch: bool,
    pub oneshot_model: String,
    pub oneshot_reasoning_effort: ReasoningEffort,
    pub oneshot_speed_mode: SpeedMode,
    pub oneshot_max_bash_rounds: Option<u32>,
    pub oneshot_web_mode: OneshotWebMode,
    pub oneshot_web_max_rounds: u8,

    // Local mode config state
    pub local_onboarding_done: bool,
    pub local_gpu_backend: Option<LocalBackend>,
    pub local_active_backend: Option<LocalBackend>,
    pub local_llama_dir: Option<String>,
    pub local_llama_cpu_dir: Option<String>,
    pub local_models_dir: Option<String>,
    pub local_model_id: Option<String>,
    pub local_model_path: Option<String>,
    pub local_setup: Option<LocalSetupState>,
    pub llama_server: LlamaServerManager,
    local_loading: bool,

    pub key_input: TextInput,
    pub show_key: bool,
    pub key_checking: bool,
    pub key_error: Option<String>,
    key_return_screen: Screen,

    pub settings_index: usize,
    pub oneshot_settings_index: usize,
    pub settings_notice: Option<String>,
    pub models_index: usize,

    // Session persistence state
    pub session_id: Option<String>,
    pub session_name: Option<String>,
    session_created_unix: u64,
    session_last_saved_len: usize,
    pub sessions_list: Vec<SessionMeta>,
    pub sessions_index: usize,
    pub sessions_pending_delete: bool,

    // In-conversation search (Ctrl+F); match line indices are filled in by the UI during draw
    pub search_active: bool,
    pub search_input: TextInput,
    pub search_matches: Vec<usize>,
    pub search_current: usize,
    pub search_scroll_request: bool,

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
    undo_blob_seq: u64,
    pub pending_confirm: Option<PendingConfirm>,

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
    local_setup_tx: mpsc::UnboundedSender<LocalSetupEvent>,
    pub local_setup_rx: mpsc::UnboundedReceiver<LocalSetupEvent>,
    local_ready_tx: mpsc::UnboundedSender<Result<u16, String>>,
    pub local_ready_rx: mpsc::UnboundedReceiver<Result<u16, String>>,
    compact_tx: mpsc::UnboundedSender<Result<String, String>>,
    pub compact_rx: mpsc::UnboundedReceiver<Result<String, String>>,
    /// When true, a successful compact should retry the last user message.
    auto_compact_retry: bool,
    /// The user message to re-send after auto-compact succeeds.
    auto_compact_retry_msg: Option<String>,
    active_task: Option<JoinHandle<()>>,
    local_setup_task: Option<JoinHandle<()>>,
}

impl App {
    pub fn new(existing_config: Option<Config>) -> Self {
        let (stream_tx, stream_rx) = mpsc::unbounded_channel();
        let (key_check_tx, key_check_rx) = mpsc::unbounded_channel();
        let (tool_tx, tool_rx) = mpsc::unbounded_channel();
        let (fly_answer_tx, fly_answer_rx) = mpsc::unbounded_channel();
        let (update_check_tx, update_check_rx) = mpsc::unbounded_channel();
        let (local_setup_tx, local_setup_rx) = mpsc::unbounded_channel();
        let (local_ready_tx, local_ready_rx) = mpsc::unbounded_channel();
        let (compact_tx, compact_rx) = mpsc::unbounded_channel();
        let no_color = std::env::var_os("NO_COLOR").is_some();

        let (initial_screen, cfg, from_initial_onboarding, trigger_local_upgrade) =
            match existing_config {
                Some(cfg) => {
                    if !cfg.local_onboarding_done && !cfg.has_local_configured() {
                        // Updating user (e.g. from v0.1.9): run ONLY Local Mode onboarding!
                        (Screen::LocalSetup, cfg, false, true)
                    } else {
                        (Screen::Chat, cfg, false, false)
                    }
                }
                None => (Screen::Onboarding, Config::default(), true, false),
            };

        let models_index = MODELS
            .iter()
            .position(|m| m.id == cfg.model)
            .unwrap_or(0);

        let http = reqwest::Client::builder()
            .user_agent(concat!("plutochat/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("failed to initialize HTTP client");

        let mut app = Self {
            screen: initial_screen,
            api_key: cfg.api_key,
            wolkyen_key_skipped: cfg.wolkyen_key_skipped,
            fly_api_key: cfg.fly_api_key,
            api_key_decrypt_failed: cfg.api_key_decrypt_failed,
            fly_api_key_decrypt_failed: cfg.fly_api_key_decrypt_failed,
            raw_api_key_enc: cfg.raw_api_key_enc,
            raw_fly_api_key_enc: cfg.raw_fly_api_key_enc,
            model: cfg.model.clone(),
            reasoning_effort: cfg.reasoning_effort,
            lite_speed_mode: cfg.lite_speed_mode,
            bash_enabled: cfg.bash_enabled,
            bash_timeout_secs: cfg.bash_timeout_secs,
            undo_snapshots_enabled: cfg.undo_snapshots_enabled,
            web_search_enabled: cfg.web_search_enabled,
            web_search_max_per_turn: cfg.web_search_max_per_turn,
            web_fetch_enabled: cfg.web_fetch_enabled,
            theme: cfg.theme,
            speed_stats_mode: cfg.speed_stats_mode,
            cost_calculator_enabled: cfg.cost_calculator_enabled,
            session_persistence_enabled: cfg.session_persistence_enabled,
            session_resume_on_launch: cfg.session_resume_on_launch,
            oneshot_model: cfg.oneshot_model,
            oneshot_reasoning_effort: cfg.oneshot_reasoning_effort,
            oneshot_speed_mode: cfg.oneshot_speed_mode,
            oneshot_max_bash_rounds: cfg.oneshot_max_bash_rounds,
            oneshot_web_mode: cfg.oneshot_web_mode,
            oneshot_web_max_rounds: cfg.oneshot_web_max_rounds,

            local_onboarding_done: cfg.local_onboarding_done,
            local_gpu_backend: cfg.local_gpu_backend,
            local_active_backend: cfg.local_active_backend,
            local_llama_dir: cfg.local_llama_dir,
            local_llama_cpu_dir: cfg.local_llama_cpu_dir,
            local_models_dir: cfg.local_models_dir,
            local_model_id: cfg.local_model_id,
            local_model_path: cfg.local_model_path,
            local_setup: None,
            llama_server: LlamaServerManager::new(),
            local_loading: false,

            key_input: TextInput::new(),
            show_key: false,
            key_checking: false,
            key_error: None,
            key_return_screen: Screen::Chat,

            settings_index: 0,
            oneshot_settings_index: 0,
            settings_notice: None,
            models_index,

            session_id: None,
            session_name: None,
            session_created_unix: 0,
            session_last_saved_len: 0,
            sessions_list: Vec::new(),
            sessions_index: 0,
            sessions_pending_delete: false,

            search_active: false,
            search_input: TextInput::new(),
            search_matches: Vec::new(),
            search_current: 0,
            search_scroll_request: false,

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
            undo_blob_seq: 1,
            pending_confirm: None,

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
            local_setup_tx,
            local_setup_rx,
            local_ready_tx,
            local_ready_rx,
            compact_tx,
            compact_rx,
            auto_compact_retry: false,
            auto_compact_retry_msg: None,
            active_task: None,
            local_setup_task: None,
        };

        if trigger_local_upgrade {
            app.begin_local_setup(LocalSetupMode::Onboarding, false);
        } else if app.api_key.is_empty() && app.has_local_configured() {
            app.model = LOCAL_MODEL_ID.to_string();
        }

        if app.api_key_decrypt_failed {
            app.messages.push(ChatItem::Error(
                "Saved Wolkyen API key could not be decrypted on this device (preserved on disk). Run /key to replace it."
                    .to_string(),
            ));
        }
        if app.fly_api_key_decrypt_failed {
            app.messages.push(ChatItem::Error(
                "Saved Fly API key could not be decrypted on this device (preserved on disk). Run /fly to replace it or /fly clear to remove it."
                    .to_string(),
            ));
        }

        // Resume the most recent session on launch when enabled (never during onboarding)
        if app.screen == Screen::Chat
            && app.session_persistence_enabled
            && app.session_resume_on_launch
        {
            app.resume_latest_session();
        }

        app
    }

    pub fn current_config(&self) -> Config {
        Config {
            api_key: self.api_key.clone(),
            wolkyen_key_skipped: self.wolkyen_key_skipped,
            fly_api_key: self.fly_api_key.clone(),
            api_key_decrypt_failed: self.api_key_decrypt_failed,
            fly_api_key_decrypt_failed: self.fly_api_key_decrypt_failed,
            raw_api_key_enc: self.raw_api_key_enc.clone(),
            raw_fly_api_key_enc: self.raw_fly_api_key_enc.clone(),
            model: self.model.clone(),
            reasoning_effort: self.reasoning_effort,
            lite_speed_mode: self.lite_speed_mode,
            bash_enabled: self.bash_enabled,
            bash_timeout_secs: self.bash_timeout_secs,
            undo_snapshots_enabled: self.undo_snapshots_enabled,
            web_search_enabled: self.web_search_enabled,
            web_search_max_per_turn: self.web_search_max_per_turn,
            web_fetch_enabled: self.web_fetch_enabled,
            theme: self.theme,
            speed_stats_mode: self.speed_stats_mode,
            cost_calculator_enabled: self.cost_calculator_enabled,
            session_persistence_enabled: self.session_persistence_enabled,
            session_resume_on_launch: self.session_resume_on_launch,
            oneshot_model: self.oneshot_model.clone(),
            oneshot_reasoning_effort: self.oneshot_reasoning_effort,
            oneshot_speed_mode: self.oneshot_speed_mode,
            oneshot_max_bash_rounds: self.oneshot_max_bash_rounds,
            oneshot_web_mode: self.oneshot_web_mode,
            oneshot_web_max_rounds: self.oneshot_web_max_rounds,
            local_onboarding_done: self.local_onboarding_done,
            local_gpu_backend: self.local_gpu_backend,
            local_active_backend: self.local_active_backend,
            local_llama_dir: self.local_llama_dir.clone(),
            local_llama_cpu_dir: self.local_llama_cpu_dir.clone(),
            local_models_dir: self.local_models_dir.clone(),
            local_model_id: self.local_model_id.clone(),
            local_model_path: self.local_model_path.clone(),
        }
    }

    pub fn save_config(&self) -> Result<(), String> {
        self.current_config()
            .save()
            .map(|_| ())
            .map_err(|e| format!("Failed to save config: {e}"))
    }

    pub fn has_local_configured(&self) -> bool {
        self.local_model_id.is_some()
            && self.local_model_path.is_some()
            && self.local_llama_dir.is_some()
    }

    pub fn active_local_spec(&self) -> Option<&'static LocalModelSpec> {
        self.local_model_id
            .as_deref()
            .and_then(local::find_local_model)
    }

    pub fn effective_local_backend(&self) -> LocalBackend {
        self.local_active_backend
            .or(self.local_gpu_backend)
            .unwrap_or(LocalBackend::Cpu)
    }

    pub fn active_local_effort_support(&self) -> LocalEffortSupport {
        self.active_local_spec()
            .map(|s| s.effort)
            .unwrap_or(LocalEffortSupport::None)
    }

    pub fn active_model_supports_effort(&self) -> bool {
        if api::is_local_model(&self.model) {
            self.active_local_spec()
                .map(|s| s.supports_effort())
                .unwrap_or(false)
        } else {
            api::supports_reasoning_effort(&self.model)
        }
    }

    pub fn has_gpu_option(&self) -> bool {
        self.local_gpu_backend.map(|b| b.is_gpu()).unwrap_or(false)
    }

    pub fn effective_web_search(&self) -> bool {
        self.web_search_enabled && self.fly_api_key.is_some()
    }

    pub fn model_display(&self) -> String {
        if api::is_local_model(&self.model) {
            let name = self
                .active_local_spec()
                .map(|s| s.display)
                .unwrap_or("Local");
            let backend = self.effective_local_backend().display();
            return format!("{name} ({backend})");
        }
        api::model_display_name(&self.model)
    }

    pub fn filtered_slash_commands(&self) -> Vec<SlashSuggestion> {
        if self.screen != Screen::Chat
            || self.pending_approval.is_some()
            || self.pending_confirm.is_some()
            || self.is_busy()
        {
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

        // Dynamic effort completions for `/effort <prefix>` (works for Pluto 1.8, M2, and local models with effort)
        if let Some(rest) = strip_prefix_ci(text, "/effort ") {
            if !self.active_model_supports_effort() {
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
        let has_effort = self.active_model_supports_effort();
        let has_speed = api::supports_speed_mode(&self.model);
        let has_gpu = self.has_gpu_option();
        SLASH_COMMANDS
            .iter()
            .filter(|c| {
                if c.cmd == "/effort" && !has_effort {
                    return false;
                }
                if c.cmd == "/speed" && !has_speed {
                    return false;
                }
                if (c.cmd == "/local cpu" || c.cmd == "/local gpu") && !has_gpu {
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
        if api::is_local_model(&self.model) && !api::is_local_model(id) {
            self.llama_server.unload();
        }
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

    fn select_local_model_command(&mut self) {
        if !self.has_local_configured() {
            self.begin_local_setup(LocalSetupMode::Onboarding, true);
            return;
        }
        let Some(model_path) = self.local_model_path.as_deref() else {
            self.begin_local_setup(LocalSetupMode::Onboarding, true);
            return;
        };
        if !PathBuf::from(model_path).is_file() {
            self.messages.push(ChatItem::Error(format!(
                "Local model file missing at {model_path}. Run /local reset to download a model."
            )));
            self.scroll_from_bottom = 0;
            return;
        }
        self.model = LOCAL_MODEL_ID.to_string();
        let _ = self.save_config();
        let disp = self.model_display();
        let extra = if self.active_model_supports_effort() {
            format!(" · {}", self.reasoning_effort.display())
        } else {
            String::new()
        };
        self.messages
            .push(ChatItem::ToolNote(format!("model: {disp}{extra}")));
        self.scroll_from_bottom = 0;
    }

    fn set_effort(&mut self, effort: ReasoningEffort) {
        if !self.active_model_supports_effort() {
            self.messages.push(ChatItem::Error(
                "Reasoning effort is not supported on the active model.".to_string(),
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

    // ─────────────────────────── Local Setup Wizard ───────────────────────────

    pub fn begin_local_setup(&mut self, mode: LocalSetupMode, return_to_chat_on_cancel: bool) {
        let hardware = local::detect_hardware();
        let target_backend = match mode {
            LocalSetupMode::InstallCpuForToggle | LocalSetupMode::CpuRamFallbackPick => {
                LocalBackend::Cpu
            }
            LocalSetupMode::ResetModel => self.effective_local_backend(),
            LocalSetupMode::Onboarding => hardware.primary_backend(),
        };

        let default_llama = match target_backend {
            LocalBackend::Cpu if self.local_llama_cpu_dir.is_some() => {
                PathBuf::from(self.local_llama_cpu_dir.as_deref().unwrap())
            }
            _ if self.local_llama_dir.is_some() && mode != LocalSetupMode::InstallCpuForToggle => {
                PathBuf::from(self.local_llama_dir.as_deref().unwrap())
            }
            _ => local::default_llama_dir(target_backend),
        };
        let default_models = self
            .local_models_dir
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(local::default_models_dir);

        let avail_mib = hardware.memory_for_backend_mib(target_backend);
        let recommended = local::recommend_model(avail_mib);

        let (step, prefill_dir, manual_idx, notice) = match mode {
            LocalSetupMode::Onboarding => (LocalSetupStep::Intro, default_llama.clone(), 0, None),
            LocalSetupMode::InstallCpuForToggle => (
                LocalSetupStep::LlamaDir,
                default_llama.clone(),
                0,
                Some("Install a separate CPU llama.cpp build to run models in CPU/RAM.".to_string()),
            ),
            LocalSetupMode::ResetModel => {
                let idx = self
                    .local_model_id
                    .as_deref()
                    .and_then(|id| LOCAL_MODELS.iter().position(|m| m.id == id))
                    .unwrap_or(0);
                (
                    LocalSetupStep::ModelManual,
                    default_models.clone(),
                    idx,
                    Some("Pick a new local model. The previous GGUF file will be deleted after download.".to_string()),
                )
            }
            LocalSetupMode::CpuRamFallbackPick => (
                LocalSetupStep::ModelManual,
                default_models.clone(),
                LOCAL_MODELS.len().saturating_sub(1),
                Some(format!(
                    "Pick a model that fits your available RAM ({:.1} GiB avail).",
                    hardware.ram_avail_mib as f64 / 1024.0
                )),
            ),
        };

        let mut dir_input = TextInput::new();
        dir_input.insert_str(&prefill_dir.display().to_string());

        self.local_setup = Some(LocalSetupState {
            mode,
            step,
            hardware,
            target_backend,
            dir_input,
            chosen_llama_dir: default_llama,
            chosen_models_dir: default_models,
            recommended_model: recommended,
            manual_index: manual_idx,
            progress: None,
            error: None,
            notice,
            return_to_chat_on_cancel,
        });
        self.screen = Screen::LocalSetup;
    }

    pub fn local_setup_yes(&mut self) {
        let Some(st) = self.local_setup.as_mut() else {
            return;
        };
        st.error = None;
        match st.step {
            LocalSetupStep::Intro => {
                let def = local::default_llama_dir(st.target_backend);
                st.dir_input.clear();
                st.dir_input.insert_str(&def.display().to_string());
                st.step = LocalSetupStep::LlamaDir;
            }
            LocalSetupStep::LlamaConfirm => {
                let backend = st.target_backend;
                let dir = st.chosen_llama_dir.clone();
                st.step = LocalSetupStep::InstallingLlama;
                st.progress = Some(LocalProgressState {
                    phase: format!("Preparing {} llama.cpp install...", backend.display()),
                    downloaded: 0,
                    total: None,
                    speed_bps: 0.0,
                });
                let client = self.http.clone();
                let tx = self.local_setup_tx.clone();
                let handle = tokio::spawn(async move {
                    local::install_llama_cpp(client, backend, dir, tx).await;
                });
                self.local_setup_task = Some(handle);
            }
            LocalSetupStep::ModelRecommend => {
                if let Some(spec) = st.recommended_model {
                    let models_dir = st.chosen_models_dir.clone();
                    st.step = LocalSetupStep::DownloadingModel;
                    st.progress = Some(LocalProgressState {
                        phase: format!("Starting {} download...", spec.display),
                        downloaded: 0,
                        total: Some(spec.size_bytes),
                        speed_bps: 0.0,
                    });
                    let client = self.http.clone();
                    let tx = self.local_setup_tx.clone();
                    let handle = tokio::spawn(async move {
                        local::download_local_model(client, spec, models_dir, tx).await;
                    });
                    self.local_setup_task = Some(handle);
                } else {
                    st.step = LocalSetupStep::ModelManual;
                }
            }
            LocalSetupStep::CpuRamWarning => {
                // User chose to continue anyway on CPU despite RAM warning
                self.local_setup = None;
                self.apply_local_cpu_switch(true);
            }
            _ => {}
        }
    }

    pub fn local_setup_no(&mut self) {
        let Some(st) = self.local_setup.as_mut() else {
            return;
        };
        st.error = None;
        match st.step {
            LocalSetupStep::Intro => {
                let is_onboarding = st.mode == LocalSetupMode::Onboarding;
                self.local_setup = None;
                if is_onboarding {
                    self.local_onboarding_done = true;
                    self.from_initial_onboarding = false;
                    let _ = self.save_config();
                }
                self.screen = Screen::Chat;
                if self.api_key.is_empty() && !self.has_local_configured() {
                    self.messages.push(ChatItem::ToolNote(
                        "No API key or local model set yet — run /key or /local anytime."
                            .to_string(),
                    ));
                }
            }
            LocalSetupStep::LlamaConfirm => {
                st.step = LocalSetupStep::LlamaDir;
            }
            LocalSetupStep::ModelRecommend => {
                let idx = st
                    .recommended_model
                    .and_then(|r| LOCAL_MODELS.iter().position(|m| m.id == r.id))
                    .unwrap_or(0);
                st.manual_index = idx;
                st.step = LocalSetupStep::ModelManual;
            }
            LocalSetupStep::CpuRamWarning => {
                // User chose to pick another model that fits in RAM
                let models_dir = self
                    .local_models_dir
                    .as_deref()
                    .map(PathBuf::from)
                    .unwrap_or_else(local::default_models_dir);
                st.mode = LocalSetupMode::CpuRamFallbackPick;
                st.chosen_models_dir = models_dir;
                st.target_backend = LocalBackend::Cpu;
                st.manual_index = LOCAL_MODELS.len().saturating_sub(1);
                st.notice = Some(format!(
                    "Pick a model for CPU/RAM ({:.1} GiB RAM avail). Old model will be deleted.",
                    st.hardware.ram_avail_mib as f64 / 1024.0
                ));
                st.step = LocalSetupStep::ModelManual;
            }
            _ => {}
        }
    }

    pub fn local_setup_submit_input(&mut self) {
        let Some(st) = self.local_setup.as_mut() else {
            return;
        };
        st.error = None;
        match st.step {
            LocalSetupStep::LlamaDir => {
                let raw = st.dir_input.text().trim();
                if raw.is_empty() {
                    st.error = Some("Directory path cannot be empty.".to_string());
                    return;
                }
                st.chosen_llama_dir = local::expand_user_path(raw);
                st.step = LocalSetupStep::LlamaConfirm;
            }
            LocalSetupStep::ModelsDir => {
                let raw = st.dir_input.text().trim();
                if raw.is_empty() {
                    st.error = Some("Models directory cannot be empty.".to_string());
                    return;
                }
                let dir = local::expand_user_path(raw);
                st.chosen_models_dir = dir.clone();
                let avail_mib = st.hardware.memory_for_backend_mib(st.target_backend);
                st.recommended_model = if avail_mib > 0 {
                    local::recommend_model(avail_mib)
                } else {
                    None
                };
                if st.recommended_model.is_some() {
                    st.step = LocalSetupStep::ModelRecommend;
                } else if avail_mib == 0 && st.target_backend.is_gpu() {
                    st.notice = Some(
                        "Could not detect dedicated GPU VRAM automatically. Please pick a model manually based on your GPU's VRAM (64k Q8 KV cache budgets shown below)."
                            .to_string(),
                    );
                    st.manual_index = 1;
                    st.step = LocalSetupStep::ModelManual;
                } else {
                    st.notice = Some(format!(
                        "Available memory ({:.1} GiB) is below the 2.8 GiB minimum (incl. 64k Q8 KV + 1 GiB headroom). You may pick manually or press Esc to skip.",
                        avail_mib as f64 / 1024.0
                    ));
                    st.manual_index = LOCAL_MODELS.len().saturating_sub(1);
                    st.step = LocalSetupStep::ModelManual;
                }
                self.local_models_dir = Some(dir.display().to_string());
                let _ = self.save_config();
            }
            LocalSetupStep::ModelManual => {
                let Some(spec) = LOCAL_MODELS.get(st.manual_index) else {
                    return;
                };
                let models_dir = st.chosen_models_dir.clone();
                st.step = LocalSetupStep::DownloadingModel;
                st.progress = Some(LocalProgressState {
                    phase: format!("Starting {} download...", spec.display),
                    downloaded: 0,
                    total: Some(spec.size_bytes),
                    speed_bps: 0.0,
                });
                let client = self.http.clone();
                let tx = self.local_setup_tx.clone();
                let handle = tokio::spawn(async move {
                    local::download_local_model(client, spec, models_dir, tx).await;
                });
                self.local_setup_task = Some(handle);
            }
            _ => {}
        }
    }

    pub fn local_setup_move_up(&mut self) {
        if let Some(st) = self.local_setup.as_mut() {
            if st.step == LocalSetupStep::ModelManual {
                if st.manual_index == 0 {
                    st.manual_index = LOCAL_MODELS.len() - 1;
                } else {
                    st.manual_index -= 1;
                }
            }
        }
    }

    pub fn local_setup_move_down(&mut self) {
        if let Some(st) = self.local_setup.as_mut() {
            if st.step == LocalSetupStep::ModelManual {
                st.manual_index = (st.manual_index + 1) % LOCAL_MODELS.len();
            }
        }
    }

    pub fn cancel_local_setup(&mut self) {
        if let Some(handle) = self.local_setup_task.take() {
            handle.abort();
        }
        let Some(st) = self.local_setup.take() else {
            self.screen = Screen::Chat;
            return;
        };
        if st.mode == LocalSetupMode::Onboarding && !st.return_to_chat_on_cancel {
            self.local_onboarding_done = true;
            self.from_initial_onboarding = false;
            let _ = self.save_config();
        }
        self.screen = Screen::Chat;
    }

    pub fn handle_local_setup_event(&mut self, ev: LocalSetupEvent) {
        match ev {
            LocalSetupEvent::Progress {
                phase,
                downloaded,
                total,
                speed_bps,
            } => {
                if let Some(st) = self.local_setup.as_mut() {
                    st.progress = Some(LocalProgressState {
                        phase,
                        downloaded,
                        total,
                        speed_bps,
                    });
                }
            }
            LocalSetupEvent::LlamaInstalled {
                backend,
                install_dir,
            } => {
                self.local_setup_task = None;
                let dir_str = install_dir.display().to_string();
                let mode = self
                    .local_setup
                    .as_ref()
                    .map(|s| s.mode)
                    .unwrap_or(LocalSetupMode::Onboarding);

                if mode == LocalSetupMode::InstallCpuForToggle {
                    self.local_llama_cpu_dir = Some(dir_str);
                    let _ = self.save_config();
                    self.local_setup = None;
                    self.try_switch_local_to_cpu();
                    return;
                }

                self.local_llama_dir = Some(dir_str);
                if backend.is_gpu() {
                    self.local_gpu_backend = Some(backend);
                } else {
                    self.local_gpu_backend = None;
                }
                self.local_active_backend = Some(backend);
                let _ = self.save_config();

                if let Some(st) = self.local_setup.as_mut() {
                    let def_models = self
                        .local_models_dir
                        .as_deref()
                        .map(PathBuf::from)
                        .unwrap_or_else(local::default_models_dir);
                    st.dir_input.clear();
                    st.dir_input.insert_str(&def_models.display().to_string());
                    st.progress = None;
                    st.error = None;
                    st.step = LocalSetupStep::ModelsDir;
                }
            }
            LocalSetupEvent::ModelDownloaded {
                model_id,
                model_path,
            } => {
                self.local_setup_task = None;
                let mode = self
                    .local_setup
                    .as_ref()
                    .map(|s| s.mode)
                    .unwrap_or(LocalSetupMode::Onboarding);

                // Delete previous GGUF on /local reset or CPU RAM fallback pick
                if matches!(
                    mode,
                    LocalSetupMode::ResetModel | LocalSetupMode::CpuRamFallbackPick
                ) {
                    self.llama_server.unload();
                    if let Some(old_path) = self.local_model_path.as_deref() {
                        let old = PathBuf::from(old_path);
                        if old != model_path && old.is_file() {
                            let _ = fs::remove_file(&old);
                        }
                    }
                }

                self.local_model_id = Some(model_id.clone());
                self.local_model_path = Some(model_path.display().to_string());
                self.local_onboarding_done = true;
                self.from_initial_onboarding = false;

                if mode == LocalSetupMode::CpuRamFallbackPick {
                    self.local_active_backend = Some(LocalBackend::Cpu);
                    self.model = LOCAL_MODEL_ID.to_string();
                } else if mode == LocalSetupMode::ResetModel || self.api_key.is_empty() {
                    self.model = LOCAL_MODEL_ID.to_string();
                }

                let _ = self.save_config();
                self.local_setup = None;
                self.screen = Screen::Chat;

                let name = local::find_local_model(&model_id)
                    .map(|m| m.display)
                    .unwrap_or(&model_id);
                let backend = self.effective_local_backend().display();
                let msg = match mode {
                    LocalSetupMode::ResetModel => {
                        format!("local model switched to {name} ({backend}) · previous model deleted")
                    }
                    LocalSetupMode::CpuRamFallbackPick => {
                        format!("local model switched to {name} (CPU) · previous model deleted")
                    }
                    _ => format!("local mode ready: {name} ({backend}) — use /local anytime"),
                };
                self.messages.push(ChatItem::ToolNote(msg));
                self.scroll_from_bottom = 0;
            }
            LocalSetupEvent::Error(err) => {
                self.local_setup_task = None;
                if let Some(st) = self.local_setup.as_mut() {
                    st.progress = None;
                    st.error = Some(err);
                    // Return to a recoverable step
                    match st.step {
                        LocalSetupStep::InstallingLlama => st.step = LocalSetupStep::LlamaDir,
                        LocalSetupStep::DownloadingModel => st.step = LocalSetupStep::ModelManual,
                        _ => {}
                    }
                }
            }
        }
    }

    fn handle_local_reset_command(&mut self) {
        if self.local_llama_dir.is_none() {
            self.begin_local_setup(LocalSetupMode::Onboarding, true);
            return;
        }
        self.begin_local_setup(LocalSetupMode::ResetModel, true);
    }

    fn handle_local_cpu_command(&mut self) {
        if !self.has_gpu_option() {
            self.messages.push(ChatItem::Error(
                "/local cpu is only available when a GPU backend is configured.".to_string(),
            ));
            self.scroll_from_bottom = 0;
            return;
        }
        if !self.has_local_configured() {
            self.begin_local_setup(LocalSetupMode::Onboarding, true);
            return;
        }

        // Check if second CPU llama.cpp binary is already installed
        let cpu_ready = self
            .local_llama_cpu_dir
            .as_deref()
            .and_then(|d| local::find_llama_server(&PathBuf::from(d)))
            .is_some();

        if !cpu_ready {
            self.begin_local_setup(LocalSetupMode::InstallCpuForToggle, true);
            return;
        }

        self.try_switch_local_to_cpu();
    }

    fn try_switch_local_to_cpu(&mut self) {
        let Some(spec) = self.active_local_spec() else {
            self.messages.push(ChatItem::Error(
                "No local model configured yet. Run /local first.".to_string(),
            ));
            self.scroll_from_bottom = 0;
            return;
        };

        let hardware = local::detect_hardware();
        if !local::model_fits_memory(spec, hardware.ram_avail_mib) {
            // Does NOT fit in RAM with 64k Q8 KV + 1 GiB headroom -> ask to continue anyway or pick another!
            let models_dir = self
                .local_models_dir
                .as_deref()
                .map(PathBuf::from)
                .unwrap_or_else(local::default_models_dir);
            let notice = format!(
                "{} needs {:.1} GiB (weights {:.2} + 64k Q8 KV {:.2} + overhead + 1.0 GiB headroom), but only {:.1} GiB RAM is available.",
                spec.display,
                spec.min_avail_gib(),
                spec.weights_gib,
                spec.kv_cache_64k_q8_gib,
                hardware.ram_avail_mib as f64 / 1024.0
            );
            self.local_setup = Some(LocalSetupState {
                mode: LocalSetupMode::InstallCpuForToggle,
                step: LocalSetupStep::CpuRamWarning,
                hardware,
                target_backend: LocalBackend::Cpu,
                dir_input: TextInput::new(),
                chosen_llama_dir: self
                    .local_llama_cpu_dir
                    .as_deref()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| local::default_llama_dir(LocalBackend::Cpu)),
                chosen_models_dir: models_dir,
                recommended_model: None,
                manual_index: 0,
                progress: None,
                error: None,
                notice: Some(notice),
                return_to_chat_on_cancel: true,
            });
            self.screen = Screen::LocalSetup;
            return;
        }

        self.apply_local_cpu_switch(false);
    }

    fn apply_local_cpu_switch(&mut self, forced: bool) {
        self.llama_server.unload();
        self.local_active_backend = Some(LocalBackend::Cpu);
        self.model = LOCAL_MODEL_ID.to_string();
        let _ = self.save_config();
        self.screen = Screen::Chat;
        let note = if forced {
            format!(
                "switched to {} (CPU/RAM forced — watch RAM usage)",
                self.active_local_spec()
                    .map(|s| s.display)
                    .unwrap_or("Local")
            )
        } else {
            format!("local backend: {} (CPU/RAM)", self.model_display())
        };
        self.messages.push(ChatItem::ToolNote(note));
        self.scroll_from_bottom = 0;
    }

    fn handle_local_gpu_command(&mut self) {
        let Some(gpu_backend) = self.local_gpu_backend else {
            self.messages.push(ChatItem::Error(
                "/local gpu is only available when a GPU backend is configured.".to_string(),
            ));
            self.scroll_from_bottom = 0;
            return;
        };
        if !self.has_local_configured() {
            self.begin_local_setup(LocalSetupMode::Onboarding, true);
            return;
        }
        self.llama_server.unload();
        self.local_active_backend = Some(gpu_backend);
        self.model = LOCAL_MODEL_ID.to_string();
        let _ = self.save_config();
        self.messages.push(ChatItem::ToolNote(format!(
            "local backend: {}",
            self.model_display()
        )));
        self.scroll_from_bottom = 0;
    }

    // ─────────────────────────── Settings Screens ───────────────────────────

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
            8 => self.undo_snapshots_enabled = !self.undo_snapshots_enabled,
            9 => self.theme = self.theme.step(1),
            10 => self.speed_stats_mode = self.speed_stats_mode.toggled(),
            11 => self.cost_calculator_enabled = !self.cost_calculator_enabled,
            12 => self.session_persistence_enabled = !self.session_persistence_enabled,
            13 => self.session_resume_on_launch = !self.session_resume_on_launch,
            14 => {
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
                self.undo_snapshots_enabled = !self.undo_snapshots_enabled;
            }
            9 => {
                self.theme = self.theme.step(dir);
            }
            10 => {
                self.speed_stats_mode = self.speed_stats_mode.toggled();
            }
            11 => {
                self.cost_calculator_enabled = !self.cost_calculator_enabled;
            }
            12 => {
                self.session_persistence_enabled = !self.session_persistence_enabled;
            }
            13 => {
                self.session_resume_on_launch = !self.session_resume_on_launch;
            }
            14 if dir > 0 => {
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
                self.fly_api_key_decrypt_failed = false;
                self.raw_fly_api_key_enc = None;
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
                self.undo_snapshots_enabled = true;
            }
            9 => {
                self.theme = ThemeId::default();
            }
            10 => {
                self.speed_stats_mode = SpeedStatsMode::default();
            }
            11 => {
                self.cost_calculator_enabled = true;
            }
            12 => {
                self.session_persistence_enabled = true;
            }
            13 => {
                self.session_resume_on_launch = true;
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

    // ─────────────────────────── Onboarding & Key Prompts ───────────────────────────

    pub fn cancel_key_prompt(&mut self) {
        self.key_input.clear();
        self.key_error = None;
        self.key_checking = false;
        match self.screen {
            Screen::Onboarding => {
                self.should_quit = true;
            }
            Screen::OnboardingFly => {
                self.advance_after_fly_onboarding();
            }
            Screen::PlutoKey | Screen::FlyKey => {
                self.screen = self.key_return_screen;
            }
            _ => {}
        }
    }

    pub fn confirm_skip_wolkyen_key(&mut self) {
        self.wolkyen_key_skipped = true;
        self.key_input.clear();
        self.key_error = None;
        self.show_key = false;
        let _ = self.save_config();
        self.screen = Screen::OnboardingFly;
    }

    pub fn back_to_wolkyen_key(&mut self) {
        self.screen = Screen::Onboarding;
    }

    fn advance_after_fly_onboarding(&mut self) {
        self.key_input.clear();
        self.key_error = None;
        self.show_key = false;
        if self.from_initial_onboarding && !self.local_onboarding_done {
            self.begin_local_setup(LocalSetupMode::Onboarding, false);
        } else {
            self.from_initial_onboarding = false;
            self.screen = Screen::Chat;
        }
    }

    pub fn clear_chat(&mut self) {
        // Keep the cleared conversation available in /sessions, then detach identity
        // so the next message starts a fresh session.
        if self.session_persistence_enabled {
            self.save_session_now();
        }
        self.session_id = None;
        self.session_name = None;
        self.session_created_unix = 0;
        self.session_last_saved_len = 0;
        self.messages.clear();
        self.api_history.clear();
        for turn in &mut self.undo_stack {
            turn.cleanup_blobs();
        }
        self.undo_stack.clear();
        if let Some(mut active) = self.active_bash_undo.take() {
            active.remove_blobs();
        }
        self.pending_confirm = None;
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

    // ─────────────────────────── Session Persistence ───────────────────────────

    /// Low-level writer: persist the current conversation (creates the session lazily).
    /// No-ops when there is nothing to save. Automatic callers check the settings
    /// toggle first; explicit commands (`/save`) always write.
    fn save_session_now(&mut self) {
        if self.messages.is_empty() && self.api_history.is_empty() {
            return;
        }
        if self.session_id.is_none() {
            self.session_id = Some(sessions::new_session_id());
            self.session_created_unix = sessions::now_unix();
        }
        if self.session_name.is_none() {
            let first_user = self.messages.iter().find_map(|m| match m {
                ChatItem::User(t) => Some(t.clone()),
                _ => None,
            });
            if let Some(first) = first_user {
                self.session_name = Some(truncate_inline(&first, 40));
            }
        }
        let id = self.session_id.clone().unwrap_or_default();
        let created = if self.session_created_unix == 0 {
            sessions::now_unix()
        } else {
            self.session_created_unix
        };
        let meta = SessionMeta {
            id,
            name: self.session_name.clone(),
            created_unix: created,
            updated_unix: sessions::now_unix(),
            model: self.model.clone(),
            message_count: self.messages.len(),
        };
        if sessions::save_session(&meta, &self.messages, &self.api_history).is_ok() {
            self.session_created_unix = created;
            self.session_last_saved_len = self.messages.len() + self.api_history.len();
        }
    }

    /// Debounced auto-save driven by `on_tick`: writes only when the conversation
    /// actually changed since the last successful save.
    fn auto_save_session(&mut self) {
        if !self.session_persistence_enabled {
            return;
        }
        if self.messages.is_empty() && self.api_history.is_empty() {
            return;
        }
        let total = self.messages.len() + self.api_history.len();
        if self.session_id.is_some() && total == self.session_last_saved_len {
            return;
        }
        self.save_session_now();
    }

    fn resume_latest_session(&mut self) {
        let Some(meta) = sessions::latest_session() else {
            return;
        };
        if let Ok(Some(data)) = sessions::load_session(&meta.id) {
            self.messages = data.messages;
            self.api_history = data.api_history;
            self.session_id = Some(data.meta.id.clone());
            self.session_name = data.meta.name.clone();
            self.session_created_unix = data.meta.created_unix;
            let name = data.meta.display_name().to_string();
            self.messages.push(ChatItem::ToolNote(format!(
                "resumed session '{name}' — /sessions to switch, /clear for a fresh start"
            )));
            self.session_last_saved_len = self.messages.len() + self.api_history.len();
            self.scroll_from_bottom = 0;
        }
    }

    /// Replace the current conversation with a saved session. The current
    /// conversation is auto-saved first (when persistence is enabled) so nothing
    /// is lost. `branch` loads a copy that will be saved under a new id.
    fn load_session_into_app(&mut self, id: &str, branch: bool) -> Result<String, String> {
        let data = sessions::load_session(id)
            .map_err(|e| format!("failed to read session: {e}"))?
            .ok_or_else(|| "session not found".to_string())?;

        if self.session_persistence_enabled && self.session_id.as_deref() != Some(id) {
            self.save_session_now();
        }

        // Undo snapshots reference the previous conversation's turns; drop them.
        for turn in &mut self.undo_stack {
            turn.cleanup_blobs();
        }
        self.undo_stack.clear();
        if let Some(mut active) = self.active_bash_undo.take() {
            active.remove_blobs();
        }
        self.pending_confirm = None;
        self.pending_approval = None;
        self.tool_queue.clear();
        self.close_search();

        self.messages = data.messages;
        self.api_history = data.api_history;
        if branch {
            self.session_id = None; // next save writes a new copy
            self.session_name = Some(format!("{} (branch)", data.meta.display_name()));
            self.session_created_unix = 0;
            self.session_last_saved_len = 0;
        } else {
            self.session_id = Some(data.meta.id.clone());
            self.session_name = data.meta.name.clone();
            self.session_created_unix = data.meta.created_unix;
            self.session_last_saved_len = self.messages.len() + self.api_history.len();
        }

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

        let name = data.meta.display_name().to_string();
        let note = if branch {
            format!("branched session '{name}' — saving as a new copy")
        } else {
            format!("resumed session '{name}'")
        };
        self.messages.push(ChatItem::ToolNote(note));
        self.scroll_from_bottom = 0;
        Ok(name)
    }

    fn cmd_save_session(&mut self, arg: &str) {
        let name = arg.trim();
        if name.is_empty() {
            self.messages
                .push(ChatItem::Error("usage: /save <name>".to_string()));
            self.scroll_from_bottom = 0;
            return;
        }
        if self.messages.is_empty() && self.api_history.is_empty() {
            self.messages
                .push(ChatItem::Error("nothing to save yet".to_string()));
            self.scroll_from_bottom = 0;
            return;
        }
        self.session_name = Some(name.to_string());
        self.save_session_now();
        let suffix = if self.session_persistence_enabled {
            ""
        } else {
            " (auto-save is off — re-run /save to update)"
        };
        self.messages
            .push(ChatItem::ToolNote(format!("session saved as '{name}'{suffix}")));
        self.scroll_from_bottom = 0;
    }

    fn cmd_load_session(&mut self, arg: &str) {
        let query = arg.trim();
        if query.is_empty() {
            self.messages
                .push(ChatItem::Error("usage: /load <name or id>".to_string()));
            self.scroll_from_bottom = 0;
            return;
        }
        match sessions::find_session(query) {
            Some(meta) => {
                if let Err(e) = self.load_session_into_app(&meta.id, false) {
                    self.messages.push(ChatItem::Error(e));
                }
            }
            None => {
                self.messages.push(ChatItem::Error(format!(
                    "no saved session matching '{query}' — see /sessions"
                )));
            }
        }
        self.scroll_from_bottom = 0;
    }

    // ─────────────────────────── Sessions Screen ───────────────────────────

    pub fn open_sessions(&mut self) {
        self.sessions_list = sessions::list_sessions();
        self.sessions_index = 0;
        self.sessions_pending_delete = false;
        self.screen = Screen::Sessions;
    }

    pub fn close_sessions(&mut self) {
        self.sessions_pending_delete = false;
        self.screen = Screen::Chat;
    }

    pub fn sessions_move_up(&mut self) {
        let len = self.sessions_list.len();
        if len == 0 {
            return;
        }
        if self.sessions_index == 0 {
            self.sessions_index = len - 1;
        } else {
            self.sessions_index -= 1;
        }
    }

    pub fn sessions_move_down(&mut self) {
        let len = self.sessions_list.len();
        if len == 0 {
            return;
        }
        self.sessions_index = (self.sessions_index + 1) % len;
    }

    pub fn sessions_resume_selected(&mut self) {
        let Some(meta) = self.sessions_list.get(self.sessions_index).cloned() else {
            return;
        };
        self.screen = Screen::Chat;
        if let Err(e) = self.load_session_into_app(&meta.id, false) {
            self.messages.push(ChatItem::Error(e));
            self.scroll_from_bottom = 0;
        }
    }

    pub fn sessions_branch_selected(&mut self) {
        let Some(meta) = self.sessions_list.get(self.sessions_index).cloned() else {
            return;
        };
        self.screen = Screen::Chat;
        if let Err(e) = self.load_session_into_app(&meta.id, true) {
            self.messages.push(ChatItem::Error(e));
            self.scroll_from_bottom = 0;
        }
    }

    pub fn sessions_request_delete(&mut self) {
        if !self.sessions_list.is_empty() {
            self.sessions_pending_delete = true;
        }
    }

    pub fn sessions_cancel_delete(&mut self) {
        self.sessions_pending_delete = false;
    }

    pub fn sessions_confirm_delete(&mut self) {
        self.sessions_pending_delete = false;
        let Some(meta) = self.sessions_list.get(self.sessions_index).cloned() else {
            return;
        };
        if let Err(e) = sessions::delete_session(&meta.id) {
            self.messages
                .push(ChatItem::Error(format!("failed to delete session: {e}")));
        }
        if self.session_id.as_deref() == Some(meta.id.as_str()) {
            // The open session was deleted; detach so it is not recreated on save.
            self.session_id = None;
            self.session_name = None;
            self.session_created_unix = 0;
            self.session_last_saved_len = 0;
        }
        self.sessions_list = sessions::list_sessions();
        if self.sessions_index >= self.sessions_list.len() {
            self.sessions_index = self.sessions_list.len().saturating_sub(1);
        }
    }

    pub fn sessions_new(&mut self) {
        self.clear_chat();
        self.screen = Screen::Chat;
    }

    // ─────────────────────────── Compact (local summarization) ───────────────────────────

    /// Handle `/compact`: summarize the conversation using the local model,
    /// then replace the API history with the summary to free context space.
    pub fn request_compact(&mut self) {
        if !self.has_local_configured() {
            self.messages.push(ChatItem::Error(
                "/compact requires local mode. Set up a local model with /local first.".to_string(),
            ));
            self.scroll_from_bottom = 0;
            return;
        }

        if self.api_history.len() < 4 {
            self.messages.push(ChatItem::Error(
                "Not enough conversation to compact (need at least 4 messages).".to_string(),
            ));
            self.scroll_from_bottom = 0;
            return;
        }

        let Some(port) = self.llama_server.port else {
            self.messages.push(ChatItem::Error(
                "Local model is not loaded. Send a message in local mode (/local) first, then try /compact.".to_string(),
            ));
            self.scroll_from_bottom = 0;
            return;
        };

        // Build the summarization request from the current history.
        // We ask the local model to produce a dense summary that preserves
        // key facts, decisions, code changes, and open questions.
        let mut summary_messages: Vec<ApiMessage> = Vec::new();
        summary_messages.push(ApiMessage::user(
            "Summarize the following conversation concisely. Preserve all key facts, decisions, \
             code changes, file paths, error messages, and open questions. The summary will replace \
             the full history as context for future messages, so be thorough but dense. \
             Do not add commentary — output only the summary.".to_string(),
        ));
        for msg in &self.api_history {
            summary_messages.push(msg.clone());
        }
        summary_messages.push(ApiMessage::user(
            "Now write the summary of the above conversation:".to_string(),
        ));

        let local_id = self
            .local_model_id
            .clone()
            .unwrap_or_else(|| "local".to_string());
        let client = self.http.clone();
        let tx = self.compact_tx.clone();
        let msg_count = self.api_history.len();

        self.tool_status = Some(format!("compacting {msg_count} messages via local model..."));
        self.scroll_from_bottom = 0;

        let handle = tokio::spawn(async move {
            let result = api::local_chat_simple(client, port, local_id, summary_messages, 4096).await;
            let _ = tx.send(result);
        });
        self.active_task = Some(handle);
    }

    /// Handle the result of a `/compact` summarization request.
    pub fn handle_compact_result(&mut self, result: Result<String, String>) {
        self.active_task = None;
        self.tool_status = None;

        match result {
            Ok(summary) => {
                let old_count = self.api_history.len();
                let old_chars: usize = self.api_history
                    .iter()
                    .filter_map(|m| m.content.as_ref())
                    .map(|c| c.len())
                    .sum();

                // Replace the entire API history with the summary.
                // We frame it as a user message containing the summary so the
                // model treats it as established context.
                self.api_history.clear();
                self.api_history.push(ApiMessage::user(format!(
                    "[Conversation summary — earlier messages were compacted]\n\n{summary}"
                )));

                let new_chars: usize = self.api_history
                    .iter()
                    .filter_map(|m| m.content.as_ref())
                    .map(|c| c.len())
                    .sum();

                // Clear undo stack since the history no longer maps to it.
                for turn in &mut self.undo_stack {
                    turn.cleanup_blobs();
                }
                self.undo_stack.clear();

                self.messages.push(ChatItem::ToolNote(format!(
                    "compacted: {old_count} messages ({old_chars} chars) → summary ({new_chars} chars)"
                )));
                self.scroll_from_bottom = 0;

                // Force a session re-save with the compacted history.
                self.session_last_saved_len = 0;

                // If this was an auto-compact (triggered by context-full error),
                // retry the user's last message now that there's room.
                if self.auto_compact_retry {
                    self.auto_compact_retry = false;
                    if let Some(msg) = self.auto_compact_retry_msg.take() {
                        self.messages.push(ChatItem::ToolNote(
                            "retrying after compact...".to_string(),
                        ));
                        self.api_history.push(ApiMessage::user(msg.clone()));
                        self.messages.push(ChatItem::User(msg));
                        self.scroll_from_bottom = 0;
                        self.start_assistant_turn();
                    }
                }
            }
            Err(e) => {
                // If this was an auto-compact, surface the original context error too.
                if self.auto_compact_retry {
                    self.auto_compact_retry = false;
                    self.auto_compact_retry_msg = None;
                    self.messages.push(ChatItem::Error(format!(
                        "auto-compact failed: {e} — context window is still full"
                    )));
                } else {
                    self.messages.push(ChatItem::Error(format!("compact failed: {e}")));
                }
                self.scroll_from_bottom = 0;
            }
        }
    }

    // ─────────────────────────── Conversation Search ───────────────────────────

    pub fn toggle_search(&mut self) {
        if self.search_active {
            self.close_search();
        } else {
            self.search_active = true;
            self.search_input.clear();
            self.search_matches.clear();
            self.search_current = 0;
            self.search_scroll_request = false;
        }
    }

    pub fn close_search(&mut self) {
        self.search_active = false;
        self.search_input.clear();
        self.search_matches.clear();
        self.search_current = 0;
        self.search_scroll_request = false;
    }

    pub fn on_search_query_changed(&mut self) {
        self.search_current = 0;
        self.search_scroll_request = true;
    }

    pub fn search_next_match(&mut self) {
        if !self.search_matches.is_empty() {
            self.search_current = (self.search_current + 1) % self.search_matches.len();
        }
        self.search_scroll_request = true;
    }

    pub fn search_prev_match(&mut self) {
        if !self.search_matches.is_empty() {
            if self.search_current == 0 {
                self.search_current = self.search_matches.len() - 1;
            } else {
                self.search_current -= 1;
            }
        }
        self.search_scroll_request = true;
    }

    pub fn is_busy(&self) -> bool {
        self.is_streaming
            || self.local_loading
            || self.tool_status.is_some()
            || self.pending_approval.is_some()
    }

    pub fn submit_api_key(&mut self, target: KeyTarget) {
        if self.key_checking {
            return;
        }
        let key = self.key_input.text().trim().to_string();
        if key.is_empty() {
            if self.screen == Screen::Onboarding {
                // Wolkyen API key is now optional, but requires a strict y/n warning first!
                self.key_error = None;
                self.screen = Screen::OnboardingWolkyenWarn;
                return;
            }
            if self.screen == Screen::OnboardingFly {
                self.advance_after_fly_onboarding();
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
                    KeyTarget::Pluto => {
                        self.api_key = key;
                        self.wolkyen_key_skipped = false;
                        self.api_key_decrypt_failed = false;
                        self.raw_api_key_enc = None;
                    }
                    KeyTarget::Fly => {
                        self.fly_api_key = Some(key);
                        self.fly_api_key_decrypt_failed = false;
                        self.raw_fly_api_key_enc = None;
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
                        } else if target == KeyTarget::Fly && self.screen == Screen::OnboardingFly {
                            self.advance_after_fly_onboarding();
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

    // ─────────────────────────── Chat Commands & Messaging ───────────────────────────

    pub fn submit_message(&mut self) {
        if self.is_busy() || self.pending_confirm.is_some() {
            return;
        }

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
            "/local" => {
                self.select_local_model_command();
                return;
            }
            "/local reset" => {
                self.handle_local_reset_command();
                return;
            }
            "/local cpu" => {
                self.handle_local_cpu_command();
                return;
            }
            "/local gpu" => {
                self.handle_local_gpu_command();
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
                self.request_retry_confirm();
                return;
            }
            "/undo" => {
                self.request_undo_confirm();
                return;
            }
            "/sessions" => {
                self.open_sessions();
                return;
            }
            "/compact" => {
                self.request_compact();
                return;
            }
            "/save" => {
                self.messages
                    .push(ChatItem::Error("usage: /save <name>".to_string()));
                self.scroll_from_bottom = 0;
                return;
            }
            "/load" => {
                self.messages
                    .push(ChatItem::Error("usage: /load <name or id>".to_string()));
                self.scroll_from_bottom = 0;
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
                self.fly_api_key_decrypt_failed = false;
                self.raw_fly_api_key_enc = None;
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
            if arg.eq_ignore_ascii_case("local") {
                self.select_local_model_command();
            } else if let Some(spec) = api::resolve_model(arg) {
                self.select_model(spec.id, spec.display);
            } else {
                self.messages.push(ChatItem::Error(format!(
                    "Unknown model '{arg}'. Try: Pluto 1.8, Pluto 1.8 Lite, M2, or /local"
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

        // `/save <name>`
        if let Some(rest) = strip_prefix_ci(trimmed, "/save ") {
            self.cmd_save_session(rest);
            return;
        }

        // `/load <name or id>`
        if let Some(rest) = strip_prefix_ci(trimmed, "/load ") {
            self.cmd_load_session(rest);
            return;
        }

        // `/fly answer "prompt"` or `/fly answer prompt`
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

        // Reject unrecognized slash commands instead of forwarding them to the model.
        // Allow file paths like `/home/user/file.txt` where the first token has a second `/`.
        let first_tok = trimmed.split_whitespace().next().unwrap_or("");
        if trimmed.starts_with('/') && !first_tok[1..].contains('/') {
            self.messages
                .push(ChatItem::Error("invalid command".to_string()));
            self.scroll_from_bottom = 0;
            return;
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
            let mut old = self.undo_stack.remove(0);
            old.cleanup_blobs();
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
                self.messages.push(ChatItem::Assistant(answer));
            }
            Err(err) => {
                self.messages.push(ChatItem::Error(err));
            }
        }
        self.scroll_from_bottom = 0;
    }

    fn start_assistant_turn(&mut self) {
        if api::is_local_model(&self.model) {
            self.start_local_assistant_turn();
            return;
        }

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

    fn start_local_assistant_turn(&mut self) {
        let Some(model_path_str) = self.local_model_path.clone() else {
            self.messages.push(ChatItem::Error(
                "No local model configured. Run /local to set one up.".to_string(),
            ));
            self.scroll_from_bottom = 0;
            return;
        };
        let model_path = PathBuf::from(&model_path_str);
        let backend = self.effective_local_backend();

        let install_dir_str = if backend == LocalBackend::Cpu && self.local_gpu_backend.is_some() {
            self.local_llama_cpu_dir
                .clone()
                .or_else(|| self.local_llama_dir.clone())
        } else {
            self.local_llama_dir.clone()
        };
        let Some(install_dir_str) = install_dir_str else {
            self.messages.push(ChatItem::Error(
                "llama.cpp is not installed yet. Run /local to set it up.".to_string(),
            ));
            self.scroll_from_bottom = 0;
            return;
        };
        let install_dir = PathBuf::from(&install_dir_str);

        if self.llama_server.matches(&model_path, backend) {
            if let Some(port) = self.llama_server.port {
                self.llama_server.touch();
                self.launch_local_stream(port);
                return;
            }
        }

        let Some(server_bin) = local::find_llama_server(&install_dir) else {
            self.messages.push(ChatItem::Error(format!(
                "llama-server executable not found in {}. Re-install via /local.",
                install_dir.display()
            )));
            self.scroll_from_bottom = 0;
            return;
        };

        match self
            .llama_server
            .spawn(&server_bin, &install_dir, &model_path, backend)
        {
            Ok(port) => {
                self.local_loading = true;
                self.tool_status = Some(format!(
                    "loading {} ({})...",
                    self.active_local_spec()
                        .map(|s| s.display)
                        .unwrap_or("local model"),
                    backend.display()
                ));
                self.scroll_from_bottom = 0;

                let client = self.http.clone();
                let tx = self.local_ready_tx.clone();
                let handle = tokio::spawn(async move {
                    let res =
                        local::wait_for_server_health(client, port, Duration::from_secs(180))
                            .await
                            .map(|()| port);
                    let _ = tx.send(res);
                });
                self.active_task = Some(handle);
            }
            Err(err) => {
                self.messages.push(ChatItem::Error(err));
                self.scroll_from_bottom = 0;
            }
        }
    }

    pub fn handle_local_ready_result(&mut self, result: Result<u16, String>) {
        self.local_loading = false;
        self.active_task = None;
        self.tool_status = None;
        match result {
            Ok(port) => {
                self.llama_server.mark_ready();
                self.launch_local_stream(port);
            }
            Err(err) => {
                self.llama_server.unload();
                self.messages.push(ChatItem::Error(err));
                self.scroll_from_bottom = 0;
            }
        }
    }

    fn launch_local_stream(&mut self, port: u16) {
        self.messages.push(ChatItem::Assistant(String::new()));
        self.active_assistant_idx = Some(self.messages.len() - 1);

        let now = Instant::now();
        self.is_streaming = true;
        self.is_thinking = self.active_model_supports_effort();
        self.thinking_started = Some(now);
        self.stream_started = Some(now);
        self.token_samples.clear();
        self.total_stream_tokens = 0.0;
        self.current_tps = 0.0;
        self.stream_top_tps = None;
        self.stream_low_tps = None;

        self.active_req_model = LOCAL_MODEL_ID.to_string();
        self.active_req_speed = self.lite_speed_mode;
        self.active_input_tokens = estimate_history_tokens(&self.api_history);
        self.active_output_chars = 0;
        self.active_usage = None;

        let local_id = self
            .local_model_id
            .clone()
            .unwrap_or_else(|| "local".to_string());
        let effort_support = self.active_local_effort_support();

        let handle = api::stream_local_chat(
            self.http.clone(),
            port,
            local_id,
            effort_support,
            self.reasoning_effort,
            self.api_history.clone(),
            self.bash_enabled,
            self.effective_web_search(),
            self.web_fetch_enabled,
            self.stream_tx.clone(),
        );
        self.active_task = Some(handle);
    }

    pub fn cancel_active(&mut self) {
        if let Some(handle) = self.active_task.take() {
            handle.abort();
        }
        if let Some(handle) = self.local_setup_task.take() {
            handle.abort();
        }
        if self.local_loading {
            self.local_loading = false;
            self.llama_server.unload();
        }
        if let Some(id) = self.active_tool_call_id.take() {
            if let Some(mut snap) = self.active_bash_undo.take() {
                snap.capture_post();
                if let Some(turn) = self.undo_stack.last_mut() {
                    turn.bash_snapshots.push(snap);
                }
                self.enforce_undo_disk_cap();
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

    pub fn shutdown_cleanup(&mut self) {
        self.cancel_active();
        if self.session_persistence_enabled {
            self.save_session_now();
        }
        self.llama_server.unload();
        for turn in &mut self.undo_stack {
            turn.cleanup_blobs();
        }
        undo::cleanup_session_undo_dir();
    }

    pub fn handle_stream_event(&mut self, ev: StreamEvent) {
        if !self.is_streaming {
            return;
        }
        if api::is_local_model(&self.active_req_model) {
            self.llama_server.touch();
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
                self.finish_stream(false, false, false);

                // Auto-compact on context-full errors when local mode is available.
                if is_context_full_error(&err) && self.has_local_configured() {
                    // Check if the local server is running before committing to auto-compact.
                    if self.llama_server.port.is_none() {
                        self.messages.push(ChatItem::Error(format!(
                            "{err}\n\n(context window full — start local mode with /local to enable auto-compact)"
                        )));
                        return;
                    }

                    // Extract the last user message so we can retry after compacting.
                    let last_user_msg = self.api_history
                        .iter()
                        .rev()
                        .find(|m| m.role == "user")
                        .and_then(|m| m.content.clone());

                    self.messages.push(ChatItem::ToolNote(
                        "context window full — auto-compacting via local model...".to_string(),
                    ));
                    self.scroll_from_bottom = 0;
                    self.auto_compact_retry = true;
                    self.auto_compact_retry_msg = last_user_msg;
                    self.request_compact();
                    return;
                }

                self.messages.push(ChatItem::Error(err));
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

        if self.undo_snapshots_enabled {
            let pre_snap = BashUndoSnapshot::capture_pre(
                &cmd,
                &mut self.undo_blob_seq,
                MAX_AGGREGATE_DISK_BYTES,
            );
            self.active_bash_undo = Some(pre_snap);
        } else {
            self.active_bash_undo = None;
        }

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
            self.enforce_undo_disk_cap();
        }
        self.api_history
            .push(ApiMessage::tool_result(tool_call_id, output));
        self.process_next_tool();
    }

    /// Enforce the hard 128 MiB aggregate disk cap across all retained undo turns
    /// by evicting the oldest turns' snapshot blobs from disk first.
    fn enforce_undo_disk_cap(&mut self) {
        let mut total: u64 = self.undo_stack.iter().map(|t| t.disk_bytes()).sum();
        if total <= MAX_AGGREGATE_DISK_BYTES {
            return;
        }
        let last_idx = self.undo_stack.len().saturating_sub(1);
        for idx in 0..last_idx {
            if total <= MAX_AGGREGATE_DISK_BYTES {
                break;
            }
            let turn_bytes = self.undo_stack[idx].disk_bytes();
            if turn_bytes > 0 {
                self.undo_stack[idx].cleanup_blobs();
                total = total.saturating_sub(turn_bytes);
            }
        }
    }

    pub fn on_tick(&mut self) {
        if self.is_streaming {
            self.recompute_tps(false);
        }
        if self.llama_server.should_idle_unload(self.is_busy()) {
            self.llama_server.unload();
            self.messages.push(ChatItem::ToolNote(
                "local model unloaded (60s idle)".to_string(),
            ));
        }
        self.auto_save_session();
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

    // ─────────────────────────── /retry & /undo with strict y/n ───────────────────────────

    fn describe_last_turn_action(&self, verb: &str) -> Option<String> {
        let turn = self.undo_stack.last()?;
        let preview_prompt = truncate_inline(&turn.user_prompt, 48);
        let mut targets: Vec<String> = Vec::new();
        for snap in &turn.bash_snapshots {
            for t in snap.preview_targets() {
                if !targets.contains(&t) {
                    targets.push(t);
                }
            }
        }
        let non_ro_cmds = turn
            .bash_snapshots
            .iter()
            .filter(|s| !s.skipped_read_only)
            .count();

        if !targets.is_empty() {
            let shown = if targets.len() <= 3 {
                targets.join(", ")
            } else {
                format!("{} +{} more", targets[..3].join(", "), targets.len() - 3)
            };
            Some(format!(
                "{verb} \"{preview_prompt}\"? Will revert {non_ro_cmds} bash cmd{} ({shown}).",
                if non_ro_cmds == 1 { "" } else { "s" }
            ))
        } else if non_ro_cmds > 0 {
            Some(format!(
                "{verb} \"{preview_prompt}\"? Will revert {non_ro_cmds} bash cmd{}.",
                if non_ro_cmds == 1 { "" } else { "s" }
            ))
        } else {
            Some(format!("{verb} \"{preview_prompt}\"?"))
        }
    }

    pub fn request_retry_confirm(&mut self) {
        let Some(summary) = self.describe_last_turn_action("Retry") else {
            self.messages
                .push(ChatItem::Error("Nothing to retry yet.".to_string()));
            self.scroll_from_bottom = 0;
            return;
        };
        self.pending_confirm = Some(PendingConfirm::Retry { summary });
        self.scroll_from_bottom = 0;
    }

    pub fn request_undo_confirm(&mut self) {
        let Some(summary) = self.describe_last_turn_action("Undo") else {
            self.messages
                .push(ChatItem::Error("Nothing to undo yet.".to_string()));
            self.scroll_from_bottom = 0;
            return;
        };
        self.pending_confirm = Some(PendingConfirm::Undo { summary });
        self.scroll_from_bottom = 0;
    }

    pub fn confirm_pending_action(&mut self) {
        let Some(action) = self.pending_confirm.take() else {
            return;
        };
        match action {
            PendingConfirm::Retry { .. } => self.execute_retry_last_turn(),
            PendingConfirm::Undo { .. } => self.execute_undo_last_turn(),
        }
    }

    pub fn cancel_pending_action(&mut self) {
        if let Some(action) = self.pending_confirm.take() {
            let label = match action {
                PendingConfirm::Retry { .. } => "retry cancelled",
                PendingConfirm::Undo { .. } => "undo cancelled",
            };
            self.messages.push(ChatItem::ToolNote(label.to_string()));
            self.scroll_from_bottom = 0;
        }
    }

    fn execute_retry_last_turn(&mut self) {
        let Some(turn) = self.undo_stack.pop() else {
            self.messages
                .push(ChatItem::Error("Nothing to retry yet.".to_string()));
            self.scroll_from_bottom = 0;
            return;
        };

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

    fn execute_undo_last_turn(&mut self) {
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
        } else if !self.undo_snapshots_enabled {
            "undid last turn (undo snapshots disabled in /settings)".to_string()
        } else {
            "undid last turn".to_string()
        };
        self.messages.push(ChatItem::ToolNote(msg));
        self.scroll_from_bottom = 0;
    }

    // ─────────────────────────── Scrolling & Metrics ───────────────────────────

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
        self.stream_top_tps = Some(match self.stream_top_tps {
            Some(prev) => prev.max(tps),
            None => tps,
        });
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

/// Detect whether an API error message indicates the context window is full.
/// Matches common error patterns from both cloud APIs and llama-server.
fn is_context_full_error(err: &str) -> bool {
    let lower = err.to_lowercase();
    lower.contains("context length")
        || lower.contains("context window")
        || lower.contains("maximum context")
        || lower.contains("max context")
        || lower.contains("too many tokens")
        || lower.contains("token limit")
        || lower.contains("context_length_exceeded")
        || lower.contains("context window is full")
        || lower.contains("exceeds the context")
        || lower.contains("exceeds context")
        || (lower.contains("context") && lower.contains("full"))
        || (lower.contains("context") && lower.contains("exceed"))
}

fn truncate_inline(s: &str, max_chars: usize) -> String {
    let single = s.replace(['\r', '\n'], " ");
    let mut out = String::new();
    for (i, ch) in single.chars().enumerate() {
        if i >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn estimate_history_tokens(messages: &[ApiMessage]) -> u64 {
    let mut chars: usize = 0;
    for msg in messages {
        chars += 16;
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

    fn test_cfg() -> Config {
        let mut cfg = Config::default();
        cfg.local_onboarding_done = true;
        cfg
    }

    #[tokio::test]
    async fn top_tps_keeps_peak_when_low_is_none() {
        let mut app = App::new(Some(test_cfg()));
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
        let mut app = App::new(Some(test_cfg()));
        app.is_streaming = true;
        app.record_tps_extremes(690.0, true);
        app.record_tps_extremes(420.0, true);
        app.finish_stream(false, false, true);
        assert_eq!(app.last_top_tps, None);

        app.is_streaming = true;
        app.record_tps_extremes(180.0, true);
        app.record_tps_extremes(120.0, true);
        app.finish_stream(true, false, true);

        assert_eq!(app.last_top_tps, Some(690.0));
        assert_eq!(app.last_low_tps, Some(120.0));
    }

    #[tokio::test]
    async fn top_tps_captures_burst_spike_before_slow_finish() {
        let mut app = App::new(Some(test_cfg()));
        let t0 = Instant::now() - Duration::from_millis(200);
        app.is_streaming = true;
        app.stream_started = Some(t0);
        app.token_samples.push_back((t0, 140.0));
        app.token_samples.push_back((Instant::now(), 0.0));
        app.total_stream_tokens = 140.0;
        app.recompute_tps(true);
        let peak = app.current_tps;
        assert!(peak > 500.0, "expected >500 tok/s peak, got {peak}");

        app.current_tps = 350.0;
        app.record_tps_extremes(350.0, true);
        app.finish_stream(true, false, true);

        assert!(app.last_top_tps.unwrap() >= peak - 1e-6);
        assert_eq!(app.last_low_tps, Some(350.0));
    }

    #[tokio::test]
    async fn retry_and_undo_require_yn_confirmation() {
        let mut app = App::new(Some(test_cfg()));
        app.messages.push(ChatItem::User("hello".to_string()));
        app.api_history.push(ApiMessage::user("hello".to_string()));
        app.undo_stack.push(TurnSnapshot {
            user_prompt: "hello".to_string(),
            messages_len: 0,
            api_history_len: 0,
            session_cost_usd: 0.0,
            last_top_tps: None,
            last_low_tps: None,
            bash_snapshots: Vec::new(),
        });

        app.request_undo_confirm();
        assert!(matches!(app.pending_confirm, Some(PendingConfirm::Undo { .. })));
        // Cancelling keeps the turn intact
        app.cancel_pending_action();
        assert!(app.pending_confirm.is_none());
        assert_eq!(app.undo_stack.len(), 1);

        // Confirming actually pops and undoes
        app.request_undo_confirm();
        app.confirm_pending_action();
        assert!(app.undo_stack.is_empty());
    }

    #[tokio::test]
    async fn local_effort_wiring_matches_model_capability() {
        let mut cfg = test_cfg();
        cfg.model = LOCAL_MODEL_ID.to_string();
        cfg.local_llama_dir = Some("/opt/llama".to_string());
        cfg.local_model_path = Some("/opt/model.gguf".to_string());

        // Spark X2.6 4B supports effort
        cfg.local_model_id = Some("spark-x2.6-4b".to_string());
        let app_spark = App::new(Some(cfg.clone()));
        assert!(app_spark.active_model_supports_effort());

        // Nanbeige 4.3 3B supports effort via enable_thinking
        cfg.local_model_id = Some("nanbeige-4.3-3b".to_string());
        let app_nb = App::new(Some(cfg.clone()));
        assert!(app_nb.active_model_supports_effort());

        // LFM3 1.7B has no effort -> hidden
        cfg.local_model_id = Some("lfm3-1.7b".to_string());
        let app_lfm = App::new(Some(cfg));
        assert!(!app_lfm.active_model_supports_effort());
    }

    #[tokio::test]
    async fn invalid_slash_command_not_sent_to_model() {
        let mut app = App::new(Some(test_cfg()));
        app.input.insert_str("/foobar");
        app.submit_message();
        assert!(!app.is_streaming);
        assert!(app.api_history.is_empty());
        assert!(matches!(
            app.messages.last(),
            Some(ChatItem::Error(s)) if s == "invalid command"
        ));

        app.input.insert_str("/local unknown");
        app.submit_message();
        assert!(!app.is_streaming);
        assert!(app.api_history.is_empty());
        assert!(matches!(
            app.messages.last(),
            Some(ChatItem::Error(s)) if s == "invalid command"
        ));
    }

    #[tokio::test]
    async fn local_reset_uses_active_cpu_backend() {
        let mut cfg = test_cfg();
        cfg.local_gpu_backend = Some(LocalBackend::Cuda);
        cfg.local_active_backend = Some(LocalBackend::Cpu);
        cfg.local_llama_dir = Some("/opt/llama-cuda".to_string());
        cfg.local_llama_cpu_dir = Some("/opt/llama-cpu".to_string());
        cfg.local_model_id = Some("spark-x2.6-4b".to_string());
        cfg.local_model_path = Some("/opt/model.gguf".to_string());

        let mut app = App::new(Some(cfg));
        app.begin_local_setup(LocalSetupMode::ResetModel, true);
        let st = app.local_setup.as_ref().expect("local setup open");
        assert_eq!(st.target_backend, LocalBackend::Cpu);
    }
}
