use chrono::Local;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ContextError {
    #[error("failed to read instruction file {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Debug, Clone)]
pub struct ContextAssembler {
    pub workspace_root: PathBuf,
    pub base_instructions: String,
    pub max_file_bytes: usize,
}

impl ContextAssembler {
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            base_instructions: "You are aiHarness (aih), a pure-Rust AI coding and automation agent.".to_string(),
            max_file_bytes: 32 * 1024,
        }
    }

    /// Discovers workspace instruction files (`AIH.md`, `AGENTS.md`) and assembles
    /// the system prompt with current workspace path and local timestamp.
    pub fn build_system_prompt(&self) -> String {
        let mut sections = vec![
            self.base_instructions.clone(),
            format!("Workspace: {}", self.workspace_root.display()),
            format!("Local time: {}", Local::now().to_rfc3339()),
        ];

        for name in ["AIH.md", "AGENTS.md"] {
            let path = self.workspace_root.join(name);
            if path.is_file()
                && let Ok(content) = std::fs::read_to_string(&path)
                && !content.trim().is_empty()
            {
                let truncated = if content.len() > self.max_file_bytes {
                    &content[..self.max_file_bytes]
                } else {
                    &content
                };
                sections.push(format!("## Workspace Instructions ({name})\n{truncated}"));
            }
        }

        sections.join("\n\n")
    }

    /// Expands `@relative/path` references in user prompts when they point to existing files
    /// inside `workspace_root`.
    pub fn expand_at_references(&self, prompt: &str) -> String {
        let mut additions = Vec::new();
        for token in prompt.split_whitespace() {
            if let Some(rel) = token.strip_prefix('@')
                && !rel.is_empty()
            {
                let candidate = Path::new(rel);
                if !candidate.is_absolute() && !rel.contains("..") {
                    let full = self.workspace_root.join(candidate);
                    if full.is_file()
                        && let Ok(content) = std::fs::read_to_string(&full)
                    {
                        let snippet = if content.len() > self.max_file_bytes {
                            &content[..self.max_file_bytes]
                        } else {
                            &content
                        };
                        additions.push(format!("<file path=\"{rel}\">\n{snippet}\n</file>"));
                    }
                }
            }
        }

        if additions.is_empty() {
            prompt.to_string()
        } else {
            format!("{prompt}\n\n{}", additions.join("\n\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_agents_md_and_expands_at_refs() {
        let dir = std::env::temp_dir().join(format!("aih-ctx-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("AGENTS.md"), "Always run cargo test.").expect("write agents");
        std::fs::write(dir.join("notes.txt"), "hello context").expect("write notes");

        let asm = ContextAssembler::new(&dir);
        let sys = asm.build_system_prompt();
        assert!(sys.contains("Always run cargo test."));

        let expanded = asm.expand_at_references("Check @notes.txt please");
        assert!(expanded.contains("<file path=\"notes.txt\">"));
        assert!(expanded.contains("hello context"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
