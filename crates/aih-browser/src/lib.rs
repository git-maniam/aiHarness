use aih_tools::{Tool, ToolContext, ToolError, ToolOutput};
use async_trait::async_trait;
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use thiserror::Error;
use tokio_tungstenite::tungstenite::Message as WsMessage;

#[derive(Debug, Error)]
pub enum BrowserError {
    #[error("invalid browser action: {0}")]
    InvalidAction(String),
    #[error("browser driver error: {0}")]
    Driver(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BrowserAction {
    Navigate { url: String },
    Click { selector: String },
    Type { selector: String, text: String },
    Screenshot,
    DomSnapshot,
    Evaluate { script: String },
}

impl BrowserAction {
    pub fn validate(&self) -> Result<(), BrowserError> {
        match self {
            BrowserAction::Navigate { url } => {
                let trimmed = url.trim();
                if trimmed.is_empty() {
                    return Err(BrowserError::InvalidAction(
                        "navigate url must not be empty".to_string(),
                    ));
                }
                if !(trimmed.starts_with("http://")
                    || trimmed.starts_with("https://")
                    || trimmed.starts_with("about:"))
                {
                    return Err(BrowserError::InvalidAction(format!(
                        "unsupported url scheme in '{trimmed}'"
                    )));
                }
                Ok(())
            }
            BrowserAction::Click { selector } => {
                if selector.trim().is_empty() {
                    return Err(BrowserError::InvalidAction(
                        "click selector must not be empty".to_string(),
                    ));
                }
                Ok(())
            }
            BrowserAction::Type { selector, .. } => {
                if selector.trim().is_empty() {
                    return Err(BrowserError::InvalidAction(
                        "type selector must not be empty".to_string(),
                    ));
                }
                Ok(())
            }
            BrowserAction::Screenshot | BrowserAction::DomSnapshot => Ok(()),
            BrowserAction::Evaluate { script } => {
                if script.trim().is_empty() {
                    return Err(BrowserError::InvalidAction(
                        "evaluate script must not be empty".to_string(),
                    ));
                }
                Ok(())
            }
        }
    }
}

#[async_trait]
pub trait BrowserDriver: Send + Sync {
    async fn execute(&self, action: BrowserAction) -> Result<serde_json::Value, BrowserError>;
}

#[derive(Debug, Default)]
pub struct MockBrowserDriver {
    actions: Mutex<Vec<BrowserAction>>,
}

impl MockBrowserDriver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn recorded_actions(&self) -> Vec<BrowserAction> {
        self.actions.lock().expect("mock lock poisoned").clone()
    }
}

#[async_trait]
impl BrowserDriver for MockBrowserDriver {
    async fn execute(&self, action: BrowserAction) -> Result<serde_json::Value, BrowserError> {
        action.validate()?;
        self.actions
            .lock()
            .expect("mock lock poisoned")
            .push(action.clone());

        let result = match action {
            BrowserAction::Navigate { url } => serde_json::json!({
                "status": "navigated",
                "url": url,
            }),
            BrowserAction::Click { selector } => serde_json::json!({
                "status": "clicked",
                "selector": selector,
            }),
            BrowserAction::Type { selector, text } => serde_json::json!({
                "status": "typed",
                "selector": selector,
                "length": text.len(),
            }),
            BrowserAction::Screenshot => serde_json::json!({
                "status": "screenshot",
                "format": "png",
                "data_base64": "bW9jay1wbmc=",
            }),
            BrowserAction::DomSnapshot => serde_json::json!({
                "status": "dom_snapshot",
                "html": "<html><body>mock</body></html>",
            }),
            BrowserAction::Evaluate { script } => serde_json::json!({
                "status": "evaluated",
                "script": script,
                "value": null,
            }),
        };

        Ok(result)
    }
}

/// Pure-Rust Chrome DevTools Protocol (CDP) browser driver over WebSocket.
/// Connects to a running Chromium/Chrome `--remote-debugging-port=9222` instance.
pub struct CdpBrowserDriver {
    client: reqwest::Client,
    debug_http_url: String,
}

impl CdpBrowserDriver {
    pub fn new(debug_http_url: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            debug_http_url: debug_http_url.into().trim_end_matches('/').to_string(),
        }
    }

