use aih_llm::ToolSchema;
use aih_sandbox::{SandboxPolicy, build_sandboxed_shell_command};
use async_trait::async_trait;
use grep_regex::RegexMatcher;
use grep_searcher::Searcher;
use grep_searcher::sinks::UTF8;
use ignore::WalkBuilder;
use serde::Deserialize;
use similar::TextDiff;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ToolError {
    #[error("unknown tool: {0}")]
    UnknownTool(String),
    #[error("invalid arguments: {0}")]
    InvalidArguments(String),
    #[error("execution failed: {0}")]
    Execution(String),
}

#[derive(Debug, Clone)]
pub struct ToolContext {
    pub workspace_root: PathBuf,
    pub sandbox: SandboxPolicy,
}

impl ToolContext {
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        let root = workspace_root.into();
        let sandbox = SandboxPolicy::workspace_scoped(&root);
        Self {
            workspace_root: root,
            sandbox,
        }
    }

    pub fn resolve_path(&self, raw: &str) -> Result<PathBuf, ToolError> {
        let candidate = Path::new(raw);
        let joined = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            self.workspace_root.join(candidate)
        };
        Ok(joined)
    }
}

#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
}

impl ToolOutput {
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: false,
        }
    }

    pub fn err(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
        }
    }
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn parameters(&self) -> serde_json::Value;
    async fn execute(&self, ctx: &ToolContext, args: serde_json::Value) -> Result<ToolOutput, ToolError>;

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().to_string(),
            description: self.description().to_string(),
            parameters: self.parameters(),
        }
    }
}

#[async_trait]
pub trait ToolHook: Send + Sync {
    async fn pre_execute(&self, _name: &str, _args: &mut serde_json::Value) -> Result<(), ToolError> {
        Ok(())
    }
    async fn post_execute(&self, _name: &str, _output: &mut ToolOutput) -> Result<(), ToolError> {
        Ok(())
    }
}

#[derive(Default)]
pub struct ToolRegistry {
    tools: HashMap<String, Arc<dyn Tool>>,
    hooks: Vec<Arc<dyn ToolHook>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_builtins() -> Self {
        let mut reg = Self::new();
        reg.register(Arc::new(ReadFileTool));
        reg.register(Arc::new(WriteFileTool));
        reg.register(Arc::new(EditFileTool));
        reg.register(Arc::new(ListDirTool));
        reg.register(Arc::new(FindFilesTool));
        reg.register(Arc::new(GrepSearchTool));
        reg.register(Arc::new(BashTool));
        reg
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.name().to_string(), tool);
    }

    pub fn register_hook(&mut self, hook: Arc<dyn ToolHook>) {
        self.hooks.push(hook);
    }

    pub fn schemas(&self) -> Vec<ToolSchema> {
        let mut list: Vec<_> = self.tools.values().map(|t| t.schema()).collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list
    }

    pub async fn execute(
        &self,
        ctx: &ToolContext,
        name: &str,
        args_json: &str,
    ) -> ToolOutput {
        let Some(tool) = self.tools.get(name).cloned() else {
            return ToolOutput::err(format!("Unknown tool: {name}"));
        };

        let mut args: serde_json::Value = if args_json.trim().is_empty() {
            serde_json::json!({})
        } else {
            match serde_json::from_str(args_json) {
                Ok(v) => v,
                Err(e) => return ToolOutput::err(format!("Invalid JSON arguments: {e}")),
            }
        };

        for hook in &self.hooks {
            if let Err(e) = hook.pre_execute(name, &mut args).await {
                return ToolOutput::err(e.to_string());
            }
        }

        let mut output = match tool.execute(ctx, args).await {
            Ok(out) => out,
            Err(e) => ToolOutput::err(e.to_string()),
        };

        for hook in &self.hooks {
            if let Err(e) = hook.post_execute(name, &mut output).await {
                return ToolOutput::err(e.to_string());
            }
        }

        output
    }
}

// --- Built-in tools ---

pub struct ReadFileTool;

#[derive(Deserialize)]
struct ReadFileArgs {
    path: String,
    #[serde(default)]
    start_line: Option<usize>,
    #[serde(default)]
    end_line: Option<usize>,
}

