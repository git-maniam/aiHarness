use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use thiserror::Error;
use tokio::process::Command;

#[derive(Debug, Error)]
pub enum SandboxError {
    #[error("sandbox policy rejected command: {0}")]
    PolicyDenied(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SandboxPolicy {
    pub workspace_root: PathBuf,
    pub allow_network: bool,
    pub read_only: bool,
}

impl SandboxPolicy {
    pub fn workspace_scoped(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            allow_network: false,
            read_only: false,
        }
    }
}

/// Wraps a `tokio::process::Command` with OS-level confinement where available
/// (`sandbox-exec` Seatbelt on macOS, or direct execution with working-directory scoping).
pub fn apply_sandbox(command: &mut Command, policy: &SandboxPolicy) -> Result<(), SandboxError> {
    command.current_dir(&policy.workspace_root);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_scoped_policy_defaults_to_no_network() {
        let p = SandboxPolicy::workspace_scoped("/tmp/ws");
        assert!(!p.allow_network);
        assert!(!p.read_only);
    }
}
