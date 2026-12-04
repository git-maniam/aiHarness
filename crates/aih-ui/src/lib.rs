use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiMessage {
    pub role: String,
    pub content: String,
}

#[component]
pub fn App() -> Element {
    let mut messages = use_signal(|| {
        vec![UiMessage {
            role: "assistant".to_string(),
            content: "Welcome to aiHarness (aih) — pure Rust agent harness.".to_string(),
        }]
    });
    let mut draft = use_signal(String::new);

    let mut send_message = move |_| {
        let text = draft.read().trim().to_string();
        if text.is_empty() {
            return;
        }
        messages.write().push(UiMessage {
            role: "user".to_string(),
            content: text.clone(),
        });
        draft.set(String::new());
    };

    rsx! {
        div {
            style: "display:flex;height:100vh;width:100vw;background:#0b0f17;color:#e5e7eb;font-family:system-ui,-apple-system,sans-serif;",
            aside {
                style: "width:260px;border-right:1px solid #1f2937;padding:16px;display:flex;flex-direction:column;gap:12px;",
                div {
                    style: "display:flex;align-items:center;font-weight:700;font-size:18px;letter-spacing:-0.02em;color:#f9fafb;",
                    img {
                        src: asset!("/assets/app-icon.png"),
                        alt: "aiHarness app icon",
                        style: "width:32px;height:32px;margin-right:8px;border-radius:7px;",
                    }
                    "aiHarness"
                    span {
                        style: "margin-left:8px;font-size:12px;padding:2px 6px;border-radius:4px;background:#1d4ed8;color:#fff;",
                        "aih"
                    }
                }
                button {
                    style: "padding:8px 12px;border-radius:6px;border:1px solid #374151;background:#111827;color:#e5e7eb;cursor:pointer;text-align:left;",
                    onclick: move |_| {
                        messages.set(vec![UiMessage {
                            role: "assistant".to_string(),
                            content: "Started a new aiHarness session.".to_string(),
                        }]);
                    },
                    "+ New Session"
                }
                div {
                    style: "font-size:12px;color:#9ca3af;margin-top:8px;",
                    "Pure Rust · Dioxus (WASM + Desktop)"
                }
            }
            main {
                style: "flex:1;display:flex;flex-direction:column;height:100%;",
                div {
                    style: "flex:1;overflow-y:auto;padding:24px;display:flex;flex-direction:column;gap:16px;",
                    for msg in messages.read().iter() {
                        div {
                            style: if msg.role == "user" {
                                "align-self:flex-end;max-width:75%;padding:12px 16px;border-radius:12px;background:#1d4ed8;color:#ffffff;"
                            } else {
                                "align-self:flex-start;max-width:75%;padding:12px 16px;border-radius:12px;background:#111827;border:1px solid #1f2937;color:#e5e7eb;"
                            },
                            div {
                                style: "font-size:11px;text-transform:uppercase;opacity:0.7;margin-bottom:4px;",
                                "{msg.role}"
                            }
                            div {
                                style: "white-space:pre-wrap;line-height:1.5;",
                                "{msg.content}"
                            }
                        }
                    }
                }
                form {
                    style: "padding:16px 24px;border-top:1px solid #1f2937;display:flex;gap:12px;",
                    onsubmit: move |e| {
                        e.prevent_default();
                        send_message(());
                    },
                    input {
                        style: "flex:1;padding:10px 14px;border-radius:8px;border:1px solid #374151;background:#111827;color:#f9fafb;outline:none;",
                        placeholder: "Ask aiHarness anything...",
                        value: "{draft}",
                        oninput: move |e| draft.set(e.value()),
                    }
                    button {
                        r#type: "submit",
                        style: "padding:10px 18px;border-radius:8px;border:none;background:#2563eb;color:#ffffff;font-weight:600;cursor:pointer;",
                        "Send"
                    }
                }
            }
        }
    }
}
