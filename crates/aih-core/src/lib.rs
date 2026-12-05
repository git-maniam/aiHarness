use aih_compaction::{should_compact, spill_if_oversized, summarize_messages};
use aih_context::ContextAssembler;
use aih_llm::{LlmError, LlmProvider, LlmRequest, collect_stream};
use aih_session::{SessionError, SessionEventKind, SessionId, SessionStore, derive_messages};
use aih_tools::{ToolContext, ToolRegistry};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use thiserror::Error;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum AgentError {
    #[error("session error: {0}")]
    Session(#[from] SessionError),
    #[error("LLM error: {0}")]
    Llm(#[from] LlmError),
    #[error("another turn is already running for session {0}")]
    TurnInProgress(String),
    #[error("turn cancelled")]
    Cancelled,
    #[error("max steps ({0}) exceeded for turn")]
    MaxStepsExceeded(usize),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    TurnStarted { session_id: String, turn_id: String },
    TextDelta { session_id: String, turn_id: String, delta: String },
    ToolStarted { session_id: String, turn_id: String, tool_name: String, arguments_json: String },
    ToolFinished { session_id: String, turn_id: String, tool_name: String, output: String, is_error: bool },
    Compacted { session_id: String, turn_id: String, compacted_events: usize },
    ApprovalRequested { session_id: String, approval_id: String, tool_name: String, arguments_json: String },
    TurnEnded { session_id: String, turn_id: String, status: String },
}

#[async_trait]
pub trait AgentHook: Send + Sync {
    async fn pre_step(&self, _session_id: &SessionId, _prompt: &mut String) -> Result<(), AgentError> {
        Ok(())
    }
    async fn turn_stopping(&self, _session_id: &SessionId) -> Result<(), AgentError> {
        Ok(())
    }
}

struct TurnLease {
    active: Arc<Mutex<HashMap<String, CancellationToken>>>,
    session_id: String,
}

impl Drop for TurnLease {
    fn drop(&mut self) {
        self.active.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.session_id);
    }
}

pub struct AgentLoop {
    active_turns: Arc<Mutex<HashMap<String, CancellationToken>>>,
    pub store: Arc<SessionStore>,
    pub llm: Arc<dyn LlmProvider>,
    pub tools: Arc<ToolRegistry>,
    pub events: broadcast::Sender<AgentEvent>,
    pub model: String,
    pub max_steps: usize,
    pub token_budget: usize,
    pub max_tool_output_bytes: usize,
    pub spill_dir: Option<PathBuf>,
    pub hooks: Vec<Arc<dyn AgentHook>>,
}

impl AgentLoop {
    pub fn new(
        store: Arc<SessionStore>,
        llm: Arc<dyn LlmProvider>,
        tools: Arc<ToolRegistry>,
        model: impl Into<String>,
        max_steps: usize,
    ) -> Self {
        let (events, _) = broadcast::channel(256);
        Self {
            active_turns: Arc::new(Mutex::new(HashMap::new())),
            store,
            llm,
            tools,
            events,
            model: model.into(),
            max_steps,
            token_budget: 64_000,
            max_tool_output_bytes: 32 * 1024,
            spill_dir: None,
            hooks: Vec::new(),
        }
    }

    pub fn with_spill_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.spill_dir = Some(dir.into());
        self
    }

    pub fn add_hook(&mut self, hook: Arc<dyn AgentHook>) {
        self.hooks.push(hook);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AgentEvent> {
        self.events.subscribe()
    }

    /// Cancels an active turn for `session_id` if one is currently running.
    pub fn cancel_session(&self, session_id: &str) -> bool {
        let active = self.active_turns.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(token) = active.get(session_id) {
            token.cancel();
            true
        } else {
            false
        }
    }

    /// Runs a full multi-step turn: ensures system context, logs user input,
    /// compacts history if needed, streams model responses, executes requested tools
    /// (spilling oversized outputs), and loops until completion or cancellation.
    pub async fn run_turn(
        &self,
        session_id: &SessionId,
        tool_ctx: &ToolContext,
        user_prompt: impl Into<String>,
        cancel: CancellationToken,
    ) -> Result<String, AgentError> {
        self.run_turn_with_id(session_id, tool_ctx, user_prompt, cancel, Uuid::new_v4()).await
    }

    /// Run a turn with a caller-provided identifier for correlating streamed events.
    pub async fn run_turn_with_id(
        &self,
        session_id: &SessionId,
        tool_ctx: &ToolContext,
        user_prompt: impl Into<String>,
        cancel: CancellationToken,
        turn_id: Uuid,
    ) -> Result<String, AgentError> {
        {
            let mut active = self.active_turns.lock().unwrap_or_else(|e| e.into_inner());
            if active.contains_key(&session_id.0) {
                return Err(AgentError::TurnInProgress(session_id.0.clone()));
            }
            active.insert(session_id.0.clone(), cancel.clone());
        }
        let _lease = TurnLease { active: self.active_turns.clone(), session_id: session_id.0.clone() };
        let turn_id = turn_id.to_string();
        self.store.append(
            session_id,
            SessionEventKind::TurnStart {
                turn_id: turn_id.clone(),
            },
        )?;
        let _ = self.events.send(AgentEvent::TurnStarted {
            session_id: session_id.0.clone(),
            turn_id: turn_id.clone(),
        });

        // Seed system prompt once per session if not already present.
        let existing = self.store.read_events(session_id)?;
        let has_system = existing
            .iter()
            .any(|e| matches!(e.kind, SessionEventKind::SystemMessage { .. }));
        let assembler = ContextAssembler::new(&tool_ctx.workspace_root);
        if !has_system {
            self.store.append(
                session_id,
                SessionEventKind::SystemMessage {
                    content: assembler.build_system_prompt(),
                },
            )?;
        }

        let mut prompt = assembler.expand_at_references(&user_prompt.into());
        for hook in &self.hooks {
            hook.pre_step(session_id, &mut prompt).await?;
        }

        self.store.append(
            session_id,
            SessionEventKind::UserMessage { content: prompt },
        )?;

        let mut final_text = String::new();

        for _step_idx in 0..self.max_steps {
            if cancel.is_cancelled() {
                let _ = self.store.append(
                    session_id,
                    SessionEventKind::TurnEnd {
                        turn_id: turn_id.clone(),
                        status: "cancelled".into(),
                    },
                );
                return Err(AgentError::Cancelled);
            }

            let step_id = Uuid::new_v4().to_string();
            self.store.append(
                session_id,
                SessionEventKind::StepStart {
                    step_id: step_id.clone(),
                },
            )?;

            let mut events = self.store.read_events(session_id)?;
            let mut messages = derive_messages(&events);

            if should_compact(&messages, self.token_budget)
                && let Ok(summary) = summarize_messages(self.llm.as_ref(), &self.model, &messages).await
            {
                let compacted_count = events.len();
                self.store.append(
                    session_id,
                    SessionEventKind::CompactionSummary {
                        summary,
                        compacted_events: compacted_count,
                    },
                )?;
                let _ = self.events.send(AgentEvent::Compacted {
                    session_id: session_id.0.clone(),
                    turn_id: turn_id.clone(),
                    compacted_events: compacted_count,
                });
                events = self.store.read_events(session_id)?;
                messages = derive_messages(&events);
            }

            let stream = match self
                .llm
                .stream(LlmRequest {
                    model: self.model.clone(),
                    messages,
                    tools: self.tools.schemas(),
                })
                .await
            {
                Ok(s) => s,
                Err(e) => {
                    let _ = self.store.append(
                        session_id,
                        SessionEventKind::AssistantAttempt {
                            error: e.to_string(),
                        },
                    );
                    let _ = self.store.append(
                        session_id,
                        SessionEventKind::TurnEnd {
                            turn_id,
                            status: "error".into(),
                        },
                    );
                    return Err(AgentError::Llm(e));
                }
            };

            let sid = session_id.0.clone();
            let tx = self.events.clone();
            let stream_turn_id = turn_id.clone();
            let stream_res = tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = self.store.append(
                        session_id,
                        SessionEventKind::TurnEnd {
                            turn_id: turn_id.clone(),
                            status: "cancelled".into(),
                        },
                    );
                    let _ = self.events.send(AgentEvent::TurnEnded {
                        session_id: session_id.0.clone(),
                        turn_id,
                        status: "cancelled".into(),
                    });
                    return Err(AgentError::Cancelled);
                }
                res = collect_stream(stream, move |delta| {
                    let _ = tx.send(AgentEvent::TextDelta {
                        session_id: sid.clone(),
                        turn_id: stream_turn_id.clone(),
                        delta: delta.to_string(),
                    });
                }) => res,
            };
            let (text, tool_calls) = stream_res?;

            self.store.append(
                session_id,
                SessionEventKind::AssistantMessage {
                    content: text.clone(),
                    tool_calls: tool_calls.clone(),
                },
            )?;

            if !text.is_empty() {
                final_text = text;
            }

            if tool_calls.is_empty() {
                for hook in &self.hooks {
                    hook.turn_stopping(session_id).await?;
                }
                self.store.append(session_id, SessionEventKind::StepEnd { step_id })?;
                self.store.append(
                    session_id,
                    SessionEventKind::TurnEnd {
                        turn_id: turn_id.clone(),
                        status: "completed".into(),
                    },
                )?;
                let _ = self.events.send(AgentEvent::TurnEnded {
                    session_id: session_id.0.clone(),
                    turn_id,
                    status: "completed".into(),
                });
                return Ok(final_text);
            }

            for call in tool_calls {
                let _ = self.events.send(AgentEvent::ToolStarted {
                    session_id: session_id.0.clone(),
                    turn_id: turn_id.clone(),
                    tool_name: call.name.clone(),
                    arguments_json: call.arguments_json.clone(),
                });

                let out = self
                    .tools
                    .execute(tool_ctx, &call.name, &call.arguments_json)
                    .await;

                let bounded_output = if let Some(dir) = &self.spill_dir {
                    spill_if_oversized(dir, &call.id, &out.content, self.max_tool_output_bytes)
                        .unwrap_or(out.content)
                } else {
                    out.content
                };

                self.store.append(
                    session_id,
                    SessionEventKind::ToolResult {
                        tool_call_id: call.id,
                        tool_name: call.name.clone(),
                        output: bounded_output.clone(),
                        is_error: out.is_error,
                    },
                )?;

                let _ = self.events.send(AgentEvent::ToolFinished {
                    session_id: session_id.0.clone(),
                    turn_id: turn_id.clone(),
                    tool_name: call.name,
                    output: bounded_output,
                    is_error: out.is_error,
                });
            }

            self.store.append(session_id, SessionEventKind::StepEnd { step_id })?;
        }

        self.store.append(
            session_id,
            SessionEventKind::TurnEnd {
                turn_id,
                status: "max_steps_exceeded".into(),
            },
        )?;
        Err(AgentError::MaxStepsExceeded(self.max_steps))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aih_llm::{MockLlmProvider, StreamChunk};

    #[tokio::test]
    async fn loop_executes_tool_call_then_finishes() {
        let dir = std::env::temp_dir().join(format!("aih-core-test-{}", Uuid::new_v4()));
        let store = Arc::new(SessionStore::open(&dir).expect("open store"));
        let session_id = store
            .create(dir.to_string_lossy().into_owned(), Some("Core Test".into()))
            .expect("create");

        let mock_llm = Arc::new(MockLlmProvider::new(vec![
            vec![
                StreamChunk::ToolCallDelta {
                    index: 0,
                    id: Some("tc_1".into()),
                    name: Some("write_file".into()),
                    arguments_delta: r#"{"path":"note.txt","content":"hi from aih"}"#.into(),
                },
                StreamChunk::Done,
            ],
            vec![
                StreamChunk::TextDelta("Created note.txt".into()),
                StreamChunk::Done,
            ],
        ]));

        let agent = AgentLoop::new(
            store.clone(),
            mock_llm,
            Arc::new(ToolRegistry::with_builtins()),
            "mock-model",
            8,
        );

        let mut events = agent.subscribe();
        let turn_id = Uuid::new_v4();
        let result = agent
            .run_turn_with_id(
                &session_id,
                &ToolContext::new(&dir),
                "Write a note",
                CancellationToken::new(),
                turn_id,
            )
            .await
            .expect("turn succeeds");

        assert_eq!(result, "Created note.txt");
        let mut kinds = Vec::new();
        while let Ok(event) = events.try_recv() {
            let json = serde_json::to_value(&event).unwrap();
            assert_eq!(json["turn_id"], turn_id.to_string());
            kinds.push(json["type"].as_str().unwrap().to_string());
        }
        assert!(kinds.contains(&"tool_started".to_string()));
        assert!(kinds.contains(&"tool_finished".to_string()));
        assert!(kinds.contains(&"text_delta".to_string()));
        assert_eq!(
            tokio::fs::read_to_string(dir.join("note.txt"))
                .await
                .expect("read"),
            "hi from aih"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
    #[tokio::test]
    async fn overlapping_turns_are_rejected_and_session_is_released() {
        struct BlockingHook {
            entered: tokio::sync::Notify,
            release: tokio::sync::Notify,
        }
        #[async_trait]
        impl AgentHook for BlockingHook {
            async fn pre_step(&self, _: &SessionId, _: &mut String) -> Result<(), AgentError> {
                self.entered.notify_one();
                self.release.notified().await;
                Ok(())
            }
        }
        let dir = std::env::temp_dir().join(format!("aih-core-turn-test-{}", Uuid::new_v4()));
        let store = Arc::new(SessionStore::open(&dir).unwrap());
        let session = store.create(dir.to_string_lossy(), None).unwrap();
        let hook = Arc::new(BlockingHook { entered: tokio::sync::Notify::new(), release: tokio::sync::Notify::new() });
        let mut agent = AgentLoop::new(store.clone(), Arc::new(MockLlmProvider::new(vec![vec![StreamChunk::TextDelta("ok".into()), StreamChunk::Done]])), Arc::new(ToolRegistry::with_builtins()), "mock", 4);
        agent.add_hook(hook.clone());
        let agent = Arc::new(agent);
        let context = ToolContext::new(&dir);
        let task = {
            let agent = agent.clone();
            let session = session.clone();
            let context = context.clone();
            tokio::spawn(async move { agent.run_turn(&session, &context, "first", CancellationToken::new()).await })
        };
        hook.entered.notified().await;
        let err = agent.run_turn(&session, &context, "second", CancellationToken::new()).await.unwrap_err();
        assert!(matches!(err, AgentError::TurnInProgress(_)));
        hook.release.notify_one();
        assert_eq!(task.await.unwrap().unwrap(), "ok");
        assert!(!agent.active_turns.lock().unwrap().contains_key(&session.0));
        let events = store.read_events(&session).unwrap();
        assert_eq!(events.iter().filter(|e| matches!(e.kind, SessionEventKind::UserMessage { .. })).count(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

}
