use aih_config::{ModelConfig, ProviderKind};
use aih_session::{MessageRole, ProjectedMessage, ToolCallRecord};
use async_trait::async_trait;
use eventsource_stream::Eventsource;
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("API error ({status}): {body}")]
    Api { status: u16, body: String },
    #[error("stream parse error: {0}")]
    Stream(String),
    #[error("missing API key in environment variable {0}")]
    MissingApiKey(String),
    #[error("LLM provider unavailable: {0}")]
    Unavailable(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct LlmRequest {
    pub model: String,
    pub messages: Vec<ProjectedMessage>,
    pub tools: Vec<ToolSchema>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamChunk {
    TextDelta(String),
    ToolCallDelta {
        index: usize,
        id: Option<String>,
        name: Option<String>,
        arguments_delta: String,
    },
    Done,
}

pub type LlmStream = Pin<Box<dyn Stream<Item = Result<StreamChunk, LlmError>> + Send>>;

#[async_trait]
pub trait LlmProvider: Send + Sync {
    async fn stream(&self, request: LlmRequest) -> Result<LlmStream, LlmError>;
}

/// Builds the concrete `LlmProvider` from `ModelConfig` and an optional resolved API key.
/// Local providers (`Ollama`, `Lmstudio`) work without an API key.
pub fn build_provider(
    config: &ModelConfig,
    api_key: Option<String>,
) -> Result<Arc<dyn LlmProvider>, LlmError> {
    if config.provider.requires_api_key() && api_key.is_none() {
        return Err(LlmError::MissingApiKey(
            config
                .api_key_env
                .clone()
                .unwrap_or_else(|| "AIH_API_KEY".to_string()),
        ));
    }

    match config.provider {
        ProviderKind::OpenaiCompatible | ProviderKind::Lmstudio => Ok(Arc::new(
            OpenAiCompatibleProvider::new(&config.base_url, api_key),
        )),
        ProviderKind::Ollama => Ok(Arc::new(OllamaProvider::new(&config.base_url))),
        ProviderKind::Anthropic => Ok(Arc::new(AnthropicProvider::new(
            &config.base_url,
            api_key.unwrap_or_default(),
        ))),
        ProviderKind::Gemini => Ok(Arc::new(GeminiProvider::new(
            &config.base_url,
            api_key.unwrap_or_default(),
        ))),
    }
}

/// Discovers available models from local or remote endpoints (`Ollama /api/tags`, `OpenAI/LM Studio /models`).
pub async fn discover_models(
    config: &ModelConfig,
    api_key: Option<&str>,
) -> Result<Vec<String>, LlmError> {
    let client = reqwest::Client::new();
    let base = config.base_url.trim_end_matches('/');

    match config.provider {
        ProviderKind::Ollama => {
            #[derive(Deserialize)]
            struct OllamaTags {
                models: Vec<OllamaTag>,
            }
            #[derive(Deserialize)]
            struct OllamaTag {
                name: String,
            }
            let resp = client.get(format!("{base}/api/tags")).send().await?;
            let status = resp.status();
            if !status.is_success() {
                return Err(LlmError::Api {
                    status: status.as_u16(),
                    body: resp.text().await.unwrap_or_default(),
                });
            }
            let tags: OllamaTags = resp.json().await?;
            Ok(tags.models.into_iter().map(|m| m.name).collect())
        }
        ProviderKind::Lmstudio | ProviderKind::OpenaiCompatible => {
            #[derive(Deserialize)]
            struct ModelsList {
                data: Vec<ModelEntry>,
            }
            #[derive(Deserialize)]
            struct ModelEntry {
                id: String,
            }
            let mut req = client.get(format!("{base}/models"));
            if let Some(key) = api_key {
                req = req.bearer_auth(key);
            }
            let resp = req.send().await?;
            let status = resp.status();
            if !status.is_success() {
                return Err(LlmError::Api {
                    status: status.as_u16(),
                    body: resp.text().await.unwrap_or_default(),
                });
            }
            let list: ModelsList = resp.json().await?;
            Ok(list.data.into_iter().map(|m| m.id).collect())
        }
        ProviderKind::Anthropic | ProviderKind::Gemini => Ok(vec![config.model.clone()]),
    }
}

/// Collects a `LlmStream` into a complete text response and `Vec<ToolCallRecord>`,
/// invoking `on_text` for each incremental text delta.
pub async fn collect_stream<F>(
    mut stream: LlmStream,
    mut on_text: F,
) -> Result<(String, Vec<ToolCallRecord>), LlmError>
where
    F: FnMut(&str) + Send,
{
    let mut text = String::new();
    let mut calls: BTreeMap<usize, (String, String, String)> = BTreeMap::new();

    while let Some(item) = stream.next().await {
        match item? {
            StreamChunk::TextDelta(delta) => {
                on_text(&delta);
                text.push_str(&delta);
            }
            StreamChunk::ToolCallDelta {
                index,
                id,
                name,
                arguments_delta,
            } => {
                let entry = calls.entry(index).or_default();
                if let Some(id_val) = id
                    && !id_val.is_empty()
                {
                    entry.0 = id_val;
                }
                if let Some(name_val) = name
                    && !name_val.is_empty()
                {
                    entry.1 = name_val;
                }
                entry.2.push_str(&arguments_delta);
            }
            StreamChunk::Done => break,
        }
    }

    let tool_calls = calls
        .into_values()
        .enumerate()
        .map(|(idx, (id, name, arguments_json))| ToolCallRecord {
            id: if id.is_empty() {
                format!("call_{idx}")
            } else {
                id
            },
            name,
            arguments_json,
        })
        .collect();

    Ok((text, tool_calls))
}

// ============================================================================
// OpenAI-compatible (DeepSeek, OpenAI, OpenRouter, LM Studio, vLLM)
// ============================================================================

pub struct OpenAiCompatibleProvider {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
}

impl OpenAiCompatibleProvider {
    pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
        }
    }
}

