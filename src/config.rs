use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::PathBuf;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Config {
    pub api_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fly_api_key: Option<String>,
}

impl Config {
    pub fn config_path() -> io::Result<PathBuf> {
        let base = dirs::config_dir()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "could not locate config directory"))?;
        Ok(base.join("plutochat").join("config.json"))
    }

    pub fn load() -> Option<Self> {
        let path = Self::config_path().ok()?;
        let data = fs::read_to_string(path).ok()?;
        let mut cfg: Self = serde_json::from_str(&data).ok()?;
        if cfg.api_key.trim().is_empty() {
            return None;
        }
        if let Some(ref fk) = cfg.fly_api_key {
            if fk.trim().is_empty() {
                cfg.fly_api_key = None;
            }
        }
        Some(cfg)
    }

    pub fn save(&self) -> io::Result<PathBuf> {
        let path = Self::config_path()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(&path, json)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }

        Ok(path)
    }

    pub fn remove() {
        if let Ok(path) = Self::config_path() {
            let _ = fs::remove_file(path);
        }
    }
}
