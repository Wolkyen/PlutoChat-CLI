//! Conversation session persistence.
//!
//! Sessions are stored as JSONL files in `~/.config/plutochat/sessions/<id>.jsonl`
//! (one JSON record per line, `0600` on Unix):
//!   line 1: `{"type":"meta", ...}`      — session metadata
//!   then:   `{"type":"display", ...}`   — one per visible chat item
//!   then:   `{"type":"api", ...}`       — one per API history message
//!
//! Writes are atomic (temp file + rename) so a crash mid-save never corrupts
//! an existing session.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::api::ApiMessage;
use crate::app::ChatItem;
use crate::config::{create_private_dir, write_atomic_private};

const SESSION_FILE_EXT: &str = "jsonl";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMeta {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub created_unix: u64,
    pub updated_unix: u64,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub message_count: usize,
}

impl SessionMeta {
    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }
}

#[derive(Debug)]
pub struct SessionData {
    pub meta: SessionMeta,
    pub messages: Vec<ChatItem>,
    pub api_history: Vec<ApiMessage>,
}

#[derive(Serialize, Deserialize)]
struct MetaRecord {
    #[serde(rename = "type")]
    kind: String,
    v: u32,
    #[serde(flatten)]
    meta: SessionMeta,
}

#[derive(Serialize, Deserialize)]
struct DisplayRecord {
    #[serde(rename = "type")]
    kind: String,
    item: ChatItem,
}

#[derive(Serialize, Deserialize)]
struct ApiRecord {
    #[serde(rename = "type")]
    kind: String,
    msg: ApiMessage,
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn sessions_dir() -> io::Result<PathBuf> {
    let base = dirs::config_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "could not locate config directory"))?;
    let dir = base.join("plutochat").join("sessions");
    create_private_dir(&dir)?;
    Ok(dir)
}

/// Session ids are timestamp-prefixed so a plain name sort is chronological.
/// Only `[a-z0-9-]` is allowed so ids are always safe path components.
pub fn new_session_id() -> String {
    let mut rand_bytes = [0u8; 4];
    let _ = SystemRandom::new().fill(&mut rand_bytes);
    let hex: String = rand_bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{:010}-{hex}", now_unix())
}

fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn session_path(id: &str) -> io::Result<PathBuf> {
    if !is_valid_id(id) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid session id"));
    }
    Ok(sessions_dir()?.join(format!("{id}.{SESSION_FILE_EXT}")))
}

pub fn save_session(
    meta: &SessionMeta,
    messages: &[ChatItem],
    api_history: &[ApiMessage],
) -> io::Result<()> {
    let path = session_path(&meta.id)?;
    let mut out = String::new();

    let meta_rec = MetaRecord {
        kind: "meta".to_string(),
        v: 1,
        meta: meta.clone(),
    };
    out.push_str(&serde_json::to_string(&meta_rec).map_err(io::Error::other)?);
    out.push('\n');

    for item in messages {
        let rec = DisplayRecord {
            kind: "display".to_string(),
            item: item.clone(),
        };
        out.push_str(&serde_json::to_string(&rec).map_err(io::Error::other)?);
        out.push('\n');
    }
    for msg in api_history {
        let rec = ApiRecord {
            kind: "api".to_string(),
            msg: msg.clone(),
        };
        out.push_str(&serde_json::to_string(&rec).map_err(io::Error::other)?);
        out.push('\n');
    }

    write_atomic_private(&path, out.as_bytes())
}

fn parse_meta_line(line: &str) -> Option<SessionMeta> {
    let rec: MetaRecord = serde_json::from_str(line).ok()?;
    if rec.kind != "meta" || rec.v != 1 {
        return None;
    }
    Some(rec.meta)
}

pub fn load_session(id: &str) -> io::Result<Option<SessionData>> {
    let path = session_path(id)?;
    let data = match fs::read_to_string(&path) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };

    let mut meta: Option<SessionMeta> = None;
    let mut messages: Vec<ChatItem> = Vec::new();
    let mut api_history: Vec<ApiMessage> = Vec::new();

    for line in data.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Cheap dispatch on the record type before full deserialization.
        if trimmed.contains("\"type\":\"meta\"") {
            if meta.is_none() {
                meta = parse_meta_line(trimmed);
            }
        } else if trimmed.contains("\"type\":\"display\"") {
            if let Ok(rec) = serde_json::from_str::<DisplayRecord>(trimmed) {
                messages.push(rec.item);
            }
        } else if trimmed.contains("\"type\":\"api\"") {
            if let Ok(rec) = serde_json::from_str::<ApiRecord>(trimmed) {
                api_history.push(rec.msg);
            }
        }
    }

    let Some(meta) = meta else {
        return Ok(None);
    };
    Ok(Some(SessionData {
        meta,
        messages,
        api_history,
    }))
}

/// List all sessions, most recently updated first. Corrupt files are skipped.
pub fn list_sessions() -> Vec<SessionMeta> {
    let Ok(dir) = sessions_dir() else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some(SESSION_FILE_EXT) {
            continue;
        }
        let Ok(data) = fs::read_to_string(&path) else {
            continue;
        };
        // Meta is always the first line; only read that far.
        if let Some(meta) = data.lines().next().and_then(parse_meta_line) {
            out.push(meta);
        }
    }
    out.sort_by(|a, b| b.updated_unix.cmp(&a.updated_unix));
    out
}

pub fn latest_session() -> Option<SessionMeta> {
    list_sessions().into_iter().next()
}

