use std::collections::BTreeMap;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::mpsc;

use crate::local::{self, LocalEffortSupport};

pub const API_ENDPOINT: &str = "https://wolkyen.com/v1/pluto/chat/completions";
pub const HEALTH_ENDPOINT: &str = "https://wolkyen.com/v1/pluto/health";
pub const FLY_ENDPOINT: &str = "https://wolkyen.com/v1/answer";
pub const LOCAL_MODEL_ID: &str = "local";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelSpec {
    pub id: &'static str,
    pub display: &'static str,
    pub aliases: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningEffort {
    Low,
    High,
}

impl Default for ReasoningEffort {
    fn default() -> Self {
        Self::High
    }
}

impl ReasoningEffort {
    pub fn as_api_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::High => "high",
        }
    }

    pub fn display(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::High => "High",
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        match input.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Low => Self::High,
            Self::High => Self::Low,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeedMode {
    Fast,
    Ultrafast,
}

impl Default for SpeedMode {
    fn default() -> Self {
        Self::Fast
    }
}

impl SpeedMode {
    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Ultrafast => "ultrafast",
        }
    }

    pub fn display(self) -> &'static str {
        match self {
            Self::Fast => "Fast",
            Self::Ultrafast => "Ultrafast",
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        match input.trim().to_ascii_lowercase().as_str() {
            "fast" => Some(Self::Fast),
            "ultrafast" | "ultra" => Some(Self::Ultrafast),
            _ => None,
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Fast => Self::Ultrafast,
            Self::Ultrafast => Self::Fast,
        }
    }
}

pub const MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: "pluto-1.8",
        display: "Pluto 1.8",
        aliases: &["pluto 1.8", "pluto-1.8", "pluto", "1.8"],
    },
    ModelSpec {
        id: "pluto-1.8-lite",
        display: "Pluto 1.8 Lite",
        aliases: &[
            "pluto 1.8 lite",
            "pluto-1.8-lite",
            "1.8 lite",
            "1.8-lite",
            "lite",
        ],
    },
    ModelSpec {
        id: "minicom2",
        display: "M2",
        aliases: &["m2", "minico m2", "minicom2", "minico-m2"],
    },
];

pub fn is_local_model(model_id: &str) -> bool {
    model_id == LOCAL_MODEL_ID
}

pub fn supports_reasoning_effort(model_id: &str) -> bool {
    matches!(model_id, "pluto-1.8" | "minicom2")
}

pub fn supports_speed_mode(model_id: &str) -> bool {
    model_id == "pluto-1.8-lite"
}

/// Per-1M-token API pricing (input, output) in USD from wolkyen.com/docs/wolkyen-api.
pub fn model_rates_usd_per_m(model_id: &str, speed_mode: SpeedMode) -> (f64, f64) {
    match model_id {
        LOCAL_MODEL_ID => (0.0, 0.0),
        "pluto-1.8" => (0.80, 1.20),
        "pluto-1.8-lite" => match speed_mode {
            SpeedMode::Fast => (0.735, 1.176),
            SpeedMode::Ultrafast => (0.98, 1.568),
        },
        "minicom2" => (0.28, 0.448),
        _ => (0.80, 1.20),
    }
}

/// Request cost in USD from input/output token counts using wolkyen.com/docs/wolkyen-api rates.
pub fn request_cost_usd(
    model_id: &str,
    speed_mode: SpeedMode,
    input_tokens: u64,
    output_tokens: u64,
) -> f64 {
    let (in_per_m, out_per_m) = model_rates_usd_per_m(model_id, speed_mode);
    (input_tokens as f64 * in_per_m + output_tokens as f64 * out_per_m) / 1_000_000.0
}

pub fn normalize_model(id: &str) -> String {
    let trimmed = id.trim();
    if trimmed.eq_ignore_ascii_case(LOCAL_MODEL_ID) {
        return LOCAL_MODEL_ID.to_string();
    }
    if let Some(spec) = MODELS.iter().find(|m| m.id == trimmed) {
        spec.id.to_string()
    } else if let Some(spec) = resolve_model(trimmed) {
        spec.id.to_string()
    } else {
        "pluto-1.8".to_string()
    }
}

