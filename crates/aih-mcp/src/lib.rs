use aih_tools::{Tool, ToolContext, ToolError, ToolOutput, ToolRegistry};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

#[derive(Debug, Error)]
pub enum McpError {
    #[error("MCP I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("MCP JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("MCP JSON-RPC error ({code}): {message}")]
    Rpc { code: i64, message: String },
    #[error("MCP protocol error: {0}")]
    Protocol(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: i64,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
}

impl JsonRpcRequest {
    pub fn new(id: i64, method: impl Into<String>, params: Option<serde_json::Value>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            method: method.into(),
            params,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JsonRpcNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
}

impl JsonRpcNotification {
    pub fn new(method: impl Into<String>, params: Option<serde_json::Value>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            method: method.into(),
            params,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub result: Option<serde_json::Value>,
    #[serde(default)]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    pub fn into_result(self) -> Result<serde_json::Value, McpError> {
        if let Some(err) = self.error {
            return Err(McpError::Rpc {
                code: err.code,
                message: err.message,
            });
        }
        Ok(self.result.unwrap_or(serde_json::Value::Null))
    }
}

fn default_input_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {}
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct McpToolDefinition {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "default_input_schema")]
    pub input_schema: serde_json::Value,
}

impl McpToolDefinition {
    /// Returns a normalized JSON Schema object suitable for `aih_tools::Tool::parameters`.
    pub fn normalized_parameters(&self) -> serde_json::Value {
        match &self.input_schema {
            serde_json::Value::Object(map) if !map.is_empty() => self.input_schema.clone(),
            _ => default_input_schema(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct McpListToolsResult {
    #[serde(default)]
    pub tools: Vec<McpToolDefinition>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct McpContent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub data: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct McpCallResult {
    #[serde(default)]
    pub content: Vec<McpContent>,
    #[serde(default)]
    pub is_error: bool,
}

impl McpCallResult {
    pub fn into_tool_output(self) -> ToolOutput {
        let mut parts = Vec::with_capacity(self.content.len());
        for item in &self.content {
            if let Some(text) = &item.text {
                parts.push(text.clone());
            } else if let Ok(json) = serde_json::to_string(item) {
                parts.push(json);
            }
        }
        let body = parts.join("\n");
        if self.is_error {
            ToolOutput::err(body)
        } else {
            ToolOutput::ok(body)
        }
    }
}

/// Stdio JSON-RPC 2.0 client for Model Context Protocol (MCP) servers.
pub struct McpClient {
    _child: Child,
    stdin: Mutex<ChildStdin>,
    stdout: Mutex<BufReader<ChildStdout>>,
    next_id: AtomicI64,
}

impl McpClient {
    pub async fn spawn(command: &str, args: &[&str]) -> Result<Self, McpError> {
        let mut child = Command::new(command)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| McpError::Protocol("missing child stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| McpError::Protocol("missing child stdout".into()))?;

        Ok(Self {
            _child: child,
            stdin: Mutex::new(stdin),
            stdout: Mutex::new(BufReader::new(stdout)),
            next_id: AtomicI64::new(1),
        })
    }

    pub async fn initialize(&self) -> Result<serde_json::Value, McpError> {
        let params = serde_json::json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": {
                "name": "aih",
                "version": env!("CARGO_PKG_VERSION"),
            }
        });
        let result = self.request("initialize", Some(params)).await?;
        self.notify("notifications/initialized", None).await?;
        Ok(result)
    }

    pub async fn list_tools(&self) -> Result<Vec<McpToolDefinition>, McpError> {
        let result = self.request("tools/list", Some(serde_json::json!({}))).await?;
        let parsed: McpListToolsResult = serde_json::from_value(result)?;
        Ok(parsed.tools)
    }

    pub async fn call_tool(
        &self,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<McpCallResult, McpError> {
        let params = serde_json::json!({
            "name": name,
            "arguments": arguments,
        });
        let result = self.request("tools/call", Some(params)).await?;
        let parsed: McpCallResult = serde_json::from_value(result)?;
        Ok(parsed)
    }

    pub async fn notify(
        &self,
        method: &str,
        params: Option<serde_json::Value>,
    ) -> Result<(), McpError> {
        let notif = JsonRpcNotification::new(method, params);
        let mut line = serde_json::to_string(&notif)?;
        line.push('\n');

        let mut stdin = self.stdin.lock().await;
        stdin.write_all(line.as_bytes()).await?;
        stdin.flush().await?;
        Ok(())
    }

    pub async fn request(
        &self,
        method: &str,
        params: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, McpError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let req = JsonRpcRequest::new(id, method, params);
        let mut line = serde_json::to_string(&req)?;
        line.push('\n');

        {
            let mut stdin = self.stdin.lock().await;
            stdin.write_all(line.as_bytes()).await?;
            stdin.flush().await?;
        }

        let mut stdout = self.stdout.lock().await;
        let mut buf = String::new();
        loop {
            buf.clear();
            let n = stdout.read_line(&mut buf).await?;
            if n == 0 {
                return Err(McpError::Protocol("MCP server closed stdout".into()));
            }
            let trimmed = buf.trim();
            if trimmed.is_empty() {
                continue;
            }
            let resp: JsonRpcResponse = serde_json::from_str(trimmed)?;
            if resp.id == Some(id) {
                return resp.into_result();
            }
        }
    }
}

/// Bridges a discovered MCP server tool into `aih_tools::Tool`.
pub struct McpBridgeTool {
    client: Arc<McpClient>,
    mcp_name: String,
    name: &'static str,
    description: &'static str,
    parameters: serde_json::Value,
}

impl McpBridgeTool {
    pub fn new(client: Arc<McpClient>, def: McpToolDefinition) -> Self {
        let parameters = def.normalized_parameters();
        let mcp_name = def.name.clone();
        let name: &'static str = Box::leak(def.name.into_boxed_str());
        let description: &'static str =
            Box::leak(def.description.unwrap_or_default().into_boxed_str());
        Self {
            client,
            mcp_name,
            name,
            description,
            parameters,
        }
    }
}

#[async_trait]
impl Tool for McpBridgeTool {
    fn name(&self) -> &'static str {
        self.name
    }

    fn description(&self) -> &'static str {
        self.description
    }

    fn parameters(&self) -> serde_json::Value {
        self.parameters.clone()
    }

    async fn execute(
        &self,
        _ctx: &ToolContext,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        let result = self
            .client
            .call_tool(&self.mcp_name, args)
            .await
            .map_err(|e| ToolError::Execution(e.to_string()))?;
        Ok(result.into_tool_output())
    }
}

/// Discovers tools from an initialized `McpClient` and registers them into `ToolRegistry`.
pub async fn register_mcp_tools(
    client: Arc<McpClient>,
    registry: &mut ToolRegistry,
) -> Result<usize, McpError> {
    let defs = client.list_tools().await?;
    let count = defs.len();
    for def in defs {
        registry.register(Arc::new(McpBridgeTool::new(Arc::clone(&client), def)));
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_and_parses_json_rpc_request() {
        let req = JsonRpcRequest::new(
            42,
            "tools/call",
            Some(serde_json::json!({
                "name": "echo",
                "arguments": { "text": "hello" }
            })),
        );
        let json = serde_json::to_string(&req).unwrap();
        let parsed: JsonRpcRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, req);
        assert_eq!(parsed.jsonrpc, "2.0");
        assert_eq!(parsed.id, 42);
        assert_eq!(parsed.method, "tools/call");
    }

    #[test]
    fn parses_json_rpc_success_and_error_responses() {
        let ok_raw = r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[]}}"#;
        let ok_resp: JsonRpcResponse = serde_json::from_str(ok_raw).unwrap();
        assert_eq!(ok_resp.id, Some(1));
        let val = ok_resp.into_result().unwrap();
        assert_eq!(val["tools"], serde_json::json!([]));

        let err_raw = r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"Method not found"}}"#;
        let err_resp: JsonRpcResponse = serde_json::from_str(err_raw).unwrap();
        match err_resp.into_result().unwrap_err() {
            McpError::Rpc { code, message } => {
                assert_eq!(code, -32601);
                assert_eq!(message, "Method not found");
            }
            other => panic!("unexpected error variant: {other:?}"),
        }
    }

    #[test]
    fn converts_mcp_tool_definition_schema() {
        let raw = r#"{
            "name": "search_docs",
            "description": "Search documentation",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" }
                },
                "required": ["query"]
            }
        }"#;
        let def: McpToolDefinition = serde_json::from_str(raw).unwrap();
        assert_eq!(def.name, "search_docs");
        assert_eq!(def.description.as_deref(), Some("Search documentation"));
        let params = def.normalized_parameters();
        assert_eq!(params["type"], "object");
        assert_eq!(params["properties"]["query"]["type"], "string");
        assert_eq!(params["required"], serde_json::json!(["query"]));

        let minimal: McpToolDefinition =
            serde_json::from_str(r#"{"name":"ping"}"#).unwrap();
        assert_eq!(
            minimal.normalized_parameters(),
            serde_json::json!({"type": "object", "properties": {}})
        );
    }

    #[test]
    fn converts_mcp_call_result_to_tool_output() {
        let ok = McpCallResult {
            content: vec![
                McpContent {
                    kind: "text".into(),
                    text: Some("line 1".into()),
                    data: None,
                    mime_type: None,
                },
                McpContent {
                    kind: "text".into(),
                    text: Some("line 2".into()),
                    data: None,
                    mime_type: None,
                },
            ],
            is_error: false,
        };
        let out = ok.into_tool_output();
        assert!(!out.is_error);
        assert_eq!(out.content, "line 1\nline 2");

        let err = McpCallResult {
            content: vec![McpContent {
                kind: "text".into(),
                text: Some("boom".into()),
                data: None,
                mime_type: None,
            }],
            is_error: true,
        };
        let err_out = err.into_tool_output();
        assert!(err_out.is_error);
        assert_eq!(err_out.content, "boom");
    }
}
