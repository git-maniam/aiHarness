# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Commands

Pure-Rust Cargo workspace: edition 2024, 29 member crates in `Cargo.toml`. No Node/npm step is needed (the optional `dx` CLI is only for the release web bundle).

```sh
# Build / check
cargo build -p aih-cli                       # `aih` binary (UI returns 404 unless web-dist is populated)
cargo check -p aih-ui --features web --target wasm32-unknown-unknown   # needs: rustup target add wasm32-unknown-unknown
cargo check -p aih-ui --features desktop

# Lint and test (the gate PLAN.md requires)
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# One crate, one test (tests are inline #[cfg(test)] modules; no integration-test dir)
cargo test -p aih-core
cargo test -p aih-core loop_executes_tool_call_then_finishes

# Format: `cargo fmt --all -- --check` FAILS today (110 hunks, e.g. crates/aih-browser/src/lib.rs:190).
# Do not run `cargo fmt --all` as part of a feature change; format only the files you touch
# (`rustfmt --edition 2024 <file>`) so unrelated reformatting stays out of your diff.

# Embedded web UI: builds aih-ui to wasm, writes crates/aih-server/web-dist, then builds release aih
scripts/build-web.sh
```

`crates/aih-server/web-dist/*` is generated and gitignored (except `.gitkeep`). `aih-server/build.rs` reruns when it changes, so rebuild `aih-server`/`aih-cli` after `build-web.sh`.

Run locally:
```sh
cargo run -p aih-cli -- --provider ollama --model llama3.2 headless "..."   # no API key needed
cargo run -p aih-cli -- web                  # HTTP/SSE server on 127.0.0.1:3080
cargo run -p aih-cli -- --dump-config        # effective config after profile/patch overlays
cargo run -p aih-cli -- sessions list
cargo run -p aih-ui --features desktop       # native Dioxus desktop window (connects to 127.0.0.1:3080)
```

Config lives in `$AIH_HOME` (default `~/.aih`): `config.toml`, `profiles/<name>.toml`. Env overrides: `AIH_PROVIDER`, `AIH_BASE_URL`, `AIH_MODEL`, `AIH_PROFILE`, `AIH_API_KEY_ENV`, `AIH_API_KEY`.

## Architecture (big picture)

**The turn loop is the center.** `aih-core::AgentLoop` (`crates/aih-core/src/lib.rs`) runs one agent turn: it streams from an `LlmProvider` (`aih-llm`), dispatches tool calls through a `ToolRegistry` (`aih-tools`), appends each event to the `SessionStore` (`aih-session`), and publishes `AgentEvent`s on a `broadcast` channel. Each turn is keyed by session id and overlapping turns are rejected; `cancel_session` cancels via `CancellationToken`. Extension points: `AgentHook` (per step) and `ToolHook` (per tool call).

**`aih-cli` is the composition root** (`crates/aih-cli/src/main.rs`). It loads config, opens the session store, and builds: `build_llm` → `build_provider`; `build_tools` → `ToolRegistry::with_builtins()` + `RepeatCallGuard` (aborts after 5 repeated calls) + `PermissionHook` (driven by `--permission-mode`: `read-only`, `workspace-write` (default), `full-access`). Three match arms build an `AgentLoop` (`headless`, `web`, and `sdk`/`acp`, which share one arm); change them together.

**Approval handlers differ by front end, and this matters:**
- `web` uses `ServerApprovalHandler`, which emits an approval event and waits for `POST /api/approvals/{id}`.
- `headless`, `sdk`, and `acp` use `AlwaysDenyHandler`: any call the permission mode would ask about is denied, with a message pointing at `--permission-mode full-access`. Under the default `workspace-write`, that means `bash` is denied in these commands. Do not prompt on stdin in `sdk`/`acp` (it is the JSON-RPC channel); real approval there means a JSON-RPC request to the client, which belongs to the ACP work.
- `--permission-mode` only accepts `read-only`, `workspace-write`, `full-access` (and the aliases `readonly`, `full`); anything else is a CLI error.

**Front ends share the loop, not the logic.**
- `aih-server` (Axum): REST for sessions, chat, cancel, approvals, and workspace files; `/api/events/stream` SSE fed from the loop's broadcast; serves the embedded WASM UI via `rust-embed`.
- `aih-ui` (Dioxus 0.6): one codebase for Web WASM and Desktop, a client of `aih-server` over HTTP/SSE. UI features usually need a server route too.
- `aih-sdk`: JSON-RPC 2.0 dispatcher over stdio, used by `aih sdk`. `aih acp` currently routes to the same dispatcher; it is not a verified ACP server.

