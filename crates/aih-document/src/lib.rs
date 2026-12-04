use aih_tools::{Tool, ToolContext, ToolError, ToolOutput};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub const DEFAULT_MAX_BYTES: usize = 64 * 1024;

#[derive(Debug, Error)]
pub enum DocumentError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("binary file cannot be extracted as text: {0}")]
    UnsupportedBinary(PathBuf),
    #[error("invalid UTF-8 in document: {0}")]
    InvalidUtf8(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentFormat {
    Markdown,
    Csv,
    Json,
    Html,
    PlainText,
    Binary,
}

impl DocumentFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Csv => "csv",
            Self::Json => "json",
            Self::Html => "html",
            Self::PlainText => "plain_text",
            Self::Binary => "binary",
        }
    }
}

/// Detects the document format from a file path's extension.
pub fn detect_format(path: &Path) -> DocumentFormat {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());

    match ext.as_deref() {
        Some("md" | "markdown" | "mdx") => DocumentFormat::Markdown,
        Some("csv" | "tsv") => DocumentFormat::Csv,
        Some("json" | "jsonl" | "ndjson") => DocumentFormat::Json,
        Some("html" | "htm" | "xhtml") => DocumentFormat::Html,
        Some(
            "bin" | "exe" | "dll" | "so" | "dylib" | "o" | "a" | "wasm" | "png" | "jpg"
            | "jpeg" | "gif" | "webp" | "ico" | "pdf" | "zip" | "tar" | "gz" | "zst" | "7z"
            | "db" | "sqlite" | "sqlite3" | "class" | "pyc",
        ) => DocumentFormat::Binary,
        _ => DocumentFormat::PlainText,
    }
}

/// Extracts bounded text from `path`, reading at most `max_bytes` bytes.
pub fn extract_text(path: &Path, max_bytes: usize) -> Result<String, DocumentError> {
    let format = detect_format(path);
    if format == DocumentFormat::Binary {
        return Err(DocumentError::UnsupportedBinary(path.to_path_buf()));
    }

    if max_bytes == 0 {
        return Ok(String::new());
    }

    let file = File::open(path).map_err(|source| DocumentError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    let mut buf = Vec::new();
    file.take(max_bytes as u64)
        .read_to_end(&mut buf)
        .map_err(|source| DocumentError::Io {
            path: path.to_path_buf(),
            source,
        })?;

    if buf.contains(&0) {
        return Err(DocumentError::UnsupportedBinary(path.to_path_buf()));
    }

    let raw = decode_utf8_prefix(&buf).ok_or_else(|| DocumentError::InvalidUtf8(path.to_path_buf()))?;

    let extracted = match format {
        DocumentFormat::Html => strip_html_tags(raw),
        DocumentFormat::Json => {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) {
                let pretty = serde_json::to_string_pretty(&val).unwrap_or_else(|_| raw.to_string());
                if pretty.len() <= max_bytes {
                    pretty
                } else {
                    truncate_utf8(&pretty, max_bytes).to_string()
                }
            } else {
                raw.to_string()
            }
        }
        DocumentFormat::Markdown | DocumentFormat::Csv | DocumentFormat::PlainText => {
            raw.to_string()
        }
        DocumentFormat::Binary => unreachable!(),
    };

    Ok(truncate_utf8(&extracted, max_bytes).to_string())
}

