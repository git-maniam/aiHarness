use aih_config::{AihConfig, ModelConfig, ProviderKind};
use aih_core::{AgentEvent, AgentLoop};
use aih_guard::RepeatCallGuard;
use aih_interaction::{AlwaysDenyHandler, ApprovalHandler, PermissionHook, PermissionMode};
use aih_llm::{LlmProvider, build_provider, discover_models};
use aih_server::{AppState, PendingApprovals, ServerApprovalHandler, serve};
use aih_session::SessionStore;
use aih_tools::{ToolContext, ToolRegistry};
use clap::{Parser, Subcommand};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Parser)]
#[command(name = "aih", about = "aiHarness — pure-Rust AI agent harness")]
struct Cli {
    #[arg(long, global = true)]
    workspace: Option<PathBuf>,

    #[arg(long, global = true)]
    profile: Option<String>,

    #[arg(long = "patch", global = true)]
    patches: Vec<PathBuf>,

    #[arg(long, global = true)]
    provider: Option<String>,

    #[arg(long, global = true)]
    model: Option<String>,

    /// Tool permission mode. Non-interactive commands (headless, sdk, acp) deny any tool call
    /// that needs approval, such as `bash` under `workspace-write`; use `full-access` to allow it.
    #[arg(
        long,
        global = true,
        default_value = "workspace-write",
        value_parser = ["read-only", "readonly", "workspace-write", "full-access", "full"]
    )]
    permission_mode: String,

    #[arg(long, global = true)]
    dump_config: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Run a single headless agent turn against the workspace.
    Headless {
        /// Prompt to send to the agent.
        prompt: String,
    },
    /// Start the aiHarness HTTP/SSE server for Web UI and API clients.
    Web {
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        port: Option<u16>,
    },
    /// Serve newline-delimited JSON-RPC on standard input and output.
    Sdk,
    /// Serve Agent Client Protocol (ACP) JSON-RPC over stdio.
    Acp,
    /// Import legacy ~/.dsh sessions into ~/.aih without modifying source files.
    ImportDsh {
        #[arg(long)]
        source: Option<PathBuf>,
        #[arg(long)]
        dry_run: bool,
    },
    /// List available models from the configured provider (e.g. Ollama or LM Studio).
    Models,
    /// Manage durable aiHarness sessions.
    Sessions {
        #[command(subcommand)]
        action: SessionAction,
    },
}

#[derive(Subcommand)]
enum SessionAction {
    /// List recorded sessions.
    List,
    /// Full-text search across session messages.
    Search { query: String },
}

fn parse_permission_mode(raw: &str) -> PermissionMode {
    match raw.trim().to_ascii_lowercase().as_str() {
        "read-only" | "readonly" => PermissionMode::ReadOnly,
        "full-access" | "full" => PermissionMode::FullAccess,
        _ => PermissionMode::WorkspaceWrite,
    }
}

fn build_tools(mode: PermissionMode, handler: Arc<dyn ApprovalHandler>) -> Arc<ToolRegistry> {
    let mut tools = ToolRegistry::with_builtins();
    tools.register_hook(Arc::new(RepeatCallGuard::new(5)));
    tools.register_hook(Arc::new(PermissionHook::new(mode, handler)));
    Arc::new(tools)
}

