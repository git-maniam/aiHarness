use aih_tools::{ToolError, ToolHook};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    /// Only read-only tools (`read_file`, `list_dir`, `grep_search`) are allowed.
    ReadOnly,
    /// Read tools + workspace writes (`write_file`, `edit_file`) are allowed; `bash` requires approval.
    #[default]
    WorkspaceWrite,
    /// All tools are allowed without prompting.
    FullAccess,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalDecision {
    Allow,
    Deny(String),
}

#[async_trait]
pub trait ApprovalHandler: Send + Sync {
    async fn request_approval(&self, tool_name: &str, args: &serde_json::Value) -> ApprovalDecision;
}

pub struct AlwaysDenyHandler;

#[async_trait]
impl ApprovalHandler for AlwaysDenyHandler {
    async fn request_approval(&self, tool_name: &str, _args: &serde_json::Value) -> ApprovalDecision {
        ApprovalDecision::Deny(format!(
            "Tool '{tool_name}' requires approval and none is available in this non-interactive mode; rerun with --permission-mode full-access to allow it"
        ))
    }
}

pub struct AlwaysAllowHandler;

#[async_trait]
impl ApprovalHandler for AlwaysAllowHandler {
    async fn request_approval(&self, _tool_name: &str, _args: &serde_json::Value) -> ApprovalDecision {
        ApprovalDecision::Allow
    }
}

pub struct PermissionHook {
    pub mode: PermissionMode,
    pub handler: Arc<dyn ApprovalHandler>,
}

impl PermissionHook {
    pub fn new(mode: PermissionMode, handler: Arc<dyn ApprovalHandler>) -> Self {
        Self { mode, handler }
    }

    fn is_read_only_tool(name: &str) -> bool {
        matches!(name, "read_file" | "list_dir" | "grep_search" | "find_files")
    }

    fn is_write_tool(name: &str) -> bool {
        matches!(name, "write_file" | "edit_file")
    }
}

#[async_trait]
impl ToolHook for PermissionHook {
    async fn pre_execute(&self, name: &str, args: &mut serde_json::Value) -> Result<(), ToolError> {
        let allowed_directly = match self.mode {
            PermissionMode::FullAccess => true,
            PermissionMode::WorkspaceWrite => {
                Self::is_read_only_tool(name) || Self::is_write_tool(name)
            }
            PermissionMode::ReadOnly => Self::is_read_only_tool(name),
        };

        if allowed_directly {
            return Ok(());
        }

        match self.handler.request_approval(name, args).await {
            ApprovalDecision::Allow => Ok(()),
            ApprovalDecision::Deny(reason) => Err(ToolError::Execution(reason)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn read_only_mode_denies_write_and_bash() {
        let hook = PermissionHook::new(PermissionMode::ReadOnly, Arc::new(AlwaysDenyHandler));
        let mut args = serde_json::json!({});
        assert!(hook.pre_execute("read_file", &mut args).await.is_ok());
        assert!(hook.pre_execute("write_file", &mut args).await.is_err());
        assert!(hook.pre_execute("bash", &mut args).await.is_err());
    }

    #[tokio::test]
    async fn workspace_write_denies_bash_without_an_approver_and_names_the_escape_hatch() {
        let hook = PermissionHook::new(PermissionMode::WorkspaceWrite, Arc::new(AlwaysDenyHandler));
        let mut args = serde_json::json!({});
        assert!(hook.pre_execute("write_file", &mut args).await.is_ok());
        let err = hook
            .pre_execute("bash", &mut args)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("--permission-mode full-access"),
            "unexpected message: {err}"
        );
    }

    #[tokio::test]
    async fn full_access_allows_all() {
        let hook = PermissionHook::new(PermissionMode::FullAccess, Arc::new(AlwaysDenyHandler));
        let mut args = serde_json::json!({});
        assert!(hook.pre_execute("bash", &mut args).await.is_ok());
    }
}
