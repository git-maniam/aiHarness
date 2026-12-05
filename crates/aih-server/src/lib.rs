use aih_config::AihConfig;
use aih_core::{AgentError, AgentEvent, AgentLoop};
use aih_interaction::{ApprovalDecision, ApprovalHandler};
use aih_session::{SessionEvent, SessionId, SessionStore, SessionSummary};
use aih_tools::ToolContext;
use axum::extract::{Path, State};
use axum::http::{StatusCode, Uri, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ignore::WalkBuilder;
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_util::sync::CancellationToken;
use tower_http::cors::CorsLayer;

#[derive(RustEmbed)]
#[folder = "web-dist/"]
struct WebAssets;

pub type PendingApprovals = Arc<Mutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>>;

/// Server-backed approval handler that broadcasts `ApprovalRequested` over SSE
/// and awaits human resolution via `POST /api/approvals/{id}`.
pub struct ServerApprovalHandler {
    pub events: tokio::sync::broadcast::Sender<AgentEvent>,
    pub pending: PendingApprovals,
}

#[async_trait::async_trait]
impl ApprovalHandler for ServerApprovalHandler {
    async fn request_approval(&self, tool_name: &str, args: &serde_json::Value) -> ApprovalDecision {
        let approval_id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(approval_id.clone(), tx);
        }
        let _ = self.events.send(AgentEvent::ApprovalRequested {
            session_id: String::new(),
            approval_id: approval_id.clone(),
            tool_name: tool_name.to_string(),
            arguments_json: args.to_string(),
        });
        match tokio::time::timeout(std::time::Duration::from_secs(300), rx).await {
            Ok(Ok(decision)) => decision,
            _ => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&approval_id);
                ApprovalDecision::Deny("Approval timed out or cancelled".into())
            }
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub config: AihConfig,
    pub store: Arc<SessionStore>,
    pub agent: Arc<AgentLoop>,
    pub approvals: PendingApprovals,
}

impl AppState {
    pub fn new(config: AihConfig, store: Arc<SessionStore>, agent: Arc<AgentLoop>) -> Self {
        Self {
            config,
            store,
            agent,
            approvals: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    product: &'static str,
}

#[derive(Deserialize)]
pub struct CreateSessionRequest {
    pub title: Option<String>,
}

#[derive(Serialize)]
pub struct CreateSessionResponse {
    pub id: String,
}

#[derive(Deserialize)]
pub struct SearchRequest {
    pub query: String,
}

#[derive(Deserialize)]
pub struct ChatRequest {
    pub prompt: String,
    #[serde(default)]
    pub turn_id: Option<uuid::Uuid>,
}

#[derive(Serialize)]
pub struct ChatResponse {
    pub reply: String,
}

#[derive(Serialize)]
pub struct CancelResponse {
    pub cancelled: bool,
}

#[derive(Deserialize)]
pub struct ResolveApprovalRequest {
    pub approved: bool,
    pub reason: Option<String>,
}

#[derive(Serialize)]
pub struct ResolveApprovalResponse {
    pub resolved: bool,
}

#[derive(Serialize)]
pub struct RedactedConfigResponse {
    pub profile: String,
    pub workspace_dir: String,
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub server_host: String,
    pub server_port: u16,
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/api/config", get(get_config))
        .route("/api/workspace/files", get(list_workspace_files))
        .route("/api/sessions", get(list_sessions).post(create_session))
        .route("/api/sessions/search", post(search_sessions))
        .route("/api/sessions/{id}/events", get(get_session_events))
        .route("/api/sessions/{id}/chat", post(chat))
        .route("/api/sessions/{id}/cancel", post(cancel_session_turn))
        .route("/api/approvals/{id}", post(resolve_approval))
        .route("/api/events/stream", get(stream_events))
        .fallback(get(web_asset))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

async fn web_asset(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = path.strip_prefix("./").unwrap_or(path);
    let path = if path.is_empty() { "index.html" } else { path };
    match WebAssets::get(path) {
        Some(asset) => (
            [(header::CONTENT_TYPE, mime_guess::from_path(path).first_or_octet_stream().to_string())],
            asset.data,
        ).into_response(),
        None => (StatusCode::NOT_FOUND, "Asset not found. Build the web UI before compiling the server.").into_response(),
    }
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        product: "aiHarness",
    })
}

async fn list_sessions(
    State(state): State<AppState>,
) -> Result<Json<Vec<SessionSummary>>, (StatusCode, String)> {
    state
        .store
        .list()
        .map(Json)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

async fn create_session(
    State(state): State<AppState>,
    Json(req): Json<CreateSessionRequest>,
) -> Result<Json<CreateSessionResponse>, (StatusCode, String)> {
    let ws = state.config.workspace_dir.to_string_lossy().to_string();
    let id = state
        .store
        .create(ws, req.title)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(CreateSessionResponse { id: id.0 }))
}

async fn search_sessions(
    State(state): State<AppState>,
    Json(req): Json<SearchRequest>,
) -> Result<Json<Vec<SessionSummary>>, (StatusCode, String)> {
    let query = req.query.trim();
    if query.is_empty() {
        return list_sessions(State(state)).await;
    }
    let ids = state.store.search(query).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let sessions = state.store.list().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(sessions.into_iter().filter(|session| ids.contains(&session.id)).collect()))
}