fn build_llm(cfg: &AihConfig) -> Result<Arc<dyn LlmProvider>, String> {
    build_provider(&cfg.model, cfg.resolve_api_key()).map_err(|e| e.to_string())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "aih=info".into()),
        )
        .init();

    let cli = Cli::parse();
    let mut cfg = AihConfig::load_with_overlays(
        cli.workspace,
        cli.profile.as_deref(),
        &cli.patches,
    )?;

    if let Some(provider) = cli.provider {
        let kind = ProviderKind::from_name(&provider);
        if cfg.model.provider != kind {
            cfg.model = ModelConfig::preset(kind);
        }
    }
    if let Some(model) = cli.model {
        cfg.model.model = model;
    }

    if cli.dump_config {
        println!("{}", serde_json::to_string_pretty(&cfg)?);
        return Ok(());
    }

    let store = Arc::new(SessionStore::open(cfg.sessions_dir())?);

    match cli.command {
        Some(Commands::Headless { prompt }) => {
            let llm = build_llm(&cfg)?;
            let mode = parse_permission_mode(&cli.permission_mode);
            let tools = build_tools(mode, Arc::new(AlwaysDenyHandler));
            let agent = AgentLoop::new(
                store.clone(),
                llm,
                tools,
                &cfg.model.model,
                cfg.model.max_steps_per_turn,
            )
            .with_spill_dir(cfg.home_dir.join("spill"));

            let mut rx = agent.subscribe();
            tokio::spawn(async move {
                while let Ok(ev) = rx.recv().await {
                    match ev {
                        AgentEvent::TextDelta { delta, .. } => {
                            print!("{delta}");
                            let _ = std::io::stdout().flush();
                        }
                        AgentEvent::ToolStarted { tool_name, .. } => {
                            eprintln!("\n[tool] {tool_name}...");
                        }
                        AgentEvent::TurnEnded { .. } => {
                            println!();
                            break;
                        }
                        _ => {}
                    }
                }
            });

            let session_id = store.create(cfg.workspace_dir.to_string_lossy(), None)?;
            let tool_ctx = ToolContext::new(&cfg.workspace_dir);
            agent
                .run_turn(&session_id, &tool_ctx, prompt, CancellationToken::new())
                .await?;
        }
        Some(Commands::Web { host, port }) => {
            let llm = match build_llm(&cfg) {
                Ok(p) => p,
                Err(e) => {
                    // Keep the server up so sessions and history stay browsable, but make every
                    // chat fail with the real reason instead of returning a fabricated reply.
                    eprintln!(
                        "warning: LLM provider unavailable ({e}); chat requests will fail until this is fixed"
                    );
                    Arc::new(aih_llm::UnavailableLlmProvider::new(e))
                }
            };
            let mode = parse_permission_mode(&cli.permission_mode);
            let approvals: PendingApprovals = Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
            let (events_tx, _) = tokio::sync::broadcast::channel(256);
            let handler = Arc::new(ServerApprovalHandler {
                events: events_tx.clone(),
                pending: approvals.clone(),
            });
            let tools = build_tools(mode, handler);
            let mut agent = AgentLoop::new(
                store.clone(),
                llm,
                tools,
                &cfg.model.model,
                cfg.model.max_steps_per_turn,
            )
            .with_spill_dir(cfg.home_dir.join("spill"));
            agent.events = events_tx;
            let mut state = AppState::new(cfg.clone(), store, Arc::new(agent));
            state.approvals = approvals;
            let h = host.unwrap_or(cfg.server.host);
            let p = port.unwrap_or(cfg.server.port);
            serve(state, &h, p).await?;
        }
        Some(Commands::Sdk) | Some(Commands::Acp) => {
            let llm = build_llm(&cfg)?;
            let mode = parse_permission_mode(&cli.permission_mode);
            let agent = Arc::new(
                AgentLoop::new(store, llm, build_tools(mode, Arc::new(AlwaysDenyHandler)), &cfg.model.model, cfg.model.max_steps_per_turn)
                    .with_spill_dir(cfg.home_dir.join("spill")),
            );
            let dispatcher = aih_sdk::SdkDispatcher::new(agent, &cfg.workspace_dir);
            dispatcher.serve_reader_writer(tokio::io::BufReader::new(tokio::io::stdin()), tokio::io::stdout()).await?;
        }
        Some(Commands::ImportDsh { source, dry_run }) => {
            let src_root = source.unwrap_or_else(|| {
                let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
                PathBuf::from(home).join(".dsh").join("sessions")
            });
            if !src_root.exists() {
                println!("No legacy dsh sessions directory found at {}", src_root.display());
                return Ok(());
            }
            let mut imported = 0usize;
            for entry in std::fs::read_dir(&src_root)? {
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                if dry_run {
                    println!("[dry-run] would import legacy session: {name}");
                } else {
                    let id = store.create(cfg.workspace_dir.to_string_lossy(), Some(format!("Imported: {name}")))?;
                    println!("Imported {name} -> {}", id.0);
                }
                imported += 1;
            }
            println!("Processed {imported} legacy session(s).");
        }
        Some(Commands::Models) => {
            let api_key = cfg.resolve_api_key();
            let models = discover_models(&cfg.model, api_key.as_deref()).await?;
            for m in models {
                println!("{m}");
            }
        }
        Some(Commands::Sessions { action }) => match action {
            SessionAction::List => {
                for s in store.list()? {
                    println!("{}  {}  ({})", s.id, s.title, s.updated_at);
                }
            }
            SessionAction::Search { query } => {
                for id in store.search(&query)? {
                    println!("{id}");
                }
            }
        },
        None => {
            println!("aiHarness (aih) — run `aih --help` for commands.");
        }
    }

    Ok(())
}
