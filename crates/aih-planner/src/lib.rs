use aih_tools::{Tool, ToolContext, ToolError, ToolOutput};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum PlannerError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("item not found: {0}")]
    NotFound(String),
    #[error("invalid planner state: {0}")]
    InvalidState(String),
}

// --- TodoBoard & TodoWriteTool ---

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TodoPriority {
    Low,
    #[default]
    Medium,
    High,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TodoItem {
    pub id: String,
    pub content: String,
    pub status: TodoStatus,
    #[serde(default)]
    pub priority: TodoPriority,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TodoSummary {
    pub total: usize,
    pub pending: usize,
    pub in_progress: usize,
    pub completed: usize,
    pub cancelled: usize,
}

#[derive(Debug, Clone, Default)]
pub struct TodoBoard {
    items: Arc<RwLock<Vec<TodoItem>>>,
}

impl TodoBoard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn replace(&self, items: Vec<TodoItem>) {
        let mut guard = self.items.write().expect("todo board lock poisoned");
        *guard = items;
    }

    pub fn items(&self) -> Vec<TodoItem> {
        self.items.read().expect("todo board lock poisoned").clone()
    }

    pub fn clear(&self) {
        self.items.write().expect("todo board lock poisoned").clear();
    }

    pub fn summary(&self) -> TodoSummary {
        let guard = self.items.read().expect("todo board lock poisoned");
        let mut summary = TodoSummary {
            total: guard.len(),
            ..TodoSummary::default()
        };
        for item in guard.iter() {
            match item.status {
                TodoStatus::Pending => summary.pending += 1,
                TodoStatus::InProgress => summary.in_progress += 1,
                TodoStatus::Completed => summary.completed += 1,
                TodoStatus::Cancelled => summary.cancelled += 1,
            }
        }
        summary
    }
}

pub struct TodoWriteTool {
    board: TodoBoard,
}

impl TodoWriteTool {
    pub fn new(board: TodoBoard) -> Self {
        Self { board }
    }

    pub fn board(&self) -> &TodoBoard {
        &self.board
    }
}

#[derive(Deserialize)]
struct TodoWriteArgs {
    todos: Vec<TodoItem>,
}

#[async_trait]
impl Tool for TodoWriteTool {
    fn name(&self) -> &'static str {
        "todo_write"
    }

    fn description(&self) -> &'static str {
        "Replace the current structured todo list for tracking multi-step tasks."
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "todos": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "content": { "type": "string" },
                            "status": {
                                "type": "string",
                                "enum": ["pending", "in_progress", "completed", "cancelled"]
                            },
                            "priority": {
                                "type": "string",
                                "enum": ["low", "medium", "high"]
                            }
                        },
                        "required": ["id", "content", "status"]
                    }
                }
            },
            "required": ["todos"]
        })
    }

    async fn execute(
        &self,
        _ctx: &ToolContext,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        let parsed: TodoWriteArgs =
            serde_json::from_value(args).map_err(|e| ToolError::InvalidArguments(e.to_string()))?;

        for item in &parsed.todos {
            if item.id.trim().is_empty() || item.content.trim().is_empty() {
                return Err(ToolError::InvalidArguments(
                    "todo item id and content must be non-empty".to_string(),
                ));
            }
        }

        self.board.replace(parsed.todos);
        let summary = self.board.summary();
        let output = serde_json::to_string_pretty(&summary)
            .map_err(|e| ToolError::Execution(e.to_string()))?;
        Ok(ToolOutput::ok(output))
    }
}

// --- GoalTracker ---

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    Active,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Goal {
    pub id: Uuid,
    pub title: String,
    pub description: Option<String>,
    pub status: GoalStatus,
    pub progress: u8,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Default)]
pub struct GoalTracker {
    goals: Vec<Goal>,
    storage_path: Option<PathBuf>,
}

impl GoalTracker {
    pub fn in_memory() -> Self {
        Self::default()
    }

    pub fn with_file(path: impl Into<PathBuf>) -> Self {
        Self {
            goals: Vec::new(),
            storage_path: Some(path.into()),
        }
    }

    pub fn load(path: impl Into<PathBuf>) -> Result<Self, PlannerError> {
        let path = path.into();
        if !path.exists() {
            return Ok(Self::with_file(path));
        }
        let raw = std::fs::read_to_string(&path)?;
        let goals: Vec<Goal> = serde_json::from_str(&raw)?;
        Ok(Self {
            goals,
            storage_path: Some(path),
        })
    }