pub fn resolve_model(input: &str) -> Option<&'static ModelSpec> {
    let needle = input.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    MODELS
        .iter()
        .find(|m| m.id == needle || m.aliases.iter().any(|&a| a == needle))
}

pub fn model_display_name(id: &str) -> String {
    if id == LOCAL_MODEL_ID {
        return "Local".to_string();
    }
    MODELS
        .iter()
        .find(|m| m.id == id)
        .map(|m| m.display.to_string())
        .unwrap_or_else(|| id.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ToolCallFunction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallFunction {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ApiMessage {
    pub fn user(content: String) -> Self {
        Self {
            role: "user".to_string(),
            content: Some(content),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    pub fn assistant(content: String) -> Self {
        Self {
            role: "assistant".to_string(),
            content: Some(content),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    pub fn assistant_tool_calls(content: Option<String>, calls: Vec<ToolCall>) -> Self {
        Self {
            role: "assistant".to_string(),
            content,
            tool_calls: Some(calls),
            tool_call_id: None,
        }
    }

    pub fn tool_result(tool_call_id: String, output: String) -> Self {
        Self {
            role: "tool".to_string(),
            content: Some(output),
            tool_calls: None,
            tool_call_id: Some(tool_call_id),
        }
    }
}

#[derive(Debug, Serialize)]
struct ChatRequest {
    model: String,
    messages: Vec<ApiMessage>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fast: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ultrafast: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<serde_json::Value>>,
}

#[derive(Debug, Serialize)]
struct LocalChatRequest {
    model: String,
    messages: Vec<ApiMessage>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<serde_json::Value>,
    max_tokens: u32,
    temperature: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_template_kwargs: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<serde_json::Value>>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct StreamUsage {
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
}

#[derive(Debug, Deserialize)]
struct StreamChunk {
    #[serde(default)]
    choices: Vec<StreamChoice>,
    #[serde(default)]
    usage: Option<StreamUsage>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: StreamDelta,
}

#[derive(Debug, Default, Deserialize)]
struct StreamDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<StreamToolCallDelta>>,
}

#[derive(Debug, Deserialize)]
struct StreamToolCallDelta {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<StreamToolCallFnDelta>,
}

#[derive(Debug, Deserialize)]
struct StreamToolCallFnDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Debug)]
pub enum StreamEvent {
    Reasoning(String),
    Content(String),
    Usage(StreamUsage),
    ToolCalls(Vec<ToolCall>),
    Done,
    Error(String),
}

fn build_tools(
    enable_bash: bool,
    enable_web_search: bool,
    enable_web_fetch: bool,
    auto_approve_bash: bool,
) -> Option<Vec<serde_json::Value>> {
    let mut tools = Vec::new();

    if enable_bash {
        let bash_desc = if auto_approve_bash {
            "Execute a shell command on the user's machine."
        } else {
            "Execute a shell command on the user's machine. The user will be asked to approve each command before it runs."
        };
        tools.push(json!({
            "type": "function",
            "function": {
                "name": "bash",
                "description": bash_desc,
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": {
                            "type": "string",
                            "description": "The shell command to execute."
                        }
                    },
                    "required": ["command"]
                }
            }
        }));
    }

    if enable_web_search {
        tools.push(json!({
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Search the live web using Wolkyen Fly and get an up-to-date answer with sources.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "The question or search query."
                        }
                    },
                    "required": ["query"]
                }
            }
        }));
    }

    if enable_web_fetch {
        tools.push(json!({
            "type": "function",
            "function": {
                "name": "web_fetch",
                "description": "Fetch clean plain-text content from a public HTTP/HTTPS URL (strips HTML, images, videos, scripts, and styles; capped at 2000 characters).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": {
                            "type": "string",
                            "description": "The public HTTP/HTTPS URL to fetch."
                        }
                    },
                    "required": ["url"]
                }
            }
        }));
    }

    if tools.is_empty() {
        None
    } else {
        Some(tools)
    }
}

