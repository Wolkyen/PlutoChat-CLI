use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::digest::{Context, SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::api::{self, ReasoningEffort, SpeedMode};
use crate::local::LocalBackend;
use crate::theme::ThemeId;

const ENC_PREFIX: &str = "enc:v1:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeedStatsMode {
    Simple,
    Advanced,
}

impl Default for SpeedStatsMode {
    fn default() -> Self {
        Self::Simple
    }
}

impl SpeedStatsMode {
    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::Simple => "simple",
            Self::Advanced => "advanced",
        }
    }

    pub fn display(self) -> &'static str {
        match self {
            Self::Simple => "Simple",
            Self::Advanced => "Advanced",
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        match input.trim().to_ascii_lowercase().as_str() {
            "simple" => Some(Self::Simple),
            "advanced" => Some(Self::Advanced),
            _ => None,
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Simple => Self::Advanced,
            Self::Advanced => Self::Simple,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OneshotWebMode {
    Off,
    Fly,
    Fetch,
    Both,
}

impl Default for OneshotWebMode {
    fn default() -> Self {
        Self::Both
    }
}

impl OneshotWebMode {
    pub const ALL: &[Self] = &[Self::Off, Self::Fly, Self::Fetch, Self::Both];

    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Fly => "fly",
            Self::Fetch => "fetch",
            Self::Both => "both",
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        match input.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => Some(Self::Off),
            "fly" => Some(Self::Fly),
            "fetch" => Some(Self::Fetch),
            "both" | "fly+fetch" | "all" => Some(Self::Both),
            _ => None,
        }
    }

    pub fn display(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Fly => "Fly",
            Self::Fetch => "Fetch",
            Self::Both => "Fly + Fetch",
        }
    }

    pub fn uses_fly(self) -> bool {
        matches!(self, Self::Fly | Self::Both)
    }

    pub fn uses_fetch(self) -> bool {
        matches!(self, Self::Fetch | Self::Both)
    }

    pub fn is_enabled(self) -> bool {
        self != Self::Off
    }

    pub fn step(self, dir: i32) -> Self {
        let idx = Self::ALL.iter().position(|&m| m == self).unwrap_or(0) as i32;
        let len = Self::ALL.len() as i32;
        Self::ALL[(idx + dir).rem_euclid(len) as usize]
    }
}

fn default_true() -> bool {
    true
}

fn default_web_search_max() -> u8 {
    2
}

fn default_model() -> String {
    "pluto-1.8".to_string()
}

#[derive(Debug, Clone)]
pub struct Config {
    pub api_key: String,
    pub wolkyen_key_skipped: bool,
    pub fly_api_key: Option<String>,
    /// True if a stored `api_key_enc` existed on disk but could not be decrypted.
    pub api_key_decrypt_failed: bool,
    /// True if a stored `fly_api_key_enc` existed on disk but could not be decrypted.
    pub fly_api_key_decrypt_failed: bool,
    /// Original encrypted blobs preserved so saving unrelated settings never wipes unreadable keys.
    pub raw_api_key_enc: Option<String>,
    pub raw_fly_api_key_enc: Option<String>,
    pub model: String,
    pub reasoning_effort: ReasoningEffort,
    pub lite_speed_mode: SpeedMode,
    pub bash_enabled: bool,
    /// `None` means infinite (no timeout).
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
    // Oneshot-specific settings
    pub oneshot_model: String,
    pub oneshot_reasoning_effort: ReasoningEffort,
    pub oneshot_speed_mode: SpeedMode,
    /// `None` means unlimited bash rounds in oneshot mode.
    pub oneshot_max_bash_rounds: Option<u32>,
    pub oneshot_web_mode: OneshotWebMode,
    pub oneshot_web_max_rounds: u8,
    // Local mode (llama.cpp) settings
    pub local_onboarding_done: bool,
    pub local_gpu_backend: Option<LocalBackend>,
    pub local_active_backend: Option<LocalBackend>,
    pub local_llama_dir: Option<String>,
    pub local_llama_cpu_dir: Option<String>,
    pub local_models_dir: Option<String>,
    pub local_model_id: Option<String>,
    pub local_model_path: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            wolkyen_key_skipped: false,
            fly_api_key: None,
            api_key_decrypt_failed: false,
            fly_api_key_decrypt_failed: false,
            raw_api_key_enc: None,
            raw_fly_api_key_enc: None,
            model: default_model(),
            reasoning_effort: ReasoningEffort::High,
            lite_speed_mode: SpeedMode::Fast,
            bash_enabled: true,
            bash_timeout_secs: None,
            undo_snapshots_enabled: true,
            web_search_enabled: true,
            web_search_max_per_turn: 2,
            web_fetch_enabled: true,
            theme: ThemeId::default(),
            speed_stats_mode: SpeedStatsMode::default(),
            cost_calculator_enabled: true,
            session_persistence_enabled: true,
            session_resume_on_launch: true,
            oneshot_model: default_model(),
            oneshot_reasoning_effort: ReasoningEffort::High,
            oneshot_speed_mode: SpeedMode::Fast,
            oneshot_max_bash_rounds: None,
            oneshot_web_mode: OneshotWebMode::Both,
            oneshot_web_max_rounds: 2,
            local_onboarding_done: false,
            local_gpu_backend: None,
            local_active_backend: None,
            local_llama_dir: None,
            local_llama_cpu_dir: None,
            local_models_dir: None,
            local_model_id: None,
            local_model_path: None,
        }
    }
}

