# aiHarness (`aih`)

aiHarness is a Rust workspace for building a full-stack AI agent harness. The repository is an early scaffold: the core crates and basic CLI/server flows exist, while the broader provider, sandbox, UI, and integration capabilities in [PLAN.md](PLAN.md) are planned work.

![aiHarness app icon](crates/aih-ui/assets/app-icon.png)

The project targets Rust 2024. The current workspace includes configuration, JSONL sessions with SQLite full-text search, an OpenAI-compatible streaming provider, built-in tools, an agent loop, an Axum server, a Dioxus starter UI, and the `aih` CLI. The sandbox crate currently provides a policy model/stub; it does not yet enforce OS confinement. The Dioxus UI is a local starter shell and is not yet connected to the server.

## Requirements

- Rust toolchain with edition 2024 support
- For the web UI target: `wasm32-unknown-unknown`
- For Dioxus CLI workflows: `dx` (install separately)

## Quickstart

Run a headless turn using the default DeepSeek-compatible endpoint:

```sh
export AIH_API_KEY=your_api_key
cargo run -p aih-cli -- headless "Summarize this repository"
```

Start the local HTTP/SSE server (defaults to `127.0.0.1:3080`):

```sh
cargo run -p aih-cli -- web
```

The current server exposes `GET /health`, basic session endpoints under `/api/sessions`, and an SSE stream at `/api/events/stream`. If no API key is configured, the CLI starts the web server with a mock provider; headless mode requires a configured API key.

Inspect effective configuration and session commands:

```sh
cargo run -p aih-cli -- --dump-config
cargo run -p aih-cli -- sessions list
cargo run -p aih-cli -- sessions search "search terms"
```

Configuration is loaded from `$AIH_HOME/config.toml` (default `~/.aih/config.toml`) and supports `AIH_BASE_URL`, `AIH_MODEL`, and `AIH_PROFILE` overrides. The default model configuration uses `AIH_API_KEY`, `https://api.deepseek.com/v1`, and `deepseek-chat`. Pass `--workspace /path/to/project` to select a workspace.

## UI development

The UI crate currently contains a starter shell. Run a native desktop build with:

```sh
cargo run -p aih-ui --features desktop
```

Check its WebAssembly compilation with:

```sh
rustup target add wasm32-unknown-unknown
cargo check -p aih-ui --features web --target wasm32-unknown-unknown
```

Serving an embedded web UI and connecting the UI to the server are roadmap items; the current `aih web` command serves the API only.

## Workspace map

| Crate | Current role |
|---|---|
| `aih-config` | `$AIH_HOME` configuration and environment overrides |
| `aih-session` | JSONL session events and SQLite FTS5 search |
| `aih-llm` | Provider trait, OpenAI-compatible SSE client, and mock provider |
| `aih-tools` | Tool registry and built-in filesystem/search/shell tools |
| `aih-sandbox` | Sandbox policy scaffold; OS enforcement is planned |
| `aih-core` | Agent turn loop, state/events, and cancellation |
| `aih-server` | Axum HTTP, SSE, and WebSocket-enabled server crate |
| `aih-ui` | Dioxus starter shell for web and desktop targets |
| `aih-cli` | `aih` command-line application |

See [PLAN.md](PLAN.md) for the target architecture, phased roadmap, parity criteria, and planned verification matrix. Treat roadmap items as planned until implemented and verified.