#[derive(Serialize)]
struct ChatCompletionPayload {
    model: String,
    messages: Vec<serde_json::Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<serde_json::Value>,
    stream: bool,
}

#[derive(Deserialize)]
struct SseResponseChunk {
    choices: Vec<SseChoice>,
}

#[derive(Deserialize)]
struct SseChoice {
    delta: SseDelta,
}

#[derive(Deserialize)]
struct SseDelta {
    content: Option<String>,
    tool_calls: Option<Vec<SseToolCall>>,
}

#[derive(Deserialize)]
struct SseToolCall {
    index: usize,
    id: Option<String>,
    function: Option<SseFunctionDelta>,
}

#[derive(Deserialize)]
struct SseFunctionDelta {
    name: Option<String>,
    arguments: Option<String>,
}

fn to_openai_message(msg: &ProjectedMessage) -> serde_json::Value {
    match msg.role {
        MessageRole::System => serde_json::json!({
            "role": "system",
            "content": msg.content,
        }),
        MessageRole::User => serde_json::json!({
            "role": "user",
            "content": msg.content,
        }),
        MessageRole::Assistant => {
            if msg.tool_calls.is_empty() {
                serde_json::json!({
                    "role": "assistant",
                    "content": msg.content,
                })
            } else {
                let calls: Vec<_> = msg
                    .tool_calls
                    .iter()
                    .map(|c| {
                        serde_json::json!({
                            "id": c.id,
                            "type": "function",
                            "function": {
                                "name": c.name,
                                "arguments": c.arguments_json,
                            }
                        })
                    })
                    .collect();
                serde_json::json!({
                    "role": "assistant",
                    "content": msg.content,
                    "tool_calls": calls,
                })
            }
        }
        MessageRole::Tool => serde_json::json!({
            "role": "tool",
            "tool_call_id": msg.tool_call_id,
            "content": msg.content,
        }),
    }
}