impl Config {
    pub fn has_local_configured(&self) -> bool {
        self.local_model_id.is_some()
            && self.local_model_path.is_some()
            && self.local_llama_dir.is_some()
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredConfig {
    /// AES-256-GCM encrypted Wolkyen API key (`enc:v1:<nonce>:<ciphertext>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    api_key_enc: Option<String>,
    /// Legacy plaintext field (read-only migration path, never written).
    #[serde(default, skip_serializing)]
    api_key: Option<String>,
    #[serde(default)]
    wolkyen_key_skipped: bool,
    /// AES-256-GCM encrypted Fly API key (`enc:v1:<nonce>:<ciphertext>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fly_api_key_enc: Option<String>,
    /// Legacy plaintext field (read-only migration path, never written).
    #[serde(default, skip_serializing)]
    fly_api_key: Option<String>,
    #[serde(default = "default_model")]
    model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lite_speed_mode: Option<String>,
    #[serde(default = "default_true")]
    bash_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bash_timeout_secs: Option<u64>,
    #[serde(default = "default_true")]
    undo_snapshots_enabled: bool,
    #[serde(default = "default_true")]
    web_search_enabled: bool,
    #[serde(default = "default_web_search_max")]
    web_search_max_per_turn: u8,
    #[serde(default = "default_true")]
    web_fetch_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    theme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    speed_stats_mode: Option<String>,
    #[serde(default = "default_true")]
    cost_calculator_enabled: bool,
    #[serde(default = "default_true")]
    session_persistence_enabled: bool,
    #[serde(default = "default_true")]
    session_resume_on_launch: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oneshot_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oneshot_reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oneshot_speed_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oneshot_max_bash_rounds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oneshot_web_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oneshot_web_max_rounds: Option<u8>,
    #[serde(default)]
    local_onboarding_done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_gpu_backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_active_backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_llama_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_llama_cpu_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_models_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_model_path: Option<String>,
}

impl Config {
    pub fn config_path() -> io::Result<PathBuf> {
        let base = dirs::config_dir()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "could not locate config directory"))?;
        Ok(base.join("plutochat").join("config.json"))
    }

    pub fn load() -> Option<Self> {
        let path = Self::config_path().ok()?;
        Self::load_from_path(&path)
    }