fn decode_utf8_prefix(bytes: &[u8]) -> Option<&str> {
    match std::str::from_utf8(bytes) {
        Ok(s) => Some(s),
        Err(err) => {
            let valid_up_to = err.valid_up_to();
            // If the error is only due to an incomplete multi-byte sequence at the end
            // (from bounded reading), return the valid prefix.
            if err.error_len().is_none() {
                std::str::from_utf8(&bytes[..valid_up_to]).ok()
            } else {
                None
            }
        }
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    let mut last_was_space = false;

    for ch in input.chars() {
        match ch {
            '<' => {
                in_tag = true;
                if !last_was_space && !out.is_empty() {
                    out.push(' ');
                    last_was_space = true;
                }
            }
            '>' => {
                in_tag = false;
            }
            c if !in_tag => {
                if c.is_whitespace() {
                    if !last_was_space && !out.is_empty() {
                        out.push(' ');
                        last_was_space = true;
                    }
                } else {
                    out.push(c);
                    last_was_space = false;
                }
            }
            _ => {}
        }
    }

    out.trim().to_string()
}

pub struct ReadDocumentTool;

#[derive(Deserialize)]
struct ReadDocumentArgs {
    path: String,
    #[serde(default)]
    max_bytes: Option<usize>,
}

#[async_trait]
impl Tool for ReadDocumentTool {
    fn name(&self) -> &'static str {
        "read_document"
    }

    fn description(&self) -> &'static str {
        "Extract bounded text from a document (Markdown, CSV, JSON, HTML, or plain text)."
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "max_bytes": { "type": "integer", "minimum": 1 }
            },
            "required": ["path"]
        })
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        let parsed: ReadDocumentArgs =
            serde_json::from_value(args).map_err(|e| ToolError::InvalidArguments(e.to_string()))?;
        let path = ctx.resolve_path(&parsed.path)?;
        let format = detect_format(&path);
        let max_bytes = parsed.max_bytes.unwrap_or(DEFAULT_MAX_BYTES);

        match extract_text(&path, max_bytes) {
            Ok(text) => Ok(ToolOutput::ok(format!(
                "[format: {}]\n{}",
                format.as_str(),
                text
            ))),
            Err(err) => Ok(ToolOutput::err(err.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file_path(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        std::env::temp_dir().join(format!("aih-doc-{nanos}-{name}"))
    }

    #[test]
    fn detects_supported_document_formats() {
        assert_eq!(detect_format(Path::new("README.md")), DocumentFormat::Markdown);
        assert_eq!(detect_format(Path::new("guide.MARKDOWN")), DocumentFormat::Markdown);
        assert_eq!(detect_format(Path::new("table.csv")), DocumentFormat::Csv);
        assert_eq!(detect_format(Path::new("table.tsv")), DocumentFormat::Csv);
        assert_eq!(detect_format(Path::new("config.json")), DocumentFormat::Json);
        assert_eq!(detect_format(Path::new("events.jsonl")), DocumentFormat::Json);
        assert_eq!(detect_format(Path::new("index.html")), DocumentFormat::Html);
        assert_eq!(detect_format(Path::new("page.htm")), DocumentFormat::Html);
        assert_eq!(detect_format(Path::new("notes.txt")), DocumentFormat::PlainText);
        assert_eq!(detect_format(Path::new("image.png")), DocumentFormat::Binary);
        assert_eq!(detect_format(Path::new("archive.zip")), DocumentFormat::Binary);
    }

    #[test]
    fn extracts_bounded_text_and_respects_max_bytes() {
        let path = temp_file_path("sample.md");
        std::fs::write(&path, "# Title\n\nThis is a longer markdown document.").expect("write");

        let full = extract_text(&path, 1024).expect("extract full");
        assert_eq!(full, "# Title\n\nThis is a longer markdown document.");

        let bounded = extract_text(&path, 7).expect("extract bounded");
        assert_eq!(bounded, "# Title");
        assert!(bounded.len() <= 7);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn extracts_html_and_rejects_binary() {
        let html_path = temp_file_path("page.html");
        std::fs::write(&html_path, "<html><body><h1>Hello</h1><p>World</p></body></html>")
            .expect("write html");
        let extracted = extract_text(&html_path, 1024).expect("extract html");
        assert_eq!(extracted, "Hello World");
        let _ = std::fs::remove_file(&html_path);

        let bin_path = temp_file_path("blob.bin");
        std::fs::write(&bin_path, [0u8, 159, 146, 150]).expect("write bin");
        let err = extract_text(&bin_path, 1024).expect_err("binary rejected");
        assert!(matches!(err, DocumentError::UnsupportedBinary(_)));
        let _ = std::fs::remove_file(&bin_path);
    }

    #[tokio::test]
    async fn read_document_tool_executes_in_workspace() {
        let dir = temp_file_path("ws");
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("data.csv"), "a,b\n1,2\n").expect("write csv");

        let tool = ReadDocumentTool;
        let ctx = ToolContext::new(&dir);
        let out = tool
            .execute(&ctx, serde_json::json!({ "path": "data.csv", "max_bytes": 100 }))
            .await
            .expect("execute");

        assert!(!out.is_error);
        assert!(out.content.contains("[format: csv]"));
        assert!(out.content.contains("a,b"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
