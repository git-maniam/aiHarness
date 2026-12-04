use aih_session::{MessageRole, ProjectedMessage, ToolCallRecord};
use async_trait::async_trait;
use eventsource_stream::Eventsource;
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::Mutex;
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

#[derive(Debug, Clone, PartialEq, Eq)]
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
        .map(|(id, name, arguments_json)| ToolCallRecord {
            id,
            name,
            arguments_json,
        })
        .collect();

    Ok((text, tool_calls))
}

/// OpenAI-compatible Chat Completions SSE streaming provider.
pub struct OpenAiCompatibleProvider {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
}

impl OpenAiCompatibleProvider {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: api_key.into(),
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

fn to_api_message(msg: &ProjectedMessage) -> serde_json::Value {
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
            messages: request.messages.iter().map(to_api_message).collect(),
            tools,
            stream: true,
        };

        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.api_key)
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

/// Deterministic mock provider for offline tests.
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
}