/// Validate a Wolkyen API key via GET /v1/pluto/health without running a model request.
pub async fn validate_api_key(client: reqwest::Client, api_key: String) -> Result<(), String> {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        return Err("API key cannot be empty.".to_string());
    }
    if trimmed.len() < 8 || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Invalid API key format.".to_string());
    }

    let resp = client
        .get(HEALTH_ENDPOINT)
        .bearer_auth(trimmed)
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;

    match resp.status().as_u16() {
        200..=299 => Ok(()),
        401 => Err("Invalid API key (401).".to_string()),
        403 => Err("API key forbidden (403).".to_string()),
        402 => Err("Account balance exhausted (402).".to_string()),
        429 => Err("Rate limit exceeded (429) — wait a moment and try again.".to_string()),
        502 => Err("Wolkyen AI Server is temporarily offline (502).".to_string()),
        code => Err(format!("Health check failed ({code}).")),
    }
}

/// Validate a Fly API key without running a search (sends empty `{}` so auth runs first,
/// returning 400 on valid keys and 401 on invalid keys).
pub async fn validate_fly_key(client: reqwest::Client, fly_key: String) -> Result<(), String> {
    let trimmed = fly_key.trim();
    if trimmed.is_empty() {
        return Err("Fly API key cannot be empty.".to_string());
    }
    if trimmed.len() < 8 || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Invalid Fly API key format.".to_string());
    }

    let resp = client
        .post(FLY_ENDPOINT)
        .bearer_auth(trimmed)
        .json(&json!({}))
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;

    match resp.status().as_u16() {
        401 => Err("Invalid Fly API key (401).".to_string()),
        402 => Err("Fly weekly free balance reached (402).".to_string()),
        429 => Err("Fly rate limit exceeded (429) — wait a moment and try again.".to_string()),
        200..=299 | 400 | 422 => Ok(()),
        code => Err(format!("Unexpected Fly API response ({code}).")),
    }
}

/// Query Wolkyen Fly (`POST /v1/answer`) using `fly-1.8-lite` for the LLM `web_search` tool.
pub async fn fly_search(
    client: reqwest::Client,
    fly_key: String,
    query: String,
) -> Result<String, String> {
    fly_query(client, fly_key, query, "fly-1.8-lite").await
}

/// Query Wolkyen Fly (`POST /v1/answer`) using `fly-1.8-lite` for `/fly answer`.
pub async fn fly_answer(
    client: reqwest::Client,
    fly_key: String,
    query: String,
) -> Result<String, String> {
    fly_query(client, fly_key, query, "fly-1.8-lite").await
}

async fn fly_query(
    client: reqwest::Client,
    fly_key: String,
    query: String,
    model: &str,
) -> Result<String, String> {
    let resp = client
        .post(FLY_ENDPOINT)
        .bearer_auth(&fly_key)
        .json(&json!({
            "query": query,
            "model": model,
            "length": "middle",
            "filter": true
        }))
        .send()
        .await
        .map_err(|e| format!("Fly network error: {e}"))?;

    let status = resp.status().as_u16();
    if !(200..=299).contains(&status) {
        return Err(match status {
            401 => "Invalid Fly API key (401) — run /fly or /settings to update".to_string(),
            402 => "Fly balance exhausted (402)".to_string(),
            429 => "Fly rate limit exceeded (20 RPM)".to_string(),
            502 => "Fly backend temporarily offline (502)".to_string(),
            _ => format!("Fly API error ({status})"),
        });
    }

    let val: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("Failed to parse Fly response: {e}"))?;

    let mut out = String::new();
    if let Some(answer) = val.get("answer").and_then(|v| v.as_str()) {
        out.push_str(answer.trim());
    } else {
        out.push_str(&val.to_string());
    }

    if let Some(sources) = val.get("sources").and_then(|v| v.as_array()) {
        if !sources.is_empty() {
            out.push_str("\n\nSources:\n");
            for s in sources.iter().take(8) {
                if let Some(url) = s.as_str() {
                    out.push_str(&format!("- {url}\n"));
                } else if let Some(obj) = s.as_object() {
                    let title = obj.get("title").and_then(|v| v.as_str()).unwrap_or("");
                    let url = obj.get("url").and_then(|v| v.as_str()).unwrap_or("");
                    if !title.is_empty() && !url.is_empty() {
                        out.push_str(&format!("- {title}: {url}\n"));
                    } else if !url.is_empty() {
                        out.push_str(&format!("- {url}\n"));
                    }
                }
            }
        }
    }

    Ok(truncate_str(out.trim(), 8000))
}