#[async_trait]
impl LlmProvider for OpenAiCompatibleProvider {
    async fn stream(&self, request: LlmRequest) -> Result<LlmStream, LlmError> {
        let url = format!("{}/chat/completions", self.base_url);
        let tools = request
            .tools
            .iter()
            .map(|t| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                })
            })
            .collect();

        let payload = ChatCompletionPayload {
            model: request.model,
            messages: request.messages.iter().map(to_openai_message).collect(),
            tools,
            stream: true,
        };

        let mut req = self.client.post(&url).json(&payload);
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(LlmError::Api {
                status: status.as_u16(),
                body,
            });
        }

        let byte_stream = resp.bytes_stream().eventsource();
        let mapped = byte_stream.flat_map(|event_res| {
            let items: Vec<Result<StreamChunk, LlmError>> = match event_res {
                Err(e) => vec![Err(LlmError::Stream(e.to_string()))],
                Ok(ev) => {
                    if ev.data.trim() == "[DONE]" {
                        vec![Ok(StreamChunk::Done)]
                    } else {
                        match serde_json::from_str::<SseResponseChunk>(&ev.data) {
                            Err(e) => vec![Err(LlmError::Stream(e.to_string()))],
                            Ok(parsed) => {
                                let mut out = Vec::new();
                                for choice in parsed.choices {
                                    if let Some(content) = choice.delta.content
                                        && !content.is_empty()
                                    {
                                        out.push(Ok(StreamChunk::TextDelta(content)));
                                    }
                                    if let Some(tcs) = choice.delta.tool_calls {
                                        for tc in tcs {
                                            let (name, args) = match tc.function {
                                                Some(f) => (f.name, f.arguments.unwrap_or_default()),
                                                None => (None, String::new()),
                                            };
                                            out.push(Ok(StreamChunk::ToolCallDelta {
                                                index: tc.index,
                                                id: tc.id,
                                                name,
                                                arguments_delta: args,
                                            }));
                                        }
                                    }
                                }
                                out
                            }
                        }
                    }
                }
            };
            futures::stream::iter(items)
        });

        Ok(Box::pin(mapped))
    }
}

// ============================================================================
// Ollama Native (/api/chat NDJSON streaming)
// ============================================================================

pub struct OllamaProvider {
    client: reqwest::Client,
    base_url: String,
}

impl OllamaProvider {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
        }
    }
}

#[derive(Deserialize)]
struct OllamaChatLine {
    message: Option<OllamaMessage>,
    #[serde(default)]
    done: bool,
}

#[derive(Deserialize)]
struct OllamaMessage {
    #[serde(default)]
    content: String,
    #[serde(default)]
    tool_calls: Vec<OllamaToolCall>,
}

#[derive(Deserialize)]
struct OllamaToolCall {
    function: OllamaToolFunction,
}

#[derive(Deserialize)]
struct OllamaToolFunction {
    name: String,
    arguments: serde_json::Value,
}

pub fn parse_ollama_ndjson_line(line: &str) -> Result<Vec<StreamChunk>, LlmError> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let parsed: OllamaChatLine =
        serde_json::from_str(trimmed).map_err(|e| LlmError::Stream(e.to_string()))?;
    let mut out = Vec::new();
    if let Some(msg) = parsed.message {
        if !msg.content.is_empty() {
            out.push(StreamChunk::TextDelta(msg.content));
        }
        for (idx, tc) in msg.tool_calls.into_iter().enumerate() {
            out.push(StreamChunk::ToolCallDelta {
                index: idx,
                id: Some(format!("ollama_call_{idx}")),
                name: Some(tc.function.name),
                arguments_delta: tc.function.arguments.to_string(),
            });
        }
    }
    if parsed.done {
        out.push(StreamChunk::Done);
    }
    Ok(out)
}

#[async_trait]
impl LlmProvider for OllamaProvider {
    async fn stream(&self, request: LlmRequest) -> Result<LlmStream, LlmError> {
        let url = format!("{}/api/chat", self.base_url);
        let tools: Vec<_> = request
            .tools
            .iter()
            .map(|t| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                })
            })
            .collect();

        let messages: Vec<_> = request
            .messages
            .iter()
            .map(|m| {
                let role = match m.role {
                    MessageRole::System => "system",
                    MessageRole::User => "user",
                    MessageRole::Assistant => "assistant",
                    MessageRole::Tool => "tool",
                };
                serde_json::json!({
                    "role": role,
                    "content": m.content,
                })
            })
            .collect();

        let payload = serde_json::json!({
            "model": request.model,
            "messages": messages,
            "tools": tools,
            "stream": true,
        });

        let resp = self.client.post(&url).json(&payload).send().await?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(LlmError::Api {
                status: status.as_u16(),
                body,
            });
        }

        let buf = Mutex::new(String::new());
        let mapped = resp.bytes_stream().flat_map(move |chunk_res| {
            let items: Vec<Result<StreamChunk, LlmError>> = match chunk_res {
                Err(e) => vec![Err(LlmError::Http(e))],
                Ok(bytes) => {
                    let mut guard = buf.lock().expect("ollama buffer lock");
                    guard.push_str(&String::from_utf8_lossy(&bytes));
                    let mut out = Vec::new();
                    while let Some(pos) = guard.find('\n') {
                        let line = guard[..pos].to_string();
                        guard.drain(..=pos);
                        match parse_ollama_ndjson_line(&line) {
                            Ok(chunks) => out.extend(chunks.into_iter().map(Ok)),
                            Err(e) => out.push(Err(e)),
                        }
                    }
                    out
                }
            };
            futures::stream::iter(items)
        });

        Ok(Box::pin(mapped))
    }
}

