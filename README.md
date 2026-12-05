# aiHarness (`aih`)

**aiHarness (`aih`)** is a pure-Rust AI agent harness—zero Node, zero npm/Vite, zero Electron, zero Python.

![aiHarness app icon](crates/aih-ui/assets/app-icon.png)

The workspace targets Rust 2024 across **29 crates** covering configuration, append-only JSONL+zstd sessions with SQLite FTS5 search, multi-provider LLM streaming (OpenAI-compatible/DeepSeek, Ollama, LM Studio, Anthropic, Gemini), OS sandboxing (macOS `sandbox-exec` Seatbelt), coding/PTY/LSP/SSH tools, MCP, skills, subagents, team task boards, `wasmtime` sandboxed workflows, web/browser/computer-use/document integrations, an Axum HTTP/SSE server, a Dioxus 0.6 Web WASM + Desktop UI shell, and the `aih` CLI.

> See [PLAN.md](PLAN.md) for the full 5-phase roadmap and resume point (**Phase 5**: live-wiring `aih-ui` to `aih-server`, `rust-embed` WASM bundling, and `aih sdk`/`acp`/`import-dsh` CLI commands), and [docs/parity-matrix.md](docs/parity-matrix.md) for capability status.

## Requirements

- Rust toolchain (`rustc` / `cargo` with edition 2024 support)
- For the Web WASM UI target: `rustup target add wasm32-unknown-unknown`
- Optional for Dioxus CLI workflows: `dx` (`dioxus-cli`)

## Quickstart

### Run with DeepSeek / OpenAI-compatible API
```sh
export AIH_API_KEY=your_api_key
cargo run -p aih-cli -- headless "Summarize this repository"
```

> `headless`, `sdk`, and `acp` are non-interactive: under the default `--permission-mode workspace-write`, `bash` is denied. Pass `--permission-mode full-access` to allow it. `aih web` asks for approval in the UI instead.

### Run locally with Ollama or LM Studio (no API key required)
```sh
# Ollama (http://localhost:11434)
cargo run -p aih-cli -- --provider ollama models
cargo run -p aih-cli -- --provider ollama --model llama3.2 headless "Summarize this repository"

# LM Studio (http://localhost:1234/v1)
cargo run -p aih-cli -- --provider lmstudio models
cargo run -p aih-cli -- --provider lmstudio --model local-model headless "Summarize this repository"
```

### Server, config & sessions
```sh
# Start the local HTTP/SSE server (defaults to 127.0.0.1:3080)
# Build embedded UI assets first with scripts/build-web.sh
cargo run -p aih-cli -- web

# Serve newline-delimited JSON-RPC over stdin/stdout
cargo run -p aih-cli -- sdk

# Inspect effective configuration (supports --profile and --patch overlays)
cargo run -p aih-cli -- --dump-config

# List or full-text search durable sessions
cargo run -p aih-cli -- sessions list
cargo run -p aih-cli -- sessions search "ownership"
```

Configuration loads from `$AIH_HOME/config.toml` (default `~/.aih/config.toml`), `$AIH_HOME/profiles/<profile>.toml`, `--patch` TOML overlays, and `AIH_PROVIDER`, `AIH_BASE_URL`, `AIH_MODEL`, `AIH_PROFILE`, `AIH_API_KEY_ENV` environment variables.

## UI development (Dioxus 0.6)

Install the Dioxus 0.6 CLI (`dx`) and run `scripts/build-web.sh` to build the web UI and embed it in the release `aih` binary. Without generated assets the API remains available, but the server returns 404 for the UI. The desktop UI connects to `http://127.0.0.1:3080` by default; set `AIH_SERVER_URL` at compile time to override it.

```sh
# Launch native Desktop GUI
cargo run -p aih-ui --features desktop

# Check WebAssembly target
cargo check -p aih-ui --features web --target wasm32-unknown-unknown
```

## Workspace map (29 crates)

| Group | Crates | Role |
|---|---|---|
| **Core & Config** | `aih-config`, `aih-session`, `aih-llm`, `aih-context`, `aih-compaction`, `aih-guard`, `aih-interaction`, `aih-core` | Profiles/presets, JSONL+zstd+flock+FTS5 sessions, multi-provider & local LLMs, context, compaction/spill, guards, approvals, agent turn loop |
| **Execution & Environment** | `aih-sandbox`, `aih-tools`, `aih-terminal`, `aih-lsp`, `aih-ssh` | macOS Seatbelt sandbox, FS/ripgrep/`edit_file`/`find_files`/`bash`, `portable-pty` terminals, stdio LSP, `russh` remote execution |
| **Extensibility & Planning** | `aih-mcp`, `aih-skill`, `aih-subagent`, `aih-team`, `aih-workflow`, `aih-planner` | Stdio MCP client/bridge, `SKILL.md` catalog, fresh/forked subagents, team task/message boards, `wasmtime` sandbox, todo/goal/plan/schedule |
| **Web, Automation & SDK** | `aih-web`, `aih-connector`, `aih-browser`, `aih-computer-use`, `aih-document`, `aih-sdk` | Web fetch/search, GitHub/Slack/Discord webhooks, browser/computer-use tool seams, document extraction, JSON-RPC 2.0 + ACP dispatcher |
| **Server, UI & CLI** | `aih-server`, `aih-ui`, `aih-cli` | Axum HTTP/SSE/WS server, Dioxus 0.6 Web WASM + Desktop UI, `aih` CLI |

## Verification

```sh
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check -p aih-ui --features web --target wasm32-unknown-unknown
```
