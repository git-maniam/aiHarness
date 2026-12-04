use lsp_types::{ClientCapabilities, InitializeParams};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

#[derive(Debug, Error)]
pub enum LspError {
    #[error("LSP I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("LSP JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("LSP protocol error: {0}")]
    Protocol(String),
}

#[derive(Debug, Serialize, Deserialize)]
struct JsonRpcRequest<'a> {
    jsonrpc: &'static str,
    id: i64,
    method: &'a str,
    params: serde_json::Value,
}

/// Generic stdio Language Server Protocol client using `Content-Length` framing.
pub struct LspClient {
    _child: Child,
    stdin: Mutex<ChildStdin>,
    stdout: Mutex<BufReader<ChildStdout>>,
    next_id: AtomicI64,
}

impl LspClient {
    pub async fn spawn(command: &str, args: &[&str], workspace_root: &Path) -> Result<Self, LspError> {
        let mut child = Command::new(command)
            .args(args)
            .current_dir(workspace_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| LspError::Protocol("missing child stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| LspError::Protocol("missing child stdout".into()))?;

        Ok(Self {
            _child: child,
            stdin: Mutex::new(stdin),
            stdout: Mutex::new(BufReader::new(stdout)),
            next_id: AtomicI64::new(1),
        })
    }

    pub async fn initialize(&self) -> Result<serde_json::Value, LspError> {
        let params = InitializeParams {
            capabilities: ClientCapabilities::default(),
            ..Default::default()
        };
        self.request("initialize", serde_json::to_value(params)?).await
    }

    pub async fn request(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, LspError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let payload = serde_json::to_string(&JsonRpcRequest {
            jsonrpc: "2.0",
            id,
            method,
            params,
        })?;
        let frame = encode_lsp_frame(&payload);

        {
            let mut stdin = self.stdin.lock().await;
            stdin.write_all(frame.as_bytes()).await?;
            stdin.flush().await?;
        }

        let mut stdout = self.stdout.lock().await;
        loop {
            let msg = read_lsp_frame(&mut *stdout).await?;
            if msg.get("id").and_then(|v| v.as_i64()) == Some(id) {
                return Ok(msg);
            }
        }
    }
}

pub fn encode_lsp_frame(body: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{}", body.len(), body)
}

pub async fn read_lsp_frame<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
) -> Result<serde_json::Value, LspError> {
    let mut content_length: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            return Err(LspError::Protocol("unexpected EOF reading LSP headers".into()));
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some(len_str) = trimmed.strip_prefix("Content-Length:") {
            content_length = len_str.trim().parse::<usize>().ok();
        }
    }

    let len = content_length
        .ok_or_else(|| LspError::Protocol("missing Content-Length header".into()))?;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[tokio::test]
    async fn lsp_frame_roundtrip() {
        let body = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
        let framed = encode_lsp_frame(body);
        let mut cursor = BufReader::new(Cursor::new(framed.into_bytes()));
        let parsed = read_lsp_frame(&mut cursor).await.expect("read frame");
        assert_eq!(parsed["id"], 1);
        assert_eq!(parsed["result"]["ok"], true);
    }
}
