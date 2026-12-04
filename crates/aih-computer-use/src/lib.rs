use aih_tools::{Tool, ToolContext, ToolError, ToolOutput};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ComputerError {
    #[error("computer use is disabled")]
    Disabled,
    #[error("invalid computer action: {0}")]
    InvalidAction(String),
    #[error("computer driver error: {0}")]
    Driver(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ComputerAction {
    Screenshot,
    MoveMouse {
        x: i32,
        y: i32,
    },
    Click {
        x: i32,
        y: i32,
        #[serde(default)]
        button: MouseButton,
    },
    TypeText {
        text: String,
    },
    KeyPress {
        key: String,
    },
}

impl ComputerAction {
    pub fn validate(&self) -> Result<(), ComputerError> {
        match self {
            ComputerAction::Screenshot | ComputerAction::TypeText { .. } => Ok(()),
            ComputerAction::MoveMouse { x, y } | ComputerAction::Click { x, y, .. } => {
                if *x < 0 || *y < 0 {
                    return Err(ComputerError::InvalidAction(format!(
                        "coordinates must be non-negative, got ({x}, {y})"
                    )));
                }
                Ok(())
            }
            ComputerAction::KeyPress { key } => {
                if key.trim().is_empty() {
                    return Err(ComputerError::InvalidAction(
                        "key_press key must not be empty".to_string(),
                    ));
                }
                Ok(())
            }
        }
    }
}

#[async_trait]
pub trait ComputerDriver: Send + Sync {
    async fn execute(&self, action: ComputerAction) -> Result<serde_json::Value, ComputerError>;
}

#[derive(Debug, Default)]
pub struct MockComputerDriver {
    actions: Mutex<Vec<ComputerAction>>,
}

impl MockComputerDriver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn recorded_actions(&self) -> Vec<ComputerAction> {
        self.actions.lock().expect("mock lock poisoned").clone()
    }
}

#[async_trait]
impl ComputerDriver for MockComputerDriver {
    async fn execute(&self, action: ComputerAction) -> Result<serde_json::Value, ComputerError> {
        action.validate()?;
        self.actions
            .lock()
            .expect("mock lock poisoned")
            .push(action.clone());

        let result = match action {
            ComputerAction::Screenshot => serde_json::json!({
                "status": "screenshot",
                "format": "png",
                "data_base64": "bW9jay1zY3JlZW4=",
            }),
            ComputerAction::MoveMouse { x, y } => serde_json::json!({
                "status": "moved_mouse",
                "x": x,
                "y": y,
            }),
            ComputerAction::Click { x, y, button } => serde_json::json!({
                "status": "clicked",
                "x": x,
                "y": y,
                "button": button,
            }),
            ComputerAction::TypeText { text } => serde_json::json!({
                "status": "typed_text",
                "length": text.len(),
            }),
            ComputerAction::KeyPress { key } => serde_json::json!({
                "status": "key_pressed",
                "key": key,
            }),
        };

        Ok(result)
    }
}

pub struct ComputerUseTool {
    driver: Arc<dyn ComputerDriver>,
    pub enabled: bool,
}

impl ComputerUseTool {
    pub fn new(driver: Arc<dyn ComputerDriver>, enabled: bool) -> Self {
        Self { driver, enabled }
    }

    pub fn disabled(driver: Arc<dyn ComputerDriver>) -> Self {
        Self::new(driver, false)
    }

    pub fn enabled(driver: Arc<dyn ComputerDriver>) -> Self {
        Self::new(driver, true)
    }
}

#[async_trait]
impl Tool for ComputerUseTool {
    fn name(&self) -> &'static str {
        "computer_use"
    }

    fn description(&self) -> &'static str {
        "Control desktop mouse, keyboard, and screen capture when explicitly enabled."
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["screenshot", "move_mouse", "click", "type_text", "key_press"],
                    "description": "Computer-use action to perform"
                },
                "x": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "X coordinate for move_mouse or click"
                },
                "y": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Y coordinate for move_mouse or click"
                },
                "button": {
                    "type": "string",
                    "enum": ["left", "right", "middle"],
                    "description": "Mouse button for click (defaults to left)"
                },
                "text": {
                    "type": "string",
                    "description": "Text to type for type_text"
                },
                "key": {
                    "type": "string",
                    "description": "Key name for key_press"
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
        if !self.enabled {
            return Err(ToolError::Execution(ComputerError::Disabled.to_string()));
        }

        let action: ComputerAction = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArguments(format!("invalid computer action: {e}")))?;

        action
            .validate()
            .map_err(|e| ToolError::InvalidArguments(e.to_string()))?;

        let output = self.driver.execute(action).await.map_err(|e| match e {
            ComputerError::Disabled => ToolError::Execution(ComputerError::Disabled.to_string()),
            ComputerError::InvalidAction(msg) => ToolError::InvalidArguments(msg),
            ComputerError::Driver(msg) => ToolError::Execution(msg),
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
    async fn fails_closed_when_disabled() {
        let driver = Arc::new(MockComputerDriver::new());
        let tool = ComputerUseTool::disabled(driver.clone());
        let ctx = ToolContext::new("/tmp");

        let err = tool
            .execute(&ctx, serde_json::json!({ "action": "screenshot" }))
            .await
            .expect_err("disabled computer use tool must fail closed");

        assert!(matches!(err, ToolError::Execution(_)));
        assert!(err.to_string().contains("disabled"));
        assert!(driver.recorded_actions().is_empty());
    }

    #[tokio::test]
    async fn executes_all_actions_when_enabled() {
        let driver = Arc::new(MockComputerDriver::new());
        let tool = ComputerUseTool::enabled(driver.clone());
        let ctx = ToolContext::new("/tmp");

        let cases = vec![
            serde_json::json!({ "action": "screenshot" }),
            serde_json::json!({ "action": "move_mouse", "x": 100, "y": 200 }),
            serde_json::json!({ "action": "click", "x": 150, "y": 250, "button": "right" }),
            serde_json::json!({ "action": "type_text", "text": "hello" }),
            serde_json::json!({ "action": "key_press", "key": "Enter" }),
        ];

        for args in cases {
            let out = tool.execute(&ctx, args).await.expect("action should succeed");
            assert!(!out.is_error);
            assert!(!out.content.is_empty());
        }

        let recorded = driver.recorded_actions();
        assert_eq!(recorded.len(), 5);
        assert_eq!(recorded[0], ComputerAction::Screenshot);
        assert_eq!(
            recorded[2],
            ComputerAction::Click {
                x: 150,
                y: 250,
                button: MouseButton::Right
            }
        );
    }

    #[tokio::test]
    async fn rejects_invalid_actions_when_enabled() {
        let driver = Arc::new(MockComputerDriver::new());
        let tool = ComputerUseTool::enabled(driver.clone());
        let ctx = ToolContext::new("/tmp");

        let invalid_cases = vec![
            serde_json::json!({ "action": "unknown" }),
            serde_json::json!({ "action": "move_mouse", "x": -1, "y": 10 }),
            serde_json::json!({ "action": "click", "x": 10, "y": -5 }),
            serde_json::json!({ "action": "key_press", "key": "   " }),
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
}
