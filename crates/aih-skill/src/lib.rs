use aih_tools::{Tool, ToolContext, ToolError, ToolOutput};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SkillError {
    #[error("skill I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("skill not found: {0}")]
    NotFound(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillEntry {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

#[derive(Debug, Default, Clone)]
pub struct SkillCatalog {
    skills: BTreeMap<String, SkillEntry>,
}

impl SkillCatalog {
    pub fn discover(dirs: &[PathBuf]) -> Result<Self, SkillError> {
        let mut skills = BTreeMap::new();

        for dir in dirs {
            if !dir.is_dir() {
                continue;
            }
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let subdir = entry.path();
                if !subdir.is_dir() {
                    continue;
                }
                let skill_file = subdir.join("SKILL.md");
                if !skill_file.is_file() {
                    continue;
                }
                let content = fs::read_to_string(&skill_file)?;
                let fallback_name = entry.file_name().to_string_lossy().into_owned();
                let (name, description) = parse_skill_metadata(&content, &fallback_name);
                skills.entry(name.clone()).or_insert(SkillEntry {
                    name,
                    description,
                    path: skill_file,
                });
            }
        }

        Ok(Self { skills })
    }

    pub fn list(&self) -> Vec<&SkillEntry> {
        self.skills.values().collect()
    }

    pub fn get(&self, name: &str) -> Option<&SkillEntry> {
        self.skills.get(name)
    }

    pub fn load(&self, name: &str) -> Result<String, SkillError> {
        let entry = self
            .skills
            .get(name)
            .ok_or_else(|| SkillError::NotFound(name.to_string()))?;
        Ok(fs::read_to_string(&entry.path)?)
    }
}

fn parse_skill_metadata(content: &str, fallback_name: &str) -> (String, String) {
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut body_start = 0usize;

    let normalized = content.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();

    if lines.first().map(|l| l.trim()) == Some("---")
        && let Some(end_idx) = lines.iter().skip(1).position(|l| l.trim() == "---")
    {
        let closing_idx = end_idx + 1;
        for line in &lines[1..closing_idx] {
            if let Some((key, val)) = line.split_once(':') {
                let key = key.trim();
                let val = strip_quotes(val.trim());
                if !val.is_empty() {
                    match key {
                        "name" => name = Some(val.to_string()),
                        "description" => description = Some(val.to_string()),
                        _ => {}
                    }
                }
            }
        }
        body_start = closing_idx + 1;
    }

    let resolved_name = name.unwrap_or_else(|| fallback_name.to_string());
    let resolved_desc = description.unwrap_or_else(|| {
        lines[body_start..]
            .iter()
            .map(|l| l.trim())
            .find(|l| !l.is_empty())
            .map(|l| l.trim_start_matches('#').trim().to_string())
            .unwrap_or_default()
    });

    (resolved_name, resolved_desc)
}

fn strip_quotes(s: &str) -> &str {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// Tool that loads a discovered `SKILL.md` file by skill name.
pub struct LoadSkillTool {
    catalog: Arc<SkillCatalog>,
}

impl LoadSkillTool {
    pub fn new(catalog: Arc<SkillCatalog>) -> Self {
        Self { catalog }
    }
}

#[derive(Deserialize)]
struct LoadSkillArgs {
    name: String,
}

#[async_trait]
impl Tool for LoadSkillTool {
    fn name(&self) -> &'static str {
        "load_skill"
    }

    fn description(&self) -> &'static str {
        "Load the full instructions for a discovered skill by name."
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Name of the skill to load."
                }
            },
            "required": ["name"]
        })
    }

    async fn execute(
        &self,
        _ctx: &ToolContext,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        let parsed: LoadSkillArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArguments(e.to_string()))?;

        match self.catalog.load(&parsed.name) {
            Ok(content) => Ok(ToolOutput::ok(content)),
            Err(SkillError::NotFound(_)) => {
                Ok(ToolOutput::err(format!("Unknown skill: {}", parsed.name)))
            }
            Err(SkillError::Io(e)) => Err(ToolError::Execution(e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_test_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("{prefix}_{}_{}", std::process::id(), nanos));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn discovers_frontmatter_and_fallback_skills() {
        let root = temp_test_dir("aih_skill_discover");
        let alpha_dir = root.join("alpha");
        let beta_dir = root.join("beta");
        fs::create_dir_all(&alpha_dir).unwrap();
        fs::create_dir_all(&beta_dir).unwrap();

        fs::write(
            alpha_dir.join("SKILL.md"),
            "---\nname: custom-alpha\ndescription: \"Alpha skill description\"\n---\n\n# Alpha\nBody here.\n",
        )
        .unwrap();
        fs::write(
            beta_dir.join("SKILL.md"),
            "# Beta Heading\nFollow these steps.\n",
        )
        .unwrap();

        let catalog = SkillCatalog::discover(std::slice::from_ref(&root)).unwrap();
        assert_eq!(catalog.list().len(), 2);

        let alpha = catalog.get("custom-alpha").unwrap();
        assert_eq!(alpha.description, "Alpha skill description");

        let beta = catalog.get("beta").unwrap();
        assert_eq!(beta.description, "Beta Heading");

        fs::remove_dir_all(&root).unwrap();
    }

    fn block_on<F: std::future::Future>(fut: F) -> F::Output {
        use std::pin::pin;
        use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
        const VTABLE: RawWakerVTable = RawWakerVTable::new(
            |p| RawWaker::new(p, &VTABLE),
            |_| {},
            |_| {},
            |_| {},
        );
        let waker = unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) };
        let mut cx = Context::from_waker(&waker);
        let mut fut = pin!(fut);
        loop {
            match fut.as_mut().poll(&mut cx) {
                Poll::Ready(out) => return out,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    #[test]
    fn executes_load_skill_tool_in_temp_dir() {
        let root = temp_test_dir("aih_skill_tool");
        let skill_dir = root.join("deploy");
        fs::create_dir_all(&skill_dir).unwrap();
        let skill_body = "---\nname: deploy\ndescription: Deploy the app\n---\n\nRun `cargo build --release`.\n";
        fs::write(skill_dir.join("SKILL.md"), skill_body).unwrap();

        let catalog = Arc::new(SkillCatalog::discover(std::slice::from_ref(&root)).unwrap());
        let tool = LoadSkillTool::new(catalog);
        let ctx = ToolContext::new(&root);

        let ok = block_on(tool.execute(&ctx, serde_json::json!({ "name": "deploy" }))).unwrap();
        assert!(!ok.is_error);
        assert_eq!(ok.content, skill_body);

        let missing =
            block_on(tool.execute(&ctx, serde_json::json!({ "name": "nonexistent" }))).unwrap();
        assert!(missing.is_error);
        assert!(missing.content.contains("Unknown skill: nonexistent"));

        fs::remove_dir_all(&root).unwrap();
    }
}