    pub fn load_from_path(path: &Path) -> Option<Self> {
        let data = fs::read_to_string(path).ok()?;
        let stored: StoredConfig = serde_json::from_str(&data).ok()?;

        let mut needs_migration = false;
        let mut api_key_decrypt_failed = false;
        let mut raw_api_key_enc = None;
        let api_key = if let Some(enc) = stored.api_key_enc.as_deref() {
            match decrypt_secret(enc) {
                Some(k) => k,
                None => {
                    api_key_decrypt_failed = true;
                    raw_api_key_enc = Some(enc.to_string());
                    String::new()
                }
            }
        } else if let Some(plain) = stored.api_key {
            needs_migration = true;
            plain
        } else {
            String::new()
        };

        let has_local = stored.local_model_id.is_some()
            && stored.local_model_path.is_some()
            && stored.local_llama_dir.is_some();

        // Only treat config as uninitialized when there is neither a Wolkyen key nor skipped/local onboarding
        if api_key.trim().is_empty()
            && !stored.wolkyen_key_skipped
            && !stored.local_onboarding_done
            && !has_local
        {
            return None;
        }

        let mut fly_api_key_decrypt_failed = false;
        let mut raw_fly_api_key_enc = None;
        let fly_api_key = if let Some(enc) = stored.fly_api_key_enc.as_deref() {
            match decrypt_secret(enc) {
                Some(k) => (!k.trim().is_empty()).then_some(k),
                None => {
                    fly_api_key_decrypt_failed = true;
                    raw_fly_api_key_enc = Some(enc.to_string());
                    None
                }
            }
        } else if let Some(plain) = stored.fly_api_key {
            needs_migration = true;
            if plain.trim().is_empty() {
                None
            } else {
                Some(plain)
            }
        } else {
            None
        };

        let normalized_model = api::normalize_model(&stored.model);
        if normalized_model != stored.model {
            needs_migration = true;
        }
        let reasoning_effort = stored
            .reasoning_effort
            .as_deref()
            .and_then(ReasoningEffort::parse)
            .unwrap_or_default();
        let lite_speed_mode = stored
            .lite_speed_mode
            .as_deref()
            .and_then(SpeedMode::parse)
            .unwrap_or_default();
        let theme = stored
            .theme
            .as_deref()
            .and_then(ThemeId::parse)
            .unwrap_or_default();
        let speed_stats_mode = stored
            .speed_stats_mode
            .as_deref()
            .and_then(SpeedStatsMode::parse)
            .unwrap_or_default();

        let oneshot_model = stored
            .oneshot_model
            .as_deref()
            .map(|m| {
                let norm = api::normalize_model(m);
                if api::is_local_model(&norm) {
                    default_model()
                } else {
                    norm
                }
            })
            .unwrap_or_else(|| {
                if api::is_local_model(&normalized_model) {
                    default_model()
                } else {
                    normalized_model.clone()
                }
            });
        let oneshot_reasoning_effort = stored
            .oneshot_reasoning_effort
            .as_deref()
            .and_then(ReasoningEffort::parse)
            .unwrap_or(reasoning_effort);
        let oneshot_speed_mode = stored
            .oneshot_speed_mode
            .as_deref()
            .and_then(SpeedMode::parse)
            .unwrap_or(lite_speed_mode);
        let oneshot_web_mode = stored
            .oneshot_web_mode
            .as_deref()
            .and_then(OneshotWebMode::parse)
            .unwrap_or_default();
        let oneshot_web_max_rounds = stored
            .oneshot_web_max_rounds
            .unwrap_or(2)
            .clamp(1, 20);

        let local_gpu_backend = stored
            .local_gpu_backend
            .as_deref()
            .and_then(LocalBackend::parse);
        let local_active_backend = stored
            .local_active_backend
            .as_deref()
            .and_then(LocalBackend::parse);

        let cfg = Self {
            api_key,
            wolkyen_key_skipped: stored.wolkyen_key_skipped,
            fly_api_key,
            api_key_decrypt_failed,
            fly_api_key_decrypt_failed,
            raw_api_key_enc,
            raw_fly_api_key_enc,
            model: normalized_model,
            reasoning_effort,
            lite_speed_mode,
            bash_enabled: stored.bash_enabled,
            bash_timeout_secs: stored.bash_timeout_secs,
            undo_snapshots_enabled: stored.undo_snapshots_enabled,
            web_search_enabled: stored.web_search_enabled,
            web_search_max_per_turn: stored.web_search_max_per_turn.max(1),
            web_fetch_enabled: stored.web_fetch_enabled,
            theme,
            speed_stats_mode,
            cost_calculator_enabled: stored.cost_calculator_enabled,
            session_persistence_enabled: stored.session_persistence_enabled,
            session_resume_on_launch: stored.session_resume_on_launch,
            oneshot_model,
            oneshot_reasoning_effort,
            oneshot_speed_mode,
            oneshot_max_bash_rounds: stored.oneshot_max_bash_rounds.filter(|&n| n > 0),
            oneshot_web_mode,
            oneshot_web_max_rounds,
            local_onboarding_done: stored.local_onboarding_done || has_local,
            local_gpu_backend,
            local_active_backend,
            local_llama_dir: stored.local_llama_dir.filter(|s| !s.trim().is_empty()),
            local_llama_cpu_dir: stored.local_llama_cpu_dir.filter(|s| !s.trim().is_empty()),
            local_models_dir: stored.local_models_dir.filter(|s| !s.trim().is_empty()),
            local_model_id: stored.local_model_id.filter(|s| !s.trim().is_empty()),
            local_model_path: stored.local_model_path.filter(|s| !s.trim().is_empty()),
        };

        // Silently upgrade legacy plaintext config to encrypted + atomic 0600 storage
        if needs_migration {
            let _ = cfg.save_to_path(path);
        }

        Some(cfg)
    }

    pub fn save(&self) -> io::Result<PathBuf> {
        let path = Self::config_path()?;
        self.save_to_path(&path)?;
        Ok(path)
    }

