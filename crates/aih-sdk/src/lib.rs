use aih_core::{AgentError, AgentLoop};
use aih_session::{SessionError, SessionId, SessionSummary};
use aih_tools::ToolContext;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use thiserror::Error;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

pub const JSONRPC_VERSION: &str = "2.0";
pub const ACP_PROTOCOL_VERSION: &str = "1.0";

#[derive(Debug, Error)]
pub enum SdkError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("session error: {0}")]
    Session(#[from] SessionError),
    #[error("agent error: {0}")]
    Agent(#[from] AgentError),
    #[error("unknown method: {0}")]
    MethodNotFound(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AcpMethod {
    #[serde(rename = "initialize")]
    Initialize,
    #[serde(rename = "session.create")]
    SessionCreate,
    #[serde(rename = "session.list")]
    SessionList,
    #[serde(rename = "turn.run")]
    TurnRun,
}

impl AcpMethod {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Initialize => "initialize",
            Self::SessionCreate => "session.create",
            Self::SessionList => "session.list",
            Self::TurnRun => "turn.run",
        }
    }

    pub fn parse(method: &str) -> Option<Self> {
        match method {
            "initialize" => Some(Self::Initialize),
            "session.create" => Some(Self::SessionCreate),
            "session.list" => Some(Self::SessionList),
            "turn.run" => Some(Self::TurnRun),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Option<serde_json::Value>,
    pub method: String,
    #[serde(default)]
    pub params: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    pub fn ok(id: serde_json::Value, result: serde_json::Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: serde_json::Value, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InitializeParams {
    #[serde(default)]
    pub client_name: Option<String>,
    #[serde(default)]
    pub client_version: Option<String>,
    #[serde(default)]
    pub protocol_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InitializeResult {
    pub server_name: String,
    pub server_version: String,
    pub protocol_version: String,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionCreateParams {
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionCreateResult {
    pub session_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionListParams {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionListResult {
    pub sessions: Vec<SessionSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnRunParams {
    pub session_id: String,
    pub prompt: String,
    #[serde(default)]
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TurnRunResult {
    pub session_id: String,
    pub output: String,
}

pub struct SdkDispatcher {
    agent: Arc<AgentLoop>,
    default_workspace: PathBuf,
}

impl SdkDispatcher {
    pub fn new(agent: Arc<AgentLoop>, default_workspace: impl Into<PathBuf>) -> Self {
        Self {
            agent,
            default_workspace: default_workspace.into(),
        }
    }

    pub async fn dispatch(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        let id = req.id.clone().unwrap_or(serde_json::Value::Null);
        if req.jsonrpc != JSONRPC_VERSION {
            return JsonRpcResponse::err(id, -32600, "Invalid Request: jsonrpc must be \"2.0\"");
        }

        let Some(method) = AcpMethod::parse(&req.method) else {
            return JsonRpcResponse::err(
                id,
                -32601,
                format!("Method not found: {}", req.method),
            );
        };

        let params = req.params.unwrap_or_else(|| serde_json::json!({}));

        match method {
            AcpMethod::Initialize => {
                let _parsed: InitializeParams = match serde_json::from_value(params) {
                    Ok(p) => p,
                    Err(e) => return JsonRpcResponse::err(id, -32602, format!("Invalid params: {e}")),
                };
                let result = InitializeResult {
                    server_name: "aiHarness".to_string(),
                    server_version: env!("CARGO_PKG_VERSION").to_string(),
                    protocol_version: ACP_PROTOCOL_VERSION.to_string(),
                    capabilities: vec![
                        AcpMethod::Initialize.as_str().to_string(),
                        AcpMethod::SessionCreate.as_str().to_string(),
                        AcpMethod::SessionList.as_str().to_string(),
                        AcpMethod::TurnRun.as_str().to_string(),
                    ],
                };
                match serde_json::to_value(result) {
                    Ok(val) => JsonRpcResponse::ok(id, val),
                    Err(e) => JsonRpcResponse::err(id, -32603, e.to_string()),
                }
            }
            AcpMethod::SessionCreate => {
                let parsed: SessionCreateParams = match serde_json::from_value(params) {
                    Ok(p) => p,
                    Err(e) => return JsonRpcResponse::err(id, -32602, format!("Invalid params: {e}")),
                };
                let workspace = parsed
                    .workspace
                    .unwrap_or_else(|| self.default_workspace.to_string_lossy().into_owned());
                match self.agent.store.create(workspace, parsed.title) {
                    Ok(session_id) => {
                        let res = SessionCreateResult {
                            session_id: session_id.0,
                        };
                        match serde_json::to_value(res) {
                            Ok(val) => JsonRpcResponse::ok(id, val),
                            Err(e) => JsonRpcResponse::err(id, -32603, e.to_string()),
                        }
                    }
                    Err(e) => JsonRpcResponse::err(id, -32603, e.to_string()),
                }
            }
            AcpMethod::SessionList => {
                let _parsed: SessionListParams = match serde_json::from_value(params) {
                    Ok(p) => p,
                    Err(e) => return JsonRpcResponse::err(id, -32602, format!("Invalid params: {e}")),
                };
                match self.agent.store.list() {
                    Ok(sessions) => {
                        let res = SessionListResult { sessions };
                        match serde_json::to_value(res) {
                            Ok(val) => JsonRpcResponse::ok(id, val),
                            Err(e) => JsonRpcResponse::err(id, -32603, e.to_string()),
                        }
                    }
                    Err(e) => JsonRpcResponse::err(id, -32603, e.to_string()),
                }
            }
            AcpMethod::TurnRun => {
                let parsed: TurnRunParams = match serde_json::from_value(params) {
                    Ok(p) => p,
                    Err(e) => return JsonRpcResponse::err(id, -32602, format!("Invalid params: {e}")),
                };
                let workspace = parsed
                    .workspace
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.default_workspace.clone());
                let tool_ctx = ToolContext::new(workspace);
                let session_id = SessionId(parsed.session_id);
                match self
                    .agent
                    .run_turn(&session_id, &tool_ctx, parsed.prompt, CancellationToken::new())
                    .await
                {
                    Ok(output) => {
                        let res = TurnRunResult {
                            session_id: session_id.0,
                            output,
                        };
                        match serde_json::to_value(res) {
                            Ok(val) => JsonRpcResponse::ok(id, val),
                            Err(e) => JsonRpcResponse::err(id, -32603, e.to_string()),
                        }
                    }
                    Err(e) => JsonRpcResponse::err(id, -32603, e.to_string()),
                }
            }
        }
    }

    /// Handles a single newline-delimited JSON-RPC 2.0 request line.
    /// Returns `None` for empty/whitespace-only lines or notifications without an `id`.
    pub async fn handle_line(&self, line: &str) -> Option<String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }

        let req: JsonRpcRequest = match serde_json::from_str(trimmed) {
            Ok(req) => req,
            Err(e) => {
                let resp = JsonRpcResponse::err(
                    serde_json::Value::Null,
                    -32700,
                    format!("Parse error: {e}"),
                );
                return serde_json::to_string(&resp).ok();
            }
        };

        let is_notification = req.id.is_none();
        let resp = self.dispatch(req).await;
        if is_notification {
            None
        } else {
            serde_json::to_string(&resp).ok()
        }
    }

    /// Processes newline-delimited JSON-RPC 2.0 messages from `reader` and writes responses to `writer`.
    pub async fn serve_reader_writer<R, W>(
        &self,
        reader: R,
        mut writer: W,
    ) -> Result<(), SdkError>
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let mut lines = reader.lines();
        while let Some(line) = lines.next_line().await? {
            if let Some(resp_line) = self.handle_line(&line).await {
                writer.write_all(resp_line.as_bytes()).await?;
                writer.write_all(b"\n").await?;
                writer.flush().await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aih_llm::{MockLlmProvider, StreamChunk};
    use aih_session::SessionStore;
    use aih_tools::ToolRegistry;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        std::env::temp_dir().join(format!("aih-sdk-test-{nanos}-{name}"))
    }

    fn build_dispatcher(dir: &PathBuf, responses: Vec<Vec<StreamChunk>>) -> SdkDispatcher {
        let store = Arc::new(SessionStore::open(dir).expect("open store"));
        let llm = Arc::new(MockLlmProvider::new(responses));
        let agent = Arc::new(AgentLoop::new(
            store,
            llm,
            Arc::new(ToolRegistry::with_builtins()),
            "mock-model",
            4,
        ));
        SdkDispatcher::new(agent, dir)
    }

    #[tokio::test]
    async fn acp_jsonrpc_lifecycle_initialize_create_list_and_turn_run() {
        let dir = temp_dir("lifecycle");
        let dispatcher = build_dispatcher(
            &dir,
            vec![vec![
                StreamChunk::TextDelta("Hello from SDK".into()),
                StreamChunk::Done,
            ]],
        );

        // 1. initialize
        let init_line = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"client_name":"test"}}"#;
        let init_resp: JsonRpcResponse = serde_json::from_str(
            &dispatcher
                .handle_line(init_line)
                .await
                .expect("init response"),
        )
        .expect("parse init response");
        assert!(init_resp.error.is_none());
        let init_res: InitializeResult =
            serde_json::from_value(init_resp.result.expect("result")).expect("init result");
        assert_eq!(init_res.server_name, "aiHarness");
        assert_eq!(init_res.protocol_version, ACP_PROTOCOL_VERSION);

        // 2. session.create
        let create_line = r#"{"jsonrpc":"2.0","id":2,"method":"session.create","params":{"title":"SDK Session"}}"#;
        let create_resp: JsonRpcResponse = serde_json::from_str(
            &dispatcher
                .handle_line(create_line)
                .await
                .expect("create response"),
        )
        .expect("parse create response");
        assert!(create_resp.error.is_none());
        let create_res: SessionCreateResult =
            serde_json::from_value(create_resp.result.expect("result")).expect("create result");
        assert!(!create_res.session_id.is_empty());

        // 3. session.list
        let list_line = r#"{"jsonrpc":"2.0","id":3,"method":"session.list","params":{}}"#;
        let list_resp: JsonRpcResponse = serde_json::from_str(
            &dispatcher
                .handle_line(list_line)
                .await
                .expect("list response"),
        )
        .expect("parse list response");
        assert!(list_resp.error.is_none());
        let list_res: SessionListResult =
            serde_json::from_value(list_resp.result.expect("result")).expect("list result");
        assert_eq!(list_res.sessions.len(), 1);
        assert_eq!(list_res.sessions[0].id, create_res.session_id);

        // 4. turn.run
        let turn_line = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "turn.run",
            "params": {
                "session_id": create_res.session_id,
                "prompt": "Say hello"
            }
        })
        .to_string();
        let turn_resp: JsonRpcResponse = serde_json::from_str(
            &dispatcher
                .handle_line(&turn_line)
                .await
                .expect("turn response"),
        )
        .expect("parse turn response");
        assert!(turn_resp.error.is_none());
        let turn_res: TurnRunResult =
            serde_json::from_value(turn_resp.result.expect("result")).expect("turn result");
        assert_eq!(turn_res.output, "Hello from SDK");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn serve_reader_writer_handles_newline_delimited_requests_and_errors() {
        let dir = temp_dir("stream");
        let dispatcher = build_dispatcher(&dir, vec![]);

        let input = concat!(
            r#"{"jsonrpc":"2.0","id":"a","method":"initialize"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":"b","method":"unknown.method"}"#,
            "\n",
            "not-json\n",
        );
        let mut output = Vec::new();
        dispatcher
            .serve_reader_writer(std::io::Cursor::new(input.as_bytes()), &mut output)
            .await
            .expect("serve");

        let out_str = String::from_utf8(output).expect("utf8");
        let lines: Vec<&str> = out_str.lines().collect();
        assert_eq!(lines.len(), 3);

        let r1: JsonRpcResponse = serde_json::from_str(lines[0]).expect("r1");
        assert!(r1.error.is_none());

        let r2: JsonRpcResponse = serde_json::from_str(lines[1]).expect("r2");
        assert_eq!(r2.error.expect("err2").code, -32601);

        let r3: JsonRpcResponse = serde_json::from_str(lines[2]).expect("r3");
        assert_eq!(r3.error.expect("err3").code, -32700);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