// ============================================================================
// Anthropic Messages API (/v1/messages SSE)
// ============================================================================

pub struct AnthropicProvider {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
}

impl AnthropicProvider {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: api_key.into(),
        }
    }
}

#[derive(Deserialize)]
struct AnthropicEvent {
    #[serde(rename = "type")]
    kind: String,
    index: Option<usize>,
    content_block: Option<AnthropicContentBlock>,
    delta: Option<AnthropicDelta>,
}

#[derive(Deserialize)]
struct AnthropicContentBlock {
    #[serde(rename = "type")]
    kind: String,
    id: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct AnthropicDelta {
    #[serde(rename = "type")]
    kind: String,
    text: Option<String>,
    partial_json: Option<String>,
}

#[async_trait]
impl LlmProvider for AnthropicProvider {
    async fn stream(&self, request: LlmRequest) -> Result<LlmStream, LlmError> {
        let url = format!("{}/v1/messages", self.base_url);
        let mut system_parts = Vec::new();
        let mut messages = Vec::new();

        for msg in &request.messages {
            match msg.role {
                MessageRole::System => system_parts.push(msg.content.clone()),
                MessageRole::User => messages.push(serde_json::json!({
                    "role": "user",
                    "content": msg.content,
                })),
                MessageRole::Assistant => messages.push(serde_json::json!({
                    "role": "assistant",
                    "content": msg.content,
                })),
                MessageRole::Tool => messages.push(serde_json::json!({
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": msg.tool_call_id,
                        "content": msg.content,
                    }]
                })),
            }
        }

        let tools: Vec<_> = request
            .tools
            .iter()
            .map(|t| {
                serde_json::json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.parameters,
                })
            })
            .collect();

        let mut payload = serde_json::json!({
            "model": request.model,
            "max_tokens": 4096,
            "messages": messages,
            "stream": true,
        });
        if !system_parts.is_empty() {
            payload["system"] = serde_json::Value::String(system_parts.join("\n\n"));
        }
        if !tools.is_empty() {
            payload["tools"] = serde_json::Value::Array(tools);
        }

        let resp = self
            .client
            .post(&url)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .json(&payload)
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(LlmError::Api {
                status: status.as_u16(),
                body,
            });
        }

        let mapped = resp.bytes_stream().eventsource().flat_map(|ev_res| {
            let items: Vec<Result<StreamChunk, LlmError>> = match ev_res {
                Err(e) => vec![Err(LlmError::Stream(e.to_string()))],
                Ok(ev) => match serde_json::from_str::<AnthropicEvent>(&ev.data) {
                    Err(_) => Vec::new(),
                    Ok(parsed) => match parsed.kind.as_str() {
                        "content_block_start" => {
                            if let (Some(idx), Some(block)) = (parsed.index, parsed.content_block)
                                && block.kind == "tool_use"
                            {
                                vec![Ok(StreamChunk::ToolCallDelta {
                                    index: idx,
                                    id: block.id,
                                    name: block.name,
                                    arguments_delta: String::new(),
                                })]
                            } else {
                                Vec::new()
                            }
                        }
                        "content_block_delta" => {
                            if let Some(delta) = parsed.delta {
                                match delta.kind.as_str() {
                                    "text_delta" => delta
                                        .text
                                        .map(|t| vec![Ok(StreamChunk::TextDelta(t))])
                                        .unwrap_or_default(),
                                    "input_json_delta" => vec![Ok(StreamChunk::ToolCallDelta {
                                        index: parsed.index.unwrap_or(0),
                                        id: None,
                                        name: None,
                                        arguments_delta: delta.partial_json.unwrap_or_default(),
                                    })],
                                    _ => Vec::new(),
                                }
                            } else {
                                Vec::new()
                            }
                        }
                        "message_stop" => vec![Ok(StreamChunk::Done)],
                        _ => Vec::new(),
                    },
                },
            };
            futures::stream::iter(items)
        });

        Ok(Box::pin(mapped))
    }
}

