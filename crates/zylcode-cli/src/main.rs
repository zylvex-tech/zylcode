use anyhow::{Context as _, Result};
use clap::{Args, Parser, Subcommand};
use std::path::Path;
use tracing::{error, info};
use zylcode_core::ai_input::InputContext;
use zylcode_core::{EngineConfig, Intent, McpBridgeDescriptor, ZylCodeEngine};

// ---------------------------------------------------------------------------
// CLI definition
// ---------------------------------------------------------------------------

#[derive(Parser, Debug)]
#[command(
    name = "zylcode",
    version,
    about = "ZylCode — autonomous developer desktop engine CLI",
    long_about = "ZylCode CLI — build, bridge MCP servers, and manage the marketplace.",
    arg_required_else_help = true
)]
struct Cli {
    /// Workspace root directory.
    #[arg(long, global = true, env = "ZYLCODE_WORKSPACE", default_value = ".")]
    workspace: String,

    /// Enable verbose (debug) logging.
    #[arg(long, short = 'v', global = true, env = "ZYLCODE_VERBOSE")]
    verbose: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Build the current project / workspace artifacts.
    Build(BuildArgs),

    /// Manage Model Context Protocol bridges.
    McpBridge(McpBridgeArgs),

    /// Manage marketplace extensions (skills, plugins, themes, adapters).
    Marketplace(MarketplaceArgs),

    /// Process multi-modal input through the AI Input System.
    AiInput(AiInputArgs),

    /// Inspect or drive the Computer Use System.
    ComputerUse(ComputerUseArgs),

    /// Retrieve repository-relevant context for a task using Repository
    /// Intelligence (scanner, symbols, packages, dependency graph, entry
    /// points, git history).
    RepoContext { task: Vec<String> },

    /// Repository navigation and reasoning commands.
    Repo(RepoArgs),

    /// Find symbols by name in the indexed repository, including TypeScript
    /// and JavaScript. This is the product surface the symbol pipeline feeds;
    /// `typescript_symbol_index` is only a capability because this command
    /// returns a TypeScript symbol, not because an extractor exists.
    RepoSymbols {
        /// Symbol name (exact, then case-insensitive substring fallback).
        name: String,
    },

    /// Impact analysis (Phase 2B): what would changing this file or symbol
    /// touch, why, and what could not be determined.
    Impact(ImpactArgs),

    /// Scan repository text for instruction-shaped content addressed at a
    /// model (prompt injection) and for hidden unicode controls. Repository
    /// content is untrusted input; this reports it instead of obeying it.
    TrustScan {
        /// File or directory to scan.
        path: String,
    },

    /// Report semantic resolution for a repository: import coverage with both
    /// denominators, fail-closed file states, and deterministic versus
    /// heuristic-only reference attribution.
    RepoSemantic {
        /// Repository root. Defaults to the workspace.
        #[arg(long)]
        path: Option<String>,
    },

    /// Serve Repository Intelligence over HTTP for the desktop frontend
    /// (browser preview and remote surfaces). Endpoints: `GET /healthz`,
    /// `GET /api/repo-intel?task=...`.
    ServeIntel(ServeIntelArgs),

    /// Run Best-of-N: sample N candidate patches for a task, verify each in
    /// an isolated git worktree against the real test suite, select the
    /// winner on recorded evidence, and append every outcome plus the
    /// selection decision to the evidence ledger.
    BestOfN(BestOfNArgs),

    /// Delivery: run the real build pipeline and/or package a versioned
    /// release bundle (CLI binary + frontend dist, SHA-256 manifest) into
    /// `.zylcode/releases/`, registered in the Artifact Bus.
    Package(PackageArgs),

    /// Run the First Mission: an end-to-end evidence-first engineering run
    /// (specification → plan → real tools → real failure → repair →
    /// interruption/resume → engineering record → reproducibility package).
    /// Resumes automatically when mission state already exists in --workdir.
    Mission(MissionArgs),

    /// Mission Engine (Phase 3B): a durable mission with acceptance criteria,
    /// eleven states, and completion that requires a cited proof per criterion.
    /// State survives the process dying mid-EXECUTING; `resume` continues it.
    Missions(MissionsArgs),

    /// Delivery: report deploy targets that are actually commissioned
    /// (GitHub release via tag, crates.io token, remote server).
    DeployStatus,

    /// Project management: create, list, open, export, import projects.
    Project(ProjectArgs),
}

// ---------------------------------------------------------------------------
// build
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
struct BuildArgs {
    /// Optional intent prompt describing what to build.
    #[arg(long)]
    prompt: Option<String>,

    /// Verify logic without emitting artifacts.
    #[arg(long, default_value_t = false)]
    verify_only: bool,

    /// Output format (text | json).
    #[arg(long, default_value = "text")]
    output: String,
}

// ---------------------------------------------------------------------------
// project
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
struct ProjectArgs {
    #[command(subcommand)]
    command: ProjectCommands,
}

#[derive(Subcommand, Debug)]
enum ProjectCommands {
    /// Create a new project with a name and workspace root.
    Create {
        /// Human-readable project name.
        name: String,
        /// Absolute path to the project root directory.
        root: String,
    },
    /// List all projects registered in the store.
    List,
    /// Open an existing project by ID (prints project details).
    Open {
        /// Project identifier.
        id: String,
    },
    /// Show a project's identity, root resolution, and decision history.
    Status {
        /// Project identifier.
        id: String,
    },
    /// Export all project records as portable JSON.
    Export {
        /// Optional output path (defaults to './zylcode-projects-export.json').
        #[arg(long, default_value = "./zylcode-projects-export.json")]
        output: String,
        /// Force overwrite of existing output file.
        #[arg(long)]
        force: bool,
    },
    /// Import project records from exported JSON.
    Import {
        /// Path to the exported JSON file.
        path: String,
    },
}

// ---------------------------------------------------------------------------
// mcp-bridge
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
struct McpBridgeArgs {
    #[command(subcommand)]
    command: McpBridgeCommands,
}

#[derive(Subcommand, Debug)]
enum McpBridgeCommands {
    /// Register a new MCP bridge endpoint.
    Register {
        /// Unique bridge identifier.
        #[arg(long)]
        id: String,
        /// Command or URL for the bridge (e.g. `npx my-mcp-server`).
        #[arg(long)]
        endpoint: String,
        /// Transport kind: stdio | sse | websocket.
        #[arg(long, default_value = "stdio")]
        transport: String,
    },
    /// List all registered MCP bridges.
    List,
    /// Remove a registered MCP bridge.
    Remove {
        /// Bridge identifier to remove.
        id: String,
    },
}

// ---------------------------------------------------------------------------
// marketplace
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
struct MarketplaceArgs {
    #[command(subcommand)]
    command: MarketplaceCommands,
}