    pub fn save(&self) -> Result<(), PlannerError> {
        let Some(path) = &self.storage_path else {
            return Ok(());
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(&self.goals)?;
        std::fs::write(path, json)?;
        Ok(())
    }

    pub fn create_goal(
        &mut self,
        title: impl Into<String>,
        description: Option<String>,
    ) -> Result<Goal, PlannerError> {
        let title = title.into();
        if title.trim().is_empty() {
            return Err(PlannerError::InvalidState(
                "goal title cannot be empty".to_string(),
            ));
        }
        let now = Utc::now();
        let goal = Goal {
            id: Uuid::new_v4(),
            title,
            description,
            status: GoalStatus::Active,
            progress: 0,
            created_at: now,
            updated_at: now,
        };
        self.goals.push(goal.clone());
        self.save()?;
        Ok(goal)
    }

    pub fn get(&self, id: Uuid) -> Option<&Goal> {
        self.goals.iter().find(|g| g.id == id)
    }

    pub fn list(&self) -> &[Goal] {
        &self.goals
    }

    pub fn update_status(
        &mut self,
        id: Uuid,
        status: GoalStatus,
        progress: Option<u8>,
    ) -> Result<Goal, PlannerError> {
        let idx = self
            .goals
            .iter()
            .position(|g| g.id == id)
            .ok_or_else(|| PlannerError::NotFound(id.to_string()))?;

        let clamped_progress = progress.map(|p| p.min(100));
        {
            let goal = &mut self.goals[idx];
            goal.status = status;
            if let Some(p) = clamped_progress {
                goal.progress = p;
            } else if status == GoalStatus::Completed {
                goal.progress = 100;
            }
            goal.updated_at = Utc::now();
        }
        let updated = self.goals[idx].clone();
        self.save()?;
        Ok(updated)
    }
}

// --- PlanState ---

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanState {
    pub enabled: bool,
    pub plan_path: Option<PathBuf>,
    pub updated_at: Option<DateTime<Utc>>,
}

impl PlanState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enter_plan_mode(&mut self, plan_path: impl Into<PathBuf>) {
        self.enabled = true;
        self.plan_path = Some(plan_path.into());
        self.updated_at = Some(Utc::now());
    }

    pub fn exit_plan_mode(&mut self) {
        self.enabled = false;
        self.updated_at = Some(Utc::now());
    }

    pub fn set_plan_path(&mut self, plan_path: impl Into<PathBuf>) {
        self.plan_path = Some(plan_path.into());
        self.updated_at = Some(Utc::now());
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn plan_path(&self) -> Option<&Path> {
        self.plan_path.as_deref()
    }
}

// --- ScheduleStore ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleKind {
    Cron { expression: String },
    Interval { every_seconds: u64 },
    OneShot { run_at: DateTime<Utc> },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScheduledJob {
    pub id: Uuid,
    pub name: String,
    pub prompt: String,
    pub schedule: ScheduleKind,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub last_run_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Default)]
pub struct ScheduleStore {
    jobs: Vec<ScheduledJob>,
    storage_path: Option<PathBuf>,
}

impl ScheduleStore {
    pub fn in_memory() -> Self {
        Self::default()
    }

    pub fn with_file(path: impl Into<PathBuf>) -> Self {
        Self {
            jobs: Vec::new(),
            storage_path: Some(path.into()),
        }
    }

    pub fn load(path: impl Into<PathBuf>) -> Result<Self, PlannerError> {
        let path = path.into();
        if !path.exists() {
            return Ok(Self::with_file(path));
        }
        let raw = std::fs::read_to_string(&path)?;
        let jobs: Vec<ScheduledJob> = serde_json::from_str(&raw)?;
        Ok(Self {
            jobs,
            storage_path: Some(path),
        })
    }

