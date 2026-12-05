use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
#[cfg(any(feature = "web", feature = "desktop"))]
use {eventsource_stream::Eventsource, futures::StreamExt};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiMessage {
    pub role: String,
    pub content: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Session {
    id: String,
    title: String,
}

#[cfg(any(feature = "web", feature = "desktop"))]
#[derive(Deserialize)]
struct SessionCreated {
    id: String,
}

#[cfg(any(feature = "web", feature = "desktop", test))]
#[derive(Deserialize)]
struct HistoryEvent {
    #[serde(rename = "type")]
    kind: String,
    content: Option<String>,
    tool_name: Option<String>,
    output: Option<String>,
}

#[cfg(any(feature = "web", feature = "desktop", test))]
fn history_messages(events: Vec<HistoryEvent>) -> Vec<UiMessage> {
    events
        .into_iter()
        .filter_map(|event| match event.kind.as_str() {
            "user_message" | "assistant_message" => {
                event
                    .content
                    .filter(|s| !s.is_empty())
                    .map(|content| UiMessage {
                        role: if event.kind == "user_message" {
                            "user"
                        } else {
                            "assistant"
                        }
                        .into(),
                        content,
                    })
            }
            "tool_result" => Some(UiMessage {
                role: format!("tool: {}", event.tool_name.unwrap_or_default()),
                content: event.output.unwrap_or_default(),
            }),
            _ => None,
        })
        .collect()
}

#[cfg(any(feature = "web", feature = "desktop"))]
fn api_url(path: &str) -> String {
    #[cfg(feature = "desktop")]
    {
        format!(
            "{}{}",
            option_env!("AIH_SERVER_URL").unwrap_or("http://127.0.0.1:3080"),
            path
        )
    }
    #[cfg(all(not(feature = "desktop"), target_arch = "wasm32"))]
    {
        let origin = web_sys::window()
            .and_then(|window| window.location().origin().ok())
            .unwrap_or_default();
        format!("{origin}{path}")
    }
    #[cfg(all(not(feature = "desktop"), not(target_arch = "wasm32")))]
    {
        format!("http://127.0.0.1:3080{path}")
    }
}

#[cfg(any(feature = "web", feature = "desktop"))]
async fn request<T: serde::de::DeserializeOwned>(
    method: reqwest::Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> Result<T, String> {
    let mut request = reqwest::Client::new().request(method, api_url(path));
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.map_err(|e| e.to_string())?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(format!("Server returned {status}: {body}"));
    }
    response.json().await.map_err(|e| e.to_string())
}

#[cfg_attr(not(any(feature = "web", feature = "desktop")), allow(unused_mut))]
#[component]
pub fn App() -> Element {
    let mut sessions = use_signal(Vec::<Session>::new);
    let mut selected = use_signal(|| None::<String>);
    let mut messages = use_signal(Vec::<UiMessage>::new);
    let mut draft = use_signal(String::new);
    let mut search = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut stream_notice = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);

    #[cfg(any(feature = "web", feature = "desktop"))]
    use_future(move || async move {
        match request(reqwest::Method::GET, "/api/sessions", None).await {
            Ok(list) => sessions.set(list),
            Err(e) => error.set(Some(e)),
        }
    });

    let create = move |_| {
        #[cfg(any(feature = "web", feature = "desktop"))]
        spawn(async move {
            busy.set(true);
            error.set(None);
            match request::<SessionCreated>(
                reqwest::Method::POST,
                "/api/sessions",
                Some(serde_json::json!({"title": null})),
            )
            .await
            {
                Ok(created) => {
                    selected.set(Some(created.id));
                    messages.clear();
                    match request(reqwest::Method::GET, "/api/sessions", None).await {
                        Ok(list) => sessions.set(list),
                        Err(e) => error.set(Some(e)),
                    }
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    let send = move |e: FormEvent| {
        e.prevent_default();
        #[cfg(any(feature = "web", feature = "desktop"))]
        {
            let text = draft.read().trim().to_string();
            let Some(id) = selected.read().clone() else {
                error.set(Some("Create or select a session first.".into()));
                return;
            };
            if text.is_empty() || *busy.read() {
                return;
            }
            draft.set(String::new());
            messages.push(UiMessage {
                role: "user".into(),
                content: text.clone(),
            });
            busy.set(true);
            error.set(None);
            stream_notice.set(None);
            spawn(async move {
                let turn_id = uuid::Uuid::new_v4();
                // Subscribe before starting the turn so the first token cannot be missed.
                let listener = match reqwest::Client::new()
                    .get(api_url("/api/events/stream"))
                    .send()
                    .await
                {
                    Ok(response) if response.status().is_success() => {
                        let stream_id = id.clone();
                        let stream_turn_id = turn_id.to_string();
                        Some(spawn(async move {
                            let mut stream = response.bytes_stream().eventsource();
                            let mut degraded = false;
                            while let Some(result) = stream.next().await {
                                let Ok(event) = result else { break; };
                                let Ok(event) =
                                    serde_json::from_str::<serde_json::Value>(&event.data)
                                else {
                                    continue;
                                };
                                if event["type"] == "stream_lagged" {
                                    degraded = true;
                                    stream_notice.set(Some("Some live updates were missed. The saved conversation will reload when the turn finishes.".into()));
                                    continue;
                                }
                                if degraded { continue; }
                                if event["session_id"].as_str() != Some(stream_id.as_str())
                                    || event["turn_id"].as_str() != Some(stream_turn_id.as_str()) {
                                    continue;
                                }
                                let kind = event["type"].as_str().unwrap_or_default();
                                match kind {
                                    "text_delta" => {
                                        let delta = event["delta"].as_str().unwrap_or_default();
                                        let mut items = messages.write();
                                        if let Some(last) =
                                            items.last_mut().filter(|m| m.role == "assistant")
                                        {
                                            last.content.push_str(delta);
                                        } else {
                                            items.push(UiMessage {
                                                role: "assistant".into(),
                                                content: delta.into(),
                                            });
                                        }
                                    }
                                    "tool_started" => messages.push(UiMessage {
                                        role: format!(
                                            "tool: {}",
                                            event["tool_name"].as_str().unwrap_or_default()
                                        ),
                                        content: format!(
                                            "Running…\n{}",
                                            event["arguments_json"].as_str().unwrap_or_default()
                                        ),
                                    }),
                                    "tool_finished" => {
                                        let role = format!(
                                            "tool: {}",
                                            event["tool_name"].as_str().unwrap_or_default()
                                        );
                                        let output = event["output"].as_str().unwrap_or_default();
                                        let mut items = messages.write();
                                        if let Some(item) =
                                            items.iter_mut().rev().find(|item| item.role == role)
                                        {
                                            item.content = output.into();
                                        }
                                    }
                                    _ => (),
                                }
                            }
                            stream_notice.set(Some("Live updates stopped. The saved conversation will reload when the turn finishes.".into()));
                        }))
                    }
                    _ => {
                        stream_notice.set(Some("Live updates are unavailable; waiting for the final response.".into()));
                        None
                    }
                };
                let retry_text = text.clone();
                let result = request::<serde_json::Value>(
                    reqwest::Method::POST,
                    &format!("/api/sessions/{id}/chat"),
                    Some(serde_json::json!({"prompt": text, "turn_id": turn_id})),
                )
                .await;
                if let Some(listener) = listener {
                    listener.cancel();
                }
                if let Err(e) = result {
                    draft.set(retry_text);
                    error.set(Some(e));
                }
                match request::<Vec<HistoryEvent>>(
                    reqwest::Method::GET,
                    &format!("/api/sessions/{id}/events"),
                    None,
                )
                .await
                {
                    Ok(events) if selected.read().as_ref() == Some(&id) => {
                        messages.set(history_messages(events));
                        stream_notice.set(None);
                    }
                    Err(e) => error.set(Some(e)),
                    _ => (),
                }
                busy.set(false);
            });
        }
    };

    rsx! {
        div { style: "display:flex;height:100vh;background:#0b0f17;color:#e5e7eb;font-family:system-ui,sans-serif;",
            aside { style: "width:260px;border-right:1px solid #1f2937;padding:16px;display:flex;flex-direction:column;gap:12px;overflow:auto;",
                div { style: "display:flex;align-items:center;font-weight:700;font-size:18px;",
                    img { src: asset!("/assets/app-icon.png"), alt: "aiHarness app icon", style: "width:32px;height:32px;margin-right:8px;border-radius:7px;" }
                    "aiHarness"
                }
                button { onclick: create, disabled: *busy.read(), "+ New Session" }
                form {
                    onsubmit: move |event| {
                        event.prevent_default();
                        #[cfg(any(feature = "web", feature = "desktop"))]
                        {
                            let query = search.read().clone();
                            spawn(async move {
                                match request(reqwest::Method::POST, "/api/sessions/search", Some(serde_json::json!({"query": query}))).await {
                                    Ok(list) => { sessions.set(list); error.set(None); },
                                    Err(e) => error.set(Some(e)),
                                }
                            });
                        }
                    },
                    input { placeholder: "Search sessions", value: "{search}", oninput: move |event| search.set(event.value()) }
                    button { r#type: "submit", "Search" }
                }
                for session in sessions.read().iter() {
                    { let id = session.id.clone(); let active = selected.read().as_ref() == Some(&id); let key = id.clone(); rsx! {
                        button { key: "{key}", disabled: *busy.read(), style: if active { "text-align:left;background:#1d4ed8;color:white;padding:8px;" } else { "text-align:left;background:#111827;color:white;padding:8px;" },
                            onclick: move |_| {
                                #[cfg(any(feature = "web", feature = "desktop"))]
                                { let id = id.clone(); selected.set(Some(id.clone())); messages.clear(); error.set(None); busy.set(true);
                                  spawn(async move {
                                    match request::<Vec<HistoryEvent>>(reqwest::Method::GET, &format!("/api/sessions/{id}/events"), None).await {
                                      Ok(events) if selected.read().as_ref() == Some(&id) => messages.set(history_messages(events)),
                                      Err(e) if selected.read().as_ref() == Some(&id) => error.set(Some(e)), _ => (),
                                    }
                                    busy.set(false);
                                  });
                                }
                            }, "{session.title}"
                        }
                    } }
                }
            }
            main { style: "flex:1;display:flex;flex-direction:column;min-width:0;",
                if let Some(message) = error.read().as_ref() { div { role: "alert", style: "padding:12px;background:#7f1d1d;", "{message}" } }
                if let Some(message) = stream_notice.read().as_ref() { div { role: "status", style: "padding:12px;background:#713f12;", "{message}" } }
                div { style: "flex:1;overflow:auto;padding:24px;display:flex;flex-direction:column;gap:16px;",
                    if selected.read().is_none() { div { "Create or select a session to start chatting." } }
                    for msg in messages.read().iter() {
                        div { style: if msg.role == "user" { "align-self:flex-end;max-width:75%;padding:12px;background:#1d4ed8;border-radius:12px;" } else { "align-self:flex-start;max-width:75%;padding:12px;background:#111827;border-radius:12px;" },
                            if msg.role.starts_with("tool: ") {
                                details {
                                    summary { style: "cursor:pointer;", "{msg.role}" }
                                    pre { style: "white-space:pre-wrap;overflow-wrap:anywhere;", "{msg.content}" }
                                }
                            } else {
                                div { style: "font-size:11px;text-transform:uppercase;opacity:.7;", "{msg.role}" }
                                div { style: "white-space:pre-wrap;overflow-wrap:anywhere;", "{msg.content}" }
                            }
                        }
                    }
                    if *busy.read() { div { "Waiting for response…" } }
                }
                form { style: "padding:16px;display:flex;gap:12px;", onsubmit: send,
                    input { style: "flex:1;padding:10px;", placeholder: "Ask aiHarness anything...", value: "{draft}", oninput: move |e| draft.set(e.value()), disabled: *busy.read() }
                    button { r#type: "submit", disabled: *busy.read(), "Send" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_persisted_messages_and_tool_results() {
        let events: Vec<HistoryEvent> = serde_json::from_str(
            r#"[
            {"type":"system_message","content":"hidden"},
            {"type":"user_message","content":"hello"},
            {"type":"assistant_message","content":"","tool_calls":[]},
            {"type":"tool_result","tool_name":"read_file","output":"contents"},
            {"type":"assistant_message","content":"done","tool_calls":[]}
        ]"#,
        )
        .unwrap();
        assert_eq!(
            history_messages(events),
            vec![
                UiMessage {
                    role: "user".into(),
                    content: "hello".into()
                },
                UiMessage {
                    role: "tool: read_file".into(),
                    content: "contents".into()
                },
                UiMessage {
                    role: "assistant".into(),
                    content: "done".into()
                },
            ]
        );
    }
}