pub fn stream_chat(
    client: reqwest::Client,
    api_key: String,
    model: String,
    reasoning_effort: ReasoningEffort,
    speed_mode: SpeedMode,
    messages: Vec<ApiMessage>,
    enable_bash: bool,
    enable_web_search: bool,
    enable_web_fetch: bool,
    auto_approve_bash: bool,
    tx: mpsc::UnboundedSender<StreamEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if api_key.trim().is_empty() {
            let _ = tx.send(StreamEvent::Error(
                "No Wolkyen API key set — run /key to add one, or switch to /local.".to_string(),
            ));
            return;
        }

        let is_lite = supports_speed_mode(&model);
        let (fast, ultrafast) = if is_lite {
            match speed_mode {
                SpeedMode::Fast => (Some(true), None),
                SpeedMode::Ultrafast => (None, Some(true)),
            }
        } else {
            (None, None)
        };
        let reasoning = if supports_reasoning_effort(&model) {
            Some(reasoning_effort.as_api_str())
        } else {
            None
        };

        let body = ChatRequest {
            model,
            messages,
            stream: true,
            reasoning_effort: reasoning,
            fast,
            ultrafast,
            tools: build_tools(
                enable_bash,
                enable_web_search,
                enable_web_fetch,
                auto_approve_bash,
            ),
        };

        let resp = match client
            .post(API_ENDPOINT)
            .bearer_auth(&api_key)
            .header("Accept", "text/event-stream")
            .json(&body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                let _ = tx.send(StreamEvent::Error(format!("network error: {e}")));
                return;
            }
        };

        let status = resp.status();
        if !status.is_success() {
            let code = status.as_u16();
            let detail = match code {
                401 => "invalid or missing API key (401) — use /key to update".to_string(),
                402 => "balance exhausted (402)".to_string(),
                403 => {
                    let text = resp.text().await.unwrap_or_default();
                    if text.contains("pro_required") || text.to_lowercase().contains("wolkyen pro")
                    {
                        "Ultrafast mode requires Wolkyen Pro (403) — switch with /speed fast"
                            .to_string()
                    } else {
                        "model unavailable or API key forbidden (403)".to_string()
                    }
                }
                429 => "rate limit exceeded (20 RPM) — wait a moment and retry".to_string(),
                502 => "Wolkyen backend temporarily offline (502)".to_string(),
                _ => {
                    let text = resp.text().await.unwrap_or_default();
                    let short = text.trim();
                    if short.is_empty() {
                        format!("API error ({code})")
                    } else {
                        format!("API error ({code}): {}", truncate_str(short, 140))
                    }
                }
            };
            let _ = tx.send(StreamEvent::Error(detail));
            return;
        }

        consume_sse_stream(resp, false, tx).await;
    })
}

/// Simple non-streaming chat completion against a local `llama-server`.
/// Used for one-shot local tasks like `/compact` summarization.
/// Returns the assistant's response text or an error string.
pub async fn local_chat_simple(
    client: reqwest::Client,
    port: u16,
    local_model_id: String,
    messages: Vec<ApiMessage>,
    max_tokens: u32,
) -> Result<String, String> {
    let body = LocalChatRequest {
        model: local_model_id,
        messages,
        stream: false,
        stream_options: None,
        max_tokens,
        temperature: local::LOCAL_TEMPERATURE,
        reasoning_effort: None,
        chat_template_kwargs: None,
        tools: None,
    };

    let endpoint = format!("http://127.0.0.1:{port}/v1/chat/completions");
    let resp = client
        .post(&endpoint)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("local llama-server error: {e}"))?;

    let status = resp.status();
    if !status.is_success() {
        let code = status.as_u16();
        let text = resp.text().await.unwrap_or_default();
        let short = text.trim();
        if short.is_empty() {
            return Err(format!("local llama-server error ({code})"));
        }
        return Err(format!(
            "local llama-server error ({code}): {}",
            truncate_str(short, 140)
        ));
    }

    let json: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("failed to parse local response: {e}"))?;

    let content = json
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    if content.is_empty() {
        return Err("local model returned empty response".to_string());
    }

    Ok(content)
}

