use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{Arc, RwLock};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConnectorError {
    #[error("unknown connector: {0}")]
    UnknownConnector(String),
    #[error("invalid webhook payload: {0}")]
    InvalidPayload(String),
    #[error("duplicate rule id: {0}")]
    DuplicateRule(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectorKind {
    GitHub,
    Slack,
    Discord,
    Generic,
}

impl ConnectorKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::Slack => "slack",
            Self::Discord => "discord",
            Self::Generic => "generic",
        }
    }
}

impl FromStr for ConnectorKind {
    type Err = ConnectorError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "github" => Ok(Self::GitHub),
            "slack" => Ok(Self::Slack),
            "discord" => Ok(Self::Discord),
            "generic" => Ok(Self::Generic),
            other => Err(ConnectorError::UnknownConnector(other.to_string())),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebhookRule {
    pub id: String,
    pub connector: ConnectorKind,
    pub event_filter: Option<String>,
    pub prompt_template: String,
    pub enabled: bool,
}

impl WebhookRule {
    pub fn new(
        id: impl Into<String>,
        connector: ConnectorKind,
        event_filter: Option<String>,
        prompt_template: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            connector,
            event_filter,
            prompt_template: prompt_template.into(),
            enabled: true,
        }
    }

    pub fn matches(&self, event: &ConnectorEvent) -> bool {
        if !self.enabled || self.connector != event.connector {
            return false;
        }
        match &self.event_filter {
            None => true,
            Some(filter) => filter == "*" || filter == &event.event_type,
        }
    }

