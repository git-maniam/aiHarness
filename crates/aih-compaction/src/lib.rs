use aih_llm::{LlmError, LlmProvider, LlmRequest, collect_stream};
use aih_session::{MessageRole, ProjectedMessage};
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CompactionError {
    #[error("LLM compaction failed: {0}")]
    Llm(#[from] LlmError),
    #[error("spill I/O failed at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Rough token estimate (~4 bytes per token).
pub fn estimate_tokens(messages: &[ProjectedMessage]) -> usize {
    messages
        .iter()
        .map(|m| (m.content.len() / 4).max(1) + 4)
        .sum()
}

pub fn should_compact(messages: &[ProjectedMessage], token_budget: usize) -> bool {
    estimate_tokens(messages) > token_budget
}

/// Spills oversized tool output to disk under `spill_dir` and returns a bounded preview.
pub fn spill_if_oversized(
    spill_dir: &Path,
    tool_call_id: &str,
    output: &str,
    max_bytes: usize,
) -> Result<String, CompactionError> {
    if output.len() <= max_bytes {
        return Ok(output.to_string());
    }

    std::fs::create_dir_all(spill_dir).map_err(|source| CompactionError::Io {
        path: spill_dir.to_path_buf(),
        source,
    })?;
    let safe_id: String = tool_call_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    let spill_path = spill_dir.join(format!("{safe_id}.txt"));
    std::fs::write(&spill_path, output).map_err(|source| CompactionError::Io {
        path: spill_path.clone(),
        source,
    })?;

    let preview_end = output
        .char_indices()
        .take_while(|(idx, _)| *idx < max_bytes)
        .last()
        .map(|(idx, ch)| idx + ch.len_utf8())
        .unwrap_or(0);
    let preview = &output[..preview_end];

    Ok(format!(
        "{preview}\n\n[Output truncated: {} bytes spilled to {}]",
        output.len(),
        spill_path.display()
    ))
}

/// Summarizes conversation messages into a compact summary using `LlmProvider`.
pub async fn summarize_messages(
    llm: &dyn LlmProvider,
    model: &str,
    messages: &[ProjectedMessage],
) -> Result<String, CompactionError> {
    let transcript = messages
        .iter()
        .filter(|m| m.role != MessageRole::System)
        .map(|m| format!("{:?}: {}", m.role, m.content))
        .collect::<Vec<_>>()
        .join("\n\n");

    let req = LlmRequest {
        model: model.to_string(),
        messages: vec![
            ProjectedMessage {
                role: MessageRole::System,
                content: "Summarize the key facts, decisions, file paths, and open tasks concisely.".to_string(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
            },
            ProjectedMessage {
                role: MessageRole::User,
                content: transcript,
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
            },
        ],
        tools: Vec::new(),
    };

    let stream = llm.stream(req).await?;
    let (summary, _) = collect_stream(stream, |_| {}).await?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aih_llm::{MockLlmProvider, StreamChunk};

    #[test]
    fn spill_writes_large_output_and_returns_preview() {
        let dir = std::env::temp_dir().join(format!("aih-spill-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let big = "a".repeat(200);
        let res = spill_if_oversized(&dir, "call/1", &big, 50).expect("spill");
        assert!(res.contains("200 bytes spilled"));
        assert!(dir.join("call_1.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn summarize_messages_produces_compact_text() {
        let mock = MockLlmProvider::new(vec![vec![
            StreamChunk::TextDelta("Summary: edited main.rs".into()),
            StreamChunk::Done,
        ]]);
        let msgs = vec![ProjectedMessage {
            role: MessageRole::User,
            content: "Edit main.rs".into(),
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
        }];
        let summary = summarize_messages(&mock, "mock", &msgs)
            .await
            .expect("summarize");
        assert_eq!(summary, "Summary: edited main.rs");
    }
}