/// Stream a chat completion against a local `llama-server` on `127.0.0.1:<port>`.
/// Always enforces 16k output limit (`max_tokens: 16384`, including reasoning) and `temperature: 0.3`.
pub fn stream_local_chat(
    client: reqwest::Client,
    port: u16,
    local_model_id: String,
    effort_support: LocalEffortSupport,
    reasoning_effort: ReasoningEffort,
    messages: Vec<ApiMessage>,
    enable_bash: bool,
    enable_web_search: bool,
    enable_web_fetch: bool,
    tx: mpsc::UnboundedSender<StreamEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let (reasoning_effort_param, chat_template_kwargs) = match effort_support {
            LocalEffortSupport::NativeEffort => (Some(reasoning_effort.as_api_str()), None),
            LocalEffortSupport::EnableThinking => (
                None,
                Some(json!({
                    "enable_thinking": reasoning_effort == ReasoningEffort::High
                })),
            ),
            LocalEffortSupport::None => (None, None),
        };

        let body = LocalChatRequest {
            model: local_model_id,
            messages,
            stream: true,
            stream_options: Some(json!({ "include_usage": true })),
            max_tokens: local::LOCAL_MAX_TOKENS,
            temperature: local::LOCAL_TEMPERATURE,
            reasoning_effort: reasoning_effort_param,
            chat_template_kwargs,
            tools: build_tools(enable_bash, enable_web_search, enable_web_fetch, false),
        };

        let endpoint = format!("http://127.0.0.1:{port}/v1/chat/completions");
        let resp = match client
            .post(&endpoint)
            .header("Accept", "text/event-stream")
            .json(&body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                let _ = tx.send(StreamEvent::Error(format!("local llama-server error: {e}")));
                return;
            }
        };

        let status = resp.status();
        if !status.is_success() {
            let code = status.as_u16();
            let text = resp.text().await.unwrap_or_default();
            let short = text.trim();
            let detail = if short.is_empty() {
                format!("local llama-server error ({code})")
            } else {
                format!("local llama-server error ({code}): {}", truncate_str(short, 140))
            };
            let _ = tx.send(StreamEvent::Error(detail));
            return;
        }

        consume_sse_stream(resp, true, tx).await;
    })
}