    pub fn save_to_path(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            create_private_dir(parent)?;
        }

        let api_key_enc = if self.api_key.trim().is_empty() {
            self.raw_api_key_enc.clone()
        } else {
            Some(encrypt_secret(self.api_key.trim())?)
        };

        let fly_api_key_enc = match self.fly_api_key.as_deref().map(str::trim) {
            Some(k) if !k.is_empty() => Some(encrypt_secret(k)?),
            _ => self.raw_fly_api_key_enc.clone(),
        };

        let stored = StoredConfig {
            api_key_enc,
            api_key: None,
            wolkyen_key_skipped: self.wolkyen_key_skipped,
            fly_api_key_enc,
            fly_api_key: None,
            model: api::normalize_model(&self.model),
            reasoning_effort: Some(self.reasoning_effort.as_api_str().to_string()),
            lite_speed_mode: Some(self.lite_speed_mode.as_config_str().to_string()),
            bash_enabled: self.bash_enabled,
            bash_timeout_secs: self.bash_timeout_secs,
            undo_snapshots_enabled: self.undo_snapshots_enabled,
            web_search_enabled: self.web_search_enabled,
            web_search_max_per_turn: self.web_search_max_per_turn.max(1),
            web_fetch_enabled: self.web_fetch_enabled,
            theme: Some(self.theme.as_config_str().to_string()),
            speed_stats_mode: Some(self.speed_stats_mode.as_config_str().to_string()),
            cost_calculator_enabled: self.cost_calculator_enabled,
            session_persistence_enabled: self.session_persistence_enabled,
            session_resume_on_launch: self.session_resume_on_launch,
            oneshot_model: Some(api::normalize_model(&self.oneshot_model)),
            oneshot_reasoning_effort: Some(self.oneshot_reasoning_effort.as_api_str().to_string()),
            oneshot_speed_mode: Some(self.oneshot_speed_mode.as_config_str().to_string()),
            oneshot_max_bash_rounds: self.oneshot_max_bash_rounds.filter(|&n| n > 0),
            oneshot_web_mode: Some(self.oneshot_web_mode.as_config_str().to_string()),
            oneshot_web_max_rounds: Some(self.oneshot_web_max_rounds.clamp(1, 20)),
            local_onboarding_done: self.local_onboarding_done,
            local_gpu_backend: self.local_gpu_backend.map(|b| b.as_config_str().to_string()),
            local_active_backend: self
                .local_active_backend
                .map(|b| b.as_config_str().to_string()),
            local_llama_dir: self.local_llama_dir.clone(),
            local_llama_cpu_dir: self.local_llama_cpu_dir.clone(),
            local_models_dir: self.local_models_dir.clone(),
            local_model_id: self.local_model_id.clone(),
            local_model_path: self.local_model_path.clone(),
        };

        let json = serde_json::to_string_pretty(&stored)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        write_atomic_private(path, json.as_bytes())
    }
}

pub(crate) fn create_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if !dir.exists() {
            fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        }
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// Write `bytes` to a brand-new temp file created with `0o600` permissions on Unix
/// (eliminating any write-then-chmod race window), sync it, and atomically rename into place.
pub(crate) fn write_atomic_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid config path"))?;

    let mut rand_suffix = [0u8; 8];
    SystemRandom::new()
        .fill(&mut rand_suffix)
        .map_err(|_| io::Error::new(io::ErrorKind::Other, "failed to generate random suffix"))?;
    let hex: String = rand_suffix.iter().map(|b| format!("{b:02x}")).collect();
    let tmp_path = parent.join(format!(".config.json.tmp.{hex}"));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let write_res = (|| -> io::Result<()> {
        let mut file = opts.open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    Ok(())
}

fn derive_device_key() -> [u8; 32] {
    let mut ctx = Context::new(&SHA256);
    ctx.update(b"plutochat-cli:device-key:v1:");

    if let Ok(mid) = fs::read_to_string("/etc/machine-id")
        .or_else(|_| fs::read_to_string("/var/lib/dbus/machine-id"))
    {
        ctx.update(mid.trim().as_bytes());
    }
    if let Some(home) = dirs::home_dir() {
        ctx.update(home.to_string_lossy().as_bytes());
    }
    if let Ok(user) = std::env::var("USER").or_else(|_| std::env::var("USERNAME")) {
        ctx.update(user.as_bytes());
    }
    if let Ok(host) = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")) {
        ctx.update(host.as_bytes());
    }

    let digest = ctx.finish();
    let mut key = [0u8; 32];
    key.copy_from_slice(digest.as_ref());
    key
}

