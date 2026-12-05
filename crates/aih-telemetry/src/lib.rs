use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct TelemetryConfig {
    /// Opt-in telemetry flag (disabled by default).
    pub enabled: bool,
    pub endpoint: Option<String>,
    pub service_name: String,
}

impl TelemetryConfig {
    pub fn opt_out_default() -> Self {
        Self {
            enabled: false,
            endpoint: None,
            service_name: "aiharness".to_string(),
        }
    }
}

/// Redacts sensitive values (API keys, tokens, secrets) before recording telemetry attributes.
pub fn redact_sensitive(key: &str, value: &str) -> String {
    let lower = key.to_ascii_lowercase();
    if lower.contains("key")
        || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("password")
        || lower.contains("auth")
    {
        "[REDACTED]".to_string()
    } else {
        value.to_string()
    }
}

pub fn record_turn_span(session_id: &str, turn_id: &str, status: &str) {
    tracing::info!(
        target: "aih::telemetry",
        session_id = %session_id,
        turn_id = %turn_id,
        status = %status,
        "turn_completed"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_defaults_to_disabled_and_redacts_secrets() {
        let cfg = TelemetryConfig::opt_out_default();
        assert!(!cfg.enabled);
        assert_eq!(redact_sensitive("api_key", "sk-secret"), "[REDACTED]");
        assert_eq!(redact_sensitive("model", "deepseek-chat"), "deepseek-chat");
    }
}
