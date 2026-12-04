# aiHarness (`aih`)

**aiHarness (`aih`)** is a pure-Rust AI agent harness—zero Node, zero Python, zero Electron.

## Architecture

- **`aih-config`**: Profile, model, and workspace configuration (`~/.aih/config.toml` / `$AIH_HOME`).
- **`aih-session`**: Append-only event-sourced JSONL (+ zstd) session log, deterministic `derive_messages()` history projection, and SQLite FTS5 indexing.
- **`aih-llm`**: `LlmProvider` trait, OpenAI-compatible / DeepSeek SSE streaming client, and `MockLlmProvider`.
- **`aih-tools`**: `Tool` capability trait, pre/post execution hook pipeline, filesystem tools, ripgrep-backed `grep_search`, and async `bash` tool.
- **`aih-sandbox`**: OS-native process confinement (`sandbox-exec` Seatbelt on macOS, Landlock policy model on Linux).
- **`aih-core`**: `AgentLoop`, `Turn` / `Step` state machine, live event broadcast, and `CancellationToken` lifecycle.
- **`aih-server`**: `axum` HTTP/SSE/WebSocket server for sessions and streaming chat.
- **`aih-ui`**: **Dioxus** UI (compiles to **Web WASM** and **Native Desktop WebView** from one Rust codebase).
- **`aih-cli`**: Unified `aih` CLI binary.

## Quickstart

```sh
# Build and run all unit & integration tests
cargo test --workspace

# Run a one-shot headless agent task
export AIH_API_KEY=your_api_key
cargo run -p aih-cli -- headless "Summarize this repository"

# Start the HTTP/SSE API server
cargo run -p aih-cli -- web --port 3080

# Launch the native Dioxus Desktop GUI (from crates/aih-ui)
cargo run -p aih-ui --features desktop

# Build Dioxus Web WASM target
cargo check -p aih-ui --features web --target wasm32-unknown-unknown
```