    pub fn local_default() -> Self {
        Self::new("http://127.0.0.1:9222")
    }

    async fn resolve_ws_url(&self) -> Result<String, BrowserError> {
        #[derive(Deserialize)]
        struct TargetInfo {
            #[serde(rename = "type")]
            kind: String,
            #[serde(rename = "webSocketDebuggerUrl")]
            ws_url: Option<String>,
        }
        let targets: Vec<TargetInfo> = self
            .client
            .get(format!("{}/json/list", self.debug_http_url))
            .send()
            .await
            .map_err(|e| BrowserError::Driver(e.to_string()))?
            .json()
            .await
            .map_err(|e| BrowserError::Driver(e.to_string()))?;

        targets
            .into_iter()
            .find(|t| t.kind == "page" && t.ws_url.is_some())
            .and_then(|t| t.ws_url)
            .ok_or_else(|| BrowserError::Driver("no debuggable CDP page target found".into()))
    }
}

pub fn build_cdp_command(action: &BrowserAction) -> (&'static str, serde_json::Value) {
    match action {
        BrowserAction::Navigate { url } => ("Page.navigate", serde_json::json!({ "url": url })),
        BrowserAction::Click { selector } => {
            let sel_json = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into());
            let expr = format!(
                "(() => {{ const el = document.querySelector({sel_json}); if (!el) throw new Error('selector not found'); el.click(); return true; }})()"
            );
            ("Runtime.evaluate", serde_json::json!({ "expression": expr, "returnByValue": true }))
        }
        BrowserAction::Type { selector, text } => {
            let sel_json = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into());
            let txt_json = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into());
            let expr = format!(
                "(() => {{ const el = document.querySelector({sel_json}); if (!el) throw new Error('selector not found'); el.focus(); el.value = {txt_json}; el.dispatchEvent(new Event('input', {{ bubbles: true }})); el.dispatchEvent(new Event('change', {{ bubbles: true }})); return true; }})()"
            );
            ("Runtime.evaluate", serde_json::json!({ "expression": expr, "returnByValue": true }))
        }
        BrowserAction::Screenshot => ("Page.captureScreenshot", serde_json::json!({ "format": "png" })),
        BrowserAction::DomSnapshot => (
            "Runtime.evaluate",
            serde_json::json!({ "expression": "document.documentElement.outerHTML", "returnByValue": true }),
        ),
        BrowserAction::Evaluate { script } => (
            "Runtime.evaluate",
            serde_json::json!({ "expression": script, "returnByValue": true }),
        ),
    }
}

#[async_trait]
impl BrowserDriver for CdpBrowserDriver {
    async fn execute(&self, action: BrowserAction) -> Result<serde_json::Value, BrowserError> {
        action.validate()?;
        let ws_url = self.resolve_ws_url().await?;
        let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url)
            .await
            .map_err(|e| BrowserError::Driver(e.to_string()))?;

        let (method, params) = build_cdp_command(&action);
        let payload = serde_json::json!({
            "id": 1,
            "method": method,
            "params": params,
        });
        ws.send(WsMessage::Text(payload.to_string().into()))
            .await
            .map_err(|e| BrowserError::Driver(e.to_string()))?;

        while let Some(msg) = ws.next().await {
            let msg = msg.map_err(|e| BrowserError::Driver(e.to_string()))?;
            if let WsMessage::Text(text) = msg
                && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text)
                && parsed.get("id").and_then(|v| v.as_i64()) == Some(1)
            {
                if let Some(err) = parsed.get("error") {
                    return Err(BrowserError::Driver(err.to_string()));
                }
                return Ok(parsed.get("result").cloned().unwrap_or(serde_json::json!({})));
            }
        }

        Err(BrowserError::Driver("CDP WebSocket closed before response".into()))
    }
}

pub struct BrowserTool {
    driver: Arc<dyn BrowserDriver>,
}

impl BrowserTool {
    pub fn new(driver: Arc<dyn BrowserDriver>) -> Self {
        Self { driver }
    }

    pub fn with_mock() -> Self {
        Self::new(Arc::new(MockBrowserDriver::new()))
    }
}