/// Find a session by exact id, id prefix, exact name (case-insensitive),
/// or name prefix (case-insensitive). Most recently updated wins on ties.
pub fn find_session(query: &str) -> Option<SessionMeta> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    let q_lower = q.to_lowercase();
    let all = list_sessions();

    all.iter()
        .find(|m| m.id == q)
        .or_else(|| all.iter().find(|m| m.id.starts_with(q)))
        .or_else(|| {
            all.iter()
                .find(|m| m.name.as_deref().map(|n| n.eq_ignore_ascii_case(q)).unwrap_or(false))
        })
        .or_else(|| {
            all.iter().find(|m| {
                m.name
                    .as_deref()
                    .map(|n| n.to_lowercase().starts_with(&q_lower))
                    .unwrap_or(false)
            })
        })
        .cloned()
}

pub fn delete_session(id: &str) -> io::Result<()> {
    let path = session_path(id)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_id_is_safe_and_sortable() {
        let a = new_session_id();
        let b = new_session_id();
        assert!(is_valid_id(&a));
        assert!(is_valid_id(&b));
        assert!(!is_valid_id("../evil"));
        assert!(!is_valid_id("a/b"));
        assert!(!is_valid_id(""));
        assert_eq!(a.len(), b.len());
    }

    #[test]
    fn meta_roundtrip_through_json() {
        let meta = SessionMeta {
            id: "0000000001-abcd1234".to_string(),
            name: Some("test session".to_string()),
            created_unix: 1,
            updated_unix: 2,
            model: "pluto-1.8".to_string(),
            message_count: 3,
        };
        let rec = MetaRecord {
            kind: "meta".to_string(),
            v: 1,
            meta: meta.clone(),
        };
        let line = serde_json::to_string(&rec).unwrap();
        let parsed = parse_meta_line(&line).expect("meta line must parse");
        assert_eq!(parsed.id, meta.id);
        assert_eq!(parsed.name, meta.name);
        assert_eq!(parsed.message_count, 3);
    }

    #[test]
    fn display_and_api_records_roundtrip() {
        // Display record
        let item = ChatItem::User("hello world".to_string());
        let rec = DisplayRecord {
            kind: "display".to_string(),
            item: item.clone(),
        };
        let line = serde_json::to_string(&rec).unwrap();
        assert!(line.contains("\"type\":\"display\""));
        let parsed: DisplayRecord = serde_json::from_str(&line).unwrap();
        match parsed.item {
            ChatItem::User(t) => assert_eq!(t, "hello world"),
            _ => panic!("wrong variant"),
        }

        // API record
        let msg = ApiMessage::user("hi".to_string());
        let rec = ApiRecord {
            kind: "api".to_string(),
            msg: msg.clone(),
        };
        let line = serde_json::to_string(&rec).unwrap();
        assert!(line.contains("\"type\":\"api\""));
        let parsed: ApiRecord = serde_json::from_str(&line).unwrap();
        assert_eq!(parsed.msg.role, "user");
        assert_eq!(parsed.msg.content.as_deref(), Some("hi"));
    }

    #[test]
    fn full_session_file_roundtrip() {
        // Simulate a full JSONL file write + parse cycle using the same
        // record types save_session/load_session use.
        let meta = SessionMeta {
            id: "0000000099-deadbeef".to_string(),
            name: Some("my chat".to_string()),
            created_unix: 100,
            updated_unix: 200,
            model: "pluto-1.8".to_string(),
            message_count: 2,
        };
        let messages = vec![
            ChatItem::User("question".to_string()),
            ChatItem::Assistant("answer".to_string()),
        ];
        let api_history = vec![
            ApiMessage::user("question".to_string()),
            ApiMessage::assistant("answer".to_string()),
        ];

        // Build the file content exactly like save_session does.
        let mut out = String::new();
        let meta_rec = MetaRecord {
            kind: "meta".to_string(),
            v: 1,
            meta: meta.clone(),
        };
        out.push_str(&serde_json::to_string(&meta_rec).unwrap());
        out.push('\n');
        for item in &messages {
            let rec = DisplayRecord {
                kind: "display".to_string(),
                item: item.clone(),
            };
            out.push_str(&serde_json::to_string(&rec).unwrap());
            out.push('\n');
        }
        for msg in &api_history {
            let rec = ApiRecord {
                kind: "api".to_string(),
                msg: msg.clone(),
            };
            out.push_str(&serde_json::to_string(&rec).unwrap());
            out.push('\n');
        }

        // Parse it back exactly like load_session does.
        let mut parsed_meta: Option<SessionMeta> = None;
        let mut parsed_messages: Vec<ChatItem> = Vec::new();
        let mut parsed_api: Vec<ApiMessage> = Vec::new();
        for line in out.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.contains("\"type\":\"meta\"") {
                if parsed_meta.is_none() {
                    parsed_meta = parse_meta_line(trimmed);
                }
            } else if trimmed.contains("\"type\":\"display\"") {
                if let Ok(rec) = serde_json::from_str::<DisplayRecord>(trimmed) {
                    parsed_messages.push(rec.item);
                }
            } else if trimmed.contains("\"type\":\"api\"") {
                if let Ok(rec) = serde_json::from_str::<ApiRecord>(trimmed) {
                    parsed_api.push(rec.msg);
                }
            }
        }

        let m = parsed_meta.expect("meta must parse");
        assert_eq!(m.id, "0000000099-deadbeef");
        assert_eq!(m.name.as_deref(), Some("my chat"));
        assert_eq!(parsed_messages.len(), 2);
        assert_eq!(parsed_api.len(), 2);
        match &parsed_messages[0] {
            ChatItem::User(t) => assert_eq!(t, "question"),
            _ => panic!("wrong variant"),
        }
        assert_eq!(parsed_api[1].role, "assistant");
    }
}
