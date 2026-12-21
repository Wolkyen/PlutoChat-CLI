use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::digest::{Context, SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::api::{self, ReasoningEffort};

const ENC_PREFIX: &str = "enc:v1:";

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
    pub fly_api_key: Option<String>,
    pub model: String,
    pub reasoning_effort: ReasoningEffort,
    pub bash_enabled: bool,
    /// `None` means infinite (no timeout).
    pub bash_timeout_secs: Option<u64>,
    pub web_search_enabled: bool,
    pub web_search_max_per_turn: u8,
    pub web_fetch_enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            fly_api_key: None,
            model: default_model(),
            reasoning_effort: ReasoningEffort::High,
            bash_enabled: true,
            bash_timeout_secs: None,
            web_search_enabled: true,
            web_search_max_per_turn: 2,
            web_fetch_enabled: true,
        }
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
    #[serde(default = "default_true")]
    bash_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bash_timeout_secs: Option<u64>,
    #[serde(default = "default_true")]
    web_search_enabled: bool,
    #[serde(default = "default_web_search_max")]
    web_search_max_per_turn: u8,
    #[serde(default = "default_true")]
    web_fetch_enabled: bool,
}

impl Config {
    pub fn config_path() -> io::Result<PathBuf> {
        let base = dirs::config_dir()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "could not locate config directory"))?;
        Ok(base.join("plutochat").join("config.json"))
    }

    pub fn load() -> Option<Self> {
        let path = Self::config_path().ok()?;
        let data = fs::read_to_string(&path).ok()?;
        let stored: StoredConfig = serde_json::from_str(&data).ok()?;

        let mut needs_migration = false;
        let api_key = if let Some(enc) = stored.api_key_enc.as_deref() {
            decrypt_secret(enc)?
        } else if let Some(plain) = stored.api_key {
            needs_migration = true;
            plain
        } else {
            return None;
        };

        if api_key.trim().is_empty() {
            return None;
        }

        let fly_api_key = if let Some(enc) = stored.fly_api_key_enc.as_deref() {
            decrypt_secret(enc).filter(|s| !s.trim().is_empty())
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

        let cfg = Self {
            api_key,
            fly_api_key,
            model: normalized_model,
            reasoning_effort,
            bash_enabled: stored.bash_enabled,
            bash_timeout_secs: stored.bash_timeout_secs,
            web_search_enabled: stored.web_search_enabled,
            web_search_max_per_turn: stored.web_search_max_per_turn.max(1),
            web_fetch_enabled: stored.web_fetch_enabled,
        };

        // Silently upgrade legacy plaintext config to encrypted + atomic 0600 storage
        if needs_migration {
            let _ = cfg.save();
        }

        Some(cfg)
    }

    pub fn save(&self) -> io::Result<PathBuf> {
        let path = Self::config_path()?;
        if let Some(parent) = path.parent() {
            create_private_dir(parent)?;
        }

        let api_key_enc = if self.api_key.trim().is_empty() {
            None
        } else {
            Some(encrypt_secret(self.api_key.trim())?)
        };

        let fly_api_key_enc = match self.fly_api_key.as_deref().map(str::trim) {
            Some(k) if !k.is_empty() => Some(encrypt_secret(k)?),
            _ => None,
        };

        let stored = StoredConfig {
            api_key_enc,
            api_key: None,
            fly_api_key_enc,
            fly_api_key: None,
            model: api::normalize_model(&self.model),
            reasoning_effort: Some(self.reasoning_effort.as_api_str().to_string()),
            bash_enabled: self.bash_enabled,
            bash_timeout_secs: self.bash_timeout_secs,
            web_search_enabled: self.web_search_enabled,
            web_search_max_per_turn: self.web_search_max_per_turn.max(1),
            web_fetch_enabled: self.web_fetch_enabled,
        };

        let json = serde_json::to_string_pretty(&stored)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        write_atomic_private(&path, json.as_bytes())?;
        Ok(path)
    }

    pub fn remove() {
        if let Ok(path) = Self::config_path() {
            let _ = fs::remove_file(path);
        }
    }
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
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
fn write_atomic_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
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