#[async_trait]
impl Tool for ReadFileTool {
    fn name(&self) -> &'static str {
        "read_file"
    }
    fn description(&self) -> &'static str {
        "Read the contents of a UTF-8 text file, optionally sliced by 1-based line range."
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "start_line": { "type": "integer" },
                "end_line": { "type": "integer" }
            },
            "required": ["path"]
        })
    }
    async fn execute(&self, ctx: &ToolContext, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let parsed: ReadFileArgs =
            serde_json::from_value(args).map_err(|e| ToolError::InvalidArguments(e.to_string()))?;
        let path = ctx.resolve_path(&parsed.path)?;
        let content = tokio::fs::read_to_string(&path)
            .await
            .map_err(|e| ToolError::Execution(format!("{}: {e}", path.display())))?;

        let lines: Vec<&str> = content.lines().collect();
        let start = parsed.start_line.unwrap_or(1).max(1);
        let end = parsed.end_line.unwrap_or(lines.len()).min(lines.len());
        if start > end && !lines.is_empty() {
            return Ok(ToolOutput::ok(""));
        }
        let slice = if lines.is_empty() {
            String::new()
        } else {
            lines[start - 1..end]
                .iter()
                .enumerate()
                .map(|(i, l)| format!("{}: {l}", start + i))
                .collect::<Vec<_>>()
                .join("\n")
        };
        Ok(ToolOutput::ok(slice))
    }
}

pub struct WriteFileTool;

#[derive(Deserialize)]
struct WriteFileArgs {
    path: String,
    content: String,
}

#[async_trait]
impl Tool for WriteFileTool {
    fn name(&self) -> &'static str {
        "write_file"
    }
    fn description(&self) -> &'static str {
        "Create or overwrite a file with UTF-8 content."
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "content": { "type": "string" }
            },
            "required": ["path", "content"]
        })
    }
    async fn execute(&self, ctx: &ToolContext, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let parsed: WriteFileArgs =
            serde_json::from_value(args).map_err(|e| ToolError::InvalidArguments(e.to_string()))?;
        let path = ctx.resolve_path(&parsed.path)?;
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| ToolError::Execution(e.to_string()))?;
        }
        tokio::fs::write(&path, &parsed.content)
            .await
            .map_err(|e| ToolError::Execution(e.to_string()))?;
        Ok(ToolOutput::ok(format!(
            "Wrote {} bytes to {}",
            parsed.content.len(),
            path.display()
        )))
    }
}

pub struct ListDirTool;

#[derive(Deserialize)]
struct ListDirArgs {
    #[serde(default = "default_dot")]
    path: String,
}

fn default_dot() -> String {
    ".".to_string()
}

#[async_trait]
impl Tool for ListDirTool {
    fn name(&self) -> &'static str {
        "list_dir"
    }
    fn description(&self) -> &'static str {
        "List files and subdirectories in a directory."
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" }
            }
        })
    }
    async fn execute(&self, ctx: &ToolContext, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let parsed: ListDirArgs =
            serde_json::from_value(args).map_err(|e| ToolError::InvalidArguments(e.to_string()))?;
        let path = ctx.resolve_path(&parsed.path)?;
        let mut entries = tokio::fs::read_dir(&path)
            .await
            .map_err(|e| ToolError::Execution(e.to_string()))?;
        let mut names = Vec::new();
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|e| ToolError::Execution(e.to_string()))?
        {
            let is_dir = entry
                .file_type()
                .await
                .map(|ft| ft.is_dir())
                .unwrap_or(false);
            let name = entry.file_name().to_string_lossy().to_string();
            names.push(if is_dir { format!("{name}/") } else { name });
        }
        names.sort();
        Ok(ToolOutput::ok(names.join("\n")))
    }
}

pub struct GrepSearchTool;

#[derive(Deserialize)]
struct GrepArgs {
    pattern: String,
    #[serde(default = "default_dot")]
    path: String,
}

#[async_trait]
impl Tool for GrepSearchTool {
    fn name(&self) -> &'static str {
        "grep_search"
    }
    fn description(&self) -> &'static str {
        "Search files using ripgrep's ignore and grep-searcher engine."
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string" },
                "path": { "type": "string" }
            },
            "required": ["pattern"]
        })
    }
    async fn execute(&self, ctx: &ToolContext, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let parsed: GrepArgs =
            serde_json::from_value(args).map_err(|e| ToolError::InvalidArguments(e.to_string()))?;
        let root = ctx.resolve_path(&parsed.path)?;
        let matcher = RegexMatcher::new(&parsed.pattern)
            .map_err(|e| ToolError::InvalidArguments(e.to_string()))?;

        let matches = tokio::task::spawn_blocking(move || {
            let mut results = Vec::new();
            let mut searcher = Searcher::new();
            for entry in WalkBuilder::new(&root).build().flatten() {
                if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
                    continue;
                }
                let file_path = entry.path().to_path_buf();
                let _ = searcher.search_path(
                    &matcher,
                    &file_path,
                    UTF8(|line_num, line| {
                        results.push(format!("{}:{line_num}: {}", file_path.display(), line.trim_end()));
                        Ok(results.len() < 200)
                    }),
                );
                if results.len() >= 200 {
                    break;
                }
            }
            results
        })
        .await
        .map_err(|e| ToolError::Execution(e.to_string()))?;

        Ok(ToolOutput::ok(matches.join("\n")))
    }
}

pub struct BashTool;