// ============================================================================
// Google Gemini API (streamGenerateContent?alt=sse)
// ============================================================================

pub struct GeminiProvider {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
}

impl GeminiProvider {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: api_key.into(),
        }
    }
}

#[derive(Deserialize)]
struct GeminiChunk {
    #[serde(default)]
    candidates: Vec<GeminiCandidate>,
}

#[derive(Deserialize)]
struct GeminiCandidate {
    content: Option<GeminiContent>,
    #[serde(rename = "finishReason")]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct GeminiContent {
    #[serde(default)]
    parts: Vec<GeminiPart>,
}

#[derive(Deserialize)]
struct GeminiPart {
    text: Option<String>,
    #[serde(rename = "functionCall")]
    function_call: Option<GeminiFunctionCall>,
}

#[derive(Deserialize)]
struct GeminiFunctionCall {
    name: String,
    args: serde_json::Value,
}

#[async_trait]
impl LlmProvider for GeminiProvider {
    async fn stream(&self, request: LlmRequest) -> Result<LlmStream, LlmError> {
        let url = format!(
            "{}/v1beta/models/{}:streamGenerateContent?alt=sse&key={}",
            self.base_url, request.model, self.api_key
        );

        let contents: Vec<_> = request
            .messages
            .iter()
            .filter(|m| m.role != MessageRole::System)
            .map(|m| {
                let role = match m.role {
                    MessageRole::Assistant => "model",
                    _ => "user",
                };
                serde_json::json!({
                    "role": role,
                    "parts": [{ "text": m.content }]
                })
            })
            .collect();

        let mut payload = serde_json::json!({ "contents": contents });
        if !request.tools.is_empty() {
            let decls: Vec<_> = request
                .tools
                .iter()
                .map(|t| {
                    serde_json::json!({
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    })
                })
                .collect();
            payload["tools"] = serde_json::json!([{ "functionDeclarations": decls }]);
        }

        let resp = self.client.post(&url).json(&payload).send().await?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(LlmError::Api {
                status: status.as_u16(),
                body,
            });
        }

        let mapped = resp.bytes_stream().eventsource().flat_map(|ev_res| {
            let items: Vec<Result<StreamChunk, LlmError>> = match ev_res {
                Err(e) => vec![Err(LlmError::Stream(e.to_string()))],
                Ok(ev) => match serde_json::from_str::<GeminiChunk>(&ev.data) {
                    Err(e) => vec![Err(LlmError::Stream(e.to_string()))],
                    Ok(parsed) => {
                        let mut out = Vec::new();
                        for cand in parsed.candidates {
                            if let Some(content) = cand.content {
                                for (idx, part) in content.parts.into_iter().enumerate() {
                                    if let Some(text) = part.text
                                        && !text.is_empty()
                                    {
                                        out.push(Ok(StreamChunk::TextDelta(text)));
                                    }
                                    if let Some(fc) = part.function_call {
                                        out.push(Ok(StreamChunk::ToolCallDelta {
                                            index: idx,
                                            id: Some(format!("gemini_call_{idx}")),
                                            name: Some(fc.name),
                                            arguments_delta: fc.args.to_string(),
                                        }));
                                    }
                                }
                            }
                            if cand.finish_reason.is_some() {
                                out.push(Ok(StreamChunk::Done));
                            }
                        }
                        out
                    }
                },
            };
            futures::stream::iter(items)
        });

        Ok(Box::pin(mapped))
    }
}

// ============================================================================
// Mock & Replay Providers for Deterministic Testing
// ============================================================================

pub struct MockLlmProvider {
    responses: Mutex<Vec<Vec<StreamChunk>>>,
}

impl MockLlmProvider {
    pub fn new(responses: Vec<Vec<StreamChunk>>) -> Self {
        Self {
            responses: Mutex::new(responses),
        }
    }
}