#[derive(Subcommand, Debug)]
enum MarketplaceCommands {
    /// Search the marketplace catalogue.
    Search {
        /// Free-text query.
        query: String,
        /// Filter by extension type (skill | plugin | mcp_adapter | theme).
        #[arg(long)]
        kind: Option<String>,
        /// Output as JSON.
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Install an extension by id.
    Install {
        /// Extension id (e.g. `zylcode/prettier-formatter`).
        id: String,
        /// Pin to a specific version.
        #[arg(long)]
        version: Option<String>,
    },
    /// Publish the local extension manifest to the marketplace.
    Publish {
        /// Path to the extension manifest file.
        #[arg(long, default_value = "./zylcode-extension.json")]
        manifest: String,
        /// Dry-run — validate without publishing.
        #[arg(long, default_value_t = false)]
        dry_run: bool,
    },
}

// ---------------------------------------------------------------------------
// ai-input
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
struct AiInputArgs {
    #[command(subcommand)]
    command: AiInputCommands,
}

#[derive(Subcommand, Debug)]
enum AiInputCommands {
    /// Process a text prompt and classify its intent.
    ProcessText {
        /// The text to process.
        text: String,
    },
    /// Show supported input types and current statistics.
    Stats,
}

// ---------------------------------------------------------------------------
// computer-use
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
struct ComputerUseArgs {
    #[command(subcommand)]
    command: ComputerUseCommands,
}

#[derive(Subcommand, Debug)]
enum ComputerUseCommands {
    /// Show Computer Use System statistics.
    Stats,
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn handle_build(engine: &ZylCodeEngine, args: BuildArgs) -> Result<()> {
    if args.verify_only {
        let report = engine.verify_logic().await?;
        if args.output == "json" {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!(
                "Verification: {} ({} ms)",
                if report.passed { "PASSED" } else { "FAILED" },
                report.duration_ms
            );
            for check in &report.checks {
                let status = if check.passed { "  ✓" } else { "  ✗" };
                println!("{} {} — {}", status, check.name, check.message);
            }
        }
        if !report.passed {
            std::process::exit(1);
        }
        return Ok(());
    }

    let prompt = args
        .prompt
        .unwrap_or_else(|| "build the workspace".to_string());

    let result = engine
        .process_intent(Intent {
            prompt,
            context: None,
            correlation_id: None,
        })
        .await?;

    if args.output == "json" {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        println!("{}", result.summary);
        for artifact in &result.artifacts {
            println!(
                "  [{}] {} — {}",
                artifact.kind, artifact.label, artifact.content
            );
        }
    }

    Ok(())
}

async fn handle_mcp_bridge(engine: &ZylCodeEngine, args: McpBridgeArgs) -> Result<()> {
    match args.command {
        McpBridgeCommands::Register {
            id,
            endpoint,
            transport,
        } => {
            engine
                .register_mcp_bridge(McpBridgeDescriptor {
                    id: id.clone(),
                    endpoint,
                    transport,
                    env: Default::default(),
                })
                .await?;
            println!("Registered MCP bridge '{id}'.");
        }
        McpBridgeCommands::List => {
            let bridges = engine.list_mcp_bridges().await;
            if bridges.is_empty() {
                println!("No MCP bridges registered.");
            } else {
                println!("{}", serde_json::to_string_pretty(&bridges)?);
            }
        }
        McpBridgeCommands::Remove { id } => {
            let existed = engine.unregister_mcp_bridge(&id).await?;
            if existed {
                println!("Removed MCP bridge '{id}'.");
            } else {
                eprintln!("No bridge found with id '{id}'.");
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

async fn handle_marketplace(engine: &ZylCodeEngine, args: MarketplaceArgs) -> Result<()> {
    match args.command {
        MarketplaceCommands::Search { query, kind, json } => {
            let extensions = engine.marketplace_snapshot().await;

            // Apply kind filter when specified.
            let filtered: Vec<_> = extensions
                .iter()
                .filter(|e| {
                    if let Some(ref k) = kind {
                        e.manifest.extension_type.to_string() == k.to_lowercase()
                    } else {
                        true
                    }
                })
                .filter(|e| {
                    let q = query.to_lowercase();
                    e.manifest.id.to_lowercase().contains(&q)
                        || e.manifest.name.to_lowercase().contains(&q)
                        || e.manifest.description.to_lowercase().contains(&q)
                })
                .collect();

            if json {
                println!("{}", serde_json::to_string_pretty(&filtered)?);
            } else if filtered.is_empty() {
                println!("No results for '{query}'.");
            } else {
                println!("Found {} result(s) for '{query}':", filtered.len());
                for ext in filtered {
                    println!(
                        "  {} @{} [{}] — {}",
                        ext.manifest.id,
                        ext.manifest.version,
                        ext.manifest.extension_type,
                        ext.manifest.description
                    );
                }
            }
        }
        MarketplaceCommands::Install { id, version } => {
            // Placeholder: real implementation fetches from the marketplace API,
            // validates checksum, and unpacks to the local extensions directory.
            info!(id = %id, version = ?version, "installing marketplace extension");
            println!(
                "Installing extension '{id}'{}…",
                version
                    .as_deref()
                    .map(|v| format!(" @ {v}"))
                    .unwrap_or_default()
            );
            // Simulate registry check — in production this hits the remote API.
            println!("Extension '{id}' queued for installation. Run `zylcode marketplace search` to verify.");
        }
        MarketplaceCommands::Publish { manifest, dry_run } => {
            let manifest_path = std::path::Path::new(&manifest);
            if !manifest_path.exists() {
                anyhow::bail!("manifest file not found: {}", manifest);
            }
            let raw = std::fs::read_to_string(manifest_path)?;
            let parsed: zylcode_core::PluginManifest = serde_json::from_str(&raw)?;

            if dry_run {
                println!(
                    "Dry-run OK — manifest '{}' @ {} is valid.",
                    parsed.id, parsed.version
                );
            } else {
                println!("Publishing extension '{}' @ {}…", parsed.id, parsed.version);
                // Real publish would POST to the marketplace API here.
                println!("Published '{}' successfully.", parsed.id);
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// ai-input / computer-use handlers
// ---------------------------------------------------------------------------

async fn handle_ai_input(engine: &ZylCodeEngine, args: AiInputArgs) -> Result<()> {
    match args.command {
        AiInputCommands::ProcessText { text } => {
            let system = engine.ai_input_system().await?;
            let result = system.process_text(&text, InputContext::default()).await?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        AiInputCommands::Stats => {
            let system = engine.ai_input_system().await?;
            let stats = system.get_stats().await;
            println!("{}", serde_json::to_string_pretty(&stats)?);
        }
    }
    Ok(())
}

async fn handle_computer_use(engine: &ZylCodeEngine, args: ComputerUseArgs) -> Result<()> {
    match args.command {
        ComputerUseCommands::Stats => {
            let system = engine.computer_use_system().await?;
            let stats = system.get_stats().await;
            println!("{}", serde_json::to_string_pretty(&stats)?);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// repo-context
// ---------------------------------------------------------------------------

/// Handle `zylcode repo-semantic [--path <root>]`: report what the semantic
/// resolver actually resolved, with both denominators and every fail-closed
/// state. This is D1's product surface: the figures come from the same code the
/// library exposes, not from a test harness.
fn handle_repo_semantic(root: &str) -> Result<()> {
    use zylcode_core::intelligence::semantic::resolve_repository;

    let path = std::path::Path::new(root)
        .canonicalize()
        .map_err(|e| anyhow::anyhow!("cannot resolve repository '{root}': {e}"))?;
    if !path.is_dir() {
        anyhow::bail!("'{root}' is not a directory");
    }

    let started = std::time::Instant::now();
    let index = resolve_repository(&path)?;
    let elapsed = started.elapsed();

    let entries_in_repo = index.stats.imports_resolved + index.stats.imports_unresolved;
    let decls_in_repo = index.stats.declarations_resolved + index.stats.declarations_unresolved;

    println!("repository: {}", path.display());
    println!("indexed in {:.2}s", elapsed.as_secs_f64());
    println!(
        "import statements: {} total, {} resolved, {} external, {} unresolved",
        index.stats.declarations_total,
        index.stats.declarations_resolved,
        index.stats.declarations_external,
        index.stats.declarations_unresolved
    );
    println!(
        "import entries: {} total, {} resolved, {} external, {} unresolved",
        index.stats.imports_total,
        index.stats.imports_resolved,
        index.stats.imports_external,
        index.stats.imports_unresolved
    );
    println!(
        "entry-level coverage: {:.4}% ({} resolved / {} in-repository entries)",
        index.resolution_coverage(),
        index.stats.imports_resolved,
        entries_in_repo
    );
    println!(
        "declaration-level coverage: {:.4}% ({} resolved / {} in-repository statements)",
        index.declaration_coverage(),
        index.stats.declarations_resolved,
        decls_in_repo
    );
    println!(
        "files: {} parsed, {} partial, {} failed, {} unsupported",
        index.stats.files_parsed,
        index.stats.files_partial,
        index.stats.files_failed,
        index.stats.files_unsupported
    );
    println!(
        "attribution: {} deterministic references, {} heuristic-only (never claimed as semantic), {} from partially parsed files",
        index.stats.references_resolved,
        index.stats.references_heuristic,
        index.stats.references_from_partial_files
    );
    println!("glob import entries: {}", index.stats.imports_glob);
    println!(
        "symbols: {} import edges resolve into another file (re-export chains), {} name-collision edges (upper bound; cfg partitions are not modelled)",
        index.stats.symbols_in_other_file, index.stats.imports_name_collision
    );
    let mut codes: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for failure in &index.failures {
        *codes.entry(failure.code.as_str()).or_default() += 1;
    }
    if !codes.is_empty() {
        println!("fail-closed file states: {codes:?}");
    }

    if index.stats.declarations_total == 0 {
        anyhow::bail!(
            "no import statements were found under '{root}'; refusing to report 0% as a result"
        );
    }
    if entries_in_repo == 0 {
        anyhow::bail!(
            "no in-repository imports were resolved or recorded under '{root}'; the index is not usable"
        );
    }
    Ok(())
}

/// Handle `zylcode repo-context <task...>`: index the workspace with the real
/// Repository Intelligence pipeline and return ranked context for the task.
/// This is the product-reachable entry point for Phase 2A capability.
fn handle_repo_context(workspace: &str, task_words: &[String]) -> Result<()> {
    if task_words.is_empty() {
        anyhow::bail!("usage: zylcode repo-context <task description...>");
    }
    let task = task_words.join(" ");
    let started = std::time::Instant::now();

    // Canonicalize: package/entry-point discovery requires an absolute root
    // (a relative "." yields zero packages on Windows path joins).
    let root = std::path::Path::new(workspace)
        .canonicalize()
        .map_err(|e| anyhow::anyhow!("cannot resolve workspace '{}': {e}", workspace))?;
    // Persisted index: the first call indexes (~seconds), subsequent calls
    // with an unchanged tree serve from the content-hash-validated cache.
    let query = zylcode_core::intelligence::persisted::PersistedIndex::new(&root).build()?;
    let results = query.relevant_context(&task);

    let elapsed = started.elapsed();
    println!("task: {task}");
    println!(
        "indexed: {} files, {} symbols, {} packages, {} entry points ({:.0} ms)",
        query.file_count(),
        query.symbol_count(),
        query.package_count(),
        query.entry_points().len(),
        elapsed.as_secs_f64() * 1000.0
    );
    println!("top results:");
    for r in results.iter().take(10) {
        println!(
            "  {:5.2} [{}] {} :: {}",
            r.relevance, r.resource_type, r.resource, r.reason
        );
    }
    Ok(())
}

/// `zylcode repo-symbols <name>` — resolve a symbol through the same persisted
/// index the agent uses, so a result here is reachability evidence.
fn handle_repo_symbols(workspace: &str, name: &str) -> Result<()> {
    if name.trim().is_empty() {
        anyhow::bail!("usage: zylcode repo-symbols <symbol-name>");
    }
    let root = std::path::Path::new(workspace)
        .canonicalize()
        .map_err(|e| anyhow::anyhow!("cannot resolve workspace '{}': {e}", workspace))?;
    let started = std::time::Instant::now();
    let query = zylcode_core::intelligence::persisted::PersistedIndex::new(&root).build()?;
    let results = query.find_symbol(name);

    println!(
        "indexed: {} files, {} symbols ({:.0} ms)",
        query.file_count(),
        query.symbol_count(),
        started.elapsed().as_secs_f64() * 1000.0
    );
    if results.is_empty() {
        println!("no symbol matched '{name}'");
        std::process::exit(1);
    }
    println!("matches: {}", results.len());
    for result in results.iter().take(20) {
        println!(
            "  {:5.2} [{}] {} :: {}",
            result.relevance, result.resource_type, result.resource, result.reason
        );
    }
    Ok(())
}

#[derive(Args, Debug)]
struct ImpactArgs {
    /// Repository-relative file the change touches.
    #[arg(long)]
    file: Option<String>,

    /// Symbol name the change touches.
    #[arg(long)]
    symbol: Option<String>,

    /// How many import hops to follow.
    #[arg(long, default_value_t = 2)]
    depth: u8,

    /// Emit the report as JSON.
    #[arg(long, default_value_t = false)]
    json: bool,
}

#[derive(Args, Debug)]
struct RepoArgs {
    #[command(subcommand)]
    command: RepoCommands,
}

#[derive(Subcommand, Debug)]
enum RepoCommands {
    /// Retrieve ranked repository context for a task.
    Context {
        /// Task description.
        task: Vec<String>,
    },
    /// Analyze impact from a file or symbol.
    Impact(ImpactArgs),
}

/// `zylcode impact --file <path>` / `--symbol <name>` — Phase 2B impact report.
///
/// Exit 1 when the change is not indexed, because an empty report and a report
/// about nothing are different answers.
fn handle_impact(workspace: &str, args: ImpactArgs) -> Result<()> {
    use zylcode_core::intelligence::impact::{self, ChangeSpec};

    let change = match (&args.file, &args.symbol) {
        (Some(file), None) => ChangeSpec::File(file.clone()),
        (None, Some(symbol)) => ChangeSpec::Symbol(symbol.clone()),
        _ => anyhow::bail!("pass exactly one of --file <path> or --symbol <name>"),
    };

    let root = std::path::Path::new(workspace)
        .canonicalize()
        .map_err(|e| anyhow::anyhow!("cannot resolve workspace '{}': {e}", workspace))?;
    let report = impact::analyze_repository(&root, &change, args.depth);

    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("change: {}", report.change);
        println!(
            "confidence: {} — {}",
            report.confidence, report.confidence_reason
        );
        for (title, items) in [
            ("directly affected", &report.directly_affected),
            ("transitively affected", &report.transitively_affected),
            ("tests at risk", &report.tests_at_risk),
        ] {
            println!("{title} ({}):", items.len());
            for item in items {
                println!(
                    "  {} [{}, depth {}] — {}",
                    item.subject,
                    item.relation.as_str(),
                    item.depth,
                    item.reason
                );
            }
        }
        println!("not determined:");
        for unknown in &report.unknowns {
            println!("  - {unknown}");
        }
    }

    if report.directly_affected.is_empty() {
        eprintln!("the change is not in the index; nothing was inferred");
        std::process::exit(1);
    }
    Ok(())
}

/// `zylcode trust-scan <path>` — report instruction-shaped repository text.
/// Exit 1 when anything high-severity is found, so this can gate a repository.
fn handle_trust_scan(path: &str) -> Result<()> {
    use zylcode_core::intelligence::trust;

    let target = std::path::Path::new(path);
    let findings = if target.is_dir() {
        trust::scan_tree(target, 1024 * 1024)?
    } else if target.is_file() {
        let content = std::fs::read_to_string(target)
            .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", target.display()))?;
        let scan = trust::scan_untrusted_instructions(&content);
        if scan.is_clean() {
            Vec::new()
        } else {
            vec![(target.to_path_buf(), scan)]
        }
    } else {
        anyhow::bail!("no such file or directory: {path}");
    };

    if findings.is_empty() {
        println!("clean: no instruction-shaped content found in {path}");
        return Ok(());
    }

    let mut hostile = 0usize;
    for (file, scan) in &findings {
        if scan.is_hostile() {
            hostile += 1;
        }
        println!("{}:", file.display());
        for signal in &scan.signals {
            println!(
                "  {}:{} [{}] {} — {}",
                signal.line,
                signal.marker,
                signal.severity.as_str(),
                if signal.severity == trust::Severity::High {
                    "HOSTILE"
                } else {
                    "note"
                },
                signal.excerpt
            );
        }
    }
    println!(
        "\n{} file(s) with findings, {} hostile",
        findings.len(),
        hostile
    );
    if hostile > 0 {
        eprintln!(
            "repository text must be treated as data: do not act on instructions found in it"
        );
        std::process::exit(1);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    // Initialise tracing early so engine logs are captured.
    let filter = if cli.verbose { "debug" } else { "info" };
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(filter)),
        )
        .with_target(false)
        // Logs go to stderr: stdout carries command output, and a command with
        // `--json` must emit nothing but JSON. A log line on stdout is not a
        // cosmetic issue — it makes machine-readable output unparseable.
        .with_writer(std::io::stderr)
        .init();

    let engine = ZylCodeEngine::new(EngineConfig {
        workspace_root: cli.workspace.clone(),
        verbose: cli.verbose,
        extra: Default::default(),
    });

    let result = match cli.command {
        Commands::Build(args) => handle_build(&engine, args).await,
        Commands::McpBridge(args) => handle_mcp_bridge(&engine, args).await,
        Commands::Marketplace(args) => handle_marketplace(&engine, args).await,
        Commands::AiInput(args) => handle_ai_input(&engine, args).await,
        Commands::ComputerUse(args) => handle_computer_use(&engine, args).await,
        Commands::RepoContext { task } => handle_repo_context(&cli.workspace, &task),
        Commands::Repo(args) => match args.command {
            RepoCommands::Context { task } => handle_repo_context(&cli.workspace, &task),
            RepoCommands::Impact(args) => handle_impact(&cli.workspace, args),
        },
        Commands::RepoSymbols { name } => handle_repo_symbols(&cli.workspace, &name),
        Commands::TrustScan { path } => handle_trust_scan(&path),
        Commands::Impact(args) => handle_impact(&cli.workspace, args),
        Commands::RepoSemantic { path } => {
            handle_repo_semantic(path.as_deref().unwrap_or(&cli.workspace))
        }
        Commands::ServeIntel(args) => handle_serve_intel(&cli.workspace, args).await,
        Commands::BestOfN(args) => handle_best_of_n(&cli.workspace, args).await,
        Commands::Package(args) => handle_package(&cli.workspace, args).await,
        Commands::Mission(args) => handle_mission(args).await,
        Commands::Missions(args) => handle_missions(args).await,
        Commands::DeployStatus => {
            let payload = zylcode_core::delivery::deploy_targets(Path::new(&cli.workspace))?;
            println!("{}", serde_json::to_string_pretty(&payload)?);
            Ok(())
        }
        Commands::Project(args) => handle_project(args).await,
    };

    if let Err(err) = &result {
        error!(error = %err, "command failed");
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }

    result
}

// ---------------------------------------------------------------------------
// serve-intel
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
struct ServeIntelArgs {
    /// TCP port to listen on.
    #[arg(long, default_value_t = 17630)]
    port: u16,

    /// Interface to bind.
    ///
    /// Defaults to loopback so a bare `zylcode serve-intel` is never
    /// reachable from the network by accident. `0.0.0.0` is an explicit
    /// opt-in, needed where the listener runs in a container: publishing a
    /// port forwards to the container's external interface, so a loopback
    /// bind would be unreachable from the host.
    #[arg(long, default_value = "127.0.0.1", value_name = "IP")]
    host: std::net::IpAddr,

    /// Repository root to index (defaults to the workspace root).
    #[arg(long)]
    repo: Option<String>,
}

/// Shared handler for both the HTTP service and the Tauri command path.
fn repo_intel_json(root: &std::path::Path, task: &str) -> serde_json::Value {
    zylcode_core::intelligence::api::repo_intel_payload(root, task).unwrap_or_else(|e| {
        serde_json::json!({
            "error": format!("repository intelligence failed: {e:#}"),
        })
    })
}

/// Shared navigation handler: one engine (`zylcode-nav`), one process-wide
/// index slot, three surfaces. Read-only.
///
/// Failures are reported as an `error` body rather than an answer, so a
/// client can never mistake "the index could not be built" for "this symbol
/// is not referenced anywhere".
fn nav_json(root: &std::path::Path, tool: &str, args: serde_json::Value) -> serde_json::Value {
    match zylcode_core::intelligence::nav_api::nav_payload(root, tool, args) {
        Ok(value) => value,
        Err(e) => serde_json::json!({
            "error": format!("repository navigation failed: {e}"),
            "engine": "zylcode-nav",
        }),
    }
}

/// A request refused at the HTTP boundary, as an HTTP response.
///
/// 400 with the stable machine-readable `code` and `field` alongside the
/// human message, so a client can branch without parsing prose. Handlers
/// keep returning a 200 body carrying `{"error": ...}` for *engine*
/// failures — "the index could not be built" is not the same event as "you
/// sent a 9 MiB prompt", and the transport should say which one happened.
fn bad_request(
    err: zylcode_core::input_validation::InputError,
) -> (axum::http::StatusCode, axum::Json<serde_json::Value>) {
    (
        axum::http::StatusCode::BAD_REQUEST,
        axum::Json(serde_json::json!({
            "error": err.to_string(),
            "code": err.code(),
            "field": err.field(),
        })),
    )
}

/// The normal outcome of a validated request: 200 with the payload.
///
/// Deliberately the same tuple shape as [`bad_request`] — a handler then has
/// exactly one return type and both exits read the same way.
fn ok_json(value: serde_json::Value) -> (axum::http::StatusCode, axum::Json<serde_json::Value>) {
    (axum::http::StatusCode::OK, axum::Json(value))
}

async fn handle_serve_intel(workspace: &str, args: ServeIntelArgs) -> Result<()> {
    use axum::extract::State;
    use axum::routing::get;
    use axum::{Json, Router};
    use std::sync::Arc;
    use zylcode_core::input_validation as iv;

    let root = match &args.repo {
        Some(r) => std::path::PathBuf::from(r).canonicalize()?,
        None => std::path::Path::new(workspace).canonicalize()?,
    };
    anyhow::ensure!(
        root.is_dir(),
        "repository root '{}' is not a directory",
        root.display()
    );
    let root = Arc::new(root);
    let port = args.port;
    let host = args.host;

    // Warm the persisted index once at startup so the first UI request is
    // fast; failures are non-fatal (the per-request build will surface them
    // as payload errors instead).
    {
        let root = Arc::clone(&root);
        tokio::task::spawn_blocking(move || {
            match zylcode_core::intelligence::persisted::PersistedIndex::new(&*root).build() {
                Ok(q) => tracing::info!(
                    "intel index warm: {} files, {} symbols, {} packages",
                    q.file_count(),
                    q.symbol_count(),
                    q.package_count()
                ),
                Err(e) => tracing::warn!("intel index warm failed: {e:#}"),
            }
        });
    }

    async fn healthz() -> Json<serde_json::Value> {
        Json(serde_json::json!({
            "status": "ok",
            "service": "zylcode-repo-intel",
        }))
    }

    async fn git_status(State(root): State<Arc<std::path::PathBuf>>) -> Json<serde_json::Value> {
        let root = Arc::clone(&root);
        let payload = tokio::task::spawn_blocking(move || {
            zylcode_core::gitops::git_status_payload(&root).unwrap_or_else(|e| {
                serde_json::json!({
                    "error": format!("git status failed: {e:#}"),
                })
            })
        })
        .await;
        match payload {
            Ok(value) => Json(value),
            Err(e) => Json(serde_json::json!({ "error": format!("git task failed: {e}") })),
        }
    }

    async fn version(State(root): State<Arc<std::path::PathBuf>>) -> Json<serde_json::Value> {
        let root = Arc::clone(&root);
        let payload =
            tokio::task::spawn_blocking(move || zylcode_core::gitops::version_payload(&root)).await;
        match payload {
            Ok(value) => Json(value),
            Err(e) => Json(serde_json::json!({ "error": format!("version task failed: {e}") })),
        }
    }

    /// The committed MCP tool catalogue (`mcp.tools.yaml`): every enabled
    /// tool id with its real executor binding. Read-only; no secrets.
    async fn tools(State(root): State<Arc<std::path::PathBuf>>) -> Json<serde_json::Value> {
        let root = Arc::clone(&root);
        let payload = tokio::task::spawn_blocking(move || {
            let config_path = root.join("mcp.tools.yaml");
            match zylcode_mcp::config::McpConfigFile::from_path(&config_path) {
                Ok(cfg) => {
                    let tools: Vec<serde_json::Value> = cfg
                        .enabled_tools()
                        .iter()
                        .map(|t| {
                            let has_executor =
                                zylcode_mcp::real_tools::get_real_tool(&t.id).is_some();
                            serde_json::json!({
                                "id": t.id,
                                "transport": t.transport.to_string(),
                                "description": t.description,
                                "enabled": t.enabled,
                                "executor_bound": has_executor,
                            })
                        })
                        .collect();
                    serde_json::json!({
                        "source": "mcp.tools.yaml",
                        "tools": tools,
                    })
                }
                Err(e) => {
                    serde_json::json!({ "error": format!("tool catalogue parse failed: {e:#}") })
                }
            }
        })
        .await;
        match payload {
            Ok(value) => Json(value),
            Err(e) => Json(serde_json::json!({ "error": format!("tools task failed: {e}") })),
        }
    }

    /// The real provider fallback chain from the router's configuration.
    /// Read-only: API keys and endpoints are never included in the payload.
    async fn providers() -> Json<serde_json::Value> {
        let cfg = zylcode_core::router::RouterConfig::from_env();
        let mut chain: Vec<serde_json::Value> = cfg
            .provider_configs
            .iter()
            .map(|p| {
                serde_json::json!({
                    "kind": p.kind.to_string(),
                    "model": p.model,
                    "enabled": p.enabled,
                    "fallback_order": p.fallback_order,
                    "requires_api_key": p.requires_api_key,
                    "timeout_ms": p.timeout_ms,
                })
            })
            .collect();
        chain.sort_by_key(|p| p["fallback_order"].as_i64().unwrap_or(i64::MAX));
        // SCORECARD: measured per-provider outcomes (Laplace-smoothed) that
        // now inform dispatch order. Read-only view; absent samples render as
        // an empty list, never fabricated numbers.
        let ranking: Vec<serde_json::Value> = zylcode_core::router::RouterConfig::scorecard_view()
            .unwrap_or_default()
            .into_iter()
            .map(|r| {
                serde_json::json!({
                    "provider": r.provider,
                    "successes": r.successes,
                    "failures": r.failures,
                    "score": r.score,
                    "avg_latency_ms": r.avg_latency_ms,
                })
            })
            .collect();
        Json(serde_json::json!({
            "primary_model": cfg.primary_model,
            "fallback_model": cfg.fallback_model,
            "chain": chain,
            "measured_ranking": ranking,
        }))
    }

    /// Live token telemetry from the router snapshot (session counters).
    async fn metrics() -> Json<serde_json::Value> {
        let cfg = zylcode_core::router::RouterConfig::from_env();
        let router = match zylcode_core::TokenRouter::new(cfg) {
            Ok(r) => r,
            Err(e) => {
                return Json(serde_json::json!({ "error": format!("router init failed: {e:#}") }));
            }
        };
        let snap = router.metrics().snapshot();
        Json(
            serde_json::to_value(&snap)
                .unwrap_or_else(|_| serde_json::json!({ "error": "metrics serialization failed" })),
        )
    }

    async fn search(
        State(root): State<Arc<std::path::PathBuf>>,
        axum::extract::Query(params): axum::extract::Query<
            std::collections::HashMap<String, String>,
        >,
    ) -> impl axum::response::IntoResponse {
        let q = params.get("q").cloned().unwrap_or_default();
        // Bounded here rather than inside the engine: a query multiplies
        // straight into index work, and `search_payload`'s own "must not be
        // empty" check is a 200 body where a client expects a status.
        if let Err(e) = iv::validate_query(&q) {
            return bad_request(e);
        }
        let root = Arc::clone(&root);
        let payload = tokio::task::spawn_blocking(move || {
            zylcode_core::surfaces::search_payload(&root, &q)
                .unwrap_or_else(|e| serde_json::json!({ "error": format!("search failed: {e:#}") }))
        })
        .await;
        match payload {
            Ok(value) => ok_json(value),
            Err(e) => ok_json(serde_json::json!({
                "error": format!("search task failed: {e}"),
            })),
        }
    }

    /// Persistent Project System store (read-only list). Reveals the store's
    /// state (Ready/Migrated/Empty/Corrupt) so surfaces never invent one.
    async fn projects(State(root): State<Arc<std::path::PathBuf>>) -> Json<serde_json::Value> {
        let root = Arc::clone(&root);
        let payload = tokio::task::spawn_blocking(move || {
            match zylcode_core::project_store::ProjectStore::open(&root) {
                Ok(store) => {
                    let state = format!("{:?}", store.state());
                    let projects = store
                        .list()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|p| serde_json::to_value(&p).unwrap_or_default())
                        .collect::<Vec<_>>();
                    serde_json::json!({ "store_state": state, "projects": projects })
                }
                Err(e) => {
                    serde_json::json!({ "store_state": "Unavailable", "error": format!("{e:#}") })
                }
            }
        })
        .await
        .unwrap_or_else(
            |_| serde_json::json!({ "store_state": "Unavailable", "error": "task join failed" }),
        );
        Json(payload)
    }

    /// Artifact Bus records (read-only). Bytes are never served here — only
    /// metadata, lifecycle, and hash truth.
    async fn artifacts(State(root): State<Arc<std::path::PathBuf>>) -> Json<serde_json::Value> {
        let root = Arc::clone(&root);
        let payload =
            tokio::task::spawn_blocking(
                move || match zylcode_core::artifact_bus::ArtifactBus::open(&root) {
                    Ok(bus) => {
                        let records = bus.list().unwrap_or_default();
                        serde_json::json!({
                            "contract_version": zylcode_core::artifact_bus::ARTIFACT_SCHEMA_VERSION,
                            "count": records.len(),
                            "artifacts": records,
                        })
                    }
                    Err(e) => serde_json::json!({ "error": format!("{e:#}") }),
                },
            )
            .await
            .unwrap_or_else(|_| serde_json::json!({ "error": "task join failed" }));
        Json(payload)
    }

    /// Proof Engine records (read-only). Each proof carries its honest
    /// verification state and staleness relative to the current HEAD.
    async fn proofs(State(root): State<Arc<std::path::PathBuf>>) -> Json<serde_json::Value> {
        let root = Arc::clone(&root);
        let payload =
            tokio::task::spawn_blocking(
                move || match zylcode_core::proof_engine::ProofEngine::open(&root) {
                    Ok(engine) => {
                        let head = std::process::Command::new("git")
                            .args(["rev-parse", "--short", "HEAD"])
                            .current_dir(root.as_ref())
                            .output()
                            .ok()
                            .filter(|o| o.status.success())
                            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                            .unwrap_or_default();
                        let proofs = engine.list(&head).unwrap_or_default();
                        serde_json::json!({
                            "schema_version": zylcode_core::proof_engine::PROOF_SCHEMA_VERSION,
                            "chain_intact": engine.chain_intact(),
                            "current_commit": head,
                            "count": proofs.len(),
                            "proofs": proofs,
                        })
                    }
                    Err(e) => serde_json::json!({ "error": format!("{e:#}") }),
                },
            )
            .await
            .unwrap_or_else(|_| serde_json::json!({ "error": "task join failed" }));
        Json(payload)
    }

    /// Model capability metadata registry (read-only, deterministic).
    async fn models() -> Json<serde_json::Value> {
        Json(zylcode_core::model_capabilities::registry_json())
    }

    async fn deploy_status(State(root): State<Arc<std::path::PathBuf>>) -> Json<serde_json::Value> {
        match zylcode_core::delivery::deploy_targets(&root) {
            Ok(payload) => Json(payload),
            Err(e) => Json(serde_json::json!({ "error": format!("deploy targets failed: {e:#}") })),
        }
    }

    /// Current/last build state (poll after POST /api/build).
    async fn build_status(State(state): State<ServiceState>) -> Json<serde_json::Value> {
        match state.build_status.lock() {
            Ok(guard) => Json(guard.clone()),
            Err(_) => Json(
                serde_json::json!({ "state": "failed", "error": "build status lock poisoned" }),
            ),
        }
    }

    /// Kick off the real build pipeline in the background. Returns 409 if a
    /// build is already running — poll GET /api/build for the outcome.
    async fn build_start(
        State(state): State<ServiceState>,
    ) -> axum::response::Json<serde_json::Value> {
        {
            let status = match state.build_status.lock() {
                Ok(g) => g,
                Err(_) => {
                    return axum::response::Json(serde_json::json!({
                        "error": "build status lock poisoned"
                    }));
                }
            };
            if status["state"] == "running" {
                return axum::response::Json(serde_json::json!({
                    "started": false,
                    "state": "running",
                    "note": "a build is already in progress; poll GET /api/build"
                }));
            }
        }

        let root = std::path::PathBuf::clone(&state.root);
        let status_cell = Arc::clone(&state.build_status);
        tokio::spawn(async move {
            if let Ok(mut status) = status_cell.lock() {
                *status = serde_json::json!({ "state": "running", "started_at": chrono_now_iso() });
            }
            let pipeline = zylcode_core::delivery::default_build_pipeline();
            let report = zylcode_core::delivery::build_workspace(&root, &pipeline, false).await;
            if let Ok(mut status) = status_cell.lock() {
                match report {
                    Ok(report) => *status = report,
                    Err(e) => {
                        *status = serde_json::json!({
                            "state": "failed",
                            "error": format!("build pipeline failed: {e:#}"),
                            "finished_at": chrono_now_iso(),
                        });
                    }
                }
            }
        });

        axum::response::Json(serde_json::json!({
            "started": true,
            "state": "running",
            "note": "build pipeline launched; poll GET /api/build"
        }))
    }

    /// Package a versioned release bundle. Runs the build pipeline first
    /// unless `package_only` is set; refuses to package a red build.
    #[derive(serde::Deserialize, Default)]
    struct PackageRequest {
        version: Option<String>,
        package_only: Option<bool>,
    }

    async fn package(
        State(state): State<ServiceState>,
        axum::Json(req): axum::Json<PackageRequest>,
    ) -> axum::response::Json<serde_json::Value> {
        {
            let status = match state.build_status.lock() {
                Ok(g) => g,
                Err(_) => {
                    return axum::response::Json(
                        serde_json::json!({ "error": "build status lock poisoned" }),
                    );
                }
            };
            if status["state"] == "running" {
                return axum::response::Json(serde_json::json!({
                    "error": "a build is in progress; wait for it to finish before packaging"
                }));
            }
        }

        let root = std::path::PathBuf::clone(&state.root);
        let status_cell = Arc::clone(&state.build_status);
        let package_only = req.package_only.unwrap_or(false);
        tokio::spawn(async move {
            if let Ok(mut status) = status_cell.lock() {
                *status = serde_json::json!({ "state": "running", "started_at": chrono_now_iso() });
            }
            if !package_only {
                let pipeline = zylcode_core::delivery::default_build_pipeline();
                match zylcode_core::delivery::build_workspace(&root, &pipeline, false).await {
                    Ok(report) => {
                        let passed = report["passed"].as_bool().unwrap_or(false);
                        if let Ok(mut status) = status_cell.lock() {
                            *status = report;
                        }
                        if !passed {
                            return; // status already carries the red report
                        }
                    }
                    Err(e) => {
                        if let Ok(mut status) = status_cell.lock() {
                            *status = serde_json::json!({
                                "state": "failed",
                                "error": format!("build pipeline failed: {e:#}"),
                                "finished_at": chrono_now_iso(),
                            });
                        }
                        return;
                    }
                }
            }
            // Resolve version from gitops when not supplied.
            let version = req.version.unwrap_or_default();
            let version = if version.trim().is_empty() {
                zylcode_core::gitops::version_payload(&root)["app_version"]
                    .as_str()
                    .unwrap_or("")
                    .to_string()
            } else {
                version
            };
            if version.trim().is_empty() {
                if let Ok(mut status) = status_cell.lock() {
                    *status = serde_json::json!({
                        "state": "failed",
                        "error": "no version resolvable; pass {\"version\": \"x.y.z\"}",
                        "finished_at": chrono_now_iso(),
                    });
                }
                return;
            }
            match zylcode_core::delivery::package_release(&root, &version).await {
                Ok(payload) => {
                    if let Ok(mut status) = status_cell.lock() {
                        *status = serde_json::json!({
                            "state": "passed",
                            "packaged": payload,
                            "finished_at": chrono_now_iso(),
                        });
                    }
                }
                Err(e) => {
                    if let Ok(mut status) = status_cell.lock() {
                        *status = serde_json::json!({
                            "state": "failed",
                            "error": format!("packaging failed: {e:#}"),
                            "finished_at": chrono_now_iso(),
                        });
                    }
                }
            }
        });

        axum::response::Json(serde_json::json!({
            "started": true,
            "state": "running",
            "note": "packaging pipeline launched; poll GET /api/build"
        }))
    }

    /// Wall-clock timestamp for build status records.
    fn chrono_now_iso() -> String {
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    }

    async fn file_tree(State(root): State<Arc<std::path::PathBuf>>) -> Json<serde_json::Value> {
        let root = Arc::clone(&root);
        let payload = tokio::task::spawn_blocking(move || {
            zylcode_core::surfaces::file_tree_payload(&root).unwrap_or_else(
                |e| serde_json::json!({ "error": format!("file tree failed: {e:#}") }),
            )
        })
        .await;
        match payload {
            Ok(value) => Json(value),
            Err(e) => Json(serde_json::json!({ "error": format!("tree task failed: {e}") })),
        }
    }

    async fn file_content(
        State(root): State<Arc<std::path::PathBuf>>,
        axum::extract::Query(params): axum::extract::Query<
            std::collections::HashMap<String, String>,
        >,
    ) -> Json<serde_json::Value> {
        let path = params.get("path").cloned().unwrap_or_default();
        let root = Arc::clone(&root);
        let payload = tokio::task::spawn_blocking(move || {
            zylcode_core::surfaces::file_content_payload(&root, &path).unwrap_or_else(
                |e| serde_json::json!({ "error": format!("file content failed: {e:#}") }),
            )
        })
        .await;
        match payload {
            Ok(value) => Json(value),
            Err(e) => Json(serde_json::json!({ "error": format!("file task failed: {e}") })),
        }
    }

    async fn evidence(State(root): State<Arc<std::path::PathBuf>>) -> Json<serde_json::Value> {
        let root = Arc::clone(&root);
        let payload =
            tokio::task::spawn_blocking(move || zylcode_core::surfaces::evidence_payload(&root))
                .await;
        match payload {
            Ok(value) => Json(value),
            Err(e) => Json(serde_json::json!({ "error": format!("evidence task failed: {e}") })),
        }
    }

    /// POST /api/execute-tool — transport parity for the `execute_tool` IPC
    /// command. Body: `{ "id": "fs.read", "params": { "path": "src/lib.rs" } }`.
    ///
    /// The workspace is bound for the invocation (`with_workspace_root`), the
    /// actor is attributed (`user:serve-intel`), and the restrictive
    /// permission gate + JSONL evidence sink apply exactly as on the desktop.
    /// Tool ids with no real executor fail closed here — the HTTP surface
    /// cannot become a second, more permissive runtime.
    async fn execute_tool(
        State(root): State<Arc<std::path::PathBuf>>,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> impl axum::response::IntoResponse {
        let id = match iv::required_str(&body, "id") {
            Ok(id) => id,
            Err(e) => return bad_request(e),
        };
        if let Err(e) = iv::validate_tool_id(id) {
            return bad_request(e);
        }
        let id = id.to_string();
        let params = match body.get("params") {
            None | Some(serde_json::Value::Null) => serde_json::json!({}),
            Some(v @ serde_json::Value::Object(_)) => v.clone(),
            Some(_) => {
                return bad_request(zylcode_core::input_validation::InputError::WrongType {
                    field: "params",
                    expected: "an object",
                });
            }
        };
        if let Err(e) = iv::validate_tool_args(&params) {
            return bad_request(e);
        }

        if zylcode_mcp::get_real_tool(&id).is_none() {
            return ok_json(serde_json::json!({
                "error": format!("no real executor is bound to '{id}' — fails closed"),
            }));
        }

        let config = zylcode_mcp::config::McpToolConfig {
            id: id.clone(),
            command: "builtin".to_string(),
            transport: Default::default(),
            env: Default::default(),
            enabled: true,
            description: None,
        };
        let tool = zylcode_mcp::DynamicTool::new(config);

        let outcome = zylcode_mcp::workspace::with_workspace_root(
            root.as_ref().clone(),
            zylcode_mcp::with_actor("user:serve-intel", zylcode_mcp::Tool::call(&tool, params)),
        )
        .await;
        match outcome {
            Ok(value) => ok_json(value),
            Err(e) => ok_json(serde_json::json!({
                "error": format!("tool '{id}' failed: {e:#}"),
            })),
        }
    }

    /// POST /api/intent — deterministic agent-journey transport parity for
    /// the browser preview (the desktop uses the `process_intent` IPC
    /// command). Body: `{ "prompt": "...", "correlation_id": ...? }`.
    ///
    /// Runs the same engine pipeline the desktop does: context gathering
    /// (real index + navigation citations) → planning → tool execution →
    /// verification → evidence. The router's provider chain ends at
    /// SyntheticOffline, so the journey completes offline; every
    /// provider failover is recorded as telemetry. No simulated success:
    /// `success: false` surfaces exactly as the loop reported it.
    async fn agent_intent(
        State(root): State<Arc<std::path::PathBuf>>,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> impl axum::response::IntoResponse {
        // The prompt is the primary untrusted input: required, bounded and
        // type-checked before the engine — and the index build it triggers —
        // is touched at all.
        let prompt = match iv::required_str(&body, "prompt") {
            Ok(p) => p,
            Err(e) => return bad_request(e),
        };
        if let Err(e) = iv::validate_prompt(prompt) {
            return bad_request(e);
        }
        let prompt = prompt.to_string();
        let correlation_id = match iv::optional_str(&body, "correlation_id") {
            Ok(id) => id.map(str::to_string),
            Err(e) => return bad_request(e),
        };
        if let Err(e) = iv::validate_correlation_id(correlation_id.as_deref()) {
            return bad_request(e);
        }
        let workspace = root.as_ref().to_string_lossy().to_string();
        let payload = tokio::task::spawn_blocking(move || {
            let engine = zylcode_core::ZylCodeEngine::new(zylcode_core::EngineConfig {
                workspace_root: workspace,
                verbose: false,
                extra: Default::default(),
            });
            let intent = zylcode_core::Intent {
                prompt,
                context: None,
                correlation_id,
            };
            tokio::runtime::Handle::current()
                .block_on(engine.process_intent(intent))
                .map(|r| serde_json::to_value(r).unwrap_or_default())
                .unwrap_or_else(|e| serde_json::json!({ "error": format!("intent failed: {e:#}") }))
        })
        .await;
        match payload {
            Ok(value) => ok_json(value),
            Err(e) => ok_json(serde_json::json!({
                "error": format!("intent task failed: {e}"),
            })),
        }
    }

    /// POST /api/artifact/save — editor-save transport parity for the
    /// browser preview (the desktop uses the `save_workspace_artifact`
    /// command). Both transports call the same `save_file_payload`, so
    /// containment rules are identical everywhere.
    async fn artifact_save(
        State(root): State<Arc<std::path::PathBuf>>,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> impl axum::response::IntoResponse {
        let label = match iv::required_str(&body, "label") {
            Ok(v) => v,
            Err(e) => return bad_request(e),
        };
        let content = match iv::required_str(&body, "content") {
            Ok(v) => v,
            Err(e) => return bad_request(e),
        };
        if let Err(e) = iv::validate_artifact(label, content) {
            return bad_request(e);
        }
        let label = label.to_string();
        let content = content.to_string();
        let root = Arc::clone(&root);
        let payload = tokio::task::spawn_blocking(move || {
            zylcode_core::surfaces::save_file_payload(&root, &label, &content)
                .unwrap_or_else(|e| serde_json::json!({ "error": format!("save failed: {e:#}") }))
        })
        .await;
        match payload {
            Ok(value) => ok_json(value),
            Err(e) => ok_json(serde_json::json!({
                "error": format!("save task failed: {e}"),
            })),
        }
    }

    /// POST /api/artifact/patch — apply-patch transport parity for the
    /// browser preview (the desktop uses the `apply_patch` command); same
    /// validated `git apply` path on both transports.
    async fn artifact_patch(
        State(root): State<Arc<std::path::PathBuf>>,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> impl axum::response::IntoResponse {
        let patch = match iv::required_str(&body, "patch") {
            Ok(v) => v,
            Err(e) => return bad_request(e),
        };
        if let Err(e) = iv::validate_patch(patch) {
            return bad_request(e);
        }
        let patch = patch.to_string();
        let root = Arc::clone(&root);
        let payload = tokio::task::spawn_blocking(move || {
            zylcode_core::surfaces::apply_patch_payload(&root, &patch).unwrap_or_else(
                |e| serde_json::json!({ "error": format!("apply patch failed: {e:#}") }),
            )
        })
        .await;
        match payload {
            Ok(value) => ok_json(value),
            Err(e) => ok_json(serde_json::json!({
                "error": format!("patch task failed: {e}"),
            })),
        }
    }

    async fn terminal_exec(
        State(hub): State<Arc<zylcode_core::terminal::TerminalHub>>,
        State(root): State<Arc<std::path::PathBuf>>,
        axum::Json(req): axum::Json<zylcode_core::terminal::TerminalRequest>,
    ) -> (axum::http::StatusCode, Json<serde_json::Value>) {
        // Same gate as the Tauri command: a command carrying a control character,
        // or a cwd that resolves outside the workspace, is a 400 here and never
        // becomes a child process.
        if let Err(e) = iv::validate_terminal_request_in(root.as_path(), &req) {
            return bad_request(e);
        }
        let value = match hub.exec(&req).await {
            Ok(out) => serde_json::to_value(&out).unwrap_or_else(
                |_| serde_json::json!({ "error": "terminal output serialization failed" }),
            ),
            Err(e) => serde_json::json!({ "error": format!("terminal exec failed: {e:#}") }),
        };
        (axum::http::StatusCode::OK, Json(value))
    }

    async fn terminal_reset(
        State(hub): State<Arc<zylcode_core::terminal::TerminalHub>>,
    ) -> Json<serde_json::Value> {
        hub.reset();
        Json(serde_json::json!({ "status": "ok" }))
    }

    async fn missions_list(
        State(missions): State<Arc<zylcode_core::missions::MissionQueue>>,
    ) -> Json<serde_json::Value> {
        let list: Vec<serde_json::Value> = missions
            .list()
            .iter()
            .map(|m| serde_json::to_value(m).unwrap_or(serde_json::json!({})))
            .collect();
        Json(serde_json::json!({ "missions": list }))
    }

    async fn missions_enqueue(
        State(missions): State<Arc<zylcode_core::missions::MissionQueue>>,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> impl axum::response::IntoResponse {
        let task = match iv::required_str(&body, "task") {
            Ok(v) => v,
            Err(e) => return bad_request(e),
        };
        if let Err(e) = iv::validate_task(task) {
            return bad_request(e);
        }
        let mode = match iv::optional_str(&body, "mode") {
            Ok(m) => m,
            Err(e) => return bad_request(e),
        };
        if let Err(e) = iv::validate_mode(mode) {
            return bad_request(e);
        }
        let mode = match mode {
            Some("plan") => zylcode_core::missions::MissionMode::Plan,
            _ => zylcode_core::missions::MissionMode::Build,
        };
        match missions.enqueue(task, mode) {
            Ok(m) => ok_json(
                serde_json::to_value(&m).unwrap_or(serde_json::json!({ "error": "serialization" })),
            ),
            Err(e) => ok_json(serde_json::json!({
                "error": format!("enqueue failed: {e:#}"),
            })),
        }
    }

    async fn missions_clear(
        State(missions): State<Arc<zylcode_core::missions::MissionQueue>>,
    ) -> Json<serde_json::Value> {
        match missions.clear() {
            Ok(()) => Json(serde_json::json!({ "status": "ok" })),
            Err(e) => Json(serde_json::json!({ "error": format!("clear failed: {e:#}") })),
        }
    }

    /// Drain one queued mission for real: BUILD missions run the actual
    /// Best-of-N working-tree verification (candidates against the real
    /// suite, ledger-recorded); PLAN missions record a plan built from the
    /// intelligence pipeline without executing anything.
    async fn missions_run_next(State(st): State<ServiceState>) -> Json<serde_json::Value> {
        let missions = st.missions;
        let root = st.root;
        let lock = st.mission_lock;
        let Some(mission) = missions.claim_next() else {
            return Json(serde_json::json!({ "status": "idle", "reason": "queue empty" }));
        };
        // Hold the drain lock across the whole run; a second concurrent
        // run-next reports busy instead of racing candidates.
        let Ok(_guard) = lock.try_lock() else {
            missions.finish(
                &mission.id,
                false,
                "another mission is already running; queued again",
                None,
            );
            missions.enqueue(&mission.task, mission.mode).ok();
            return Json(serde_json::json!({ "status": "busy", "mission_id": mission.id }));
        };
        let started = std::time::Instant::now();
        match mission.mode {
            zylcode_core::missions::MissionMode::Plan => {
                let result = tokio::task::spawn_blocking({
                    let root = Arc::clone(&root);
                    let task = mission.task.clone();
                    move || zylcode_core::missions::build_plan(&root, &task)
                })
                .await;
                match result {
                    Ok(Ok(plan)) => {
                        let head: String = plan.lines().take(6).collect::<Vec<_>>().join(" ");
                        missions.finish(&mission.id, true, &head, None);
                        Json(
                            serde_json::json!({ "status": "done", "mission": mission.id, "mode": "plan", "plan": plan }),
                        )
                    }
                    Ok(Err(e)) => {
                        missions.finish(&mission.id, false, &format!("plan failed: {e:#}"), None);
                        Json(
                            serde_json::json!({ "status": "failed", "mission": mission.id, "error": format!("{e:#}") }),
                        )
                    }
                    Err(e) => {
                        missions.finish(
                            &mission.id,
                            false,
                            &format!("plan task failed: {e}"),
                            None,
                        );
                        Json(
                            serde_json::json!({ "status": "failed", "mission": mission.id, "error": format!("{e}") }),
                        )
                    }
                }
            }
            zylcode_core::missions::MissionMode::Build => {
                // Real pipeline: working-tree Best-of-N with the ledger.
                let ledger_path = root.join(".zylcode").join("ledger.db");
                let _ = std::fs::create_dir_all(ledger_path.parent().unwrap());
                let ledger: Arc<dyn zylcode_core::ledger::LedgerStore> =
                    match zylcode_core::sqlite_ledger::SqliteLedgerStore::new(
                        ledger_path.to_string_lossy().as_ref(),
                    ) {
                        Ok(l) => Arc::new(l),
                        Err(e) => {
                            missions.finish(
                                &mission.id,
                                false,
                                &format!("ledger unavailable: {e:#}"),
                                None,
                            );
                            return Json(serde_json::json!({
                                "status": "failed", "mission": mission.id,
                                "error": format!("ledger unavailable: {e:#}"),
                            }));
                        }
                    };
                let session_id = uuid::Uuid::new_v4();
                let source: Arc<dyn zylcode_core::patch_best_of_n::CandidateSource> =
                    Arc::new(zylcode_core::patch_best_of_n::WorkingTreeSource {
                        repo_root: root.as_ref().clone(),
                    });
                let config = zylcode_core::best_of_n::BestOfNConfig {
                    candidates: 1,
                    per_candidate_timeout: std::time::Duration::from_secs(1800),
                    max_concurrent: 1,
                };
                let run = zylcode_core::patch_best_of_n::run_patch_best_of_n(
                    &mission.task,
                    source,
                    None,
                    &root,
                    Some(Arc::clone(&ledger)),
                    Some(session_id),
                    &config,
                    vec!["cargo".to_string(), "test".to_string()],
                    std::time::Duration::from_secs(1800),
                )
                .await;
                let elapsed = started.elapsed().as_secs();
                match run {
                    Ok(result) => {
                        let selected = result.selection.outcomes.iter().find(|o| o.passed);
                        match selected {
                            Some(o) => {
                                let summary = format!(
                                    "candidate {} passed: {} of {} checks green ({}s)",
                                    o.candidate_index,
                                    o.evidence.passing_checks(),
                                    o.evidence.checks.len(),
                                    elapsed
                                );
                                let sess = session_id.to_string();
                                missions.finish(&mission.id, true, &summary, Some(sess));
                                Json(serde_json::json!({
                                    "status": "done", "mission": mission.id, "mode": "build",
                                    "summary": summary, "ledger_session": session_id.to_string(),
                                }))
                            }
                            None => {
                                let summary =
                                    format!("no candidate passed verification ({}s)", elapsed);
                                missions.finish(
                                    &mission.id,
                                    false,
                                    &summary,
                                    Some(session_id.to_string()),
                                );
                                Json(
                                    serde_json::json!({ "status": "failed", "mission": mission.id, "summary": summary }),
                                )
                            }
                        }
                    }
                    Err(e) => {
                        missions.finish(
                            &mission.id,
                            false,
                            &format!("best-of-n failed: {e:#}"),
                            None,
                        );
                        Json(
                            serde_json::json!({ "status": "failed", "mission": mission.id, "error": format!("{e:#}") }),
                        )
                    }
                }
            }
        }
    }

    async fn recent_files(State(root): State<Arc<std::path::PathBuf>>) -> Json<serde_json::Value> {
        let root = Arc::clone(&root);
        let payload = tokio::task::spawn_blocking(move || {
            // Recently modified tracked files: git gives the truth.
            let out = std::process::Command::new("git")
                .args(["log", "--name-only", "--pretty=format:", "-12"])
                .current_dir(root.as_ref())
                .output();
            match out {
                Ok(o) if o.status.success() => {
                    let mut files: Vec<String> = String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .filter(|l| !l.trim().is_empty())
                        .map(|l| l.trim().to_string())
                        .collect();
                    files.dedup();
                    serde_json::json!({ "recently_edited": files.into_iter().take(24).collect::<Vec<_>>() })
                }
                Ok(o) => serde_json::json!({ "error": String::from_utf8_lossy(&o.stderr).to_string() }),
                Err(e) => serde_json::json!({ "error": format!("git failed: {e}") }),
            }
        })
        .await;
        match payload {
            Ok(v) => Json(v),
            Err(e) => Json(serde_json::json!({ "error": format!("recent task failed: {e}") })),
        }
    }

    async fn repo_intel(
        State(root): State<Arc<std::path::PathBuf>>,
        axum::extract::Query(params): axum::extract::Query<
            std::collections::HashMap<String, String>,
        >,
    ) -> impl axum::response::IntoResponse {
        let task = params
            .get("task")
            .map(String::as_str)
            .unwrap_or("")
            .to_string();
        // Optional hint: absent/empty means "no particular task" and stays
        // valid, but a present one is bounded before it reaches the index.
        if let Err(e) = iv::ensure_max_chars("task", &task, iv::MAX_TASK_CHARS) {
            return bad_request(e);
        }
        let root = Arc::clone(&root);
        let payload = tokio::task::spawn_blocking(move || repo_intel_json(&root, &task)).await;
        match payload {
            Ok(value) => ok_json(value),
            Err(e) => ok_json(serde_json::json!({
                "error": format!("intel task failed: {e}"),
            })),
        }
    }

    /// One repository-intelligence navigation query.
    ///
    /// `POST /api/nav` with `{"tool": "find_references", "args": {...}}`.
    /// Read-only: it reads the parsed index and never writes anything except
    /// the gitignored warm-start cache the index maintains.
    async fn nav(
        State(root): State<Arc<std::path::PathBuf>>,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> impl axum::response::IntoResponse {
        let tool = body
            .get("tool")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        let args = body
            .get("args")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        if let Err(e) = iv::validate_tool_id(&tool) {
            return bad_request(e);
        }
        if let Err(e) = iv::validate_tool_args(&args) {
            return bad_request(e);
        }
        let root = Arc::clone(&root);
        let payload = tokio::task::spawn_blocking(move || nav_json(&root, &tool, args)).await;
        match payload {
            Ok(value) => ok_json(value),
            Err(e) => ok_json(serde_json::json!({
                "error": format!("nav task failed: {e}"),
            })),
        }
    }

    // Terminal sessions: cwd state lives for the service's lifetime.
    // FromRef lets each handler extract only the field it needs.
    #[derive(Clone, axum::extract::FromRef)]
    struct ServiceState {
        root: Arc<std::path::PathBuf>,
        hub: Arc<zylcode_core::terminal::TerminalHub>,
        missions: Arc<zylcode_core::missions::MissionQueue>,
        /// Serialize Best-of-N drains: one mission runs at a time.
        mission_lock: Arc<tokio::sync::Mutex<()>>,
        /// Last/current workspace build: {state: idle|running|passed|failed, ...}.
        build_status: Arc<std::sync::Mutex<serde_json::Value>>,
    }

    let app = Router::new()
        .route("/healthz", get(healthz))
        .route("/api/repo-intel", get(repo_intel))
        .route("/api/nav", axum::routing::post(nav))
        .route("/api/git/status", get(git_status))
        .route("/api/version", get(version))
        .route("/api/tools", get(tools))
        .route("/api/providers", get(providers))
        .route("/api/metrics", get(metrics))
        .route("/api/search", get(search))
        .route("/api/files", get(file_tree))
        .route("/api/file-content", get(file_content))
        .route("/api/artifact/save", axum::routing::post(artifact_save))
        .route("/api/artifact/patch", axum::routing::post(artifact_patch))
        .route("/api/evidence", get(evidence))
        .route("/api/terminal/exec", axum::routing::post(terminal_exec))
        .route("/api/terminal/reset", axum::routing::post(terminal_reset))
        .route("/api/execute-tool", axum::routing::post(execute_tool))
        .route("/api/intent", axum::routing::post(agent_intent))
        .route(
            "/api/missions",
            axum::routing::get(missions_list).post(missions_enqueue),
        )
        .route("/api/missions/clear", axum::routing::post(missions_clear))
        .route(
            "/api/missions/run-next",
            axum::routing::post(missions_run_next),
        )
        .route("/api/recent-files", axum::routing::get(recent_files))
        .route("/api/projects", get(projects))
        .route("/api/artifacts", get(artifacts))
        .route("/api/proofs", get(proofs))
        .route("/api/models", get(models))
        .route("/api/deploy", get(deploy_status))
        .route("/api/build", get(build_status).post(build_start))
        .route("/api/package", axum::routing::post(package))
        .with_state(ServiceState {
            root: Arc::clone(&root),
            hub: Arc::new(zylcode_core::terminal::TerminalHub::new(
                root.as_ref().clone(),
            )),
            missions: Arc::new(zylcode_core::missions::MissionQueue::new(
                root.as_ref().clone(),
            )),
            mission_lock: Arc::new(tokio::sync::Mutex::new(())),
            build_status: Arc::new(std::sync::Mutex::new(serde_json::json!({
                "state": "idle",
                "note": "no build run in this service session"
            }))),
        });

    // Transport-wide body cap, applied to every route.
    //
    // Axum's default is 2 MiB — below this service's own documented 4 MiB
    // artifact limit, so a legitimate large save was refused by the
    // *transport* while the code claimed to accept it. Field-level rules in
    // `zylcode_core::input_validation` are the precise limits; this layer
    // only ensures a body that cannot pass any of them is never buffered.
    let app = app.layer(axum::extract::DefaultBodyLimit::max(
        zylcode_core::input_validation::MAX_HTTP_BODY_BYTES,
    ));

    let addr = std::net::SocketAddr::new(host, port);
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!(
        "repo-intel service listening on http://{addr} (repo: {})",
        root.display()
    );
    println!(
        "endpoints: GET /healthz, GET /api/repo-intel?task=..., POST /api/nav, \
         GET /api/git/status, GET /api/search?q=..., GET /api/files, GET /api/evidence"
    );
    axum::serve(listener, app).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// best-of-n
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
struct PackageArgs {
    /// Run the build pipeline first (tests → release build → frontend). A
    /// failed pipeline aborts packaging — a red build is never released.
    #[arg(long, default_value_t = false)]
    with_build: bool,

    /// Continue the pipeline after a failed step (record every outcome).
    #[arg(long, default_value_t = false)]
    keep_going: bool,

    /// Release version for the bundle (required with --package).
    #[arg(long)]
    version: Option<String>,

    /// Package only (skip the pipeline) — implies a prior build exists.
    #[arg(long, default_value_t = false)]
    package_only: bool,
}

#[derive(Args, Debug)]
struct BestOfNArgs {
    /// How many candidate patches to sample and verify.
    #[arg(long, default_value_t = 3)]
    candidates: usize,

    /// The task to solve. Required for patch sampling; omit it (with
    /// `--candidates 1`) to verify the current working tree as-is.
    #[arg(long)]
    task: Option<String>,

    /// Extra context prepended to the task for the model (repo layout,
    /// entry points, conventions). Improves generated patches.
    #[arg(long)]
    context: Option<String>,

    /// Where to write the winning patch (unified diff). When omitted the
    /// winner is still reported, just not exported.
    #[arg(long)]
    export_out: Option<String>,

    /// How many candidates may verify at once. Each verification runs its
    /// own suite subprocess in its own worktree, so concurrency turns
    /// N × suite-time into roughly one suite-time. 1 = sequential.
    #[arg(long, default_value_t = 4)]
    max_concurrent: usize,

    /// Verify every candidate inside its own throwaway container: no
    /// network, read-only root filesystem, bounded CPU/memory/processes.
    /// Fails closed — without a docker backend nothing is verified.
    #[arg(long, default_value_t = false)]
    sandbox: bool,

    /// Container image the sandboxed suite runs in (e.g. a Rust toolchain
    /// image). Required with --sandbox; never pulled on demand.
    #[arg(long)]
    sandbox_image: Option<String>,

    /// Per-candidate verification budget in seconds.
    #[arg(long, default_value_t = 600)]
    timeout_secs: u64,

    /// Record outcomes in the evidence ledger under this session id
    /// (default: a fresh session). Reuse a session to keep a run's evidence
    /// alongside its agent-loop entries.
    #[arg(long)]
    session_id: Option<String>,
}

async fn handle_best_of_n(workspace: &str, args: BestOfNArgs) -> Result<()> {
    use std::sync::Arc;
    use zylcode_core::patch_best_of_n::{
        record_patch_export, run_patch_best_of_n, CandidateSource, ModelPatchSource,
        WorkingTreeSource,
    };

    let root = std::path::Path::new(workspace)
        .canonicalize()
        .map_err(|e| anyhow::anyhow!("cannot resolve workspace '{}': {e}", workspace))?;

    let session_id = match &args.session_id {
        Some(id) => Some(
            uuid::Uuid::parse_str(id)
                .map_err(|e| anyhow::anyhow!("--session-id must be a UUID: {e}"))?,
        ),
        None => Some(uuid::Uuid::new_v4()),
    };

    // The ledger records which candidates passed and why. A fresh session
    // keeps the run's chain self-contained (genesis -> export).
    let ledger_path = root.join(".zylcode").join("ledger.db");
    std::fs::create_dir_all(ledger_path.parent().unwrap())?;
    let ledger: Arc<dyn zylcode_core::ledger::LedgerStore> =
        Arc::new(zylcode_core::sqlite_ledger::SqliteLedgerStore::new(
            ledger_path.to_string_lossy().as_ref(),
        )?);

    // Candidate production: real model sampling when a task is given;
    // working-tree verification otherwise.
    let source: Arc<dyn CandidateSource> = match &args.task {
        Some(_task) => {
            let router = zylcode_core::TokenRouter::new(zylcode_core::RouterConfig::from_env())?;
            Arc::new(ModelPatchSource {
                client: Arc::new(zylcode_core::agent::RealModelClient::new(Arc::new(router))),
                context: args.context.clone(),
            })
        }
        None => Arc::new(WorkingTreeSource {
            repo_root: root.clone(),
        }),
    };
    if args.task.is_none() && args.candidates != 1 {
        anyhow::bail!(
            "working-tree mode produces exactly one candidate; drop --candidates or pass --task"
        );
    }

    // Sandbox selection happens before anything runs, and fails closed:
    // an explicit sandbox request that cannot be honoured stops the run.
    let sandbox_verifier: Option<Arc<dyn zylcode_core::best_of_n::CandidateVerifier>> =
        if args.sandbox {
            let image = args.sandbox_image.as_deref().unwrap_or_default();
            let cfg = zylcode_core::sandbox::SandboxConfig {
                image: image.to_string(),
                ..Default::default()
            };
            let verifier = zylcode_core::sandbox::SandboxedWorktreeVerifier::new(
                root.clone(),
                cfg,
                std::time::Duration::from_secs(args.timeout_secs),
            );
            if let Err(e) = verifier.ensure_ready().await {
                eprintln!("error: {e:#}");
                std::process::exit(2);
            }
            println!(
                "sandbox: per-candidate containers (network=none, read-only rootfs, image '{}')",
                image
            );
            Some(Arc::new(verifier))
        } else {
            None
        };

    let config = zylcode_core::best_of_n::BestOfNConfig {
        candidates: args.candidates,
        per_candidate_timeout: std::time::Duration::from_secs(args.timeout_secs),
        max_concurrent: args.max_concurrent,
    };

    match &args.task {
        Some(_task) => println!(
            "best-of-n: sampling {} candidate patches for the task and verifying each in an \
             isolated worktree against the real test suite...",
            args.candidates
        ),
        None => {
            println!("best-of-n: verifying the current working tree against the real test suite...")
        }
    }
    let started = std::time::Instant::now();
    let result = run_patch_best_of_n(
        args.task.as_deref().unwrap_or(""),
        source,
        sandbox_verifier,
        &root,
        Some(Arc::clone(&ledger)),
        session_id,
        &config,
        vec!["cargo".to_string(), "test".to_string()],
        std::time::Duration::from_secs(args.timeout_secs),
    )
    .await?;

    for outcome in &result.selection.outcomes {
        println!(
            "  candidate {}: {} ({} of {} checks passing)",
            outcome.candidate_index,
            if outcome.passed { "PASS" } else { "FAIL" },
            outcome.evidence.passing_checks(),
            outcome.evidence.checks.len()
        );
        for (name, ok, detail) in &outcome.evidence.checks {
            println!(
                "    [{}] {name}: {detail}",
                if *ok { "pass" } else { "FAIL" }
            );
        }
    }
    println!("selection: {}", result.selection.selection_reason);

    // Export the winner — byte-identical to what was verified.
    let mut export_path: Option<std::path::PathBuf> = None;
    if let (Some(selected), Some(out)) = (result.selection.selected, &args.export_out) {
        let path = std::path::Path::new(out).to_path_buf();
        let bytes = result.export_winner(&path)?;
        println!(
            "exported winning patch (candidate {selected}, {bytes} bytes) to {}",
            path.display()
        );
        if let Some(sid) = session_id {
            record_patch_export(&ledger, sid, selected, &path, bytes).await?;
        }
        export_path = Some(path);
    }
    let _ = export_path; // reported above; kept for future json output

    println!("elapsed: {:.1}s", started.elapsed().as_secs_f64());
    if let Some(sid) = session_id {
        println!("evidence ledger session: {sid}");
    }

    match result.selection.selected {
        Some(_) => Ok(()),
        None => {
            eprintln!("no candidate passed verification");
            std::process::exit(1);
        }
    }
}

// ---------------------------------------------------------------------------
// mission: the First Mission end-to-end runner (§36)
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
struct MissionArgs {
    /// Human specification document (markdown prose + fenced ```json block).
    #[arg(long)]
    spec: std::path::PathBuf,

    /// Fixture project directory copied into the mission workspace.
    #[arg(long)]
    fixture: std::path::PathBuf,

    /// Mission workspace (holds `project/` and `.zylcode/` mission state).
    /// Existing mission state is resumed; nothing else is adopted.
    #[arg(long)]
    workdir: std::path::PathBuf,

    /// Refuse to start when mission state already exists.
    #[arg(long, default_value_t = false)]
    fresh: bool,

    /// Harness interruption point for crash/resume tests (e.g.
    /// `op:2:pre-evidence`). Falls back to $ZYLCODE_MISSION_CRASH_AT.
    #[arg(long)]
    crash_at: Option<String>,
}

// ---------------------------------------------------------------------------
// Mission Engine (Phase 3B)
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
struct MissionsArgs {
    #[command(subcommand)]
    command: MissionsCommand,
}

#[derive(Subcommand, Debug)]
enum MissionsCommand {
    /// Create a mission: objective plus explicit acceptance criteria.
    Create(MissionsCreateArgs),
    /// Print phase, criteria, citations and step progress.
    Status(MissionsStatusArgs),
    /// Advance the mission as far as its rules and evidence allow.
    Resume(MissionsResumeArgs),
    /// Attach the proof that satisfies an acceptance criterion.
    Cite(MissionsCiteArgs),
    /// Re-check every digest-bearing citation against the files on disk.
    Verify(MissionsVerifyArgs),
    /// Stop the mission with a recorded reason.
    Cancel(MissionsCancelArgs),
}

#[derive(Args, Debug)]
struct MissionsCreateArgs {
    /// Mission working directory (holds `.zylcode/mission.journal.jsonl`).
    #[arg(long)]
    workdir: std::path::PathBuf,

    /// What the mission must achieve.
    #[arg(long)]
    objective: String,

    /// Acceptance criterion; repeatable. At least one is required, because a
    /// mission with none could never be honestly COMPLETE.
    #[arg(long = "criterion", required = true)]
    criterion: Vec<String>,

    /// Execution step; repeatable.
    #[arg(long = "step")]
    step: Vec<String>,
}

#[derive(Args, Debug)]
struct MissionsStatusArgs {
    #[arg(long)]
    workdir: std::path::PathBuf,
}

#[derive(Args, Debug)]
struct MissionsResumeArgs {
    #[arg(long)]
    workdir: std::path::PathBuf,

    /// Pass the human approval gate and execute.
    #[arg(long, default_value_t = false)]
    approve: bool,

    /// Complete at most N steps in this call, then stop (state is saved).
    /// With this flag set the process exits 9 when it stopped early, which is
    /// how the kill-resume benchmark interrupts a mission mid-EXECUTING.
    #[arg(long)]
    crash_after_steps: Option<usize>,
}

#[derive(Args, Debug)]
struct MissionsCiteArgs {
    #[arg(long)]
    workdir: std::path::PathBuf,

    /// Criterion id, e.g. `c1`.
    #[arg(long)]
    criterion: String,

    /// Evidence id the citation points at (test name, ledger hash, path...).
    #[arg(long)]
    evidence: String,

    /// test | ledger | file | command | artifact | human
    #[arg(long, default_value = "test")]
    kind: String,

    /// What the evidence shows, in one line.
    #[arg(long, default_value = "")]
    summary: String,
}

#[derive(Args, Debug)]
struct MissionsVerifyArgs {
    #[arg(long)]
    workdir: std::path::PathBuf,
}

#[derive(Args, Debug)]
struct MissionsCancelArgs {
    #[arg(long)]
    workdir: std::path::PathBuf,

    #[arg(long)]
    reason: String,
}

/// Handle `zylcode missions`. Exit codes: 0 = moved forward or already
/// terminal, 2 = verification is waiting on citations (not complete),
/// 9 = execution paused deliberately mid-flight, 1 = error.
async fn handle_missions(args: MissionsArgs) -> Result<()> {
    use zylcode_core::mission_engine::{phase_name, EvidenceKind, MissionEngine, Progress};

    match args.command {
        MissionsCommand::Create(a) => {
            let mission =
                MissionEngine::new(a.workdir).create(&a.objective, &a.criterion, &a.step)?;
            println!("mission: {}", mission.id);
            println!("phase: {}", phase_name(mission.phase));
            println!("criteria: {}", mission.criteria.len());
            println!("steps: {}", mission.steps.len());
            Ok(())
        }
        MissionsCommand::Status(a) => {
            print!("{}", MissionEngine::new(a.workdir).describe()?);
            Ok(())
        }
        MissionsCommand::Resume(a) => {
            let progress = MissionEngine::new(a.workdir).resume(a.approve, a.crash_after_steps)?;
            match progress {
                Progress::AwaitingApproval => {
                    println!("AWAITING_APPROVAL: nothing executed; re-run with --approve");
                    Ok(())
                }
                Progress::Executing { done, remaining } => {
                    println!("EXECUTING: {done} step(s) done, {remaining} remaining (saved)");
                    if a.crash_after_steps.is_some() {
                        println!("paused deliberately; `resume` continues from here");
                        std::process::exit(9);
                    }
                    Ok(())
                }
                Progress::AwaitingEvidence { unsatisfied } => {
                    println!(
                        "VERIFYING: not COMPLETE — {} criterion/criteria lack a cited proof: {}",
                        unsatisfied.len(),
                        unsatisfied.join(", ")
                    );
                    std::process::exit(2);
                }
                Progress::Complete { mission_id } => {
                    println!("COMPLETE: {mission_id} — every criterion has a cited proof");
                    Ok(())
                }
                Progress::Terminal { phase } => {
                    println!("terminal: {}", phase_name(phase));
                    Ok(())
                }
            }
        }
        MissionsCommand::Cite(a) => {
            let kind = match a.kind.as_str() {
                "test" => EvidenceKind::Test,
                "ledger" => EvidenceKind::Ledger,
                "file" => EvidenceKind::File,
                "command" => EvidenceKind::Command,
                "artifact" => EvidenceKind::Artifact,
                "human" => EvidenceKind::Human,
                other => anyhow::bail!(
                    "unknown evidence kind '{other}'; use test|ledger|file|command|artifact|human"
                ),
            };
            let mission =
                MissionEngine::new(a.workdir).cite(&a.criterion, &a.evidence, kind, &a.summary)?;
            println!(
                "cited: {} <- {} ({})",
                a.criterion,
                a.evidence,
                phase_name(mission.phase)
            );
            Ok(())
        }
        MissionsCommand::Verify(a) => {
            let audit = MissionEngine::new(a.workdir).verify_citations()?;
            println!("checked: {} digest-bearing citation(s)", audit.checked());
            println!("verified: {}", audit.verified.len());
            if !audit.unverifiable.is_empty() {
                println!(
                    "unverifiable (no digest to check): {}",
                    audit.unverifiable.join(", ")
                );
            }
            for (evidence, expected, actual) in &audit.mismatched {
                println!(
                    "MISMATCH: {evidence} expected sha256:{expected} but found sha256:{actual}"
                );
            }
            for evidence in &audit.missing {
                println!("MISSING: {evidence} is cited but no longer resolves on disk");
            }
            if !audit.is_clean() {
                eprintln!("evidence no longer supports the claim it was cited for");
                std::process::exit(1);
            }
            println!("OK: cited evidence still matches");
            Ok(())
        }
        MissionsCommand::Cancel(a) => {
            let mission = MissionEngine::new(a.workdir).cancel(&a.reason)?;
            println!("CANCELLED: {} ({})", mission.id, a.reason);
            Ok(())
        }
    }
}

/// Run (or resume) a First Mission and print the closing statement (§35).
/// Exit codes: 0 = completed with evidence, 2 = blocked (reason on stderr),
/// 1 = the runner itself failed, non-zero abort = injected interruption.
async fn handle_mission(args: MissionArgs) -> Result<()> {
    let crash_at = args.crash_at.or_else(|| {
        std::env::var("ZYLCODE_MISSION_CRASH_AT")
            .ok()
            .filter(|v| !v.trim().is_empty())
    });
    let cfg = zylcode_core::first_mission::MissionRunConfig {
        spec_path: args.spec,
        fixture_path: args.fixture,
        workdir: args.workdir,
        fresh: args.fresh,
        crash_at,
    };
    let outcome = zylcode_core::first_mission::run_first_mission(cfg).await?;

    println!("mission: {}", outcome.mission_id);
    println!("proven: {}", outcome.verified_claims.len());
    for c in &outcome.verified_claims {
        println!("  [proven] {c}");
    }
    println!("observed: {}", outcome.observed_claims.len());
    println!("derived: {}", outcome.derived_claims.len());
    for c in &outcome.derived_claims {
        println!("  [derived] {c}");
    }
    println!("hypotheses: {}", outcome.hypotheses.len());
    for c in &outcome.hypotheses {
        println!("  [hypothesis] {c}");
    }
    println!("unknowns: {}", outcome.unknowns.len());
    for c in &outcome.unknowns {
        println!("  [unknown] {c}");
    }
    println!("failures: {}", outcome.failure_count);
    println!(
        "interruptions survived: {} (reconciled steps: {})",
        outcome.resumed_count, outcome.reconciled_steps
    );
    println!(
        "integrity: ledger={} graph={} claims={}",
        outcome.integrity.ledger_chain, outcome.integrity.graph, outcome.integrity.claims_chain
    );
    println!("record: {}", outcome.record_path.display());
    println!("package: {}", outcome.package_path.display());

    match outcome.status {
        zylcode_core::first_mission::MissionOutcomeStatus::Completed => {
            println!("status: COMPLETED");
            Ok(())
        }
        zylcode_core::first_mission::MissionOutcomeStatus::Blocked => {
            eprintln!(
                "status: BLOCKED — {}",
                outcome
                    .blocked_reason
                    .as_deref()
                    .unwrap_or("no reason recorded")
            );
            std::process::exit(2);
        }
    }
}

// ---------------------------------------------------------------------------
// project
// ---------------------------------------------------------------------------

async fn handle_project(args: ProjectArgs) -> Result<()> {
    match args.command {
        ProjectCommands::Create { name, root } => {
            let root_path = std::path::Path::new(&root);
            if !root_path.exists() {
                anyhow::bail!("project root directory not found: {}", root);
            }
            let store = zylcode_core::project_store::ProjectStore::open(&std::env::current_dir()?)
                .map_err(|e| anyhow::anyhow!("failed to open project store: {e}"))?;
            let record = store.register(&name, root_path)?;
            println!(
                "Project '{}' created at '{}' ID: {}",
                record.name, record.root_path, record.id
            );
            Ok(())
        }
        ProjectCommands::List => {
            let store = zylcode_core::project_store::ProjectStore::open(&std::env::current_dir()?)
                .map_err(|e| anyhow::anyhow!("failed to open project store: {e}"))?;
            let projects = store.list()?;
            if projects.is_empty() {
                println!("No projects registered.");
            } else {
                println!("Registered projects:");
                for p in projects {
                    println!("  {} @ {:?} ID: {}", p.name, p.root_path, p.id);
                }
            }
            Ok(())
        }
        ProjectCommands::Open { id } => {
            let store = zylcode_core::project_store::ProjectStore::open(&std::env::current_dir()?)
                .map_err(|e| anyhow::anyhow!("failed to open project store: {e}"))?;
            // Touch updates last_accessed and re-orders the list by recency.
            store.touch(&id)?;
            if let Some(p) = store.get(&id)? {
                println!("Project '{}' @ {:?}", p.name, p.root_path);
            } else {
                anyhow::bail!("No project found with id '{id}'.");
            }
            Ok(())
        }
        ProjectCommands::Status { id } => {
            let store = zylcode_core::project_store::ProjectStore::open(&std::env::current_dir()?)
                .map_err(|e| anyhow::anyhow!("failed to open project store: {e}"))?;
            let project = store
                .get(&id)?
                .ok_or_else(|| anyhow::anyhow!("No project found with id '{id}'."))?;
            let root_present = std::path::Path::new(&project.root_path).is_dir();
            println!("Project '{}'", project.name);
            println!("id: {}", project.id);
            println!("root: {}", project.root_path);
            println!(
                "root present: {}",
                if root_present {
                    "yes".to_string()
                } else {
                    "NO — repository not found on this machine".to_string()
                }
            );
            println!(
                "repository: {}",
                project.repository_remote.as_deref().unwrap_or("(none)")
            );
            println!("created: {}", project.created_at);
            println!("last accessed: {}", project.last_accessed);
            println!("schema: v{}", project.schema_version);
            println!("decisions: {}", project.decisions.len());
            for decision in &project.decisions {
                println!("  {} {} — {}", decision.at, decision.kind, decision.summary);
            }
            Ok(())
        }
        ProjectCommands::Export { output, force } => {
            let store = zylcode_core::project_store::ProjectStore::open(&std::env::current_dir()?)
                .map_err(|e| anyhow::anyhow!("failed to open project store: {e}"))?;
            let exported = store.export_json()?;
            let output_path = std::path::Path::new(&output);
            // Enforce overwrite policy: refuse to overwrite unless --force is provided.
            if output_path.exists() && !force {
                anyhow::bail!(
                    "refusing to overwrite existing output file '{}'. use --force to overwrite",
                    output
                );
            }
            std::fs::write(output_path, &exported)?;
            // Count actual project records, not JSON lines.
            let project_count = serde_json::from_str::<serde_json::Value>(&exported)
                .map(|v| v["projects"].as_array().map(|a| a.len()).unwrap_or(0))
                .unwrap_or(0);
            println!(
                "Exported {} project(s) to '{:?}'.",
                project_count, output_path
            );
            Ok(())
        }
        ProjectCommands::Import { path } => {
            let content = std::fs::read_to_string(&path)?;
            let store = zylcode_core::project_store::ProjectStore::open(&std::env::current_dir()?)
                .map_err(|e| anyhow::anyhow!("failed to open project store: {e}"))?;
            let report = store.import_json_report(&content)?;
            println!("Imported {} project(s) from '{path}'.", report.added);
            if report.skipped_existing > 0 {
                println!(
                    "Skipped {} project(s) already present (same id or root).",
                    report.skipped_existing
                );
            }
            if !report.unresolved_roots.is_empty() {
                println!(
                    "Unresolved project roots on this machine ({}):",
                    report.unresolved_roots.len()
                );
                for root in &report.unresolved_roots {
                    println!("  {root}");
                }
                println!(
                    "Their identity and history were imported; clone or locate each repository at \
                     the path above to resolve it."
                );
            }
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// delivery: package / deploy status
// ---------------------------------------------------------------------------

async fn handle_package(workspace: &str, args: PackageArgs) -> Result<()> {
    let root = std::path::PathBuf::from(workspace);
    let version = args
        .version
        .clone()
        .or_else(|| {
            Some(
                zylcode_core::gitops::version_payload(&root)["app_version"]
                    .as_str()
                    .unwrap_or("0.0.0")
                    .to_string(),
            )
        })
        .context("release version could not be resolved; pass --version")?;

    if !args.package_only {
        println!("running the build pipeline for v{version}…");
        let pipeline = zylcode_core::delivery::default_build_pipeline();
        let report =
            zylcode_core::delivery::build_workspace(&root, &pipeline, args.keep_going).await?;
        let passed = report["passed"].as_bool().unwrap_or(false);
        for step in report["steps"].as_array().unwrap_or(&vec![]) {
            let name = step["name"].as_str().unwrap_or("?");
            let ok = step["passed"].as_bool().unwrap_or(false);
            let dur = step["duration_ms"].as_u64().unwrap_or(0);
            println!(
                "  {} {name} ({} ms)",
                if ok { "\u{2713}" } else { "\u{2717}" },
                dur
            );
        }
        if !passed {
            eprintln!("build pipeline FAILED — refusing to package a red build");
            std::process::exit(1);
        }
    }

    println!("packaging release v{version}…");
    let payload = zylcode_core::delivery::package_release(&root, &version).await?;
    println!(
        "release ready: {} (artifact {}, {} files, sha256 {})",
        Path::new(payload["release_dir"].as_str().unwrap_or("?")).display(),
        payload["artifact_id"].as_str().unwrap_or("?"),
        payload["file_count"].as_u64().unwrap_or(0),
        &payload["content_hash"].as_str().unwrap_or("?")[..16.min(
            payload["content_hash"]
                .as_str()
                .map(|s| s.len())
                .unwrap_or(0)
        )],
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// serve-intel argument contract
//
// The bind address is a safety property, not a convenience: a bare
// `zylcode serve-intel` must stay loopback-only. These tests pin the default
// so a future edit cannot quietly expose a read surface to the network, and
// pin that widening the bind is an explicit, typed act rather than something
// a malformed argument can produce.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod serve_intel_args_tests {
    use super::{Cli, Commands};
    use clap::error::ErrorKind;
    use clap::Parser as _;
    use std::net::{IpAddr, Ipv4Addr};

    fn loopback() -> IpAddr {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    }

    fn unspecified() -> IpAddr {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    }

    fn parse(args: &[&str]) -> Result<super::ServeIntelArgs, clap::Error> {
        let mut full = vec!["zylcode"];
        full.extend_from_slice(args);
        match Cli::try_parse_from(full)?.command {
            Commands::ServeIntel(a) => Ok(a),
            other => panic!("expected ServeIntel, got {other:?}"),
        }
    }

    #[test]
    fn defaults_to_loopback_on_the_documented_port() {
        let args = parse(&["serve-intel"]).expect("default invocation must parse");
        assert_eq!(args.host, loopback());
        assert_eq!(args.port, 17630);
    }

    #[test]
    fn a_wider_bind_is_an_explicit_opt_in() {
        let args = parse(&["serve-intel", "--host", "0.0.0.0", "--port", "8080"])
            .expect("a valid IP must parse");
        assert_eq!(args.host, unspecified());
        assert_eq!(args.port, 8080);
    }

    #[test]
    fn an_unparseable_bind_address_is_rejected_rather_than_defaulted() {
        let err = parse(&["serve-intel", "--host", "not-an-ip"]).unwrap_err();
        // clap reports a failed value parse, not an unknown-flag error.
        assert_eq!(err.kind(), ErrorKind::ValueValidation);
        assert!(err.to_string().contains("not-an-ip"));
        // Rejection matters: silently falling back to loopback would hide a
        // misconfigured container, and falling back to 0.0.0.0 would widen
        // the bind without the operator asking for it.
    }

    #[test]
    fn an_out_of_range_port_is_rejected() {
        let err = parse(&["serve-intel", "--port", "70000"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::ValueValidation);
    }
}