async fn get_session_events(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<SessionEvent>>, (StatusCode, String)> {
    state
        .store
        .read_events(&SessionId(id))
        .map(Json)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))
}

async fn chat(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ChatRequest>,
) -> Result<Json<ChatResponse>, (StatusCode, String)> {
    let tool_ctx = ToolContext::new(&state.config.workspace_dir);
    let reply = state
        .agent
        .run_turn_with_id(&SessionId(id), &tool_ctx, req.prompt, CancellationToken::new(), req.turn_id.unwrap_or_else(uuid::Uuid::new_v4))
        .await
        .map_err(|e| {
            let status = if matches!(e, AgentError::TurnInProgress(_)) { StatusCode::CONFLICT } else { StatusCode::INTERNAL_SERVER_ERROR };
            (status, e.to_string())
        })?;
    Ok(Json(ChatResponse { reply }))
}

async fn cancel_session_turn(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Json<CancelResponse> {
    Json(CancelResponse {
        cancelled: state.agent.cancel_session(&id),
    })
}

async fn resolve_approval(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ResolveApprovalRequest>,
) -> Result<Json<ResolveApprovalResponse>, (StatusCode, String)> {
    let sender = state
        .approvals
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
    let Some(tx) = sender else {
        return Err((StatusCode::NOT_FOUND, format!("Unknown approval id: {id}")));
    };
    let decision = if req.approved {
        ApprovalDecision::Allow
    } else {
        ApprovalDecision::Deny(req.reason.unwrap_or_else(|| "Denied by user".into()))
    };
    let _ = tx.send(decision);
    Ok(Json(ResolveApprovalResponse { resolved: true }))
}

async fn get_config(State(state): State<AppState>) -> Json<RedactedConfigResponse> {
    Json(RedactedConfigResponse {
        profile: state.config.profile.clone(),
        workspace_dir: state.config.workspace_dir.to_string_lossy().to_string(),
        provider: format!("{:?}", state.config.model.provider),
        base_url: state.config.model.base_url.clone(),
        model: state.config.model.model.clone(),
        server_host: state.config.server.host.clone(),
        server_port: state.config.server.port,
    })
}

async fn list_workspace_files(State(state): State<AppState>) -> Json<Vec<String>> {
    let root = state.config.workspace_dir.clone();
    let files = tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        for entry in WalkBuilder::new(&root).build().flatten() {
            if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
                continue;
            }
            if let Ok(rel) = entry.path().strip_prefix(&root) {
                out.push(rel.to_string_lossy().to_string());
            }
            if out.len() >= 300 {
                break;
            }
        }
        out.sort();
        out
    })
    .await
    .unwrap_or_default();
    Json(files)
}

fn encode_stream_event(result: Result<AgentEvent, BroadcastStreamRecvError>) -> Option<String> {
    match result {
        Ok(event) => serde_json::to_string(&event).ok(),
        Err(BroadcastStreamRecvError::Lagged(missed)) => {
            Some(serde_json::json!({"type": "stream_lagged", "missed": missed}).to_string())
        }
    }
}

async fn stream_events(
    State(state): State<AppState>,
) -> Sse<impl futures::Stream<Item = Result<Event, Infallible>>> {
    let rx = state.agent.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|res| {
        encode_stream_event(res).map(|json| Ok(Event::default().data(json)))
    });
    // Flush headers immediately so clients can subscribe before starting a turn.
    let initial = futures::stream::once(async { Ok(Event::default().comment("connected")) });
    Sse::new(initial.chain(stream)).keep_alive(KeepAlive::default())
}

