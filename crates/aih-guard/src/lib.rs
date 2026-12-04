use aih_tools::{ToolError, ToolHook, ToolOutput};
use async_trait::async_trait;
use std::sync::Mutex;

/// Detects repeated identical tool calls and blocks runaway loops once `max_repeats` is exceeded.
pub struct RepeatCallGuard {
    max_repeats: usize,
    state: Mutex<(Option<(String, String)>, usize)>,
}

impl RepeatCallGuard {
    pub fn new(max_repeats: usize) -> Self {
        Self {
            max_repeats: max_repeats.max(1),
            state: Mutex::new((None, 0)),
        }
    }
}

#[async_trait]
impl ToolHook for RepeatCallGuard {
    async fn pre_execute(&self, name: &str, args: &mut serde_json::Value) -> Result<(), ToolError> {
        let key = (name.to_string(), args.to_string());
        let mut guard = self.state.lock().expect("guard lock");
        if guard.0.as_ref() == Some(&key) {
            guard.1 += 1;
            if guard.1 > self.max_repeats {
                return Err(ToolError::Execution(format!(
                    "RepeatCallGuard: tool '{name}' called {} consecutive times with identical arguments",
                    guard.1
                )));
            }
        } else {
            guard.0 = Some(key);
            guard.1 = 1;
        }
        Ok(())
    }

    async fn post_execute(&self, _name: &str, _output: &mut ToolOutput) -> Result<(), ToolError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn repeat_guard_blocks_after_threshold() {
        let guard = RepeatCallGuard::new(2);
        let mut args = serde_json::json!({"path": "a.txt"});
        assert!(guard.pre_execute("read_file", &mut args).await.is_ok());
        assert!(guard.pre_execute("read_file", &mut args).await.is_ok());
        assert!(guard.pre_execute("read_file", &mut args).await.is_err());

        let mut other = serde_json::json!({"path": "b.txt"});
        assert!(guard.pre_execute("read_file", &mut other).await.is_ok());
    }
}