#[async_trait]
impl Tool for BrowserTool {
    fn name(&self) -> &'static str {
        "browser"
    }

    fn description(&self) -> &'static str {
        "Automate a web browser: navigate, click, type, capture screenshots, take DOM snapshots, or evaluate scripts."
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["navigate", "click", "type", "screenshot", "dom_snapshot", "evaluate"],
                    "description": "Browser action to perform"
                },
                "url": {
                    "type": "string",
                    "description": "Target URL for navigate action"
                },
                "selector": {
                    "type": "string",
                    "description": "CSS selector for click or type actions"
                },
                "text": {
                    "type": "string",
                    "description": "Text to enter for type action"
                },
                "script": {
                    "type": "string",
                    "description": "JavaScript source for evaluate action"
                }
            },
            "required": ["action"]
        })
    }

    async fn execute(
        &self,
        _ctx: &ToolContext,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        let action: BrowserAction = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArguments(format!("invalid browser action: {e}")))?;

        action
            .validate()
            .map_err(|e| ToolError::InvalidArguments(e.to_string()))?;

        let output = self.driver.execute(action).await.map_err(|e| match e {
            BrowserError::InvalidAction(msg) => ToolError::InvalidArguments(msg),
            BrowserError::Driver(msg) => ToolError::Execution(msg),
        })?;

        let serialized = serde_json::to_string_pretty(&output)
            .map_err(|e| ToolError::Execution(format!("failed to serialize output: {e}")))?;
        Ok(ToolOutput::ok(serialized))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn executes_all_actions_with_mock_driver() {
        let driver = Arc::new(MockBrowserDriver::new());
        let tool = BrowserTool::new(driver.clone());
        let ctx = ToolContext::new("/tmp");

        let cases = vec![
            serde_json::json!({ "action": "navigate", "url": "https://example.com" }),
            serde_json::json!({ "action": "click", "selector": "#submit" }),
            serde_json::json!({ "action": "type", "selector": "#email", "text": "a@b.com" }),
            serde_json::json!({ "action": "screenshot" }),
            serde_json::json!({ "action": "dom_snapshot" }),
            serde_json::json!({ "action": "evaluate", "script": "document.title" }),
        ];

        for args in cases {
            let out = tool.execute(&ctx, args).await.expect("action should succeed");
            assert!(!out.is_error);
            assert!(!out.content.is_empty());
        }

        let recorded = driver.recorded_actions();
        assert_eq!(recorded.len(), 6);
        assert_eq!(
            recorded[0],
            BrowserAction::Navigate {
                url: "https://example.com".to_string()
            }
        );
        assert_eq!(recorded[3], BrowserAction::Screenshot);
        assert_eq!(recorded[4], BrowserAction::DomSnapshot);
    }

    #[tokio::test]
    async fn rejects_invalid_actions() {
        let driver = Arc::new(MockBrowserDriver::new());
        let tool = BrowserTool::new(driver.clone());
        let ctx = ToolContext::new("/tmp");

        let invalid_cases = vec![
            serde_json::json!({ "action": "unknown_action" }),
            serde_json::json!({ "action": "navigate" }),
            serde_json::json!({ "action": "navigate", "url": "" }),
            serde_json::json!({ "action": "navigate", "url": "javascript:alert(1)" }),
            serde_json::json!({ "action": "click", "selector": "   " }),
            serde_json::json!({ "action": "type", "selector": "", "text": "hi" }),
            serde_json::json!({ "action": "evaluate", "script": "" }),
        ];

        for args in invalid_cases {
            let err = tool
                .execute(&ctx, args)
                .await
                .expect_err("invalid action should fail");
            assert!(matches!(err, ToolError::InvalidArguments(_)));
        }

        assert!(driver.recorded_actions().is_empty());
    }

    #[test]
    fn cdp_command_payload_maps_all_actions() {
        let (method, params) = build_cdp_command(&BrowserAction::Navigate {
            url: "https://example.com".into(),
        });
        assert_eq!(method, "Page.navigate");
        assert_eq!(params["url"], "https://example.com");

        let (ss_method, _) = build_cdp_command(&BrowserAction::Screenshot);
        assert_eq!(ss_method, "Page.captureScreenshot");
    }
}