pub async fn serve(state: AppState, host: &str, port: u16) -> Result<(), std::io::Error> {
    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], port)));
    tracing::info!("aiHarness server listening on http://{addr}");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, build_router(state)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use aih_llm::{MockLlmProvider, StreamChunk};
    use aih_tools::ToolRegistry;
    use eventsource_stream::Eventsource;
    use std::time::Duration;

    #[tokio::test]
    async fn subscribes_before_chat_and_streams_session_events() {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("aih-server-test-{}-{nonce}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Arc::new(SessionStore::open(&dir).unwrap());
        let config = AihConfig { workspace_dir: dir.clone(), ..AihConfig::default() };
        let llm = Arc::new(MockLlmProvider::new(vec![vec![
            StreamChunk::TextDelta("hello".into()), StreamChunk::Done,
        ]]));
        let agent = Arc::new(AgentLoop::new(store.clone(), llm, Arc::new(ToolRegistry::with_builtins()), "mock", 4));
        let state = AppState::new(config, store, agent);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, build_router(state)).await.unwrap() });
        let client = reqwest::Client::new();
        let created: serde_json::Value = client.post(format!("{base}/api/sessions")).json(&serde_json::json!({"title":"test"})).send().await.unwrap().json().await.unwrap();
        let id = created["id"].as_str().unwrap();
        let response = tokio::time::timeout(Duration::from_secs(2), client.get(format!("{base}/api/events/stream")).send()).await.unwrap().unwrap();
        let mut events = response.bytes_stream().eventsource();
        let turn_id = uuid::Uuid::new_v4();
        let chat = client.post(format!("{base}/api/sessions/{id}/chat")).json(&serde_json::json!({"prompt":"hi", "turn_id":turn_id})).send();
        let read = async {
            while let Some(Ok(event)) = tokio_stream::StreamExt::next(&mut events).await {
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&event.data) else { continue; };
                if value["type"] == "text_delta" { return value; }
            }
            panic!("stream ended before text delta")
        };
        let (chat, event) = tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(chat, read) }).await.unwrap();
        assert!(chat.unwrap().status().is_success());
        assert_eq!(event["session_id"], id);
        assert_eq!(event["delta"], "hello");
        assert_eq!(event["turn_id"], turn_id.to_string());
        let matches: Vec<serde_json::Value> = client.post(format!("{base}/api/sessions/search"))
            .json(&serde_json::json!({"query":"hello"})).send().await.unwrap().json().await.unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0]["id"], id);
        server.abort();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn rejects_a_second_turn_for_the_same_session() {
        struct BlockingHook {
            entered: tokio::sync::Notify,
            release: tokio::sync::Notify,
        }
        #[async_trait::async_trait]
        impl aih_core::AgentHook for BlockingHook {
            async fn pre_step(&self, _: &SessionId, _: &mut String) -> Result<(), aih_core::AgentError> {
                self.entered.notify_one();
                self.release.notified().await;
                Ok(())
            }
        }
        let dir = std::env::temp_dir().join(format!("aih-http-turn-test-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(SessionStore::open(&dir).unwrap());
        let session = store.create(dir.to_string_lossy(), None).unwrap();
        let config = AihConfig { workspace_dir: dir.clone(), ..AihConfig::default() };
        let hook = Arc::new(BlockingHook { entered: tokio::sync::Notify::new(), release: tokio::sync::Notify::new() });
        let llm = Arc::new(MockLlmProvider::new(vec![vec![StreamChunk::TextDelta("first reply".into()), StreamChunk::Done]]));
        let mut agent = AgentLoop::new(store.clone(), llm, Arc::new(ToolRegistry::with_builtins()), "mock", 4);
        agent.add_hook(hook.clone());
        let state = AppState::new(config, store, Arc::new(agent));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/api/sessions/{}/chat", listener.local_addr().unwrap(), session.0);
        let server = tokio::spawn(async move { axum::serve(listener, build_router(state)).await.unwrap() });
        let client = reqwest::Client::new();
        let first = tokio::spawn({
            let client = client.clone();
            let url = url.clone();
            async move { client.post(url).json(&serde_json::json!({"prompt":"first"})).send().await.unwrap() }
        });
        tokio::time::timeout(Duration::from_secs(5), hook.entered.notified()).await.unwrap();
        let second = client.post(&url).json(&serde_json::json!({"prompt":"second"})).send().await.unwrap();
        assert_eq!(second.status(), StatusCode::CONFLICT);
        hook.release.notify_one();
        assert!(first.await.unwrap().status().is_success());
        server.abort();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn unavailable_provider_fails_chat_with_reason_and_releases_the_turn() {
        let dir =
            std::env::temp_dir().join(format!("aih-unavailable-test-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(SessionStore::open(&dir).unwrap());
        let session = store.create(dir.to_string_lossy(), None).unwrap();
        let config = AihConfig {
            workspace_dir: dir.clone(),
            ..AihConfig::default()
        };
        let llm = Arc::new(aih_llm::UnavailableLlmProvider::new(
            "missing API key in environment variable AIH_API_KEY",
        ));
        let agent = Arc::new(AgentLoop::new(
            store.clone(),
            llm,
            Arc::new(ToolRegistry::with_builtins()),
            "mock",
            4,
        ));
        let state = AppState::new(config, store, agent);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/api/sessions/{}/chat",
            listener.local_addr().unwrap(),
            session.0
        );
        let server =
            tokio::spawn(async move { axum::serve(listener, build_router(state)).await.unwrap() });
        let client = reqwest::Client::new();
        for _ in 0..2 {
            let response = client
                .post(&url)
                .json(&serde_json::json!({"prompt":"hi"}))
                .send()
                .await
                .unwrap();
            // The second iteration proves the failed turn released the session (no 409).
            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            let body = response.text().await.unwrap();
            assert!(
                body.contains("missing API key"),
                "reason missing from: {body}"
            );
            assert!(!body.contains("Done."), "fabricated reply in: {body}");
        }
        server.abort();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn reports_broadcast_lag_to_stream_clients() {
        let (sender, receiver) = tokio::sync::broadcast::channel(1);
        for index in 0..3 {
            sender.send(AgentEvent::TextDelta {
                session_id: "session".into(), turn_id: "turn".into(), delta: index.to_string(),
            }).unwrap();
        }
        let result = BroadcastStream::new(receiver).next().await.unwrap();
        let payload: serde_json::Value = serde_json::from_str(&encode_stream_event(result).unwrap()).unwrap();
        assert_eq!(payload["type"], "stream_lagged");
        assert_eq!(payload["missed"], 2);
    }

    #[tokio::test]
    async fn exposes_redacted_config_workspace_files_and_approvals() {
        let dir = std::env::temp_dir().join(format!("aih-srv-extra-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hello.rs"), "fn main() {}").unwrap();

        let store = Arc::new(SessionStore::open(&dir).unwrap());
        let config = AihConfig { workspace_dir: dir.clone(), ..AihConfig::default() };
        let llm = Arc::new(MockLlmProvider::new(vec![]));
        let agent = Arc::new(AgentLoop::new(store.clone(), llm, Arc::new(ToolRegistry::with_builtins()), "mock", 4));
        let state = AppState::new(config, store, agent.clone());
        let approvals = state.approvals.clone();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, build_router(state)).await.unwrap() });

        let client = reqwest::Client::new();
        let cfg_resp: serde_json::Value = client.get(format!("{base}/api/config")).send().await.unwrap().json().await.unwrap();
        assert_eq!(cfg_resp["model"], "deepseek-chat");

        let files: Vec<String> = client.get(format!("{base}/api/workspace/files")).send().await.unwrap().json().await.unwrap();
        assert!(files.contains(&"hello.rs".to_string()));

        let handler = ServerApprovalHandler {
            events: agent.events.clone(),
            pending: approvals.clone(),
        };
        let mut rx = agent.subscribe();
        let ask = tokio::spawn(async move {
            handler.request_approval("bash", &serde_json::json!({"command":"ls"})).await
        });

        let approval_id = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AgentEvent::ApprovalRequested { approval_id, .. }) = rx.recv().await {
                    return approval_id;
                }
            }
        }).await.unwrap();

        let resolved = client
            .post(format!("{base}/api/approvals/{approval_id}"))
            .json(&serde_json::json!({"approved": true}))
            .send()
            .await
            .unwrap();
        assert!(resolved.status().is_success());
        assert_eq!(ask.await.unwrap(), ApprovalDecision::Allow);

        server.abort();
        let _ = std::fs::remove_dir_all(dir);
    }

}