async fn consume_sse_stream(
    resp: reqwest::Response,
    split_inline_think: bool,
    tx: mpsc::UnboundedSender<StreamEvent>,
) {
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    let mut pending_calls: BTreeMap<usize, ToolCall> = BTreeMap::new();
    let mut think_splitter = ThinkTagSplitter::default();

    while let Some(item) = stream.next().await {
        let bytes = match item {
            Ok(b) => b,
            Err(e) => {
                let _ = tx.send(StreamEvent::Error(format!("stream interrupted: {e}")));
                return;
            }
        };

        let text = String::from_utf8_lossy(&bytes);
        buf.push_str(&text);

        while let Some(pos) = buf.find('\n') {
            let line = buf[..pos].trim_end_matches('\r').to_string();
            buf.drain(..=pos);

            let Some(payload) = line.strip_prefix("data:") else {
                continue;
            };
            let payload = payload.trim();
            if payload.is_empty() {
                continue;
            }
            if payload == "[DONE]" {
                if split_inline_think {
                    for ev in think_splitter.finish() {
                        if tx.send(ev).is_err() {
                            return;
                        }
                    }
                }
                if !pending_calls.is_empty() {
                    let calls: Vec<ToolCall> = pending_calls.into_values().collect();
                    let _ = tx.send(StreamEvent::ToolCalls(calls));
                } else {
                    let _ = tx.send(StreamEvent::Done);
                }
                return;
            }

            if let Ok(chunk) = serde_json::from_str::<StreamChunk>(payload) {
                if let Some(usage) = chunk.usage {
                    if usage.prompt_tokens > 0 || usage.completion_tokens > 0 {
                        let _ = tx.send(StreamEvent::Usage(usage));
                    }
                }
                if let Some(choice) = chunk.choices.into_iter().next() {
                    if let Some(reasoning) = choice.delta.reasoning_content {
                        if !reasoning.is_empty() {
                            if tx.send(StreamEvent::Reasoning(reasoning)).is_err() {
                                return;
                            }
                        }
                    }
                    if let Some(content) = choice.delta.content {
                        if !content.is_empty() {
                            if split_inline_think {
                                for ev in think_splitter.push(&content) {
                                    if tx.send(ev).is_err() {
                                        return;
                                    }
                                }
                            } else if tx.send(StreamEvent::Content(content)).is_err() {
                                return;
                            }
                        }
                    }
                    if let Some(tc_deltas) = choice.delta.tool_calls {
                        for tc in tc_deltas {
                            let entry = pending_calls.entry(tc.index).or_insert_with(|| ToolCall {
                                id: String::new(),
                                kind: "function".to_string(),
                                function: ToolCallFunction {
                                    name: String::new(),
                                    arguments: String::new(),
                                },
                            });
                            if let Some(id) = tc.id {
                                if !id.is_empty() {
                                    entry.id = id;
                                }
                            }
                            if let Some(func) = tc.function {
                                if let Some(name) = func.name {
                                    if !name.is_empty() {
                                        entry.function.name.push_str(&name);
                                    }
                                }
                                if let Some(args) = func.arguments {
                                    entry.function.arguments.push_str(&args);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if split_inline_think {
        for ev in think_splitter.finish() {
            if tx.send(ev).is_err() {
                return;
            }
        }
    }

    if !pending_calls.is_empty() {
        let calls: Vec<ToolCall> = pending_calls.into_values().collect();
        let _ = tx.send(StreamEvent::ToolCalls(calls));
    } else {
        let _ = tx.send(StreamEvent::Done);
    }
}

/// Fallback splitter for local models that emit `<think>...</think>` inside `delta.content`
/// rather than `delta.reasoning_content`.
#[derive(Default)]
struct ThinkTagSplitter {
    in_think: bool,
    pending: String,
}

impl ThinkTagSplitter {
    fn push(&mut self, chunk: &str) -> Vec<StreamEvent> {
        self.pending.push_str(chunk);
        let mut out = Vec::new();

        loop {
            if self.in_think {
                if let Some(end) = self.pending.find("</think>") {
                    let r = self.pending[..end].to_string();
                    if !r.is_empty() {
                        out.push(StreamEvent::Reasoning(r));
                    }
                    self.pending.drain(..end + "</think>".len());
                    self.in_think = false;
                } else {
                    // Hold back up to 7 bytes in case `</think>` is split across chunks
                    let safe = safe_prefix_len(&self.pending, "</think>".len() - 1);
                    if safe > 0 {
                        let r = self.pending[..safe].to_string();
                        self.pending.drain(..safe);
                        out.push(StreamEvent::Reasoning(r));
                    }
                    break;
                }
            } else if let Some(start) = self.pending.find("<think>") {
                let c = self.pending[..start].to_string();
                if !c.is_empty() {
                    out.push(StreamEvent::Content(c));
                }
                self.pending.drain(..start + "<think>".len());
                self.in_think = true;
            } else {
                let safe = safe_prefix_len(&self.pending, "<think>".len() - 1);
                if safe > 0 {
                    let c = self.pending[..safe].to_string();
                    self.pending.drain(..safe);
                    out.push(StreamEvent::Content(c));
                }
                break;
            }
        }
        out
    }

    fn finish(&mut self) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        if !self.pending.is_empty() {
            let rem = std::mem::take(&mut self.pending);
            if self.in_think {
                out.push(StreamEvent::Reasoning(rem));
            } else {
                out.push(StreamEvent::Content(rem));
            }
        }
        out
    }
}

fn safe_prefix_len(s: &str, keep_tail: usize) -> usize {
    if s.len() <= keep_tail {
        return 0;
    }
    let mut idx = s.len() - keep_tail;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn think_tag_splitter_handles_chunk_boundaries() {
        let mut sp = ThinkTagSplitter::default();
        let mut reasoning = String::new();
        let mut content = String::new();
        for piece in ["<thi", "nk>step 1 ", "step 2</th", "ink>final answer"] {
            for ev in sp.push(piece) {
                match ev {
                    StreamEvent::Reasoning(s) => reasoning.push_str(&s),
                    StreamEvent::Content(s) => content.push_str(&s),
                    _ => {}
                }
            }
        }
        for ev in sp.finish() {
            match ev {
                StreamEvent::Reasoning(s) => reasoning.push_str(&s),
                StreamEvent::Content(s) => content.push_str(&s),
                _ => {}
            }
        }
        assert_eq!(reasoning, "step 1 step 2");
        assert_eq!(content, "final answer");
    }
}
