use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse TOML config {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelConfig {
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub api_key_env: String,
    #[serde(default = "default_max_steps")]
    pub max_steps_per_turn: usize,
}

fn default_max_steps() -> usize {
    24
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            provider: "openai-compatible".to_string(),
            base_url: "https://api.deepseek.com/v1".to_string(),
            model: "deepseek-chat".to_string(),
            api_key_env: "AIH_API_KEY".to_string(),
            max_steps_per_turn: default_max_steps(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 3080,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AihConfig {
    pub profile: String,
    pub home_dir: PathBuf,
    pub workspace_dir: PathBuf,
    #[serde(default)]
    pub model: ModelConfig,
    #[serde(default)]
    pub server: ServerConfig,
}

impl Default for AihConfig {
    fn default() -> Self {
        let home_dir = resolve_aih_home();
        let workspace_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self {
            profile: "headless".to_string(),
            home_dir,
            workspace_dir,
            model: ModelConfig::default(),
            server: ServerConfig::default(),
        }
    }
}

impl AihConfig {
    /// Loads configuration from `$AIH_HOME/config.toml` if it exists, falling back to defaults,
    /// then applies environment overrides (`AIH_BASE_URL`, `AIH_MODEL`, `AIH_PROFILE`).
    pub fn load(workspace_dir: Option<PathBuf>) -> Result<Self, ConfigError> {
        let mut cfg = Self::default();
        if let Some(ws) = workspace_dir {
            cfg.workspace_dir = ws;
        }

        let config_path = cfg.home_dir.join("config.toml");
        if config_path.exists() {
            let raw = std::fs::read_to_string(&config_path).map_err(|source| ConfigError::Read {
                path: config_path.clone(),
                source,
            })?;
            let parsed: PartialConfig = toml::from_str(&raw).map_err(|source| ConfigError::Parse {
                path: config_path,
                source,
            })?;
            if let Some(profile) = parsed.profile {
                cfg.profile = profile;
            }
            if let Some(model) = parsed.model {
                cfg.model = model;
            }
            if let Some(server) = parsed.server {
                cfg.server = server;
            }
        }

        if let Ok(base_url) = std::env::var("AIH_BASE_URL")
            && !base_url.trim().is_empty()
        {
            cfg.model.base_url = base_url;
        }
        if let Ok(model) = std::env::var("AIH_MODEL")
            && !model.trim().is_empty()
        {
            cfg.model.model = model;
        }
        if let Ok(profile) = std::env::var("AIH_PROFILE")
            && !profile.trim().is_empty()
        {
            cfg.profile = profile;
        }

        Ok(cfg)
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.home_dir.join("sessions")
    }

    pub fn resolve_api_key(&self) -> Option<String> {
        std::env::var(&self.model.api_key_env)
            .ok()
            .filter(|v| !v.trim().is_empty())
    }
}

#[derive(Debug, Deserialize)]
struct PartialConfig {
    profile: Option<String>,
    model: Option<ModelConfig>,
    server: Option<ServerConfig>,
}

/// Resolves the aiHarness home directory (`$AIH_HOME` or `~/.aih`).
pub fn resolve_aih_home() -> PathBuf {
    if let Ok(explicit) = std::env::var("AIH_HOME")
        && !explicit.trim().is_empty()
    {
        return PathBuf::from(explicit);
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return Path::new(&home).join(".aih");
    }
    PathBuf::from(".aih")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_uses_aih_naming() {
        let cfg = AihConfig::default();
        assert_eq!(cfg.model.api_key_env, "AIH_API_KEY");
        assert_eq!(cfg.server.port, 3080);
        assert!(cfg.sessions_dir().ends_with("sessions"));
    }
}
