use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TeamError {
    #[error("task not found: {0}")]
    TaskNotFound(String),
    #[error("task {task_id} already claimed by {claimed_by}")]
    TaskAlreadyClaimed { task_id: String, claimed_by: String },
    #[error("task already completed: {0}")]
    TaskAlreadyCompleted(String),
    #[error("task {task_id} is assigned to {expected}, not {actual}")]
    NotTaskOwner {
        task_id: String,
        expected: String,
        actual: String,
    },
    #[error("internal lock poisoned")]
    LockPoisoned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamTask {
    pub id: String,
    pub title: String,
    pub description: String,
    pub status: TaskStatus,
    pub assignee: Option<String>,
    pub result: Option<String>,
}

/// Thread-safe shared task board for coordinating work across team agents.
#[derive(Debug, Default)]
pub struct TaskBoard {
    tasks: Mutex<Vec<TeamTask>>,
}

impl TaskBoard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create_task(
        &self,
        title: impl Into<String>,
        description: impl Into<String>,
    ) -> Result<TeamTask, TeamError> {
        let task = TeamTask {
            id: Uuid::new_v4().to_string(),
            title: title.into(),
            description: description.into(),
            status: TaskStatus::Pending,
            assignee: None,
            result: None,
        };
        let mut guard = self.tasks.lock().map_err(|_| TeamError::LockPoisoned)?;
        guard.push(task.clone());
        Ok(task)
    }

    pub fn claim_task(
        &self,
        task_id: &str,
        agent_id: impl Into<String>,
    ) -> Result<TeamTask, TeamError> {
        let mut guard = self.tasks.lock().map_err(|_| TeamError::LockPoisoned)?;
        let task = guard
            .iter_mut()
            .find(|t| t.id == task_id)
            .ok_or_else(|| TeamError::TaskNotFound(task_id.to_string()))?;

        match task.status {
            TaskStatus::Completed => {
                return Err(TeamError::TaskAlreadyCompleted(task_id.to_string()));
            }
            TaskStatus::InProgress => {
                return Err(TeamError::TaskAlreadyClaimed {
                    task_id: task_id.to_string(),
                    claimed_by: task.assignee.clone().unwrap_or_default(),
                });
            }
            TaskStatus::Pending => {}
        }

        task.status = TaskStatus::InProgress;
        task.assignee = Some(agent_id.into());
        Ok(task.clone())
    }

    pub fn complete_task(
        &self,
        task_id: &str,
        agent_id: &str,
        result: Option<String>,
    ) -> Result<TeamTask, TeamError> {
        let mut guard = self.tasks.lock().map_err(|_| TeamError::LockPoisoned)?;
        let task = guard
            .iter_mut()
            .find(|t| t.id == task_id)
            .ok_or_else(|| TeamError::TaskNotFound(task_id.to_string()))?;

        if task.status == TaskStatus::Completed {
            return Err(TeamError::TaskAlreadyCompleted(task_id.to_string()));
        }

        if let Some(ref owner) = task.assignee
            && owner != agent_id
        {
            return Err(TeamError::NotTaskOwner {
                task_id: task_id.to_string(),
                expected: owner.clone(),
                actual: agent_id.to_string(),
            });
        }

        task.status = TaskStatus::Completed;
        if task.assignee.is_none() {
            task.assignee = Some(agent_id.to_string());
        }
        task.result = result;
        Ok(task.clone())
    }

    pub fn list_tasks(&self) -> Result<Vec<TeamTask>, TeamError> {
        let guard = self.tasks.lock().map_err(|_| TeamError::LockPoisoned)?;
        Ok(guard.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMessage {
    pub id: String,
    pub from: String,
    pub to: Option<String>,
    pub content: String,
}

/// Thread-safe message board for direct and broadcast agent-to-agent messages.
#[derive(Debug, Default)]
pub struct TeamMessageBoard {
    messages: Mutex<Vec<TeamMessage>>,
}

impl TeamMessageBoard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn send(
        &self,
        from: impl Into<String>,
        to: Option<String>,
        content: impl Into<String>,
    ) -> Result<TeamMessage, TeamError> {
        let msg = TeamMessage {
            id: Uuid::new_v4().to_string(),
            from: from.into(),
            to,
            content: content.into(),
        };
        let mut guard = self.messages.lock().map_err(|_| TeamError::LockPoisoned)?;
        guard.push(msg.clone());
        Ok(msg)
    }

    pub fn broadcast(
        &self,
        from: impl Into<String>,
        content: impl Into<String>,
    ) -> Result<TeamMessage, TeamError> {
        self.send(from, None, content)
    }

    /// Returns all messages addressed directly to `agent_id` or broadcast (`to: None`).
    pub fn messages_for(&self, agent_id: &str) -> Result<Vec<TeamMessage>, TeamError> {
        let guard = self.messages.lock().map_err(|_| TeamError::LockPoisoned)?;
        Ok(guard
            .iter()
            .filter(|m| m.to.is_none() || m.to.as_deref() == Some(agent_id))
            .cloned()
            .collect())
    }

    pub fn list_messages(&self) -> Result<Vec<TeamMessage>, TeamError> {
        let guard = self.messages.lock().map_err(|_| TeamError::LockPoisoned)?;
        Ok(guard.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_board_create_claim_complete_and_list() {
        let board = TaskBoard::new();
        let t1 = board
            .create_task("Implement parser", "Parse config files")
            .expect("create t1");
        let t2 = board
            .create_task("Write tests", "Add unit tests")
            .expect("create t2");

        assert_eq!(t1.status, TaskStatus::Pending);
        assert_eq!(board.list_tasks().expect("list").len(), 2);

        let claimed = board.claim_task(&t1.id, "agent-a").expect("claim t1");
        assert_eq!(claimed.status, TaskStatus::InProgress);
        assert_eq!(claimed.assignee.as_deref(), Some("agent-a"));

        // Second claim by another agent must fail.
        let err = board
            .claim_task(&t1.id, "agent-b")
            .expect_err("double claim rejected");
        assert_eq!(
            err,
            TeamError::TaskAlreadyClaimed {
                task_id: t1.id.clone(),
                claimed_by: "agent-a".into()
            }
        );

        // Wrong owner cannot complete.
        let err = board
            .complete_task(&t1.id, "agent-b", Some("done".into()))
            .expect_err("wrong owner rejected");
        assert_eq!(
            err,
            TeamError::NotTaskOwner {
                task_id: t1.id.clone(),
                expected: "agent-a".into(),
                actual: "agent-b".into()
            }
        );

        let completed = board
            .complete_task(&t1.id, "agent-a", Some("parser ready".into()))
            .expect("complete t1");
        assert_eq!(completed.status, TaskStatus::Completed);
        assert_eq!(completed.result.as_deref(), Some("parser ready"));

        // Second task remains pending.
        let tasks = board.list_tasks().expect("list");
        let second = tasks.iter().find(|t| t.id == t2.id).expect("t2 present");
        assert_eq!(second.status, TaskStatus::Pending);
    }

    #[test]
    fn message_board_direct_and_broadcast() {
        let board = TeamMessageBoard::new();
        board
            .send("lead", Some("worker-1".into()), "Take task 1")
            .expect("send direct");
        board
            .send("lead", Some("worker-2".into()), "Take task 2")
            .expect("send direct 2");
        board
            .broadcast("lead", "Sync at 5pm")
            .expect("broadcast");

        let all = board.list_messages().expect("list all");
        assert_eq!(all.len(), 3);

        let w1 = board.messages_for("worker-1").expect("for worker-1");
        assert_eq!(w1.len(), 2);
        assert_eq!(w1[0].content, "Take task 1");
        assert_eq!(w1[1].content, "Sync at 5pm");

        let w2 = board.messages_for("worker-2").expect("for worker-2");
        assert_eq!(w2.len(), 2);
        assert_eq!(w2[0].content, "Take task 2");
        assert_eq!(w2[1].content, "Sync at 5pm");
    }
}