#[async_trait]
impl LlmProvider for MockLlmProvider {
    async fn stream(&self, _request: LlmRequest) -> Result<LlmStream, LlmError> {
        let mut guard = self.responses.lock().expect("mock lock");
        let chunks = if guard.is_empty() {
            vec![StreamChunk::TextDelta("Done.".into()), StreamChunk::Done]
        } else {
            guard.remove(0)
        };
        Ok(Box::pin(futures::stream::iter(chunks.into_iter().map(Ok))))
    }
}

/// Placeholder provider for when the configured provider could not be built (for example a
/// missing API key). Every request fails with the stored reason, so callers see an explicit
/// error instead of a fabricated reply.
pub struct UnavailableLlmProvider {
    reason: String,
}

impl UnavailableLlmProvider {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

#[async_trait]
impl LlmProvider for UnavailableLlmProvider {
    async fn stream(&self, _request: LlmRequest) -> Result<LlmStream, LlmError> {
        Err(LlmError::Unavailable(self.reason.clone()))
    }
}

/// Deterministic record/replay provider backed by JSON-serialized chunk sequences.
pub struct ReplayLlmProvider {
    turns: Mutex<Vec<Vec<StreamChunk>>>,
}

impl ReplayLlmProvider {
    pub fn from_json(raw: &str) -> Result<Self, LlmError> {
        let turns: Vec<Vec<StreamChunk>> =
            serde_json::from_str(raw).map_err(|e| LlmError::Stream(e.to_string()))?;
        Ok(Self {
            turns: Mutex::new(turns),
        })
    }
}

#[async_trait]
impl LlmProvider for ReplayLlmProvider {
    async fn stream(&self, _request: LlmRequest) -> Result<LlmStream, LlmError> {
        let mut guard = self.turns.lock().expect("replay lock");
        if guard.is_empty() {
            return Err(LlmError::Stream("replay script exhausted".into()));
        }
        let chunks = guard.remove(0);
        Ok(Box::pin(futures::stream::iter(chunks.into_iter().map(Ok))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn collect_stream_assembles_text_and_tool_calls() {
        let mock = MockLlmProvider::new(vec![vec![
            StreamChunk::TextDelta("Hello ".into()),
            StreamChunk::TextDelta("world".into()),
            StreamChunk::ToolCallDelta {
                index: 0,
                id: Some("call_1".into()),
                name: Some("read_file".into()),
                arguments_delta: "{\"path\":".into(),
            },
            StreamChunk::ToolCallDelta {
                index: 0,
                id: None,
                name: None,
                arguments_delta: "\"README.md\"}".into(),
            },
            StreamChunk::Done,
        ]]);

        let stream = mock
            .stream(LlmRequest {
                model: "mock".into(),
                messages: vec![],
                tools: vec![],
            })
            .await
            .expect("stream");

        let mut streamed = String::new();
        let (text, calls) = collect_stream(stream, |d| streamed.push_str(d))
            .await
            .expect("collect");

        assert_eq!(text, "Hello world");
        assert_eq!(streamed, "Hello world");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments_json, "{\"path\":\"README.md\"}");
    }

    #[test]
    fn ollama_ndjson_parser_handles_text_tool_calls_and_done() {
        let text_line = r#"{"message":{"role":"assistant","content":"hi "},"done":false}"#;
        let chunks = parse_ollama_ndjson_line(text_line).expect("parse text");
        assert_eq!(chunks, vec![StreamChunk::TextDelta("hi ".into())]);

        let tool_line = r#"{"message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":"list_dir","arguments":{"path":"."}}}]},"done":true}"#;
        let chunks = parse_ollama_ndjson_line(tool_line).expect("parse tool");
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[1], StreamChunk::Done);
    }

    #[test]
    fn build_provider_allows_local_ollama_and_lmstudio_without_api_key() {
        let ollama = ModelConfig::preset(ProviderKind::Ollama);
        assert!(build_provider(&ollama, None).is_ok());

        let lmstudio = ModelConfig::preset(ProviderKind::Lmstudio);
        assert!(build_provider(&lmstudio, None).is_ok());

        let deepseek = ModelConfig::preset(ProviderKind::OpenaiCompatible);
        assert!(build_provider(&deepseek, None).is_err());
    }
}