    pub fn save(&self) -> Result<(), PlannerError> {
        let Some(path) = &self.storage_path else {
            return Ok(());
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(&self.jobs)?;
        std::fs::write(path, json)?;
        Ok(())
    }

    pub fn add_job(
        &mut self,
        name: impl Into<String>,
        prompt: impl Into<String>,
        schedule: ScheduleKind,
    ) -> Result<ScheduledJob, PlannerError> {
        let name = name.into();
        let prompt = prompt.into();
        if name.trim().is_empty() || prompt.trim().is_empty() {
            return Err(PlannerError::InvalidState(
                "scheduled job name and prompt must be non-empty".to_string(),
            ));
        }
        let job = ScheduledJob {
            id: Uuid::new_v4(),
            name,
            prompt,
            schedule,
            enabled: true,
            created_at: Utc::now(),
            last_run_at: None,
        };
        self.jobs.push(job.clone());
        self.save()?;
        Ok(job)
    }

    pub fn get(&self, id: Uuid) -> Option<&ScheduledJob> {
        self.jobs.iter().find(|j| j.id == id)
    }

    pub fn list(&self) -> &[ScheduledJob] {
        &self.jobs
    }

    pub fn set_enabled(&mut self, id: Uuid, enabled: bool) -> Result<ScheduledJob, PlannerError> {
        let idx = self
            .jobs
            .iter()
            .position(|j| j.id == id)
            .ok_or_else(|| PlannerError::NotFound(id.to_string()))?;
        self.jobs[idx].enabled = enabled;
        let updated = self.jobs[idx].clone();
        self.save()?;
        Ok(updated)
    }

    pub fn mark_ran(
        &mut self,
        id: Uuid,
        at: DateTime<Utc>,
    ) -> Result<ScheduledJob, PlannerError> {
        let idx = self
            .jobs
            .iter()
            .position(|j| j.id == id)
            .ok_or_else(|| PlannerError::NotFound(id.to_string()))?;
        self.jobs[idx].last_run_at = Some(at);
        let updated = self.jobs[idx].clone();
        self.save()?;
        Ok(updated)
    }

    pub fn remove(&mut self, id: Uuid) -> Result<ScheduledJob, PlannerError> {
        let idx = self
            .jobs
            .iter()
            .position(|j| j.id == id)
            .ok_or_else(|| PlannerError::NotFound(id.to_string()))?;
        let removed = self.jobs.remove(idx);
        self.save()?;
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn todo_write_tool_updates_board_and_returns_summary() {
        let board = TodoBoard::new();
        let tool = TodoWriteTool::new(board.clone());
        let ctx = ToolContext::new(".");

        let args = serde_json::json!({
            "todos": [
                { "id": "1", "content": "Design crate", "status": "completed", "priority": "high" },
                { "id": "2", "content": "Write tests", "status": "in_progress", "priority": "medium" },
                { "id": "3", "content": "Wire workspace", "status": "pending" }
            ]
        });

        let out = tool.execute(&ctx, args).await.expect("todo_write succeeds");
        assert!(!out.is_error);

        let summary: TodoSummary = serde_json::from_str(&out.content).expect("valid summary json");
        assert_eq!(summary.total, 3);
        assert_eq!(summary.completed, 1);
        assert_eq!(summary.in_progress, 1);
        assert_eq!(summary.pending, 1);
        assert_eq!(board.items().len(), 3);
        assert_eq!(board.items()[2].priority, TodoPriority::Medium);
    }

    #[test]
    fn goal_tracker_persists_and_updates_status() {
        let dir = std::env::temp_dir().join(format!("aih_planner_goals_{}", Uuid::new_v4()));
        let path = dir.join("goals.json");

        let mut tracker = GoalTracker::with_file(&path);
        let goal = tracker
            .create_goal("Ship v1", Some("Complete all crates".to_string()))
            .expect("create goal");
        assert_eq!(goal.status, GoalStatus::Active);
        assert_eq!(goal.progress, 0);

        let updated = tracker
            .update_status(goal.id, GoalStatus::Completed, None)
            .expect("update goal");
        assert_eq!(updated.status, GoalStatus::Completed);
        assert_eq!(updated.progress, 100);

        let reloaded = GoalTracker::load(&path).expect("reload goals");
        assert_eq!(reloaded.list().len(), 1);
        assert_eq!(reloaded.get(goal.id).unwrap().status, GoalStatus::Completed);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_state_toggles_mode_and_tracks_path() {
        let mut state = PlanState::new();
        assert!(!state.is_enabled());
        assert!(state.plan_path().is_none());

        state.enter_plan_mode("docs/plan.md");
        assert!(state.is_enabled());
        assert_eq!(state.plan_path(), Some(Path::new("docs/plan.md")));
        assert!(state.updated_at.is_some());

        state.exit_plan_mode();
        assert!(!state.is_enabled());
        assert_eq!(state.plan_path(), Some(Path::new("docs/plan.md")));
    }

    #[test]
    fn schedule_store_manages_and_persists_jobs() {
        let dir = std::env::temp_dir().join(format!("aih_planner_sched_{}", Uuid::new_v4()));
        let path = dir.join("schedules.json");

        let mut store = ScheduleStore::with_file(&path);
        let job = store
            .add_job(
                "daily-check",
                "Check build status",
                ScheduleKind::Cron {
                    expression: "0 9 * * *".to_string(),
                },
            )
            .expect("add job");
        assert!(job.enabled);

        let disabled = store.set_enabled(job.id, false).expect("disable job");
        assert!(!disabled.enabled);

        let now = Utc::now();
        let ran = store.mark_ran(job.id, now).expect("mark ran");
        assert_eq!(ran.last_run_at, Some(now));

        let reloaded = ScheduleStore::load(&path).expect("reload store");
        assert_eq!(reloaded.list().len(), 1);
        assert!(!reloaded.get(job.id).unwrap().enabled);

        store.remove(job.id).expect("remove job");
        assert!(store.list().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
