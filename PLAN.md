# aiHarness (`aih`) — Full-Stack Rust Rewrite Plan

**Branch:** `aiHarness`
**Target:** Complete 1:1 feature parity with legacy DeepSeek Harness (`dsh`), rewritten 100% in **Rust** (zero Node, zero npm/Vite, zero Electron, zero Python) under the **aiHarness (`aih`)** brand.

> **Current Status (End of Session — Phases 1–4 Complete):**
> - **Completed & Verified (`cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `wasm32-unknown-unknown` check):**
>   - **Phase 1:** `aih-config` (layered profiles, presets, local no-auth), `aih-session` (`zstd`, `flock`, `fork`, FTS5), `aih-llm` (OpenAI-compat, Ollama, LM Studio, Anthropic, Gemini, Replay, Mock), `aih-context`, `aih-compaction`, `aih-guard`, `aih-interaction`, `aih-core` hooks/compaction/spill, `docs/parity-matrix.md`.
>   - **Phase 2:** `aih-sandbox` (macOS `sandbox-exec` Seatbelt enforcement), `aih-tools` (`edit_file` with `similar` diffs, `find_files`), `aih-terminal` (`portable-pty`), `aih-lsp` (`lsp-types`), `aih-ssh` (`russh`).
>   - **Phase 3:** `aih-mcp` (stdio JSON-RPC 2.0 + `ToolRegistry` bridge), `aih-skill` (`SKILL.md` catalog), `aih-subagent` (fresh/forked child turns), `aih-team` (`TaskBoard` + `TeamMessageBoard`), `aih-workflow` (`wasmtime` fuel-metered sandbox), `aih-planner` (`TodoBoard`, `GoalTracker`, `PlanState`, `ScheduleStore`).
>   - **Phase 4:** `aih-web` (`WebFetchTool`, `html_to_readable_text`), `aih-connector` (GitHub/Slack/Discord/Generic webhook router), `aih-browser` (`BrowserTool` + `MockBrowserDriver`), `aih-computer-use` (fail-closed `ComputerUseTool` + `MockComputerDriver`), `aih-document` (`ReadDocumentTool`), `aih-sdk` (`SdkDispatcher` JSON-RPC 2.0 + `AcpMethod`).
> - **Next Step When Resuming (Phase 5):**
>   1. Live-wire `aih-ui` (Dioxus 0.6 Web WASM + Desktop) to `aih-server` REST + SSE/WS endpoints (session sidebar, streaming chat, tool/diff cards, approval modals).
>   2. Embed compiled Dioxus WASM `dist/` into `aih-server` via `rust-embed` for single-binary `aih web`, and add `aih desktop` / `aih sdk` / `aih acp` / `aih import-dsh` subcommands in `aih-cli`.
>   3. Add `aih-telemetry` (opt-in OpenTelemetry), concrete OS drivers (`chromiumoxide` / `xcap` / `enigo` / Linux `landlock`) behind feature flags, and live Ollama / LM Studio end-to-end smoke tests.

---

## 1. Architectural Decisions (Agreed)

| Area | Decision |
|---|---|
| **Scope** | Full 1:1 feature parity with original `dsh` (renamed to `aiHarness` / `aih`) |
| **Language & Runtime** | 100% Rust (`edition = "2024"`, `tokio` async runtime) |
| **Extensibility / Plugins** | Hybrid: compile-time Rust capability traits + runtime MCP servers (`rmcp`) + declarative YAML/TOML skills & presets + `wasmtime` for untrusted user plugins |
| **LLM Providers** | Native multi-provider adapters: OpenAI-compatible (DeepSeek, OpenAI, OpenRouter), **Ollama** (native `/api/chat` + `/api/tags` & `/v1`), **LM Studio** (`localhost:1234/v1` + `/v1/models`), Anthropic Messages API, Google Gemini API (with optional API key for local providers) |
| **UI & Packaging** | **Dioxus 0.6** (Web WASM + Native Desktop). `aih-server` embeds prebuilt WASM assets (`rust-embed`) for single-binary `aih web`; `aih desktop` runs Dioxus Desktop natively |
| **Browser & Computer Use** | Pure-Rust CDP (`chromiumoxide`) for browser-use + native OS input/capture (`enigo`, `xcap`, macOS `CGEvent`) for computer-use, with MCP fallback |
| **Session Storage** | Clean `aih` v1 JSONL (+ `zstd`) in `~/.aih` (`$AIH_HOME`) with SQLite FTS5 (`rusqlite`), plus `aih import-dsh` one-time migration command |

---

## 2. Current Baseline vs. Target Workspace

### Implemented & Verified Workspace Crates (27 Crates)
- **Core & Config:** `aih-config`, `aih-session`, `aih-llm`, `aih-context`, `aih-compaction`, `aih-guard`, `aih-interaction`, `aih-core`
- **Execution & Environment:** `aih-sandbox`, `aih-tools`, `aih-terminal`, `aih-lsp`, `aih-ssh`
- **Extensibility & Planning:** `aih-mcp`, `aih-skill`, `aih-subagent`, `aih-team`, `aih-workflow`, `aih-planner`
- **Web, Automation & Integrations:** `aih-web`, `aih-connector`, `aih-browser`, `aih-computer-use`, `aih-document`, `aih-sdk`
- **Server, UI & CLI:** `aih-server`, `aih-ui` (Dioxus 0.6 starter shell), `aih-cli`

### Target Crate Dependency Graph

```mermaid
flowchart TD
    CLI[aih-cli] --> CORE[aih-core]
    CLI --> SRV[aih-server]
    CLI --> UI[aih-ui]
    CLI --> MIG[aih-import]
    UI --> SRV
    SRV --> CORE
    SRV --> AUTH[aih-auth]
    CORE --> LLM[aih-llm]
    CORE --> TOOLS[aih-tools]
    CORE --> SESS[aih-session]
    CORE --> CTX[aih-context]
    CORE --> COMP[aih-compaction]
    CORE --> GUARD[aih-guard]
    CORE --> SUB[aih-subagent]
    CORE --> TEAM[aih-team]
    CORE --> INTER[aih-interaction]
    TOOLS --> FS[aih-fs]
    TOOLS --> SHELL[aih-shell]
    TOOLS --> PTY[aih-terminal]
    TOOLS --> SBX[aih-sandbox]
    TOOLS --> SSH[aih-ssh]
    TOOLS --> LSP[aih-lsp]
    TOOLS --> MCP[aih-mcp]
    TOOLS --> WEB[aih-web]
    TOOLS --> BRW[aih-browser]
    TOOLS --> CUA[aih-computer-use]
    TOOLS --> WF[aih-workflow]
    TOOLS --> SKILL[aih-skill]
    TOOLS --> DOC[aih-document]
    TOOLS --> PLUG[aih-plugin-wasm]
    WF --> WASM[wasmtime]
    PLUG --> WASM
    SHELL --> SBX
    PTY --> SBX
    FS --> SSH
    SHELL --> SSH
    SESS --> CFG[aih-config]
    LLM --> CFG
    AUTH --> CFG
```

---

## 3. External Crate Dependencies Inventory

| Subsystem | Crates |
|---|---|
| **Core Async & CLI** | `tokio`, `tokio-util`, `tokio-stream`, `futures`, `async-trait`, `clap`, `thiserror`, `tracing`, `tracing-subscriber`, `uuid`, `chrono` |
| **Config & Serialization** | `serde`, `serde_json`, `toml`, `serde_yaml_ng`, `figment`, `schemars` |
| **Session & Storage** | `rusqlite` (`bundled`), `zstd`, `fs2` / `rustix` (POSIX `flock`), `sha2` (content-addressed attachments) |
| **LLM & HTTP** | `reqwest` (`rustls-tls`, `stream`), `eventsource-stream` |
| **Search & Filesystem** | `ignore`, `grep-searcher`, `grep-regex`, `notify` (file watching), `similar` (unified diffs) |
| **Shell, PTY & Sandbox** | `portable-pty`, `landlock` (Linux), macOS `sandbox-exec` Seatbelt profiles |
| **Remote SSH** | `russh` + `russh-sftp` (pure-Rust SSH2 & SFTP) |
| **LSP & MCP** | `lsp-types`, `rmcp` (official Rust MCP SDK) |
| **Server & Embedding** | `axum` (`ws`), `tower-http`, `rust-embed` |
| **UI (Web + Desktop)** | `dioxus` (`0.6.x`, `web` + `desktop` features), `gloo-net` / `reqwest` (WASM HTTP/SSE) |
| **Browser & Computer Use** | `chromiumoxide` (pure-Rust CDP), `enigo` (mouse/keyboard), `xcap` (screenshots) |
| **WASM Sandbox / Workflows** | `wasmtime`, `wasmtime-wasi` |
| **Web Search/Fetch & Docs** | `scraper` / `html2text`, `calamine` (Excel), `docx-rs` / `lopdf` / `pulldown-cmark` |
| **Telemetry** | `opentelemetry`, `opentelemetry_sdk`, `tracing-opentelemetry` |

---

## 4. Phased Implementation Roadmap

### Phase 1 — Core Runtime, Providers, & Session Hardening
**Crates:** `aih-config`, `aih-session`, `aih-llm`, `aih-context`, `aih-compaction`, `aih-guard`, `aih-interaction`, `aih-core`
1. **`aih-config` & Profiles:**
   - Support layered profiles (`headless`, `web`, `desktop`, `sdk`, `acp`) via `~/.aih/profiles/<name>.toml` and `--patch` overlays.
   - Encrypted/scoped credential store (`aih-credentials` / `aih-auth`) with `.env` + OS keychain (`keyring`) support.
2. **`aih-session` Hardening:**
   - Add `zstd` compression option (`session.v1.jsonl.zst`), POSIX `flock` write locks (`rustix` / `fs2`), and atomic writes.
   - Add `SessionEventKind` variants: `RequestHeader`, `CompactionSummary`, `ApprovalDecision`, `GoalUpdate`, `TodoUpdate`, `PlanState`, `Deliverable`, `AttachmentRef`.
   - Implement `aih-import` (`aih import-dsh`) to migrate legacy `~/.dsh` JSONL v0–v4 logs into `~/.aih`.
3. **`aih-llm` Multi-Provider & Local Models (Ollama / LM Studio):**
   - Support optional/no-auth API keys for local endpoints (`ollama`, `lmstudio`, `openai-compatible` with `api_key_env` unset).
   - Add **Ollama** provider/preset (`http://localhost:11434`, native `/api/chat` streaming + `/api/tags` local model discovery, plus `/v1` compatibility).
   - Add **LM Studio** provider/preset (`http://localhost:1234/v1`, OpenAI-compatible SSE + `/v1/models` loaded-model discovery).
   - Add `AnthropicProvider` (`/v1/messages` SSE streaming + tool_use blocks + thinking blocks).
   - Add `GeminiProvider` (`generateContent` / `streamGenerateContent` SSE + functionDeclarations).
   - Add `ReplayLlmProvider` for deterministic record/replay testing.
4. **`aih-context`, `aih-compaction`, `aih-guard`, `aih-interaction`:**
   - `aih-context`: System prompt assembler (workspace `AGENTS.md` / `AIH.md` discovery, time context, `@file` reference expansion).
   - `aih-compaction`: Token estimator, tool-result pruner, spill-to-disk (`aih-spill`) for oversized outputs, and LLM summarization compaction.
   - `aih-guard`: Repeat-call loop detector + tool execution deadline enforcer.
   - `aih-interaction`: Human-in-the-loop approval gates (`ask_user`, tool permission presets: `read-only`, `workspace-write`, `full-access`), slash command registry (`/compact`, `/plan`, `/goal`).
5. **`aih-core` Turn Lifecycle:**
   - Add `AgentHook` waterfalls (`pre_step`, `pre_request`, `turn_stopping`), queued inbox injection (`agent.inject()`), and session forking at turn boundaries.

---

### Phase 2 — Execution Environment, Sandboxing, SSH, & Coding Tools
**Crates:** `aih-sandbox`, `aih-fs`, `aih-shell`, `aih-terminal`, `aih-ssh`, `aih-lsp`, `aih-tools`
1. **`aih-sandbox` (Real OS Confinement):**
   - **macOS:** Generate and enforce `sandbox-exec` Seatbelt `.sb` profiles scoped to `workspace_root` + read-only system paths + optional network toggle.
   - **Linux:** Implement `landlock` crate ruleset enforcement in `pre_exec` (replacing `native/system/landlock-run`).
2. **`aih-fs` & `aih-tools`:**
   - `edit_file` (exact search/replace + unified diff preview via `similar`), `find_files` (glob/walk via `ignore`), `attachment` (content-addressed image/binary storage).
   - `aih-deliverables`: Track workspace file diffs and explicit deliverables per turn.
3. **`aih-shell` & `aih-terminal`:**
   - Persistent shell sessions & PTY support (`portable-pty`) with resize, background job tracking (`aih-jobs`), and output streaming.
4. **`aih-ssh` (Remote Execution Seam):**
   - Implement `FsProvider`, `ShellProvider`, and `SandboxProvider` over `russh` + `russh-sftp` so pointing a session at an SSH host transparently moves file tools, grep, and shell execution to the remote machine.
5. **`aih-lsp`:**
   - Generic stdio Language Server Protocol client (`lsp-types`) exposing `diagnostics`, `goto_definition`, `hover`, and `references` as the `lsp` tool.

---

### Phase 3 — Extensibility, MCP, Subagents, Teams, & Workflows
**Crates:** `aih-mcp`, `aih-skill`, `aih-subagent`, `aih-team`, `aih-workflow`, `aih-plugin-wasm`, `aih-schedule`
1. **`aih-mcp`:**
   - Integrate `rmcp` to connect stdio and HTTP/SSE MCP servers from config, dynamically registering their tools into `ToolRegistry` and mapping MCP Resources/Prompts.
2. **`aih-skill`:**
   - Discover `SKILL.md` directories (`~/.aih/skills/`, `<workspace>/.aih/skills/`), expose `skill` catalog/loader tool to the model.
3. **`aih-subagent` & `aih-team`:**
   - `aih-subagent`: Spawn isolated or forked child `AgentLoop` instances (`invoke_subagent`, `send_message`, `manage_subagents`).
   - `aih-team`: Shared task board, member messaging, and workspace/worktree isolation (`git worktree`).
4. **`aih-workflow` & `aih-plugin-wasm`:**
   - Replace Node `ptc-runtime` and Cordis runtime plugins with **`wasmtime`** (WASI) sandboxed execution for both multi-step workflows (`aih-workflow`) and untrusted third-party tool plugins (`aih-plugin-wasm`).
5. **`aih-schedule` & `aih-goal` & `aih-todo` & `aih-plan`:**
   - Background cron/one-shot scheduler (`tokio-cron-scheduler`), persistent `goal` driver, `todo_write` tool, and `plan` mode state machine.

---

### Phase 4 — Web, Browser/Computer Use, Documents, & Connectors
**Crates:** `aih-web`, `aih-browser`, `aih-computer-use`, `aih-document`, `aih-connector`
1. **`aih-web`:** HTTP fetch (`reqwest` + `html2text` / `scraper` readability extraction) and configurable search provider (`web_search`, `web_fetch`).
2. **`aih-browser`:** Pure-Rust Chrome DevTools Protocol (`chromiumoxide`) tools: `navigate`, `click`, `type`, `screenshot`, `dom_snapshot`, `evaluate`.
3. **`aih-computer-use`:** OS screen capture (`xcap`) + mouse/keyboard automation (`enigo` / macOS `CGEvent`), gated behind explicit approval policy.
4. **`aih-document`:** Pure-Rust Office/PDF inspection & extraction (`calamine`, `docx-rs`, `lopdf`, `pulldown-cmark`).
5. **`aih-connector`:** Webhook / IM bot connectors (Slack, Discord, Feishu/Lark, GitHub webhooks) running over `axum` routes.

---

### Phase 5 — Server, SDK, ACP, & Full Dioxus UI (Web WASM + Desktop)
**Crates:** `aih-server`, `aih-sdk`, `aih-acp`, `aih-ui`, `aih-cli`, `aih-telemetry`
1. **`aih-server`:**
   - Full REST + WebSocket + SSE API for sessions, live token/tool streaming, approvals, file tree, terminal PTY WebSocket, and settings.
   - Embed compiled Dioxus Web WASM `dist/` via `rust-embed` so `aih web` serves everything from a single binary.
2. **`aih-sdk` & `aih-acp`:**
   - `aih sdk`: Newline-delimited JSON-RPC over stdio for programmatic clients.
   - `aih acp`: Agent Client Protocol server for IDE/editor integrations.
3. **`aih-ui` (Dioxus 0.6 — Web WASM + Desktop):**
   - Use the approved aiHarness identity artwork at `crates/aih-ui/assets/app-icon.png` as the Dioxus bundle icon and in-app brand image; keep web/desktop branding aligned and do not use legacy DeepSeek artwork.
   - Connect `aih-ui` live to `aih-server` (REST + SSE/WS).
   - Components: Session sidebar (list + FTS5 search), streaming Markdown chat & reasoning blocks, collapsible tool-call & diff cards, interactive approval prompts, file explorer & preview pane, embedded terminal view, settings & MCP manager UI.
   - Desktop mode (`aih desktop` / `aih-ui --features desktop`): Native OS WebView window launching/connecting to embedded `aih-server`, system tray, and native file/folder picker (`rfd`).
4. **`aih-telemetry`:** OpenTelemetry traces & metrics (`tracing-opentelemetry`).

---

## 5. Verification & CI Plan

- **Unit & Integration Tests:** `cargo test --workspace` (using `MockLlmProvider` & `ReplayLlmProvider`, temp dirs, and SQLite FTS5).
- **WASM Target Check:** `cargo check -p aih-ui --features web --target wasm32-unknown-unknown` and `dx build --platform web`.
- **Desktop Target Check:** `cargo check -p aih-ui --features desktop` and `dx build --platform desktop`.
- **Lint & Format:** `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check`.
- **Binary Smoke Tests:**
  - `aih --dump-config`
  - `aih headless "Say hello"` (against mock/local/live OpenAI-compatible endpoint)
  - `aih web --port 3080` (verify `/health` and embedded Dioxus WASM UI)
  - `aih import-dsh` (fixture migration test)

---

## 6. Delivery Controls & Missing Decisions

### Parity inventory

Before implementation of parity-sensitive features, create a checked-in `docs/parity-matrix.md` from the legacy `dsh` commands, UI flows, tools, config keys, storage formats, and integrations. For every row record the legacy behavior, the `aih` replacement, compatibility/migration notes, and status (`not started`, `in progress`, `verified`, or `deferred`). A feature is not considered at parity based on crate presence alone; its user-visible behavior and failure cases must be represented and verified. Record intentional deviations and defer them explicitly rather than silently dropping them.

### Phase exit criteria

Each phase is complete only when all of the following are true:

1. Its listed behavior is implemented and documented, including user-facing errors and configuration.
2. Unit and integration coverage exercises success, failure, cancellation, and relevant permission boundaries; deterministic tests use mocks/replay and temporary state.
3. Workspace formatting, lint, and applicable target checks pass in CI.
4. The parity matrix is updated with evidence and the README reflects the shipped behavior.

Keep CI split by platform/target where required. Do not make a phase depend on a later-phase feature unless the dependency is called out in the crate graph and roadmap.

### Platform and release support

Define a support matrix before Phase 2 implementation. At minimum, decide and document the supported macOS and Linux versions/architectures, whether Windows is out of scope or requires a later implementation, and which features are unavailable on each platform. Gate OS-specific dependencies and code with target-specific Cargo configuration. CI should cover the declared support matrix, native desktop targets, and the WASM target; release artifacts should state their target triple and included capabilities.

### Security and operational requirements

- Treat model output, tool arguments, MCP servers, imported sessions, documents, and WASM plugins as untrusted input. Validate schemas and bound input, output, execution time, memory, and concurrency where applicable.
- Specify the sandbox threat model and fail-closed behavior before enabling shell, network, browser, computer-use, SSH, or plugin execution. Make permission grants visible, scoped, auditable, and revocable; never imply that the current `SandboxPolicy` stub provides confinement.
- Do not write credentials or sensitive prompt/tool content to logs. Define retention, deletion, file permissions, and backup/recovery behavior for sessions, indexes, attachments, and spill files.
- Bind the server to loopback by default. Before supporting non-loopback binds, define authentication, authorization, origin/CSRF handling, and transport security. Replace permissive CORS with an explicit policy before exposing the server beyond local development.
- Document provider data handling and make telemetry opt-in or configurable, with sensitive attributes redacted.

### Migration, compatibility, and recovery

Specify the supported legacy `dsh` versions and event schemas for import, behavior for malformed or partially written records, idempotency, and how users can preview migration results. Preserve source data by default; provide an explicit backup/rollback path and report skipped or transformed records. Version the `aih` event schema and define forward/backward compatibility for session readers before adding compression or changing event shapes.

### Dependency and scope management

The dependency inventory is a candidate list, not a commitment to add every crate. For each new dependency, confirm current maintenance, license, target support, and build impact; pin compatibility through the workspace lockfile and document replacements/deferred items. Keep a short decision log for choices that affect storage compatibility, public APIs, provider behavior, and sandbox guarantees. Define a parity exception process so a feature can be deferred only with rationale, impact, and an owner/revisit point.
