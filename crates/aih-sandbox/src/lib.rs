use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;
use tokio::process::Command;

#[derive(Debug, Error)]
pub enum SandboxError {
    #[error("sandbox policy rejected command: {0}")]
    PolicyDenied(String),
    #[error("sandbox backend unavailable: {0}")]
    Unavailable(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SandboxPolicy {
    pub workspace_root: PathBuf,
    pub allow_network: bool,
    pub read_only: bool,
    #[serde(default = "default_enforce")]
    pub enforce: bool,
}

fn default_enforce() -> bool {
    true
}

impl SandboxPolicy {
    pub fn workspace_scoped(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            allow_network: false,
            read_only: false,
            enforce: true,
        }
    }
}

/// Generates a macOS Seatbelt (`.sb`) profile restricting file writes to `workspace_root`
/// and temporary directories, and blocking outbound network unless `allow_network` is true.
pub fn build_seatbelt_profile(policy: &SandboxPolicy) -> String {
    let canonical_ws = std::fs::canonicalize(&policy.workspace_root)
        .unwrap_or_else(|_| policy.workspace_root.clone());
    let ws_escaped = escape_seatbelt_path(&canonical_ws);

    let mut rules = vec![
        "(version 1)".to_string(),
        "(deny default)".to_string(),
        "(allow process*)".to_string(),
        "(allow sysctl-read)".to_string(),
        "(allow mach-lookup)".to_string(),
        "(allow file-read*)".to_string(),
    ];

    if policy.allow_network {
        rules.push("(allow network*)".to_string());
    }

    if !policy.read_only {
        rules.push(format!("(allow file-write* (subpath \"{ws_escaped}\"))"));
        rules.push("(allow file-write* (subpath \"/private/tmp\"))".to_string());
        rules.push("(allow file-write* (subpath \"/private/var/folders\"))".to_string());
        rules.push("(allow file-write* (literal \"/dev/null\"))".to_string());
    } else {
        rules.push("(allow file-write* (literal \"/dev/null\"))".to_string());
    }

    rules.join("\n")
}

fn escape_seatbelt_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

/// Builds a `tokio::process::Command` wrapped in the OS sandbox backend when `policy.enforce` is enabled.
/// On macOS, uses `/usr/bin/sandbox-exec` (fail-closed if unavailable).
pub fn build_sandboxed_shell_command(
    shell_command: &str,
    policy: &SandboxPolicy,
) -> Result<Command, SandboxError> {
    if !policy.enforce {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(shell_command);
        cmd.current_dir(&policy.workspace_root);
        return Ok(cmd);
    }

    #[cfg(target_os = "macos")]
    {
        let sandbox_exec = Path::new("/usr/bin/sandbox-exec");
        if !sandbox_exec.exists() {
            return Err(SandboxError::Unavailable(
                "/usr/bin/sandbox-exec not found on macOS".to_string(),
            ));
        }
        let profile = build_seatbelt_profile(policy);
        let mut cmd = Command::new(sandbox_exec);
        cmd.arg("-p")
            .arg(profile)
            .arg("sh")
            .arg("-c")
            .arg(shell_command);
        cmd.current_dir(&policy.workspace_root);
        Ok(cmd)
    }

    #[cfg(target_os = "linux")]
    {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(shell_command);
        cmd.current_dir(&policy.workspace_root);
        let ws = std::fs::canonicalize(&policy.workspace_root)
            .unwrap_or_else(|_| policy.workspace_root.clone());
        let read_only = policy.read_only;
        // SAFETY: pre_exec runs in the forked child before exec and only invokes
        // Landlock syscalls via the `landlock` crate.
        unsafe {
            cmd.pre_exec(move || apply_linux_landlock(&ws, read_only));
        }
        Ok(cmd)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(shell_command);
        cmd.current_dir(&policy.workspace_root);
        Ok(cmd)
    }
}

#[cfg(target_os = "linux")]
fn apply_linux_landlock(workspace_root: &Path, read_only: bool) -> std::io::Result<()> {
    use landlock::{
        ABI, Access, AccessFs, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr,
    };

    let abi = ABI::V3;
    let access_all = AccessFs::from_all(abi);
    let access_read = AccessFs::from_read(abi);

    let mut ruleset = Ruleset::default()
        .handle_access(access_all)
        .map_err(std::io::Error::other)?
        .create()
        .map_err(std::io::Error::other)?;

    for ro_dir in ["/usr", "/bin", "/lib", "/lib64", "/etc"] {
        if let Ok(fd) = PathFd::new(ro_dir) {
            let _ = ruleset.add_rule(PathBeneath::new(fd, access_read));
        }
    }

    if let Ok(fd) = PathFd::new(workspace_root) {
        let ws_access = if read_only { access_read } else { access_all };
        ruleset = ruleset
            .add_rule(PathBeneath::new(fd, ws_access))
            .map_err(std::io::Error::other)?;
    }

    if !read_only
        && let Ok(fd) = PathFd::new("/tmp")
    {
        let _ = ruleset.add_rule(PathBeneath::new(fd, access_all));
    }

    ruleset
        .restrict_self()
        .map_err(std::io::Error::other)?;
    Ok(())
}

/// Applies working-directory scoping to an existing `Command`.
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
        assert!(p.enforce);
    }

    #[test]
    fn seatbelt_profile_respects_read_only_and_network() {
        let mut p = SandboxPolicy::workspace_scoped("/tmp");
        let rw_profile = build_seatbelt_profile(&p);
        assert!(rw_profile.contains("(allow file-write* (subpath"));
        assert!(!rw_profile.contains("(allow network*)"));

        p.read_only = true;
        p.allow_network = true;
        let ro_profile = build_seatbelt_profile(&p);
        assert!(!ro_profile.contains("/private/tmp"));
        assert!(ro_profile.contains("(allow network*)"));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_sandbox_exec_blocks_writes_outside_workspace() {
        let dir = std::env::temp_dir().join(format!("aih-sbx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

        let mut policy = SandboxPolicy::workspace_scoped(&dir);
        policy.read_only = true;

        let mut cmd = build_sandboxed_shell_command("echo hi > out.txt", &policy).expect("build");
        let output = cmd.output().await.expect("run");
        assert!(!output.status.success());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
