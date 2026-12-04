use async_trait::async_trait;
use russh::client;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SshError {
    #[error("SSH connection/protocol error: {0}")]
    Protocol(String),
    #[error("SSH authentication failed for {user}@{host}")]
    AuthFailed { user: String, host: String },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SshTarget {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub key_path: Option<PathBuf>,
    pub remote_workspace: String,
}

impl SshTarget {
    pub fn new(host: impl Into<String>, user: impl Into<String>, remote_workspace: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            port: 22,
            user: user.into(),
            key_path: None,
            remote_workspace: remote_workspace.into(),
        }
    }

    pub fn socket_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteExecOutput {
    pub exit_code: u32,
    pub stdout: String,
    pub stderr: String,
}

#[async_trait]
pub trait RemoteExecutor: Send + Sync {
    async fn exec(&self, target: &SshTarget, command: &str) -> Result<RemoteExecOutput, SshError>;
}

struct ClientHandler;

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

/// Pure-Rust SSH2 executor backed by `russh`.
pub struct RusshExecutor;

#[async_trait]
impl RemoteExecutor for RusshExecutor {
    async fn exec(&self, target: &SshTarget, command: &str) -> Result<RemoteExecOutput, SshError> {
        let config = Arc::new(client::Config::default());
        let mut session = client::connect(config, target.socket_addr(), ClientHandler)
            .await
            .map_err(|e| SshError::Protocol(e.to_string()))?;

        if let Some(key_path) = &target.key_path {
            let key_pair = russh::keys::load_secret_key(key_path, None)
                .map_err(|e| SshError::Protocol(e.to_string()))?;
            let auth_res = session
                .authenticate_publickey(
                    &target.user,
                    russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key_pair), None),
                )
                .await
                .map_err(|e| SshError::Protocol(e.to_string()))?;
            if !auth_res.success() {
                return Err(SshError::AuthFailed {
                    user: target.user.clone(),
                    host: target.host.clone(),
                });
            }
        }

        let mut channel = session
            .channel_open_session()
            .await
            .map_err(|e| SshError::Protocol(e.to_string()))?;

        let wrapped = format!("cd {} && {}", shell_escape(&target.remote_workspace), command);
        channel
            .exec(true, wrapped)
            .await
            .map_err(|e| SshError::Protocol(e.to_string()))?;

        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut exit_code = 0u32;

        while let Some(msg) = channel.wait().await {
            match msg {
                russh::ChannelMsg::Data { data } => stdout.extend_from_slice(&data),
                russh::ChannelMsg::ExtendedData { data, ext: 1 } => {
                    stderr.extend_from_slice(&data)
                }
                russh::ChannelMsg::ExitStatus { exit_status } => exit_code = exit_status,
                _ => {}
            }
        }

        Ok(RemoteExecOutput {
            exit_code,
            stdout: String::from_utf8_lossy(&stdout).to_string(),
            stderr: String::from_utf8_lossy(&stderr).to_string(),
        })
    }
}

fn shell_escape(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_target_formats_socket_addr_and_escapes_workspace() {
        let t = SshTarget::new("dev.example.com", "alice", "/home/alice/my 'repo'");
        assert_eq!(t.socket_addr(), "dev.example.com:22");
        assert_eq!(shell_escape(&t.remote_workspace), "'/home/alice/my '\"'\"'repo'\"'\"''");
    }
}
