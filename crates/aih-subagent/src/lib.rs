use aih_core::{AgentError, AgentLoop};
use aih_llm::LlmProvider;
use aih_session::{SessionError, SessionId, SessionStore};
use aih_tools::{ToolContext, ToolRegistry};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use thiserror::Error;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum SubagentError {
    #[error("session error: {0}")]
    Session(#[from] SessionError),
    #[error("agent error: {0}")]
    Agent(#[from] AgentError),
    #[error("subagent not found: {0}")]
    NotFound(String),
    #[error("subagent cancelled")]
    Cancelled,
    #[error("internal lock poisoned")]
    LockPoisoned,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SubagentStatus {
    Running,
    Completed { output: String },
    Failed { error: String },
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentHandle {
    pub id: String,
    pub session_id: SessionId,
    pub parent_session_id: Option<SessionId>,
    pub title: Option<String>,
    pub status: SubagentStatus,
}

struct SubagentEntry {
    handle: SubagentHandle,
    cancel: CancellationToken,
    status_tx: watch::Sender<SubagentStatus>,
    status_rx: watch::Receiver<SubagentStatus>,
}

/// Manages child agent sessions (fresh or forked from a parent `SessionId`),
/// executes turns via `AgentLoop`, and tracks active/completed subagent handles.
pub struct SubagentManager {
    store: Arc<SessionStore>,
    llm: Arc<dyn LlmProvider>,
    tools: Arc<ToolRegistry>,
    model: String,
    max_steps: usize,
    entries: Arc<Mutex<HashMap<String, SubagentEntry>>>,
}

impl SubagentManager {
    pub fn new(
        store: Arc<SessionStore>,
        llm: Arc<dyn LlmProvider>,
        tools: Arc<ToolRegistry>,
        model: impl Into<String>,
        max_steps: usize,
    ) -> Self {
        Self {
            store,
            llm,
            tools,
            model: model.into(),
            max_steps,
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Spawns a child subagent in a fresh session and runs a single turn in the background.
    pub fn spawn_fresh(
        &self,
        workspace: impl Into<String>,
        title: Option<String>,
        tool_ctx: ToolContext,
        prompt: impl Into<String>,
    ) -> Result<String, SubagentError> {
        let session_id = self.store.create(workspace, title.clone())?;
        self.spawn_on_session(session_id, None, title, tool_ctx, prompt)
    }

    /// Spawns a child subagent forked from `parent_session_id` (up to `up_to_seq`,
    /// or all existing events if `None`) and runs a turn in the background.
    pub fn spawn_forked(
        &self,
        parent_session_id: &SessionId,
        up_to_seq: Option<u64>,
        title: Option<String>,
        tool_ctx: ToolContext,
        prompt: impl Into<String>,
    ) -> Result<String, SubagentError> {
        let seq = up_to_seq.unwrap_or(u64::MAX);
        let session_id = self.store.fork(parent_session_id, seq, title.clone())?;
        self.spawn_on_session(
            session_id,
            Some(parent_session_id.clone()),
            title,
            tool_ctx,
            prompt,
        )
    }

    fn spawn_on_session(
        &self,
        session_id: SessionId,
        parent_session_id: Option<SessionId>,
        title: Option<String>,
        tool_ctx: ToolContext,
        prompt: impl Into<String>,
    ) -> Result<String, SubagentError> {
        let id = Uuid::new_v4().to_string();
        let cancel = CancellationToken::new();
        let (status_tx, status_rx) = watch::channel(SubagentStatus::Running);

        let handle = SubagentHandle {
            id: id.clone(),
            session_id: session_id.clone(),
            parent_session_id,
            title,
            status: SubagentStatus::Running,
        };

        {
            let mut guard = self
                .entries
                .lock()
                .map_err(|_| SubagentError::LockPoisoned)?;
            guard.insert(
                id.clone(),
                SubagentEntry {
                    handle,
                    cancel: cancel.clone(),
                    status_tx,
                    status_rx,
                },
            );
        }

        let agent = AgentLoop::new(
            self.store.clone(),
            self.llm.clone(),
            self.tools.clone(),
            self.model.clone(),
            self.max_steps,
        );
        let entries = self.entries.clone();
        let subagent_id = id.clone();
        let prompt_str = prompt.into();

        tokio::spawn(async move {
            let outcome = agent
                .run_turn(&session_id, &tool_ctx, prompt_str, cancel)
                .await;

            let new_status = match outcome {
                Ok(output) => SubagentStatus::Completed { output },
                Err(AgentError::Cancelled) => SubagentStatus::Cancelled,
                Err(err) => SubagentStatus::Failed {
                    error: err.to_string(),
                },
            };

            if let Ok(mut guard) = entries.lock()
                && let Some(entry) = guard.get_mut(&subagent_id)
            {
                entry.handle.status = new_status.clone();
                let _ = entry.status_tx.send(new_status);
            }
        });

        Ok(id)
    }

    /// Waits for a spawned subagent to finish (either `Completed`, `Failed`, or `Cancelled`)
    /// and returns its final `SubagentHandle`.
    pub async fn wait(&self, id: &str) -> Result<SubagentHandle, SubagentError> {
        let mut rx = {
            let guard = self
                .entries
                .lock()
                .map_err(|_| SubagentError::LockPoisoned)?;
            let entry = guard
                .get(id)
                .ok_or_else(|| SubagentError::NotFound(id.to_string()))?;
            if !matches!(entry.handle.status, SubagentStatus::Running) {
                return Ok(entry.handle.clone());
            }
            entry.status_rx.clone()
        };

        let _ = rx
            .wait_for(|status| !matches!(status, SubagentStatus::Running))
            .await;

        let guard = self
            .entries
            .lock()
            .map_err(|_| SubagentError::LockPoisoned)?;
        guard
            .get(id)
            .map(|entry| entry.handle.clone())
            .ok_or_else(|| SubagentError::NotFound(id.to_string()))
    }

    /// Cancels a running subagent.
    pub fn cancel(&self, id: &str) -> Result<(), SubagentError> {
        let guard = self
            .entries
            .lock()
            .map_err(|_| SubagentError::LockPoisoned)?;
        let entry = guard
            .get(id)
            .ok_or_else(|| SubagentError::NotFound(id.to_string()))?;
        entry.cancel.cancel();
        Ok(())
    }

    /// Returns the current handle for a subagent, if tracked.
    pub fn get(&self, id: &str) -> Result<Option<SubagentHandle>, SubagentError> {
        let guard = self
            .entries
            .lock()
            .map_err(|_| SubagentError::LockPoisoned)?;
        Ok(guard.get(id).map(|e| e.handle.clone()))
    }

    /// Lists all tracked subagent handles (active and completed).
    pub fn list(&self) -> Result<Vec<SubagentHandle>, SubagentError> {
        let guard = self
            .entries
            .lock()
            .map_err(|_| SubagentError::LockPoisoned)?;
        Ok(guard.values().map(|e| e.handle.clone()).collect())
    }

    /// Lists only currently running subagent handles.
    pub fn list_active(&self) -> Result<Vec<SubagentHandle>, SubagentError> {
        let guard = self
            .entries
            .lock()
            .map_err(|_| SubagentError::LockPoisoned)?;
        Ok(guard
            .values()
            .filter(|e| matches!(e.handle.status, SubagentStatus::Running))
            .map(|e| e.handle.clone())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aih_llm::{MockLlmProvider, StreamChunk};
    use aih_session::SessionEventKind;

    #[tokio::test]
    async fn spawns_fresh_child_subagent_and_completes_turn() {
        let dir = std::env::temp_dir().join(format!("aih-subagent-test-{}", Uuid::new_v4()));
        let store = Arc::new(SessionStore::open(&dir).expect("open store"));
        let mock_llm = Arc::new(MockLlmProvider::new(vec![vec![
            StreamChunk::TextDelta("subagent result".into()),
            StreamChunk::Done,
        ]]));

        let manager = SubagentManager::new(
            store.clone(),
            mock_llm,
            Arc::new(ToolRegistry::with_builtins()),
            "mock-model",
            4,
        );

        let id = manager
            .spawn_fresh(
                dir.to_string_lossy().into_owned(),
                Some("Child Task".into()),
                ToolContext::new(&dir),
                "Summarize the workspace",
            )
            .expect("spawn fresh");

        let handle = manager.wait(&id).await.expect("wait");
        assert_eq!(
            handle.status,
            SubagentStatus::Completed {
                output: "subagent result".into()
            }
        );
        assert!(handle.parent_session_id.is_none());
        assert!(manager.list_active().expect("active").is_empty());
        assert_eq!(manager.list().expect("list").len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn spawns_forked_child_subagent_preserving_parent_history() {
        let dir = std::env::temp_dir().join(format!("aih-subagent-fork-{}", Uuid::new_v4()));
        let store = Arc::new(SessionStore::open(&dir).expect("open store"));
        let parent_id = store
            .create(dir.to_string_lossy().into_owned(), Some("Parent".into()))
            .expect("create parent");
        store
            .append(
                &parent_id,
                SessionEventKind::UserMessage {
                    content: "Parent context".into(),
                },
            )
            .expect("append parent msg");

        let mock_llm = Arc::new(MockLlmProvider::new(vec![vec![
            StreamChunk::TextDelta("forked reply".into()),
            StreamChunk::Done,
        ]]));

        let manager = SubagentManager::new(
            store.clone(),
            mock_llm,
            Arc::new(ToolRegistry::with_builtins()),
            "mock-model",
            4,
        );

        let id = manager
            .spawn_forked(
                &parent_id,
                None,
                Some("Forked Child".into()),
                ToolContext::new(&dir),
                "Continue from parent",
            )
            .expect("spawn forked");

        let handle = manager.wait(&id).await.expect("wait");
        assert_eq!(
            handle.status,
            SubagentStatus::Completed {
                output: "forked reply".into()
            }
        );
        assert_eq!(handle.parent_session_id, Some(parent_id));

        let child_events = store.read_events(&handle.session_id).expect("read child");
        assert!(child_events.iter().any(|e| matches!(
            &e.kind,
            SessionEventKind::UserMessage { content } if content == "Parent context"
        )));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
