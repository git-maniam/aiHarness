use aih_tools::{Tool, ToolContext, ToolError, ToolOutput};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const DEFAULT_MAX_FETCH_BYTES: usize = 1024 * 1024; // 1 MiB

#[derive(Debug, Error)]
pub enum WebError {
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("unsupported URL scheme: {0} (only http and https are allowed)")]
    UnsupportedScheme(String),
    #[error("request failed: {0}")]
    RequestFailed(#[from] reqwest::Error),
    #[error("HTTP error status: {0}")]
    HttpStatus(u16),
    #[error("search provider error: {0}")]
    SearchFailed(String),
}

/// Strip `<script>`/`<style>` blocks, remove HTML tags, decode basic entities,
/// and collapse whitespace into single spaces.
pub fn html_to_readable_text(html: &str) -> String {
    let without_blocks = strip_tag_block(&strip_tag_block(html, "script"), "style");

    let mut stripped = String::with_capacity(without_blocks.len());
    let mut in_tag = false;
    for ch in without_blocks.chars() {
        match ch {
            '<' => {
                in_tag = true;
                stripped.push(' ');
            }
            '>' => {
                in_tag = false;
            }
            _ if !in_tag => stripped.push(ch),
            _ => {}
        }
    }

    let decoded = decode_basic_entities(&stripped);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_tag_block(input: &str, tag_name: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let open_pat = format!("<{tag_name}");
    let close_pat = format!("</{tag_name}>");

    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;

    while let Some(rel_start) = lower[cursor..].find(&open_pat) {
        let start = cursor + rel_start;
        // Ensure the tag name is followed by whitespace, '>', or '/'
        let after_name = start + open_pat.len();
        let is_exact_tag = lower[after_name..]
            .chars()
            .next()
            .is_some_and(|c| c.is_whitespace() || c == '>' || c == '/');

        if !is_exact_tag {
            out.push_str(&input[cursor..after_name]);
            cursor = after_name;
            continue;
        }

        out.push_str(&input[cursor..start]);

        if let Some(rel_end) = lower[after_name..].find(&close_pat) {
            cursor = after_name + rel_end + close_pat.len();
        } else {
            // Unclosed tag block: drop the remainder
            cursor = input.len();
            break;
        }
    }

    if cursor < input.len() {
        out.push_str(&input[cursor..]);
    }
    out
}

fn decode_basic_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(amp_idx) = rest.find('&') {
        out.push_str(&rest[..amp_idx]);
        let after_amp = &rest[amp_idx..];
        if let Some(semi_idx) = after_amp.find(';') {
            let entity = &after_amp[..=semi_idx];
            if let Some(decoded) = decode_entity(entity) {
                out.push_str(&decoded);
                rest = &after_amp[semi_idx + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &rest[amp_idx + 1..];
    }

    out.push_str(rest);
    out
}

fn decode_entity(entity: &str) -> Option<String> {
    match entity {
        "&amp;" => Some("&".to_string()),
        "&lt;" => Some("<".to_string()),
        "&gt;" => Some(">".to_string()),
        "&quot;" => Some("\"".to_string()),
        "&#39;" | "&apos;" => Some("'".to_string()),
        "&nbsp;" => Some(" ".to_string()),
        _ if entity.starts_with("&#x") || entity.starts_with("&#X") => {
            let hex = &entity[3..entity.len() - 1];
            u32::from_str_radix(hex, 16)
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string())
        }
        _ if entity.starts_with("&#") => {
            let dec = &entity[2..entity.len() - 1];
            dec.parse::<u32>()
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string())
        }
        _ => None,
    }
}

/// Validate that a URL is well-formed and uses `http` or `https` with a host.
pub fn validate_http_url(raw_url: &str) -> Result<reqwest::Url, WebError> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(WebError::InvalidUrl("URL must not be empty".to_string()));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| WebError::InvalidUrl(e.to_string()))?;

    match parsed.scheme() {
        "http" | "https" => {}
        other => return Err(WebError::UnsupportedScheme(other.to_string())),
    }

    if !parsed.has_host() {
        return Err(WebError::InvalidUrl("URL must include a host".to_string()));
    }

    Ok(parsed)
}

#[derive(Debug, Clone)]
pub struct WebFetchTool {
    client: reqwest::Client,
    max_bytes: usize,
}

impl Default for WebFetchTool {
    fn default() -> Self {
        Self::new()
    }
}