#[derive(Deserialize)]
struct BashArgs {
    command: String,
}

#[async_trait]
impl Tool for BashTool {
    fn name(&self) -> &'static str {
        "bash"
    }
    fn description(&self) -> &'static str {
        "Run a shell command inside the workspace sandbox."
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "command": { "type": "string" }
            },
            "required": ["command"]
        })
    }
    async fn execute(&self, ctx: &ToolContext, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let parsed: BashArgs =
            serde_json::from_value(args).map_err(|e| ToolError::InvalidArguments(e.to_string()))?;

        let mut cmd = build_sandboxed_shell_command(&parsed.command, &ctx.sandbox)
            .map_err(|e| ToolError::Execution(e.to_string()))?;

        let output = cmd
            .output()
            .await
            .map_err(|e| ToolError::Execution(e.to_string()))?;

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let combined = if stderr.is_empty() {
            stdout.to_string()
        } else if stdout.is_empty() {
            stderr.to_string()
        } else {
            format!("{stdout}\n{stderr}")
        };

        if output.status.success() {
            Ok(ToolOutput::ok(combined))
        } else {
            Ok(ToolOutput::err(format!(
                "Exit code {:?}:\n{combined}",
                output.status.code()
            )))
        }
    }
}

pub struct EditFileTool;

#[derive(Deserialize)]
struct EditFileArgs {
    path: String,
    target: String,
    replacement: String,
}

#[async_trait]
impl Tool for EditFileTool {
    fn name(&self) -> &'static str {
        "edit_file"
    }
    fn description(&self) -> &'static str {
        "Replace an exact target substring in a UTF-8 file and return a unified diff."
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "target": { "type": "string" },
                "replacement": { "type": "string" }
            },
            "required": ["path", "target", "replacement"]
        })
    }
    async fn execute(&self, ctx: &ToolContext, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let parsed: EditFileArgs =
            serde_json::from_value(args).map_err(|e| ToolError::InvalidArguments(e.to_string()))?;
        let path = ctx.resolve_path(&parsed.path)?;
        let original = tokio::fs::read_to_string(&path)
            .await
            .map_err(|e| ToolError::Execution(format!("{}: {e}", path.display())))?;
        if !original.contains(&parsed.target) {
            return Ok(ToolOutput::err(format!(
                "Target text not found in {}",
                path.display()
            )));
        }
        let updated = original.replacen(&parsed.target, &parsed.replacement, 1);
        tokio::fs::write(&path, &updated)
            .await
            .map_err(|e| ToolError::Execution(e.to_string()))?;

        let diff = TextDiff::from_lines(&original, &updated)
            .unified_diff()
            .header(&parsed.path, &parsed.path)
            .to_string();
        Ok(ToolOutput::ok(diff))
    }
}

pub struct FindFilesTool;

#[derive(Deserialize)]
struct FindFilesArgs {
    #[serde(default = "default_dot")]
    path: String,
    #[serde(default)]
    substring: Option<String>,
}

#[async_trait]
impl Tool for FindFilesTool {
    fn name(&self) -> &'static str {
        "find_files"
    }
    fn description(&self) -> &'static str {
        "Walk workspace files respecting .gitignore, optionally filtering by path substring."
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "substring": { "type": "string" }
            }
        })
    }
    async fn execute(&self, ctx: &ToolContext, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let parsed: FindFilesArgs =
            serde_json::from_value(args).map_err(|e| ToolError::InvalidArguments(e.to_string()))?;
        let root = ctx.resolve_path(&parsed.path)?;
        let filter = parsed.substring;
        let files = tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            for entry in WalkBuilder::new(&root).build().flatten() {
                if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
                    continue;
                }
                let p = entry.path().to_string_lossy().to_string();
                if let Some(ref f) = filter
                    && !p.contains(f)
                {
                    continue;
                }
                out.push(p);
                if out.len() >= 500 {
                    break;
                }
            }
            out
        })
        .await
        .map_err(|e| ToolError::Execution(e.to_string()))?;
        Ok(ToolOutput::ok(files.join("\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn registry_executes_write_and_read() {
        let dir = std::env::temp_dir().join("aih-tools-test");
        let _ = tokio::fs::remove_dir_all(&dir).await;
        tokio::fs::create_dir_all(&dir).await.expect("mkdir");

        let ctx = ToolContext::new(&dir);
        let reg = ToolRegistry::with_builtins();

        let write_out = reg
            .execute(&ctx, "write_file", r#"{"path":"hello.txt","content":"line1\nline2"}"#)
            .await;
        assert!(!write_out.is_error);

        let read_out = reg
            .execute(&ctx, "read_file", r#"{"path":"hello.txt"}"#)
            .await;
        assert!(!read_out.is_error);
        assert!(read_out.content.contains("1: line1"));
        assert!(read_out.content.contains("2: line2"));

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
