# aiHarness (`aih`) Parity Matrix

Tracks legacy DeepSeek Harness (`dsh`) capabilities against their pure-Rust `aiHarness` (`aih`) replacements.

Status values: `not started` | `in progress` | `verified` | `deferred`

| Capability | Legacy `dsh` | `aih` Replacement | Notes | Status |
|---|---|---|---|---|
| CLI entrypoint & profiles | `apps/cli` (`dsh --profile`, `--dump-config`) | `aih-cli` + `aih-config` (`--profile`, `--patch`, `--dump-config`) | Layered TOML profiles & overlays | `in progress` |
| Config & credentials | `packages/settings`, `packages/credentials` | `aih-config` (`~/.aih/config.toml`, env overrides, optional local auth) | OS keychain (`keyring`) planned in Phase 1 | `in progress` |
| Session log & FTS5 index | `packages/session`, `packages/session-query` | `aih-session` (`session.v1.jsonl` + SQLite FTS5) | `zstd`, `flock`, extended events in Phase 1 | `in progress` |
| Legacy session migration | N/A | `aih import-dsh` | One-time migration from `~/.dsh` v0–v4 | `not started` |
| LLM streaming & providers | `packages/llm/*` | `aih-llm` (OpenAI-compat, Ollama, LM Studio, Anthropic, Gemini, Replay, Mock) | Local endpoints require no API key | `in progress` |
| Context & system prompt | `packages/context`, `core/system-prompt` | `aih-context` | `AGENTS.md`/`AIH.md`, time, `@file` refs | `not started` |
| Compaction & spill | `packages/compaction`, `packages/spill` | `aih-compaction` + `aih-spill` | Token pruning & summarization | `not started` |
| Loop & execution guards | `packages/guard` | `aih-guard` | Repeat-call & deadline guards | `not started` |
| Approval & interaction | `packages/interaction` | `aih-interaction` | Permission presets & `ask_user` | `not started` |
| Agent loop & hooks | `packages/core/agent-loop` | `aih-core` (`AgentLoop`, `CancellationToken`, `AgentEvent`) | Waterfall hooks & forking in Phase 1 | `in progress` |
| Built-in coding tools | `packages/fs`, `packages/shell`, `ripgrep` | `aih-tools` (`read_file`, `write_file`, `list_dir`, `grep_search`, `bash`) | `edit_file`, `find_files`, deliverables in Phase 2 | `in progress` |
| OS process sandbox | `packages/sandbox`, `native/system` | `aih-sandbox` (`sandbox-exec` Seatbelt, Linux `landlock`) | Currently stubbed (`current_dir` only) | `not started` |
| Persistent PTY & jobs | `packages/terminal`, `packages/jobs` | `aih-terminal` (`portable-pty`) + `aih-jobs` | Phase 2 | `not started` |
| Remote SSH execution | `packages/ssh` | `aih-ssh` (`russh` + `russh-sftp`) | Phase 2 | `not started` |
| LSP integration | `packages/lsp` | `aih-lsp` (`lsp-types`) | Phase 2 | `not started` |
| MCP client & bridge | `packages/mcp` | `aih-mcp` (`rmcp`) | Phase 3 | `not started` |
| Skills & presets | `packages/skill`, `packages/preset` | `aih-skill` (`SKILL.md`) | Phase 3 | `not started` |
| Subagents & teams | `packages/subagent`, `packages/team` | `aih-subagent`, `aih-team` | Phase 3 | `not started` |
| Sandboxed workflows & plugins | `packages/ptc-runtime`, `packages/workflow`, `vendor/cordis` | `aih-workflow` + `aih-plugin-wasm` (`wasmtime`) | Phase 3 | `not started` |
| Schedule, goal, todo, plan | `packages/schedule`, `goal`, `todo`, `plan` | `aih-schedule`, `aih-goal`, `aih-todo`, `aih-plan` | Phase 3 | `not started` |
| Web search & fetch | `packages/web` | `aih-web` | Phase 4 | `not started` |
| Browser & computer use | `packages/browser-use`, `packages/computer-use` | `aih-browser` (`chromiumoxide`), `aih-computer-use` | Phase 4 | `not started` |
| Office & PDF documents | `packages/document` | `aih-document` | Phase 4 | `not started` |
| Webhooks & IM connectors | `packages/connector`, `vendor/im` | `aih-connector` | Phase 4 | `not started` |
| HTTP/SSE/WS server | `packages/api`, `packages/host` | `aih-server` (`axum`) | Loopback by default; `rust-embed` WASM in Phase 5 | `in progress` |
| SDK & ACP servers | `packages/sdk`, `packages/acp` | `aih-sdk`, `aih-acp` | Phase 5 | `not started` |
| Web WASM & Desktop UI | `apps/web`, `apps/desktop`, `packages/client/*` | `aih-ui` (Dioxus 0.6 `web` + `desktop`) | Starter shell compile-checked; live wiring in Phase 5 | `in progress` |
| Telemetry | `packages/telemetry` | `aih-telemetry` | OpenTelemetry opt-in in Phase 5 | `not started` |