fn encrypt_secret(plaintext: &str) -> io::Result<String> {
    let key_bytes = derive_device_key();
    let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::Other, "crypto init failed"))?;
    let key = LessSafeKey::new(unbound);

    let mut nonce_bytes = [0u8; 12];
    SystemRandom::new()
        .fill(&mut nonce_bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::Other, "nonce generation failed"))?;
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);

    let mut in_out = plaintext.as_bytes().to_vec();
    key.seal_in_place_append_tag(nonce, Aad::empty(), &mut in_out)
        .map_err(|_| io::Error::new(io::ErrorKind::Other, "encryption failed"))?;

    Ok(format!(
        "{}{}:{}",
        ENC_PREFIX,
        B64.encode(nonce_bytes),
        B64.encode(in_out)
    ))
}

fn decrypt_secret(encoded: &str) -> Option<String> {
    let rest = encoded.strip_prefix(ENC_PREFIX)?;
    let (nonce_b64, ct_b64) = rest.split_once(':')?;
    let nonce_vec = B64.decode(nonce_b64).ok()?;
    let nonce_bytes: [u8; 12] = nonce_vec.try_into().ok()?;
    let mut in_out = B64.decode(ct_b64).ok()?;

    let key_bytes = derive_device_key();
    let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes).ok()?;
    let key = LessSafeKey::new(unbound);
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);

    let plain = key.open_in_place(nonce, Aad::empty(), &mut in_out).ok()?;
    String::from_utf8(plain.to_vec()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v019_config_triggers_local_onboarding_only() {
        let dir = std::env::temp_dir().join(format!("pluto_cfg_mig_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        // Simulate an existing v0.1.9 user config (has Wolkyen key, no local_* fields)
        let enc = encrypt_secret("wk_test_key_123456").unwrap();
        let v019_json = format!(
            r#"{{ "api_key_enc": "{enc}", "model": "pluto-1.8", "bash_enabled": true }}"#
        );
        fs::write(&path, v019_json).unwrap();

        let loaded = Config::load_from_path(&path).expect("v0.1.9 config must load");
        assert_eq!(loaded.api_key, "wk_test_key_123456");
        assert!(loaded.undo_snapshots_enabled);
        assert!(!loaded.local_onboarding_done);
        assert!(!loaded.has_local_configured());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_only_config_loads_without_wolkyen_key() {
        let dir = std::env::temp_dir().join(format!("pluto_cfg_loc_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        let mut cfg = Config::default();
        cfg.wolkyen_key_skipped = true;
        cfg.local_onboarding_done = true;
        cfg.local_gpu_backend = Some(LocalBackend::Cuda);
        cfg.local_active_backend = Some(LocalBackend::Cuda);
        cfg.local_llama_dir = Some("/opt/llama".to_string());
        cfg.local_models_dir = Some("/opt/models".to_string());
        cfg.local_model_id = Some("spark-x2.6-4b".to_string());
        cfg.local_model_path = Some("/opt/models/Spark-X2.6-4B-Q4_K_M.gguf".to_string());
        cfg.model = api::LOCAL_MODEL_ID.to_string();
        cfg.save_to_path(&path).unwrap();

        let loaded = Config::load_from_path(&path).expect("local-only config must load");
        assert!(loaded.api_key.is_empty());
        assert!(loaded.wolkyen_key_skipped);
        assert!(loaded.local_onboarding_done);
        assert!(loaded.has_local_configured());
        assert_eq!(loaded.model, "local");
        assert_eq!(loaded.local_active_backend, Some(LocalBackend::Cuda));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn undecryptable_api_key_is_flagged_and_preserved_on_save() {
        let dir = std::env::temp_dir().join(format!("pluto_cfg_dec_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        let bad_enc = "enc:v1:AAAAAAAAAAAAAAAA:BBBBBBBBBBBBBBBBBBBBBBBB";
        let raw_json = format!(
            r#"{{ "api_key_enc": "{bad_enc}", "local_onboarding_done": true, "model": "local" }}"#
        );
        fs::write(&path, raw_json).unwrap();

        let loaded = Config::load_from_path(&path).expect("local config should still load");
        assert!(loaded.api_key.is_empty());
        assert!(loaded.api_key_decrypt_failed);
        assert_eq!(loaded.raw_api_key_enc.as_deref(), Some(bad_enc));

        // Saving unrelated changes must preserve the original encrypted blob
        loaded.save_to_path(&path).unwrap();
        let saved_text = fs::read_to_string(&path).unwrap();
        assert!(saved_text.contains(bad_enc));

        let _ = fs::remove_dir_all(&dir);
    }
}
