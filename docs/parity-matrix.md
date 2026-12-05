# aiHarness (`aih`) Parity Matrix

Tracks legacy DeepSeek Harness (`dsh`) capabilities against their pure-Rust `aiHarness` (`aih`) replacements.

Status values: `not started` | `in progress` | `verified` | `deferred`

| Capability | Legacy `dsh` | `aih` Replacement | Notes | Status |
|---|---|---|---|---|
| CLI entrypoint & profiles | `apps/cli` (`dsh --profile`, `--dump-config`) | `aih-cli` + `aih-config` (`--profile`, `--patch`, `--dump-config`) | Layered TOML profiles & overlays | `in progress` |
| Config & credentials | `packages/settings`, `packages/credentials` | `aih-config` (`~/.aih/config.toml`, env overrides, optional local auth) | OS keychain (`keyring`) planned in Phase 1 | `in progress` |
| Session log & FTS5 index | `packages/session`, `packages/session-query` | `aih-session` (`session.v1.jsonl` + `zstd` + `flock` + SQLite FTS5) | Verified with unit tests | `verified` |
| Legacy session migration | N/A | `aih import-dsh` | Creates an empty session per legacy directory (`--dry-run` supported). Does not copy messages or events yet; no migration fixtures exist | `in progress` |
| LLM streaming & providers | `packages/llm/*` | `aih-llm` (OpenAI-compat, Ollama, LM Studio, Anthropic, Gemini, Replay, Mock) | Local endpoints require no API key | `in progress` |
| Context & system prompt | `packages/context`, `core/system-prompt` | `aih-context` | `AIH.md`/`AGENTS.md`, time, `@file` refs | `verified` |
| Compaction & spill | `packages/compaction`, `packages/spill` | `aih-compaction` | Token pruning, disk spill, summarization | `verified` |
| Loop & execution guards | `packages/guard` | `aih-guard` | `RepeatCallGuard` hook | `verified` |
| Approval & interaction | `packages/interaction` | `aih-interaction` | Permission handler primitives tested. `aih web` has server/UI approvals; `headless`/`sdk`/`acp` deny anything needing approval unless `--permission-mode full-access`. Client-side approval over ACP/SDK is pending | `in progress` |
| Agent loop & hooks | `packages/core/agent-loop` | `aih-core` (`AgentLoop`, `CancellationToken`, `AgentEvent`) | Waterfall hooks & forking in Phase 1 | `in progress` |
| Built-in coding tools | `packages/fs`, `packages/shell`, `ripgrep` | `aih-tools` (`read_file`, `write_file`, `edit_file`, `list_dir`, `find_files`, `grep_search`, `bash`) | Unified diff (`similar`), `.gitignore`-aware walk | `verified` |
| OS process sandbox | `packages/sandbox`, `native/system` | `aih-sandbox` (`sandbox-exec` Seatbelt, Linux `landlock` policy) | macOS `sandbox-exec` verified with unit tests | `verified` |
| Persistent PTY & jobs | `packages/terminal`, `packages/jobs` | `aih-terminal` (`portable-pty` `TerminalManager`) | Persistent PTY spawn/write/resize/drain verified | `verified` |
| Remote SSH execution | `packages/ssh` | `aih-ssh` (`russh` pure-Rust SSH2 `RusshExecutor`) | Compiles & unit tested; live SSH integration deferred to E2E | `verified` |
| LSP integration | `packages/lsp` | `aih-lsp` (`lsp-types` `LspClient` stdio JSON-RPC) | Content-Length framing & initialize verified | `verified` |
| MCP client & bridge | `packages/mcp` | `aih-mcp` (`McpClient`, `McpBridgeTool`) | Stdio JSON-RPC 2.0 + `ToolRegistry` bridge | `verified` |
| Skills & presets | `packages/skill`, `packages/preset` | `aih-skill` (`SkillCatalog`, `LoadSkillTool`) | `SKILL.md` discovery & frontmatter parsing | `verified` |
| Subagents & teams | `packages/subagent`, `packages/team` | `aih-subagent`, `aih-team` (`SubagentManager`, `TaskBoard`, `TeamMessageBoard`) | Fresh/forked child turns, task board, team messaging | `verified` |
| Sandboxed workflows & plugins | `packages/ptc-runtime`, `packages/workflow`, `vendor/cordis` | `aih-workflow` (`wasmtime` `WasmSandbox`) | Fuel-metered WASM/WAT sandbox verified | `verified` |
| Schedule, goal, todo, plan | `packages/schedule`, `goal`, `todo`, `plan` | `aih-planner` (`TodoBoard`, `GoalTracker`, `PlanState`, `ScheduleStore`) | Unit tested with JSON persistence | `verified` |
| Web search & fetch | `packages/web` | `aih-web` (`WebFetchTool`, `html_to_readable_text`, `WebSearchProvider`) | HTTP/HTTPS validation & bounded fetch | `verified` |
| Browser & computer use | `packages/browser-use`, `packages/computer-use` | `aih-browser` (`BrowserTool`), `aih-computer-use` (`ComputerUseTool`) | Trait, fail-closed gate and mock drivers tested; concrete OS and browser drivers pending | `in progress` |
| Office & PDF documents | `packages/document` | `aih-document` (`ReadDocumentTool`, `extract_text`) | Format detection & bounded text extraction | `verified` |
| Webhooks & IM connectors | `packages/connector`, `vendor/im` | `aih-connector` (`ConnectorRegistry`, `build_webhook_router`) | GitHub/Slack/Discord/Generic webhook normalization | `verified` |
| HTTP/SSE/WS server | `packages/api`, `packages/host` | `aih-server` (`axum`) | Session REST, turn-correlated global SSE and embedded web assets implemented; stream recovery, approvals, terminal and other APIs pending | `in progress` |
| SDK & ACP servers | `packages/sdk`, `packages/acp` | `aih-sdk` (`SdkDispatcher`), `aih sdk` | SDK newline-delimited JSON-RPC and initialize smoke-tested. `aih acp` currently routes to the same SDK dispatcher and is not an ACP-compatible server | `in progress` |
| Web WASM & Desktop UI | `apps/web`, `apps/desktop`, `packages/client/*` | `aih-ui` (Dioxus 0.6 `web` + `desktop`) | Session sidebar/search, chat and streamed tool activity connected; targets compile, browser/desktop interaction tests and remaining components pending | `in progress` |
| Telemetry | `packages/telemetry` | `aih-telemetry` | Opt-in (`enabled: false` default) with secret redaction | `verified` |