**Layers, roughly bottom to top:**
- `aih-config` (profiles/presets) → `aih-session` (JSONL + zstd, flock, fork, SQLite FTS5) → `aih-llm` (OpenAI-compatible/DeepSeek, Ollama, LM Studio, Anthropic, Gemini, plus Mock/Replay providers).
- `aih-context`, `aih-compaction`, `aih-guard`, `aih-interaction` sit between session and core.
- `aih-tools` depends on `aih-sandbox` (macOS `sandbox-exec` Seatbelt, Linux Landlock). Tools that run commands or touch files inherit the sandbox policy; don't add tools that bypass `ToolContext`.
- Capability crates: `aih-mcp` (stdio MCP bridge into `ToolRegistry`), `aih-skill`, `aih-subagent`, `aih-team`, `aih-workflow` (wasmtime fuel-metered), `aih-planner`, `aih-web`, `aih-connector`, `aih-browser` (CDP driver + mock), `aih-computer-use` (fail-closed; mock driver only), `aih-document`, `aih-terminal`, `aih-lsp`, `aih-ssh`, `aih-telemetry`.

Crates with a trait plus a mock (`aih-browser`, `aih-computer-use`, `aih-llm`): tests use the mocks.

## Resume state (verified 2026-12-05)

Checked against the code, not just the docs:

- **Gate, passing:** `cargo clippy --workspace --all-targets -- -D warnings` exit 0; `cargo test --workspace` 67 passed, 0 failed; `cargo check -p aih-ui` passes for `web`/wasm32 and `desktop`. The desktop build prints a future-incompatibility warning from the third-party `block` crate, not from this repo.
- **Failing:** `cargo fmt --all -- --check` (110 hunks).
- **Not in the code yet:** `aih desktop` subcommand; terminal routes (`/api/terminal`); model switcher routes (`/api/config/model`, `/api/models`); SSE reconnect/replay; a real ACP server; OS computer-use driver (`xcap`/`enigo`); `aih-import` / `aih-auth` crates shown in the PLAN graph; any `.github/` CI.
- **Overstated in the docs:**
  - `aih import-dsh` only creates an empty session per legacy directory, titled `Imported: <name>`. It does not copy messages or events. Yet `docs/parity-matrix.md` marks migration `verified`. Treat it as `in progress` until events are actually migrated.
  - `PLAN.md` says `aih acp` is done; the code and the Phase 5 pending list say it isn't.
  - `PLAN.md` says Phases 1–4 are complete; the parity matrix still lists config, LLM, approvals, agent loop, browser/computer-use, server, SDK, and UI as `in progress`. Trust the matrix for status and update it with evidence.
- **Provider failure in `aih web`:** if the provider can't be built (e.g. no API key), the server still starts so sessions and history stay browsable, prints a warning to stderr, and every chat returns HTTP 500 with the reason (`UnavailableLlmProvider`). Earlier versions swapped in an empty `MockLlmProvider` that answered "Done." to everything; that is fixed.

- **Known turn-lifecycle gaps (`aih-core::run_turn_with_id`):** when the provider fails before streaming starts, the session log gets `TurnEnd{status:"error"}` but no `AgentEvent::TurnEnded` is broadcast (the UI is fine because it clears on the HTTP response). When a stream fails mid-way (`stream_res?`), neither is written. Fix both together if you touch turn error handling.

## Security posture (before exposing anything)

- `aih web` binds `127.0.0.1` by default (`crates/aih-config/src/lib.rs`), but `--host` can override it with no authentication.
- `aih-server` uses `CorsLayer::permissive()` (`crates/aih-server/src/lib.rs`). PLAN §6 requires an explicit CORS policy and auth/origin/CSRF handling before any non-loopback use.
- `headless`/`sdk`/`acp` no longer auto-approve (fixed); `--permission-mode full-access` is now the explicit opt-in to run `bash` there.

## Open decisions (PLAN §6, not yet made)

The repo has no decision log, no platform support matrix, no sandbox threat model, no server auth design, no dsh migration spec (legacy schema versions and malformed-record handling), and no parity-exception record. Make these decisions and record them (e.g. in `docs/`) before the Phase 2+ or public-binding work that depends on them.

## Working rules for this repo

- When a feature's status changes, update `docs/parity-matrix.md` with evidence and the `PLAN.md` resume bookmark in the same change. PLAN §6 requires this for phase completion.
- Before claiming a phase or feature complete, run the gate above and the relevant target checks, and report exact results.
- A feature is only at parity when its user-visible behavior and failure cases are tested, not when its crate exists (PLAN §6).

## Other agent configs on this machine

User-level Codex (`~/.codex/config.toml`) and Gemini (`~/.gemini/`) configs exist, and the repo has no `.codex/`, `.gemini/`, `GEMINI.md`, `.cursor/`, or `.github/copilot-instructions.md`. To bring those over, reply `/import` to scan and list what can be imported, then `/import --yes=<digest>` (the scan output names the digest) to apply the user-level items.
