use chrono::{DateTime, Utc};
use fs2::FileExt;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use thiserror::Error;
use uuid::Uuid;

pub const SESSION_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("session not found: {0}")]
    NotFound(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionId(pub String);

impl SessionId {
    pub fn new() -> Self {
        Self(Uuid::new_v4().to_string())
    }
}

impl Default for SessionId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolCallRecord {
    pub id: String,
    pub name: String,
    pub arguments_json: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionEventKind {
    SessionCreated {
        title: Option<String>,
        workspace: String,
    },
    RequestHeader {
        provider: String,
        model: String,
        reason: String,
    },
    TurnStart {
        turn_id: String,
    },
    TurnEnd {
        turn_id: String,
        status: String,
    },
    StepStart {
        step_id: String,
    },
    StepEnd {
        step_id: String,
    },
    SystemMessage {
        content: String,
    },
    UserMessage {
        content: String,
    },
    AssistantMessage {
        content: String,
        #[serde(default)]
        tool_calls: Vec<ToolCallRecord>,
    },
    AssistantAttempt {
        error: String,
    },
    ToolResult {
        tool_call_id: String,
        tool_name: String,
        output: String,
        is_error: bool,
    },
    CompactionSummary {
        summary: String,
        compacted_events: usize,
    },
    ApprovalDecision {
        tool_name: String,
        approved: bool,
        reason: Option<String>,
    },
    GoalUpdate {
        goal_id: String,
        status: String,
        description: String,
    },
    TodoUpdate {
        items_json: String,
    },
    PlanState {
        active: bool,
        plan_path: Option<String>,
    },
    Deliverable {
        path: String,
        summary: String,
    },
    AttachmentRef {
        digest: String,
        mime_type: String,
        name: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionEvent {
    pub version: u32,
    pub seq: u64,
    pub timestamp: DateTime<Utc>,
    #[serde(flatten)]
    pub kind: SessionEventKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectedMessage {
    pub role: MessageRole,
    pub content: String,
    pub tool_calls: Vec<ToolCallRecord>,
    pub tool_call_id: Option<String>,
    pub tool_name: Option<String>,
}

/// Deterministic projection of model-visible history from committed `SessionEvent`s.
/// When a `CompactionSummary` event is encountered, prior non-system messages are replaced
/// by a compact summary message.
pub fn derive_messages(events: &[SessionEvent]) -> Vec<ProjectedMessage> {
    let mut system_messages = Vec::new();
    let mut conversation = Vec::new();

    for event in events {
        match &event.kind {
            SessionEventKind::SystemMessage { content } => {
                system_messages.push(ProjectedMessage {
                    role: MessageRole::System,
                    content: content.clone(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    tool_name: None,
                });
            }
            SessionEventKind::CompactionSummary { summary, .. } => {
                conversation.clear();
                conversation.push(ProjectedMessage {
                    role: MessageRole::User,
                    content: format!("[Compacted conversation summary]\n{summary}"),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    tool_name: None,
                });
            }
            SessionEventKind::UserMessage { content } => {
                conversation.push(ProjectedMessage {
                    role: MessageRole::User,
                    content: content.clone(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    tool_name: None,
                });
            }
            SessionEventKind::AssistantMessage {
                content,
                tool_calls,
            } => {
                conversation.push(ProjectedMessage {
                    role: MessageRole::Assistant,
                    content: content.clone(),
                    tool_calls: tool_calls.clone(),
                    tool_call_id: None,
                    tool_name: None,
                });
            }
            SessionEventKind::ToolResult {
                tool_call_id,
                tool_name,
                output,
                ..
            } => {
                conversation.push(ProjectedMessage {
                    role: MessageRole::Tool,
                    content: output.clone(),
                    tool_calls: Vec::new(),
                    tool_call_id: Some(tool_call_id.clone()),
                    tool_name: Some(tool_name.clone()),
                });
            }
            _ => {}
        }
    }

    system_messages.extend(conversation);
    system_messages
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub workspace: String,
    pub updated_at: String,
    pub event_count: u64,
}

/// Append-only JSONL session log with POSIX `flock` write locking, `zstd` archive support,
/// and SQLite FTS5 indexing.
pub struct SessionStore {
    root_dir: PathBuf,
    index_db_path: PathBuf,
}

impl SessionStore {
    pub fn open(root_dir: impl AsRef<Path>) -> Result<Self, SessionError> {
        let root_dir = root_dir.as_ref().to_path_buf();
        fs::create_dir_all(&root_dir).map_err(|source| SessionError::Io {
            path: root_dir.clone(),
            source,
        })?;
        let index_db_path = root_dir.join("index.db");
        let conn = Connection::open(&index_db_path)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                workspace TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                event_count INTEGER NOT NULL DEFAULT 0
            );
            CREATE VIRTUAL TABLE IF NOT EXISTS session_fts USING fts5(
                session_id,
                content
            );",
        )?;
        Ok(Self {
            root_dir,
            index_db_path,
        })
    }

    pub fn session_log_path(&self, id: &SessionId) -> PathBuf {
        self.root_dir
            .join(&id.0)
            .join(format!("session.v{SESSION_FORMAT_VERSION}.jsonl"))
    }

    pub fn session_zstd_path(&self, id: &SessionId) -> PathBuf {
        self.root_dir
            .join(&id.0)
            .join(format!("session.v{SESSION_FORMAT_VERSION}.jsonl.zst"))
    }

    fn acquire_session_lock(&self, id: &SessionId) -> Result<File, SessionError> {
        let lock_path = self.root_dir.join(&id.0).join("session.lock");
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|source| SessionError::Io {
                path: lock_path.clone(),
                source,
            })?;
        file.lock_exclusive()
            .map_err(|source| SessionError::Io { path: lock_path, source })?;
        Ok(file)
    }

    pub fn create(
        &self,
        workspace: impl Into<String>,
        title: Option<String>,
    ) -> Result<SessionId, SessionError> {
        let id = SessionId::new();
        let dir = self.root_dir.join(&id.0);
        fs::create_dir_all(&dir).map_err(|source| SessionError::Io {
            path: dir.clone(),
            source,
        })?;
        let path = self.session_log_path(&id);
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|source| SessionError::Io { path, source })?;

        let workspace_str = workspace.into();
        let display_title = title
            .clone()
            .unwrap_or_else(|| "New aiHarness Session".to_string());

        let conn = Connection::open(&self.index_db_path)?;
        conn.execute(
            "INSERT INTO sessions (id, title, workspace, updated_at, event_count) VALUES (?1, ?2, ?3, ?4, 0)",
            params![id.0, display_title, workspace_str, Utc::now().to_rfc3339()],
        )?;

        self.append(
            &id,
            SessionEventKind::SessionCreated {
                title,
                workspace: workspace_str,
            },
        )?;
        Ok(id)
    }

    /// Forks a session from `source_id` up to `up_to_seq` (inclusive), creating a new session log.
    pub fn fork(
        &self,
        source_id: &SessionId,
        up_to_seq: u64,
        title: Option<String>,
    ) -> Result<SessionId, SessionError> {
        let source_events = self.read_events(source_id)?;
        let workspace = source_events
            .iter()
            .find_map(|ev| match &ev.kind {
                SessionEventKind::SessionCreated { workspace, .. } => Some(workspace.clone()),
                _ => None,
            })
            .unwrap_or_else(|| ".".to_string());

        let child_id = self.create(workspace, title)?;
        for ev in source_events
            .into_iter()
            .filter(|e| e.seq <= up_to_seq && !matches!(e.kind, SessionEventKind::SessionCreated { .. }))
        {
            self.append(&child_id, ev.kind)?;
        }
        Ok(child_id)
    }

    pub fn append(
        &self,
        id: &SessionId,
        kind: SessionEventKind,
    ) -> Result<SessionEvent, SessionError> {
        let path = self.session_log_path(id);
        if !path.exists() {
            return Err(SessionError::NotFound(id.0.clone()));
        }

        let _lock = self.acquire_session_lock(id)?;
        let existing_count = {
            let f = File::open(&path).map_err(|source| SessionError::Io {
                path: path.clone(),
                source,
            })?;
            BufReader::new(f).lines().count() as u64
        };

        let event = SessionEvent {
            version: SESSION_FORMAT_VERSION,
            seq: existing_count + 1,
            timestamp: Utc::now(),
            kind: kind.clone(),
        };

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|source| SessionError::Io {
                path: path.clone(),
                source,
            })?;
        let line = serde_json::to_string(&event)?;
        writeln!(file, "{line}").map_err(|source| SessionError::Io {
            path: path.clone(),
            source,
        })?;
        file.flush()
            .map_err(|source| SessionError::Io { path, source })?;

        let conn = Connection::open(&self.index_db_path)?;
        conn.execute(
            "UPDATE sessions SET updated_at = ?1, event_count = ?2 WHERE id = ?3",
            params![event.timestamp.to_rfc3339(), event.seq, id.0],
        )?;

        let searchable = match &kind {
            SessionEventKind::UserMessage { content }
            | SessionEventKind::AssistantMessage { content, .. } => Some(content.as_str()),
            _ => None,
        };
        if let Some(text) = searchable {
            conn.execute(
                "INSERT INTO session_fts (session_id, content) VALUES (?1, ?2)",
                params![id.0, text],
            )?;
        }

        Ok(event)
    }

    /// Compresses the plain JSONL log into a `zstd`-compressed `.jsonl.zst` snapshot.
    pub fn archive_zstd(&self, id: &SessionId) -> Result<PathBuf, SessionError> {
        let _lock = self.acquire_session_lock(id)?;
        let src = self.session_log_path(id);
        if !src.exists() {
            return Err(SessionError::NotFound(id.0.clone()));
        }
        let dst = self.session_zstd_path(id);
        let tmp = dst.with_extension("zst.tmp");
        let raw = fs::read(&src).map_err(|source| SessionError::Io {
            path: src,
            source,
        })?;
        let compressed = zstd::encode_all(raw.as_slice(), 3).map_err(|source| SessionError::Io {
            path: tmp.clone(),
            source,
        })?;
        fs::write(&tmp, compressed).map_err(|source| SessionError::Io {
            path: tmp.clone(),
            source,
        })?;
        fs::rename(&tmp, &dst).map_err(|source| SessionError::Io {
            path: dst.clone(),
            source,
        })?;
        Ok(dst)
    }

    pub fn read_events(&self, id: &SessionId) -> Result<Vec<SessionEvent>, SessionError> {
        let path = self.session_log_path(id);
        let zst_path = self.session_zstd_path(id);

        if path.exists() {
            let file = File::open(&path).map_err(|source| SessionError::Io {
                path: path.clone(),
                source,
            })?;
            return parse_jsonl_reader(BufReader::new(file), &path);
        }

        if zst_path.exists() {
            let file = File::open(&zst_path).map_err(|source| SessionError::Io {
                path: zst_path.clone(),
                source,
            })?;
            let decoder = zstd::Decoder::new(file).map_err(|source| SessionError::Io {
                path: zst_path.clone(),
                source,
            })?;
            return parse_jsonl_reader(BufReader::new(decoder), &zst_path);
        }

        Err(SessionError::NotFound(id.0.clone()))
    }

    pub fn list(&self) -> Result<Vec<SessionSummary>, SessionError> {
        let conn = Connection::open(&self.index_db_path)?;
        let mut stmt = conn.prepare(
            "SELECT id, title, workspace, updated_at, event_count FROM sessions ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(SessionSummary {
                id: row.get(0)?,
                title: row.get(1)?,
                workspace: row.get(2)?,
                updated_at: row.get(3)?,
                event_count: row.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn search(&self, query: &str) -> Result<Vec<String>, SessionError> {
        let conn = Connection::open(&self.index_db_path)?;
        let mut stmt = conn.prepare(
            "SELECT DISTINCT session_id FROM session_fts WHERE session_fts MATCH ?1",
        )?;
        let rows = stmt.query_map(params![query], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }
}

fn parse_jsonl_reader<R: BufRead>(reader: R, path: &Path) -> Result<Vec<SessionEvent>, SessionError> {
    let mut events = Vec::new();
    for line in reader.lines() {
        let line = line.map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if !line.trim().is_empty() {
            events.push(serde_json::from_str::<SessionEvent>(&line)?);
        }
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_read_derive_and_search_session() {
        let dir = std::env::temp_dir().join(format!("aih-session-test-{}", Uuid::new_v4()));
        let store = SessionStore::open(&dir).expect("open store");
        let id = store
            .create("/tmp/ws", Some("Test Session".into()))
            .expect("create session");

        store
            .append(
                &id,
                SessionEventKind::UserMessage {
                    content: "Explain Rust ownership".into(),
                },
            )
            .expect("append user");
        store
            .append(
                &id,
                SessionEventKind::AssistantMessage {
                    content: "Ownership ensures memory safety without a GC.".into(),
                    tool_calls: vec![],
                },
            )
            .expect("append assistant");

        let events = store.read_events(&id).expect("read events");
        assert_eq!(events.len(), 3);

        let msgs = derive_messages(&events);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].role, MessageRole::User);
        assert_eq!(msgs[1].role, MessageRole::Assistant);

        let hits = store.search("ownership").expect("fts search");
        assert_eq!(hits, vec![id.0.clone()]);

        let list = store.list().expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Test Session");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zstd_archive_and_compaction_summary_projection() {
        let dir = std::env::temp_dir().join(format!("aih-session-zst-{}", Uuid::new_v4()));
        let store = SessionStore::open(&dir).expect("open store");
        let id = store.create("/tmp/ws", None).expect("create");
        store
            .append(&id, SessionEventKind::SystemMessage { content: "sys".into() })
            .expect("sys");
        store
            .append(&id, SessionEventKind::UserMessage { content: "old".into() })
            .expect("old");
        store
            .append(
                &id,
                SessionEventKind::CompactionSummary {
                    summary: "summarized".into(),
                    compacted_events: 1,
                },
            )
            .expect("compact");
        store
            .append(&id, SessionEventKind::UserMessage { content: "new".into() })
            .expect("new");

        let zst_path = store.archive_zstd(&id).expect("zstd");
        assert!(zst_path.exists());
        fs::remove_file(store.session_log_path(&id)).expect("remove plain");

        let events = store.read_events(&id).expect("read zst");
        let msgs = derive_messages(&events);
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0].role, MessageRole::System);
        assert!(msgs[1].content.contains("summarized"));
        assert_eq!(msgs[2].content, "new");

        let _ = fs::remove_dir_all(&dir);
    }
}