    pub fn render_prompt(&self, event: &ConnectorEvent) -> String {
        self.prompt_template
            .replace("{connector}", event.connector.as_str())
            .replace("{event}", &event.event_type)
            .replace("{source}", &event.source)
            .replace("{actor}", event.actor.as_deref().unwrap_or("unknown"))
            .replace("{summary}", &event.summary)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConnectorEvent {
    pub connector: ConnectorKind,
    pub event_type: String,
    pub source: String,
    pub actor: Option<String>,
    pub summary: String,
    pub payload: serde_json::Value,
}

impl ConnectorEvent {
    pub fn normalize(
        connector: ConnectorKind,
        event_header: Option<&str>,
        payload: serde_json::Value,
    ) -> Result<Self, ConnectorError> {
        if !payload.is_object() {
            return Err(ConnectorError::InvalidPayload(
                "payload must be a JSON object".to_string(),
            ));
        }

        let event = match connector {
            ConnectorKind::GitHub => normalize_github(event_header, payload),
            ConnectorKind::Slack => normalize_slack(event_header, payload),
            ConnectorKind::Discord => normalize_discord(event_header, payload),
            ConnectorKind::Generic => normalize_generic(event_header, payload),
        };
        Ok(event)
    }
}

fn json_str<'a>(val: &'a serde_json::Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_str()
}

fn normalize_github(event_header: Option<&str>, payload: serde_json::Value) -> ConnectorEvent {
    let base_event = event_header.unwrap_or("github_event");
    let event_type = match json_str(&payload, &["action"]) {
        Some(action) => format!("{base_event}.{action}"),
        None => base_event.to_string(),
    };
    let source = json_str(&payload, &["repository", "full_name"])
        .unwrap_or("github")
        .to_string();
    let actor = json_str(&payload, &["sender", "login"]).map(ToString::to_string);
    let summary = json_str(&payload, &["head_commit", "message"])
        .or_else(|| json_str(&payload, &["issue", "title"]))
        .or_else(|| json_str(&payload, &["pull_request", "title"]))
        .or_else(|| json_str(&payload, &["comment", "body"]))
        .unwrap_or(&event_type)
        .to_string();

    ConnectorEvent {
        connector: ConnectorKind::GitHub,
        event_type,
        source,
        actor,
        summary,
        payload,
    }
}

fn normalize_slack(event_header: Option<&str>, payload: serde_json::Value) -> ConnectorEvent {
    let event_type = json_str(&payload, &["event", "type"])
        .or_else(|| json_str(&payload, &["type"]))
        .or(event_header)
        .unwrap_or("slack_event")
        .to_string();
    let source = json_str(&payload, &["team_id"])
        .or_else(|| json_str(&payload, &["event", "channel"]))
        .or_else(|| json_str(&payload, &["channel_id"]))
        .unwrap_or("slack")
        .to_string();
    let actor = json_str(&payload, &["event", "user"])
        .or_else(|| json_str(&payload, &["user_id"]))
        .or_else(|| json_str(&payload, &["user_name"]))
        .map(ToString::to_string);
    let summary = json_str(&payload, &["event", "text"])
        .or_else(|| json_str(&payload, &["text"]))
        .unwrap_or(&event_type)
        .to_string();

    ConnectorEvent {
        connector: ConnectorKind::Slack,
        event_type,
        source,
        actor,
        summary,
        payload,
    }
}

fn normalize_discord(event_header: Option<&str>, payload: serde_json::Value) -> ConnectorEvent {
    let event_type = json_str(&payload, &["t"])
        .or(event_header)
        .unwrap_or("discord_event")
        .to_string();
    let source = json_str(&payload, &["d", "guild_id"])
        .or_else(|| json_str(&payload, &["d", "channel_id"]))
        .or_else(|| json_str(&payload, &["channel_id"]))
        .unwrap_or("discord")
        .to_string();
    let actor = json_str(&payload, &["d", "author", "username"])
        .or_else(|| json_str(&payload, &["author", "username"]))
        .map(ToString::to_string);
    let summary = json_str(&payload, &["d", "content"])
        .or_else(|| json_str(&payload, &["content"]))
        .unwrap_or(&event_type)
        .to_string();

    ConnectorEvent {
        connector: ConnectorKind::Discord,
        event_type,
        source,
        actor,
        summary,
        payload,
    }
}

fn normalize_generic(event_header: Option<&str>, payload: serde_json::Value) -> ConnectorEvent {
    let event_type = json_str(&payload, &["event"])
        .or_else(|| json_str(&payload, &["type"]))
        .or(event_header)
        .unwrap_or("generic_event")
        .to_string();
    let source = json_str(&payload, &["source"])
        .unwrap_or("generic")
        .to_string();
    let actor = json_str(&payload, &["actor"])
        .or_else(|| json_str(&payload, &["user"]))
        .map(ToString::to_string);
    let summary = json_str(&payload, &["summary"])
        .or_else(|| json_str(&payload, &["message"]))
        .or_else(|| json_str(&payload, &["text"]))
        .unwrap_or(&event_type)
        .to_string();

    ConnectorEvent {
        connector: ConnectorKind::Generic,
        event_type,
        source,
        actor,
        summary,
        payload,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MatchedRulePrompt {
    pub rule_id: String,
    pub prompt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WebhookDispatchResult {
    pub event: ConnectorEvent,
    pub matched_rules: Vec<MatchedRulePrompt>,
}

#[derive(Debug, Default)]
pub struct ConnectorRegistry {
    rules: HashMap<String, WebhookRule>,
}

impl ConnectorRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_rule(&mut self, rule: WebhookRule) -> Result<(), ConnectorError> {
        if self.rules.contains_key(&rule.id) {
            return Err(ConnectorError::DuplicateRule(rule.id));
        }
        self.rules.insert(rule.id.clone(), rule);
        Ok(())
    }

    pub fn get_rule(&self, id: &str) -> Option<&WebhookRule> {
        self.rules.get(id)
    }

    pub fn remove_rule(&mut self, id: &str) -> Option<WebhookRule> {
        self.rules.remove(id)
    }

    pub fn list_rules(&self) -> Vec<&WebhookRule> {
        let mut list: Vec<_> = self.rules.values().collect();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    }

    pub fn matching_rules(&self, event: &ConnectorEvent) -> Vec<&WebhookRule> {
        let mut matched: Vec<_> = self.rules.values().filter(|r| r.matches(event)).collect();
        matched.sort_by(|a, b| a.id.cmp(&b.id));
        matched
    }

    pub fn handle_webhook(
        &self,
        connector_name: &str,
        event_header: Option<&str>,
        payload: serde_json::Value,
    ) -> Result<WebhookDispatchResult, ConnectorError> {
        let connector = ConnectorKind::from_str(connector_name)?;
        let event = ConnectorEvent::normalize(connector, event_header, payload)?;
        let matched_rules = self
            .matching_rules(&event)
            .into_iter()
            .map(|rule| MatchedRulePrompt {
                rule_id: rule.id.clone(),
                prompt: rule.render_prompt(&event),
            })
            .collect();

        Ok(WebhookDispatchResult {
            event,
            matched_rules,
        })
    }
}

pub fn build_webhook_router(registry: Arc<RwLock<ConnectorRegistry>>) -> Router {
    Router::new()
        .route("/webhooks/{connector}", post(webhook_handler))
        .with_state(registry)
}

async fn webhook_handler(
    State(registry): State<Arc<RwLock<ConnectorRegistry>>>,
    Path(connector): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    let event_header = headers
        .get("x-github-event")
        .or_else(|| headers.get("x-event-type"))
        .and_then(|v| v.to_str().ok());

    let result = {
        let guard = registry.read().expect("connector registry lock poisoned");
        guard.handle_webhook(&connector, event_header, payload)
    };

    match result {
        Ok(dispatch) => (StatusCode::OK, Json(dispatch)).into_response(),
        Err(ConnectorError::UnknownConnector(name)) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("unknown connector: {name}") })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_registration_and_matching() {
        let mut reg = ConnectorRegistry::new();
        let rule = WebhookRule::new(
            "gh-issues",
            ConnectorKind::GitHub,
            Some("issues.opened".to_string()),
            "Triage issue in {source} by {actor}: {summary}",
        );

        assert!(reg.register_rule(rule.clone()).is_ok());
        assert!(matches!(
            reg.register_rule(rule),
            Err(ConnectorError::DuplicateRule(id)) if id == "gh-issues"
        ));
        assert_eq!(reg.list_rules().len(), 1);
        assert!(reg.get_rule("gh-issues").is_some());
    }

    #[test]
    fn payload_normalization_across_connectors() {
        let gh = ConnectorEvent::normalize(
            ConnectorKind::GitHub,
            Some("issues"),
            serde_json::json!({
                "action": "opened",
                "repository": { "full_name": "acme/repo" },
                "sender": { "login": "alice" },
                "issue": { "title": "Fix bug" }
            }),
        )
        .unwrap();
        assert_eq!(gh.event_type, "issues.opened");
        assert_eq!(gh.source, "acme/repo");
        assert_eq!(gh.actor.as_deref(), Some("alice"));
        assert_eq!(gh.summary, "Fix bug");

        let slack = ConnectorEvent::normalize(
            ConnectorKind::Slack,
            None,
            serde_json::json!({
                "team_id": "T123",
                "event": { "type": "app_mention", "user": "U456", "text": "hello bot" }
            }),
        )
        .unwrap();
        assert_eq!(slack.event_type, "app_mention");
        assert_eq!(slack.source, "T123");
        assert_eq!(slack.actor.as_deref(), Some("U456"));
        assert_eq!(slack.summary, "hello bot");

        let discord = ConnectorEvent::normalize(
            ConnectorKind::Discord,
            None,
            serde_json::json!({
                "t": "MESSAGE_CREATE",
                "d": {
                    "guild_id": "G1",
                    "author": { "username": "bob" },
                    "content": "ping"
                }
            }),
        )
        .unwrap();
        assert_eq!(discord.event_type, "MESSAGE_CREATE");
        assert_eq!(discord.source, "G1");
        assert_eq!(discord.actor.as_deref(), Some("bob"));
        assert_eq!(discord.summary, "ping");

        let generic = ConnectorEvent::normalize(
            ConnectorKind::Generic,
            None,
            serde_json::json!({
                "event": "deploy.done",
                "source": "ci",
                "actor": "jenkins",
                "summary": "Deployed v1.2"
            }),
        )
        .unwrap();
        assert_eq!(generic.event_type, "deploy.done");
        assert_eq!(generic.source, "ci");
        assert_eq!(generic.actor.as_deref(), Some("jenkins"));
        assert_eq!(generic.summary, "Deployed v1.2");
    }

    #[test]
    fn unknown_connector_returns_error() {
        let reg = ConnectorRegistry::new();
        let err = reg
            .handle_webhook("jira", None, serde_json::json!({ "hello": "world" }))
            .unwrap_err();
        assert!(matches!(err, ConnectorError::UnknownConnector(name) if name == "jira"));
    }

    #[test]
    fn handle_webhook_renders_matching_rule_prompts() {
        let mut reg = ConnectorRegistry::new();
        reg.register_rule(WebhookRule::new(
            "gh-issues",
            ConnectorKind::GitHub,
            Some("issues.opened".to_string()),
            "Triage issue in {source} by {actor}: {summary}",
        ))
        .unwrap();

        let dispatch = reg
            .handle_webhook(
                "github",
                Some("issues"),
                serde_json::json!({
                    "action": "opened",
                    "repository": { "full_name": "acme/repo" },
                    "sender": { "login": "alice" },
                    "issue": { "title": "Crash on startup" }
                }),
            )
            .unwrap();

        assert_eq!(dispatch.matched_rules.len(), 1);
        assert_eq!(dispatch.matched_rules[0].rule_id, "gh-issues");
        assert_eq!(
            dispatch.matched_rules[0].prompt,
            "Triage issue in acme/repo by alice: Crash on startup"
        );

        let _router = build_webhook_router(Arc::new(RwLock::new(reg)));
    }
}