impl WebFetchTool {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::new(),
            max_bytes: DEFAULT_MAX_FETCH_BYTES,
        }
    }

    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            client: reqwest::Client::new(),
            max_bytes,
        }
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub async fn fetch(&self, raw_url: &str, raw_mode: bool) -> Result<String, WebError> {
        let url = validate_http_url(raw_url)?;
        let mut response = self.client.get(url).send().await?;

        let status = response.status();
        if !status.is_success() {
            return Err(WebError::HttpStatus(status.as_u16()));
        }

        let is_html = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/html"));

        let mut buf = Vec::new();
        let mut truncated = false;
        while let Some(chunk) = response.chunk().await? {
            let remaining = self.max_bytes.saturating_sub(buf.len());
            if remaining == 0 {
                truncated = true;
                break;
            }
            if chunk.len() > remaining {
                buf.extend_from_slice(&chunk[..remaining]);
                truncated = true;
                break;
            }
            buf.extend_from_slice(&chunk);
        }

        let text = String::from_utf8_lossy(&buf).into_owned();
        let mut rendered = if !raw_mode && is_html {
            html_to_readable_text(&text)
        } else {
            text
        };

        if truncated {
            rendered.push_str("\n\n[truncated]");
        }

        Ok(rendered)
    }
}

#[derive(Debug, Deserialize)]
struct WebFetchArgs {
    url: String,
    #[serde(default)]
    raw: bool,
}

#[async_trait]
impl Tool for WebFetchTool {
    fn name(&self) -> &'static str {
        "web_fetch"
    }

    fn description(&self) -> &'static str {
        "Fetch content from an HTTP or HTTPS URL, returning readable text."
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "url": {
                    "type": "string",
                    "description": "HTTP or HTTPS URL to fetch"
                },
                "raw": {
                    "type": "boolean",
                    "description": "Return raw response body without HTML-to-text conversion"
                }
            },
            "required": ["url"]
        })
    }

    async fn execute(
        &self,
        _ctx: &ToolContext,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        let parsed: WebFetchArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArguments(e.to_string()))?;

        match self.fetch(&parsed.url, parsed.raw).await {
            Ok(content) => Ok(ToolOutput::ok(content)),
            Err(WebError::InvalidUrl(msg)) => Err(ToolError::InvalidArguments(msg)),
            Err(WebError::UnsupportedScheme(scheme)) => Err(ToolError::InvalidArguments(format!(
                "unsupported URL scheme '{scheme}': only http and https are allowed"
            ))),
            Err(e) => Err(ToolError::Execution(e.to_string())),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

#[async_trait]
pub trait WebSearchProvider: Send + Sync {
    async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>, WebError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_to_readable_text_strips_scripts_styles_tags_and_entities() {
        let html = r#"
            <!DOCTYPE html>
            <html>
              <head>
                <title>Test &amp; Demo</title>
                <style type="text/css">body { color: red; }</style>
                <SCRIPT>console.log("hidden");</SCRIPT>
              </head>
              <body>
                <h1>Hello   &lt;World&gt;</h1>
                <p>First&nbsp;paragraph &quot;quoted&quot; &#39;single&#39;.</p>
                <p>Second&#x20;line</p>
              </body>
            </html>
        "#;

        let text = html_to_readable_text(html);
        assert_eq!(
            text,
            "Test & Demo Hello <World> First paragraph \"quoted\" 'single'. Second line"
        );
    }

    #[test]
    fn html_to_readable_text_handles_unclosed_script() {
        let html = "<p>Visible</p><script>alert(1)";
        assert_eq!(html_to_readable_text(html), "Visible");
    }

    #[test]
    fn validate_http_url_accepts_http_and_https() {
        assert!(validate_http_url("https://example.com/path?q=1").is_ok());
        assert!(validate_http_url("http://localhost:8080/health").is_ok());
    }

    #[test]
    fn validate_http_url_rejects_non_http_schemes_and_invalid_urls() {
        assert!(matches!(
            validate_http_url("file:///etc/passwd"),
            Err(WebError::UnsupportedScheme(s)) if s == "file"
        ));
        assert!(matches!(
            validate_http_url("ftp://example.com/file"),
            Err(WebError::UnsupportedScheme(s)) if s == "ftp"
        ));
        assert!(matches!(
            validate_http_url("javascript:alert(1)"),
            Err(WebError::UnsupportedScheme(s)) if s == "javascript"
        ));
        assert!(matches!(
            validate_http_url(""),
            Err(WebError::InvalidUrl(_))
        ));
        assert!(matches!(
            validate_http_url("not a url"),
            Err(WebError::InvalidUrl(_))
        ));
        assert!(matches!(
            validate_http_url("https://"),
            Err(WebError::InvalidUrl(_))
        ));
    }

    #[tokio::test]
    async fn web_fetch_tool_rejects_non_http_urls_on_execute() {
        let tool = WebFetchTool::new();
        let ctx = ToolContext::new("/tmp");
        let err = tool
            .execute(&ctx, serde_json::json!({ "url": "file:///etc/hosts" }))
            .await
            .unwrap_err();

        assert!(matches!(err, ToolError::InvalidArguments(_)));
    }
}
