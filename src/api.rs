use std::collections::BTreeMap;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::mpsc;

pub const API_ENDPOINT: &str = "https://wolkyen.com/v1/pluto/chat/completions";
pub const HEALTH_ENDPOINT: &str = "https://wolkyen.com/v1/pluto/health";
pub const FLY_ENDPOINT: &str = "https://wolkyen.com/v1/answer";
pub const MODEL_ID: &str = "pluto-1.8";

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

#[derive(Debug, Clone, Serialize)]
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
    model: &'static str,
    messages: Vec<ApiMessage>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<serde_json::Value>>,
}

#[derive(Debug, Deserialize)]
struct StreamChunk {
    #[serde(default)]
    choices: Vec<StreamChoice>,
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
    ToolCalls(Vec<ToolCall>),
    Done,
    Error(String),
}

fn build_tools(enable_web_search: bool) -> Vec<serde_json::Value> {
    let mut tools = vec![json!({
        "type": "function",
        "function": {
            "name": "bash",
            "description": "Execute a shell command on the user's machine. The user will be asked to approve each command before it runs.",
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
    })];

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

    tools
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

    let endpoint = std::env::var("WOLKYEN_HEALTH_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| HEALTH_ENDPOINT.to_string());

    let resp = client
        .get(&endpoint)
        .bearer_auth(trimmed)
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;

    match resp.status().as_u16() {
        200..=299 => {
            if let Ok(val) = resp.json::<serde_json::Value>().await {
                if let Some(model) = val.get("model").and_then(|m| m.as_str()) {
                    if !model.is_empty() && model != MODEL_ID {
                        return Err(format!(
                            "This key is scoped for {model}, not {MODEL_ID}."
                        ));
                    }
                }
            }
            Ok(())
        }
        401 => Err("Invalid API key (401).".to_string()),
        403 => Err("This key is not allowed for Pluto 1.8 (403).".to_string()),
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

    let endpoint = std::env::var("WOLKYEN_FLY_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| FLY_ENDPOINT.to_string());

    let resp = client
        .post(&endpoint)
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

/// Query Wolkyen Fly (`POST /v1/answer`) with automatic fallback to `fly-1.8-lite` on 502.
pub async fn fly_search(
    client: reqwest::Client,
    fly_key: String,
    query: String,
) -> Result<String, String> {
    let endpoint = std::env::var("WOLKYEN_FLY_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| FLY_ENDPOINT.to_string());

    let mut model = "fly-1.8";
    let resp = loop {
        let r = client
            .post(&endpoint)
            .bearer_auth(&fly_key)
            .json(&json!({
                "query": query,
                "model": model,
                "length": "middle",
                "filter": true
            }))
            .send()
            .await
            .map_err(|e| format!("Fly search network error: {e}"))?;

        if r.status().as_u16() == 502 && model == "fly-1.8" {
            model = "fly-1.8-lite";
            continue;
        }
        break r;
    };

    let status = resp.status().as_u16();
    if !(200..=299).contains(&status) {
        return Err(match status {
            401 => "Invalid Fly API key (401) — run /fly to update".to_string(),
            402 => "Fly balance exhausted (402)".to_string(),
            429 => "Fly rate limit exceeded (5 RPM)".to_string(),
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
    messages: Vec<ApiMessage>,
    enable_web_search: bool,
    tx: mpsc::UnboundedSender<StreamEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let body = ChatRequest {
            model: MODEL_ID,
            messages,
            stream: true,
            tools: Some(build_tools(enable_web_search)),
        };

        let endpoint = std::env::var("WOLKYEN_API_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| API_ENDPOINT.to_string());

        let resp = match client
            .post(&endpoint)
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
                403 => "API key is not scoped for pluto-1.8 (403) — use /key to update".to_string(),
                429 => "rate limit exceeded (15 RPM) — wait a moment and retry".to_string(),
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

        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        let mut pending_calls: BTreeMap<usize, ToolCall> = BTreeMap::new();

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
                    if !pending_calls.is_empty() {
                        let calls: Vec<ToolCall> = pending_calls.into_values().collect();
                        let _ = tx.send(StreamEvent::ToolCalls(calls));
                    } else {
                        let _ = tx.send(StreamEvent::Done);
                    }
                    return;
                }

                if let Ok(chunk) = serde_json::from_str::<StreamChunk>(payload) {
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
                                if tx.send(StreamEvent::Content(content)).is_err() {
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

        if !pending_calls.is_empty() {
            let calls: Vec<ToolCall> = pending_calls.into_values().collect();
            let _ = tx.send(StreamEvent::ToolCalls(calls));
        } else {
            let _ = tx.send(StreamEvent::Done);
        }
    })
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
