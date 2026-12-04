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

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    #[default]
    OpenaiCompatible,
    Ollama,
    Lmstudio,
    Anthropic,
    Gemini,
}

impl ProviderKind {
    pub fn from_name(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "ollama" => Self::Ollama,
            "lmstudio" | "lm-studio" => Self::Lmstudio,
            "anthropic" | "claude" => Self::Anthropic,
            "gemini" | "google" => Self::Gemini,
            _ => Self::OpenaiCompatible,
        }
    }

    pub fn requires_api_key(self) -> bool {
        !matches!(self, Self::Ollama | Self::Lmstudio)
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::OpenaiCompatible => "https://api.deepseek.com/v1",
            Self::Ollama => "http://localhost:11434",
            Self::Lmstudio => "http://localhost:1234/v1",
            Self::Anthropic => "https://api.anthropic.com",
            Self::Gemini => "https://generativelanguage.googleapis.com",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Self::OpenaiCompatible => "deepseek-chat",
            Self::Ollama => "llama3.2",
            Self::Lmstudio => "local-model",
            Self::Anthropic => "claude-sonnet-4-20250514",
            Self::Gemini => "gemini-2.5-flash",
        }
    }

    pub fn default_api_key_env(self) -> Option<&'static str> {
        match self {
            Self::OpenaiCompatible => Some("AIH_API_KEY"),
            Self::Ollama | Self::Lmstudio => None,
            Self::Anthropic => Some("ANTHROPIC_API_KEY"),
            Self::Gemini => Some("GEMINI_API_KEY"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelConfig {
    pub provider: ProviderKind,
    pub base_url: String,
    pub model: String,
    pub api_key_env: Option<String>,
    #[serde(default = "default_max_steps")]
    pub max_steps_per_turn: usize,
}

fn default_max_steps() -> usize {
    24
}

impl ModelConfig {
    pub fn preset(provider: ProviderKind) -> Self {
        Self {
            provider,
            base_url: provider.default_base_url().to_string(),
            model: provider.default_model().to_string(),
            api_key_env: provider.default_api_key_env().map(str::to_string),
            max_steps_per_turn: default_max_steps(),
        }
    }
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self::preset(ProviderKind::OpenaiCompatible)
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

#[derive(Debug, Default, Deserialize)]
struct PartialModelConfig {
    provider: Option<ProviderKind>,
    base_url: Option<String>,
    model: Option<String>,
    api_key_env: Option<String>,
    max_steps_per_turn: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
struct PartialServerConfig {
    host: Option<String>,
    port: Option<u16>,
}

#[derive(Debug, Default, Deserialize)]
struct PartialConfig {
    profile: Option<String>,
    model: Option<PartialModelConfig>,
    server: Option<PartialServerConfig>,
}

impl AihConfig {
    /// Loads configuration with layered precedence:
    /// defaults -> `$AIH_HOME/config.toml` -> `$AIH_HOME/profiles/<profile>.toml` -> `--patch` files -> env vars.
    pub fn load(workspace_dir: Option<PathBuf>) -> Result<Self, ConfigError> {
        Self::load_with_overlays(workspace_dir, None, &[])
    }

    pub fn load_with_overlays(
        workspace_dir: Option<PathBuf>,
        profile_override: Option<&str>,
        patch_files: &[PathBuf],
    ) -> Result<Self, ConfigError> {
        let mut cfg = Self::default();
        if let Some(ws) = workspace_dir {
            cfg.workspace_dir = ws;
        }

        let base_config = cfg.home_dir.join("config.toml");
        if base_config.exists() {
            cfg.apply_toml_file(&base_config)?;
        }

        if let Some(profile) = profile_override {
            cfg.profile = profile.to_string();
        } else if let Ok(profile) = std::env::var("AIH_PROFILE")
            && !profile.trim().is_empty()
        {
            cfg.profile = profile;
        }

        let profile_path = cfg
            .home_dir
            .join("profiles")
            .join(format!("{}.toml", cfg.profile));
        if profile_path.exists() {
            cfg.apply_toml_file(&profile_path)?;
        }

        for patch in patch_files {
            cfg.apply_toml_file(patch)?;
        }

        if let Ok(provider_raw) = std::env::var("AIH_PROVIDER")
            && !provider_raw.trim().is_empty()
        {
            let kind = ProviderKind::from_name(&provider_raw);
            if cfg.model.provider != kind {
                cfg.model = ModelConfig::preset(kind);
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
        if let Ok(api_key_env) = std::env::var("AIH_API_KEY_ENV")
            && !api_key_env.trim().is_empty()
        {
            cfg.model.api_key_env = Some(api_key_env);
        }

        Ok(cfg)
    }

    fn apply_toml_file(&mut self, path: &Path) -> Result<(), ConfigError> {
        let raw = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let parsed: PartialConfig = toml::from_str(&raw).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;

        if let Some(profile) = parsed.profile {
            self.profile = profile;
        }
        if let Some(m) = parsed.model {
            if let Some(provider) = m.provider
                && provider != self.model.provider
            {
                self.model = ModelConfig::preset(provider);
            }
            if let Some(base_url) = m.base_url {
                self.model.base_url = base_url;
            }
            if let Some(model) = m.model {
                self.model.model = model;
            }
            if let Some(api_key_env) = m.api_key_env {
                self.model.api_key_env = if api_key_env.trim().is_empty() {
                    None
                } else {
                    Some(api_key_env)
                };
            }
            if let Some(max_steps) = m.max_steps_per_turn {
                self.model.max_steps_per_turn = max_steps;
            }
        }
        if let Some(s) = parsed.server {
            if let Some(host) = s.host {
                self.server.host = host;
            }
            if let Some(port) = s.port {
                self.server.port = port;
            }
        }
        Ok(())
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.home_dir.join("sessions")
    }

    pub fn resolve_api_key(&self) -> Option<String> {
        let env_name = self.model.api_key_env.as_deref()?;
        std::env::var(env_name)
            .ok()
            .filter(|v| !v.trim().is_empty())
    }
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
        assert_eq!(cfg.model.api_key_env.as_deref(), Some("AIH_API_KEY"));
        assert_eq!(cfg.server.port, 3080);
        assert!(cfg.sessions_dir().ends_with("sessions"));
    }

    #[test]
    fn local_provider_presets_require_no_api_key() {
        let ollama = ModelConfig::preset(ProviderKind::Ollama);
        assert_eq!(ollama.base_url, "http://localhost:11434");
        assert!(ollama.api_key_env.is_none());
        assert!(!ollama.provider.requires_api_key());

        let lmstudio = ModelConfig::preset(ProviderKind::Lmstudio);
        assert_eq!(lmstudio.base_url, "http://localhost:1234/v1");
        assert!(lmstudio.api_key_env.is_none());
        assert!(!lmstudio.provider.requires_api_key());
    }

    #[test]
    fn patch_overlay_overrides_provider_and_model() {
        let dir = std::env::temp_dir().join(format!("aih-cfg-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let patch = dir.join("ollama.toml");
        std::fs::write(
            &patch,
            r#"
[model]
provider = "ollama"
model = "qwen2.5-coder:14b"
"#,
        )
        .expect("write patch");

        let cfg = AihConfig::load_with_overlays(Some(dir.clone()), None, &[patch]).expect("load");
        assert_eq!(cfg.model.provider, ProviderKind::Ollama);
        assert_eq!(cfg.model.base_url, "http://localhost:11434");
        assert_eq!(cfg.model.model, "qwen2.5-coder:14b");
        assert!(cfg.model.api_key_env.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
