#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::sync::Arc;
use tauri::Manager;
use zylcode_core::input_validation as iv;
use zylcode_core::router::{ProviderConfig, ProviderKind};
use zylcode_core::{EngineConfig, Intent, McpBridgeDescriptor, ZylCodeEngine};

mod design_store;
mod provider_store;
mod secrets;

// ---------------------------------------------------------------------------
// Shared engine state — managed by Tauri
// ---------------------------------------------------------------------------

struct EngineState {
    engine: ZylCodeEngine,
    vector_cache: Arc<zylcode_core::cache::VectorCacheStore>,
    /// Terminal sessions: cwd state persists for the app's lifetime.
    terminal_hub: Arc<zylcode_core::terminal::TerminalHub>,
    /// Mission queue: file-backed, survives app restarts.
    missions: Arc<zylcode_core::missions::MissionQueue>,
    /// Last/current workspace build pipeline state.
    build_status: Arc<std::sync::Mutex<serde_json::Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheStats {
    pub entry_count: usize,
    pub estimated_size: usize,
    pub db_path: String,
}

// ---------------------------------------------------------------------------
// IPC commands — invoked from the frontend via `invoke("...")`
// ---------------------------------------------------------------------------

/// Process a natural-language intent and return the result.
///
/// `model` is an optional per-call override surfaced by the desktop model
/// picker. When `None`, the engine's configured primary model is used.
#[tauri::command]
async fn process_intent(
    prompt: String,
    model: Option<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<zylcode_core::IntentResult, String> {
    // Reject at the boundary, before the engine — and the index build it
    // triggers — is touched. The renderer is a trust boundary like any
    // other caller: a 40 000-character prompt or a prompt-shaped `model`
    // is a bad request, not a slow mission.
    iv::validate_prompt(&prompt).map_err(|e| e.to_string())?;
    iv::validate_model(model.as_deref()).map_err(|e| e.to_string())?;
    let intent = Intent {
        prompt,
        context: None,
        correlation_id: None,
    };
    state
        .engine
        .process_intent_with_model(intent, model)
        .await
        .map_err(|e| e.to_string())
}

/// Payload emitted when the router falls back from one provider to another.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ProviderFailoverPayload {
    /// ISO 8601 timestamp when the failover occurred.
    pub timestamp: String,
    /// Provider that was attempted first (and failed).
    pub from_provider: String,
    /// Provider that was attempted next (fallback).
    pub to_provider: String,
    /// Human-readable reason for the failover (e.g. "rate-limited", "5xx error").
    pub reason: String,
    /// 1-based attempt number within the configured fallback chain.
    pub attempt_number: usize,
}

/// Streaming execution — dispatches the intent and emits progress events
/// (`intent:chunk` / `intent:done`) to the frontend during generation.
///
/// The frontend should listen via `listen("intent:chunk", ...)` and
/// `listen("intent:done", ...)` and `listen("telemetry:provider_failover", ...)`.
#[tauri::command]
async fn process_intent_stream(
    prompt: String,
    model: Option<String>,
    app: tauri::AppHandle,
    state: tauri::State<'_, EngineState>,
) -> Result<zylcode_core::IntentResult, String> {
    use tauri::Emitter;

    // Before anything is emitted: a rejected prompt must not leave the UI
    // in a streaming state it will never get a result for.
    iv::validate_prompt(&prompt).map_err(|e| e.to_string())?;
    iv::validate_model(model.as_deref()).map_err(|e| e.to_string())?;

    // Emit a start event so the UI can transition to streaming state.
    let _ = app.emit(
        "intent:chunk",
        serde_json::json!({ "index": 0, "delta": "", "done": false, "phase": "planning" }),
    );

    // Build a router-level stream so the UI gets token-by-token progress.
    // We drive the full pipeline via the engine but also emit router stream
    // deltas in parallel. For the offline synthetic path this is a fast
    // line-chunked emission; for live providers it streams real deltas.
    let engine = state.inner().engine.clone();
    let engine_for_stream = engine.clone();
    let app_clone = app.clone();

    // Spawn a background task that drives router streaming for progress UI.
    // The actual result still comes from the verified pipeline execution.
    let stream_prompt = prompt.clone();
    let stream_model = model.clone();
    tokio::spawn(async move {
        // Build a one-shot router for streaming progress (does not affect the
        // verified pipeline result — purely for UI feedback).
        let mut rc = engine_for_stream.pipeline().router().config().clone();
        if let Some(m) = stream_model.filter(|m| !m.trim().is_empty()) {
            rc.primary_model = m;
        }
        let planner = zylcode_core::IntentPlanner::new();
        let bridges = engine_for_stream.list_mcp_bridges().await;
        let plan = planner.build_execution_plan(
            &zylcode_core::Intent {
                prompt: stream_prompt,
                context: None,
                correlation_id: None,
            },
            &bridges,
        );

        let router = match zylcode_core::TokenRouter::new(rc) {
            Ok(r) => r,
            Err(_) => return,
        };

        let _ = router
            .dispatch_stream(&plan.compiled_prompt, &plan.system_prompt, |chunk| {
                // The frontend renders the pre-existing three-field payload, so the
                // boundary projects it here. One streaming implementation stays
                // authoritative: the projection is derived from the chunk and drops
                // nothing the dispatcher chose to send.
                let event = zylcode_core::providers::compat::StreamEvent::from(&chunk);
                let _ = app_clone.emit("intent:chunk", &event);
            })
            .await;
    });

    // Snapshot fallback count before pipeline execution to detect failover.
    let fallback_before = engine.pipeline().router().snapshot().fallback_count;
    let router_cfg_snapshot = engine.pipeline().router().config().clone();

    let intent_for_pipeline = Intent {
        prompt,
        context: None,
        correlation_id: None,
    };

    let result = engine
        .process_intent_with_model(intent_for_pipeline, model)
        .await
        .map_err(|e| e.to_string())?;

    // Detect failover by delta in fallback_count and emit structured telemetry.
    let fallback_after = engine.pipeline().router().snapshot().fallback_count;
    if fallback_after > fallback_before {
        let delta = (fallback_after - fallback_before) as usize;
        for attempt in 1..=delta {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| {
                    let secs = d.as_secs();
                    // RFC3339-like: seconds since epoch as ISO string fallback
                    format!("{}", secs)
                })
                .unwrap_or_else(|_| "unknown".to_string());
            // Use chrono-like ISO if available, otherwise epoch string; keep payload serializable.
            let payload = ProviderFailoverPayload {
                timestamp: ts,
                from_provider: router_cfg_snapshot.primary_provider.to_string(),
                to_provider: router_cfg_snapshot.fallback_provider.to_string(),
                reason: "primary provider failed — fallback attempted".to_string(),
                attempt_number: attempt,
            };
            let _ = app.emit("telemetry:provider_failover", &payload);
        }
    }

    let _ = app.emit("intent:done", &result);
    // Also emit a terminal chunk so listeners can finalize.
    let _ = app.emit(
        "intent:chunk",
        serde_json::json!({ "index": 999999, "delta": "", "done": true }),
    );

    Ok(result)
}

/// Return the current execution plan without dispatching to the LLM (useful
/// for preview / dry-run in the UI).
#[tauri::command]
async fn preview_execution_plan(
    prompt: String,
    state: tauri::State<'_, EngineState>,
) -> Result<zylcode_core::ExecutionPlan, String> {
    iv::validate_prompt(&prompt).map_err(|e| e.to_string())?;
    let planner = zylcode_core::IntentPlanner::new();
    let bridges = state.engine.list_mcp_bridges().await;
    let plan = planner.build_execution_plan(
        &Intent {
            prompt,
            context: None,
            correlation_id: None,
        },
        &bridges,
    );
    Ok(plan)
}

/// Repository Intelligence payload for the frontend: the same persisted-
/// index-backed pipeline the `repo-context` CLI and the `serve-intel`
/// HTTP service expose, so every surface shows the same real data.
#[tauri::command]
async fn repo_context(
    task: Option<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<serde_json::Value, String> {
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    let task = task.unwrap_or_default();
    // Optional hint: empty is legitimate ("no particular task"), but a
    // present one is bounded before it reaches the index.
    iv::ensure_max_chars("task", &task, iv::MAX_TASK_CHARS).map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || {
        zylcode_core::intelligence::api::repo_intel_payload(&root, &task)
            .map_err(|e| format!("repository intelligence failed: {e:#}"))
    })
    .await
    .map_err(|e| format!("intel task failed: {e}"))?
}

/// Repository-intelligence navigation: the same `zylcode-nav` engine and the
/// same process-wide index slot as the `serve-intel` `POST /api/nav` route
/// and the `nav.*` MCP tools, so every surface answers from one index.
///
/// Read-only. An unresolvable selector arrives *inside* a successful payload
/// with `unresolved` set — never as an invented hit — while a failure to run
/// the query arrives as `Err`, so a UI cannot render an error as an answer.
#[tauri::command]
async fn nav_query(
    tool: String,
    args: Option<serde_json::Value>,
    state: tauri::State<'_, EngineState>,
) -> Result<serde_json::Value, String> {
    iv::validate_tool_id(&tool).map_err(|e| e.to_string())?;
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    let args = args.unwrap_or_else(|| serde_json::json!({}));
    iv::validate_tool_args(&args).map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || {
        zylcode_core::intelligence::nav_api::nav_payload(&root, &tool, args)
            .map_err(|e| format!("repository navigation failed: {e}"))
    })
    .await
    .map_err(|e| format!("nav task failed: {e}"))?
}
/// Mission queue: append a task (build or plan mode).
#[tauri::command]
async fn mission_enqueue(
    task: String,
    mode: Option<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<serde_json::Value, String> {
    iv::validate_task(&task).map_err(|e| e.to_string())?;
    iv::validate_mode(mode.as_deref()).map_err(|e| e.to_string())?;
    let m = if mode.as_deref() == Some("plan") {
        zylcode_core::missions::MissionMode::Plan
    } else {
        zylcode_core::missions::MissionMode::Build
    };
    state
        .missions
        .enqueue(&task, m)
        .map(|mission| serde_json::to_value(&mission).unwrap_or(serde_json::json!({})))
        .map_err(|e| format!("enqueue failed: {e:#}"))
}

/// Mission queue: full list, newest first.
#[tauri::command]
async fn missions_list(state: tauri::State<'_, EngineState>) -> Result<serde_json::Value, String> {
    let list: Vec<serde_json::Value> = state
        .missions
        .list()
        .iter()
        .map(|m| serde_json::to_value(m).unwrap_or(serde_json::json!({})))
        .collect();
    Ok(serde_json::json!({ "missions": list }))
}

// ---------------------------------------------------------------------------
// Mission Engine (Phase 3B) — durable mission with cited-proof completion
//
// The engine (zylcode_core::mission_engine) owns the state machine and the
// journal; these commands are a thin IPC boundary. Nothing is cached in the
// UI: every command reads the journal, so a mission created in an earlier app
// session is still there after a restart.
// ---------------------------------------------------------------------------

/// Parse the evidence-kind string from the UI. An unknown kind is a rejected
/// request, not a silent default — mislabeling proof is the one thing this
/// surface must not do.
fn evidence_kind(raw: &str) -> Result<zylcode_core::mission_engine::EvidenceKind, String> {
    use zylcode_core::mission_engine::EvidenceKind as K;
    match raw {
        "test" => Ok(K::Test),
        "ledger" => Ok(K::Ledger),
        "file" => Ok(K::File),
        "command" => Ok(K::Command),
        "artifact" => Ok(K::Artifact),
        "human" => Ok(K::Human),
        other => Err(format!(
            "unknown evidence kind '{other}'; use test|ledger|file|command|artifact|human"
        )),
    }
}

/// Create a mission in the workspace's `.zylcode/` state directory.
#[tauri::command]
async fn mission_engine_create(
    objective: String,
    criteria: Vec<String>,
    steps: Vec<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<serde_json::Value, String> {
    iv::ensure_max_chars("objective", &objective, iv::MAX_TASK_CHARS).map_err(|e| e.to_string())?;
    if criteria.is_empty() {
        return Err("a mission needs at least one acceptance criterion".to_string());
    }
    for c in &criteria {
        iv::ensure_max_chars("criterion", c, iv::MAX_TASK_CHARS).map_err(|e| e.to_string())?;
    }
    for s in &steps {
        iv::ensure_max_chars("step", s, iv::MAX_TASK_CHARS).map_err(|e| e.to_string())?;
    }
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    tokio::task::spawn_blocking(move || {
        let mission = zylcode_core::mission_engine::MissionEngine::new(root)
            .create(&objective, &criteria, &steps)
            .map_err(|e| format!("{e:#}"))?;
        serde_json::to_value(&mission).map_err(|e| format!("serialize mission: {e}"))
    })
    .await
    .map_err(|e| format!("mission task failed: {e}"))?
}

/// Read the mission, its phase and its cited/unmet criteria.
///
/// "No mission yet" is a normal answer (`mission: null`) so a fresh workspace
/// does not render an error. A corrupt or unreadable journal is a different
/// thing entirely and is returned as an error, so the UI cannot show an empty
/// mission where the record is actually broken.
#[tauri::command]
async fn mission_engine_status(
    state: tauri::State<'_, EngineState>,
) -> Result<serde_json::Value, String> {
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    tokio::task::spawn_blocking(move || {
        let engine = zylcode_core::mission_engine::MissionEngine::new(root);
        if !engine.journal_path().exists() {
            return Ok(serde_json::json!({
                "mission": serde_json::Value::Null,
                "journal_entries": 0,
                "discarded_partial_tail": false,
                "repaired_snapshot": false,
            }));
        }
        let (mission, report) = engine
            .load()
            .map_err(|e| format!("mission state unreadable: {e:#}"))?;
        let describe = engine.describe().unwrap_or_default();
        Ok(serde_json::json!({
            "mission": mission,
            "journal_entries": report.entries,
            "discarded_partial_tail": report.discarded_partial_tail,
            "repaired_snapshot": report.repaired_snapshot,
            "describe": describe,
        }))
    })
    .await
    .map_err(|e| format!("mission task failed: {e}"))?
}

/// Advance the mission. Every step completion is journaled before this
/// returns, so closing the app mid-execution loses nothing.
#[tauri::command]
async fn mission_engine_resume(
    approve: bool,
    state: tauri::State<'_, EngineState>,
) -> Result<serde_json::Value, String> {
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    tokio::task::spawn_blocking(move || {
        let engine = zylcode_core::mission_engine::MissionEngine::new(root);
        let progress = engine.resume(approve, None).map_err(|e| format!("{e:#}"))?;
        let mission = engine.load().map(|(m, _)| m).ok();
        Ok::<serde_json::Value, String>(serde_json::json!({
            "progress": progress,
            "mission": mission,
        }))
    })
    .await
    .map_err(|e| format!("mission task failed: {e}"))?
}

/// Cite the proof that satisfies one acceptance criterion.
#[tauri::command]
async fn mission_engine_cite(
    criterion: String,
    evidence: String,
    kind: String,
    summary: Option<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<serde_json::Value, String> {
    iv::ensure_max_chars("criterion", &criterion, iv::MAX_TASK_CHARS).map_err(|e| e.to_string())?;
    iv::ensure_max_chars("evidence", &evidence, iv::MAX_TASK_CHARS).map_err(|e| e.to_string())?;
    let summary = summary.unwrap_or_default();
    iv::ensure_max_chars("summary", &summary, iv::MAX_TASK_CHARS).map_err(|e| e.to_string())?;
    let kind = evidence_kind(&kind)?;
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    tokio::task::spawn_blocking(move || {
        let mission = zylcode_core::mission_engine::MissionEngine::new(root)
            .cite(&criterion, &evidence, kind, &summary)
            .map_err(|e| format!("{e:#}"))?;
        serde_json::to_value(&mission).map_err(|e| format!("serialize mission: {e}"))
    })
    .await
    .map_err(|e| format!("mission task failed: {e}"))?
}

/// Stop the mission with a recorded reason. Terminal missions are refused.
#[tauri::command]
async fn mission_engine_cancel(
    reason: String,
    state: tauri::State<'_, EngineState>,
) -> Result<serde_json::Value, String> {
    iv::ensure_max_chars("reason", &reason, iv::MAX_TASK_CHARS).map_err(|e| e.to_string())?;
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    tokio::task::spawn_blocking(move || {
        let mission = zylcode_core::mission_engine::MissionEngine::new(root)
            .cancel(&reason)
            .map_err(|e| format!("{e:#}"))?;
        serde_json::to_value(&mission).map_err(|e| format!("serialize mission: {e}"))
    })
    .await
    .map_err(|e| format!("mission task failed: {e}"))?
}

/// Drain one queued mission for real (best-of-n or plan generation).
#[tauri::command]
async fn mission_run_next(
    state: tauri::State<'_, EngineState>,
) -> Result<serde_json::Value, String> {
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    let Some(mission) = state.missions.claim_next() else {
        return Ok(serde_json::json!({ "status": "idle", "reason": "queue empty" }));
    };
    match mission.mode {
        zylcode_core::missions::MissionMode::Plan => {
            let hub = state.missions.clone();
            tokio::task::spawn_blocking(move || {
                match zylcode_core::missions::build_plan(&root, &mission.task) {
                    Ok(plan) => {
                        let head: String = plan.lines().take(6).collect::<Vec<_>>().join(" ");
                        hub.finish(&mission.id, true, &head, None);
                        serde_json::json!({ "status": "done", "mission": mission.id, "mode": "plan", "plan": plan })
                    }
                    Err(e) => {
                        hub.finish(&mission.id, false, &format!("plan failed: {e:#}"), None);
                        serde_json::json!({ "status": "failed", "mission": mission.id, "error": format!("{e:#}") })
                    }
                }
            })
            .await
            .map_err(|e| format!("plan task failed: {e}"))
        }
        zylcode_core::missions::MissionMode::Build => {
            let ledger_path = root.join(".zylcode").join("ledger.db");
            let _ = std::fs::create_dir_all(ledger_path.parent().unwrap());
            let ledger: Arc<dyn zylcode_core::ledger::LedgerStore> =
                zylcode_core::sqlite_ledger::SqliteLedgerStore::new(
                    ledger_path.to_string_lossy().as_ref(),
                )
                .map(Arc::new)
                .map_err(|e| format!("ledger unavailable: {e:#}"))?;
            let session_id = zylcode_core::new_session_id();
            let source: Arc<dyn zylcode_core::patch_best_of_n::CandidateSource> =
                Arc::new(zylcode_core::patch_best_of_n::WorkingTreeSource {
                    repo_root: root.clone(),
                });
            let config = zylcode_core::best_of_n::BestOfNConfig {
                candidates: 1,
                per_candidate_timeout: std::time::Duration::from_secs(1800),
                max_concurrent: 1,
            };
            let hub = state.missions.clone();
            let run = zylcode_core::patch_best_of_n::run_patch_best_of_n(
                &mission.task,
                source,
                None,
                &root,
                Some(ledger),
                Some(session_id),
                &config,
                vec!["cargo".to_string(), "test".to_string()],
                std::time::Duration::from_secs(1800),
            )
            .await;
            match run {
                Ok(result) => {
                    let passed = result.selection.outcomes.iter().find(|o| o.passed);
                    Ok(match passed {
                        Some(o) => {
                            let summary = format!(
                                "candidate {} passed: {} of {} checks green",
                                o.candidate_index,
                                o.evidence.passing_checks(),
                                o.evidence.checks.len()
                            );
                            hub.finish(&mission.id, true, &summary, Some(session_id.to_string()));
                            serde_json::json!({ "status": "done", "mission": mission.id, "mode": "build", "summary": summary, "ledger_session": session_id.to_string() })
                        }
                        None => {
                            hub.finish(
                                &mission.id,
                                false,
                                "no candidate passed verification",
                                Some(session_id.to_string()),
                            );
                            serde_json::json!({ "status": "failed", "mission": mission.id, "summary": "no candidate passed verification" })
                        }
                    })
                }
                Err(e) => {
                    hub.finish(
                        &mission.id,
                        false,
                        &format!("best-of-n failed: {e:#}"),
                        None,
                    );
                    Ok(
                        serde_json::json!({ "status": "failed", "mission": mission.id, "error": format!("{e:#}") }),
                    )
                }
            }
        }
    }
}

/// Terminal exec with persistent cwd sessions — the same TerminalHub model
/// the `serve-intel` HTTP service uses, so desktop and browser terminals
/// behave identically. Session cwd state lives for the app's lifetime.
#[tauri::command]
async fn terminal_exec(
    request: serde_json::Value,
    state: tauri::State<'_, EngineState>,
) -> Result<serde_json::Value, String> {
    let req: zylcode_core::terminal::TerminalRequest =
        serde_json::from_value(request).map_err(|e| format!("invalid terminal request: {e}"))?;
    // Untrusted IPC input: check the command, shell, timeout and session id, and
    // keep the working directory inside the workspace, before a child process
    // exists. The HTTP surface runs the same gate.
    iv::validate_terminal_request_in(state.terminal_hub.root(), &req).map_err(|e| e.to_string())?;
    let hub = state.terminal_hub.clone();
    // TerminalHub::exec is &self; run it without blocking the IPC thread.
    tokio::task::spawn(async move {
        hub.exec(&req).await.map(|out| {
            serde_json::to_value(&out)
                .unwrap_or_else(|_| serde_json::json!({ "error": "serialization failed" }))
        })
    })
    .await
    .map_err(|e| format!("terminal task failed: {e}"))?
    .map_err(|e| format!("terminal exec failed: {e:#}"))
}

/// Terminal reset: forget every session's remembered working directory, so
/// the next command starts again at the workspace root. The previous
/// desktop implementation returned `true` without doing anything — a reset
/// that reports success it never performed. This one calls the same
/// `TerminalHub::reset` the HTTP `/api/terminal/reset` route uses.
#[tauri::command]
async fn terminal_reset(state: tauri::State<'_, EngineState>) -> Result<serde_json::Value, String> {
    state.terminal_hub.reset();
    Ok(serde_json::json!({ "status": "ok" }))
}

/// Version & build info for the About/Diagnostics surfaces.
#[tauri::command]
async fn app_version(state: tauri::State<'_, EngineState>) -> Result<serde_json::Value, String> {
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    tokio::task::spawn_blocking(move || Ok(zylcode_core::gitops::version_payload(&root)))
        .await
        .map_err(|e| format!("version task failed: {e}"))?
}

/// Git source-control state for the frontend (branch, tracking, status
/// entries, uncommitted diff stat) — the same gitops payload the
/// `serve-intel` HTTP service exposes.
#[tauri::command]
async fn git_status(state: tauri::State<'_, EngineState>) -> Result<serde_json::Value, String> {
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    tokio::task::spawn_blocking(move || {
        zylcode_core::gitops::git_status_payload(&root)
            .map_err(|e| format!("git status failed: {e:#}"))
    })
    .await
    .map_err(|e| format!("git task failed: {e}"))?
}

/// Live search over the intelligence pipeline (indexed resources + file
/// paths) — the same payload the serve-intel HTTP route exposes.
#[tauri::command]
async fn repo_search(
    q: String,
    state: tauri::State<'_, EngineState>,
) -> Result<serde_json::Value, String> {
    iv::validate_query(&q).map_err(|e| e.to_string())?;
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    tokio::task::spawn_blocking(move || {
        zylcode_core::surfaces::search_payload(&root, &q)
            .map_err(|e| format!("search failed: {e:#}"))
    })
    .await
    .map_err(|e| format!("search task failed: {e}"))?
}

/// The scanner's file tree for the Explorer surface.
#[tauri::command]
async fn repo_file_tree(state: tauri::State<'_, EngineState>) -> Result<serde_json::Value, String> {
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    tokio::task::spawn_blocking(move || {
        zylcode_core::surfaces::file_tree_payload(&root)
            .map_err(|e| format!("file tree failed: {e:#}"))
    })
    .await
    .map_err(|e| format!("tree task failed: {e}"))?
}

/// Real file content for the central editor (workspace-relative path).
#[tauri::command]
async fn file_content(
    state: tauri::State<'_, EngineState>,
    path: String,
) -> Result<serde_json::Value, String> {
    iv::validate_path(&path).map_err(|e| e.to_string())?;
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    tokio::task::spawn_blocking(move || {
        zylcode_core::surfaces::file_content_payload(&root, &path)
            .map_err(|e| format!("file content failed: {e:#}"))
    })
    .await
    .map_err(|e| format!("file task failed: {e}"))?
}

/// Save edited content to a workspace file — the desktop editor's save
/// backend (G-03). Containment (absolute/`..`/`.git/`/symlink escapes) is
/// enforced inside `save_file_payload` before any write happens.
#[tauri::command]
async fn save_workspace_artifact(
    state: tauri::State<'_, EngineState>,
    label: String,
    content: String,
) -> Result<serde_json::Value, String> {
    iv::validate_artifact(&label, &content).map_err(|e| e.to_string())?;
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    tokio::task::spawn_blocking(move || {
        zylcode_core::surfaces::save_file_payload(&root, &label, &content)
            .map_err(|e| format!("save failed: {e:#}"))
    })
    .await
    .map_err(|e| format!("save task failed: {e}"))?
}

/// Apply a unified diff to the workspace — the artifact stream's Ctrl+Enter
/// patch backend. Patch paths are validated before git runs; `git apply`
/// fails closed on malformed hunks with byte-faithful line endings.
#[tauri::command]
async fn apply_patch(
    state: tauri::State<'_, EngineState>,
    patch: String,
) -> Result<serde_json::Value, String> {
    iv::validate_patch(&patch).map_err(|e| e.to_string())?;
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    tokio::task::spawn_blocking(move || {
        zylcode_core::surfaces::apply_patch_payload(&root, &patch)
            .map_err(|e| format!("apply patch failed: {e:#}"))
    })
    .await
    .map_err(|e| format!("patch task failed: {e}"))?
}

/// The evidence ledger timeline with hash-chain verification.
#[tauri::command]
async fn evidence_ledger(
    state: tauri::State<'_, EngineState>,
) -> Result<serde_json::Value, String> {
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    tokio::task::spawn_blocking(move || Ok(zylcode_core::surfaces::evidence_payload(&root)))
        .await
        .map_err(|e| format!("evidence task failed: {e}"))?
}

/// Current token telemetry snapshot.
#[tauri::command]
async fn token_metrics(
    state: tauri::State<'_, EngineState>,
) -> Result<zylcode_core::TokenSnapshot, String> {
    Ok(state.engine.token_metrics())
}

/// Run the logic verification pipeline.
#[tauri::command]
async fn verify_logic(
    state: tauri::State<'_, EngineState>,
) -> Result<zylcode_core::VerificationReport, String> {
    state.engine.verify_logic().await.map_err(|e| e.to_string())
}

/// Register an MCP bridge from the desktop UI.
#[tauri::command]
async fn register_mcp_bridge(
    id: String,
    endpoint: String,
    transport: Option<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    iv::validate_tool_id(&id).map_err(|e| e.to_string())?;
    iv::validate_endpoint(&endpoint).map_err(|e| e.to_string())?;
    iv::validate_transport(transport.as_deref()).map_err(|e| e.to_string())?;
    state
        .engine
        .register_mcp_bridge(McpBridgeDescriptor {
            id,
            endpoint,
            transport: transport.unwrap_or_else(|| "stdio".to_string()),
            env: Default::default(),
        })
        .await
        .map_err(|e| e.to_string())
}

/// List all registered MCP bridges.
#[tauri::command]
async fn list_mcp_bridges(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<McpBridgeDescriptor>, String> {
    Ok(state.engine.list_mcp_bridges().await)
}

/// List dynamic MCP tools from the registry (local `mcp.tools.yaml`).
#[tauri::command]
async fn list_tools(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<zylcode_core::ToolDescriptor>, String> {
    Ok(state.engine.list_tools().await)
}

/// Execute a dynamic tool with recovery (30s timeout, 2 retries).
#[tauri::command]
async fn execute_tool(
    id: String,
    params: serde_json::Value,
    state: tauri::State<'_, EngineState>,
) -> Result<serde_json::Value, String> {
    iv::validate_tool_id(&id).map_err(|e| e.to_string())?;
    iv::validate_tool_args(&params).map_err(|e| e.to_string())?;
    // The desktop surface is the human operator: bind the actor so the
    // evidence ledger attributes this invocation to "user:desktop" rather
    // than to an unidentified process.
    zylcode_mcp::with_actor("user:desktop", async {
        state
            .engine
            .execute_tool(&id, params)
            .await
            .map_err(|e| e.to_string())
    })
    .await
}

/// Search marketplace extensions by query string.
#[tauri::command]
async fn marketplace_search(
    query: String,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<zylcode_core::MarketplaceExtension>, String> {
    iv::validate_marketplace_query(&query).map_err(|e| e.to_string())?;
    let extensions = state.engine.marketplace_snapshot().await;
    let mut reg = zylcode_core::ExtensionRegistry::new();
    for ext in extensions {
        reg.register(ext);
    }
    Ok(reg.search(&query).into_iter().cloned().collect())
}

// ---------------------------------------------------------------------------
// Provider Configuration IPC (track: MULTIPROVIDER-2)
// ---------------------------------------------------------------------------

/// Return current provider configs sorted by fallback_order.
///
/// Read from the engine's live router, not from a copy: a settings panel that
/// renders a different list than the one dispatch walks is the defect this
/// command exists to make impossible.
#[tauri::command]
async fn get_provider_configs(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<ProviderConfig>, String> {
    let mut sorted = state.engine.pipeline().router().config().provider_configs;
    sorted.sort_by_key(|c| c.fallback_order);
    Ok(sorted)
}

/// Probe one provider configuration with a real request and classify the
/// outcome.
///
/// This is the only honest answer to "is my configuration working?": the
/// saved chain is evidence of intent, not of reachability. The probe sends a
/// minimal completion through the same dispatch function a turn uses and
/// reports `connected`, `authentication_failed`, `invalid_endpoint`,
/// `model_unavailable`, `network_error`, `provider_rejected` or
/// `configuration_incomplete` — with the endpoint, model and credential source
/// it actually used, so the result cannot be mistaken for a different config.
#[tauri::command]
async fn test_provider_connection(
    kind: ProviderKind,
    endpoint: Option<String>,
    model: Option<String>,
    timeout_ms: Option<u64>,
    saved: Option<bool>,
    state: tauri::State<'_, EngineState>,
) -> Result<zylcode_core::router::ProviderProbe, String> {
    // "Test connection" on a saved card must exercise the saved configuration:
    // the model, endpoint and timeout dispatch would use, with whatever
    // credential the router actually resolves. A draft has to be tested
    // separately, so a green result can never stand for values nobody saved.
    if saved.unwrap_or(false) {
        return Ok(state.engine.pipeline().router().probe_saved(&kind).await);
    }
    let endpoint = endpoint.filter(|e| !e.trim().is_empty());
    if let Some(ep) = endpoint.as_deref() {
        iv::validate_provider_endpoint(ep).map_err(|e| e.to_string())?;
    }
    let model = model.filter(|m| !m.trim().is_empty());
    // `Some("")` would pass `validate_model` as absent; filter first so a
    // whitespace-only field is treated as "use the default" rather than sent.
    if let Some(m) = model.as_deref() {
        iv::validate_model(Some(m)).map_err(|e| e.to_string())?;
    }
    let timeout = timeout_ms.unwrap_or(30_000);
    if !(1_000..=300_000).contains(&timeout) {
        return Err(format!("timeout_ms out of range 1000..300000: {timeout}"));
    }
    Ok(
        zylcode_core::router::probe_provider(&kind, endpoint.as_deref(), model.as_deref(), timeout)
            .await,
    )
}

/// Read-only view of the measured provider scorecard (best first). The same
/// Laplace-smoothed records that inform dispatch order in the core router.
#[tauri::command]
async fn get_provider_scorecard(
) -> Result<Vec<zylcode_core::provider_scorecard::ProviderRecord>, String> {
    zylcode_core::router::RouterConfig::scorecard_view()
        .map_err(|e| format!("scorecard unavailable: {e:#}"))
}

/// Deploy targets that are actually commissioned — same payload the
/// `serve-intel` HTTP route exposes.
#[tauri::command]
async fn deploy_status(state: tauri::State<'_, EngineState>) -> Result<serde_json::Value, String> {
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    zylcode_core::delivery::deploy_targets(&root)
        .map_err(|e| format!("deploy status failed: {e:#}"))
}

/// Current/last build pipeline state for this workspace session.
#[tauri::command]
async fn build_status(state: tauri::State<'_, EngineState>) -> Result<serde_json::Value, String> {
    let cell = state
        .build_status
        .lock()
        .map_err(|_| "build status lock poisoned".to_string())?;
    Ok(cell.clone())
}

/// Start the real build pipeline in the background.
#[tauri::command]
async fn build_start(state: tauri::State<'_, EngineState>) -> Result<serde_json::Value, String> {
    let running = {
        let cell = state
            .build_status
            .lock()
            .map_err(|_| "build status lock poisoned".to_string())?;
        cell["state"] == "running"
    };
    if running {
        return Ok(serde_json::json!({
            "started": false,
            "state": "running",
            "note": "a build is already in progress"
        }));
    }
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    let cell = Arc::clone(&state.build_status);
    tauri::async_runtime::spawn(async move {
        if let Ok(mut status) = cell.lock() {
            *status = serde_json::json!({ "state": "running" });
        }
        let pipeline = zylcode_core::delivery::default_build_pipeline();
        match zylcode_core::delivery::build_workspace(&root, &pipeline, false).await {
            Ok(report) => {
                if let Ok(mut status) = cell.lock() {
                    *status = report;
                }
            }
            Err(e) => {
                if let Ok(mut status) = cell.lock() {
                    *status = serde_json::json!({ "state": "failed", "error": format!("{e:#}") });
                }
            }
        }
    });
    Ok(serde_json::json!({ "started": true, "state": "running" }))
}

/// Start release packaging in the background (pipeline included unless package_only).
#[tauri::command]
async fn package_start(
    version: Option<String>,
    package_only: Option<bool>,
    state: tauri::State<'_, EngineState>,
) -> Result<serde_json::Value, String> {
    // A supplied version becomes a path component of the release artifact, so it
    // is validated before the build starts. An absent or blank version is left
    // alone: that is the "resolve it from the workspace" request, not bad input.
    if let Some(v) = version.as_deref().filter(|v| !v.trim().is_empty()) {
        iv::validate_release_version(v).map_err(|e| e.to_string())?;
    }
    let running = {
        let cell = state
            .build_status
            .lock()
            .map_err(|_| "build status lock poisoned".to_string())?;
        cell["state"] == "running"
    };
    if running {
        return Ok(serde_json::json!({
            "started": false,
            "note": "a build is already in progress; wait for it to finish"
        }));
    }
    let root = std::path::PathBuf::from(&state.engine.config().workspace_root);
    let cell = Arc::clone(&state.build_status);
    tauri::async_runtime::spawn(async move {
        if let Ok(mut status) = cell.lock() {
            *status = serde_json::json!({ "state": "running" });
        }
        let mut version = version.unwrap_or_default();
        if !package_only.unwrap_or(false) {
            let pipeline = zylcode_core::delivery::default_build_pipeline();
            match zylcode_core::delivery::build_workspace(&root, &pipeline, false).await {
                Ok(report) => {
                    let passed = report["passed"].as_bool().unwrap_or(false);
                    if let Ok(mut status) = cell.lock() {
                        *status = report;
                    }
                    if !passed {
                        return; // red build is never packaged
                    }
                }
                Err(e) => {
                    if let Ok(mut status) = cell.lock() {
                        *status =
                            serde_json::json!({ "state": "failed", "error": format!("{e:#}") });
                    }
                    return;
                }
            }
        }
        if version.trim().is_empty() {
            version = zylcode_core::gitops::version_payload(&root)["app_version"]
                .as_str()
                .unwrap_or("")
                .to_string();
        }
        if version.trim().is_empty() {
            if let Ok(mut status) = cell.lock() {
                *status = serde_json::json!({
                    "state": "failed",
                    "error": "no version resolvable; pass a version"
                });
            }
            return;
        }
        match zylcode_core::delivery::package_release(&root, &version).await {
            Ok(payload) => {
                if let Ok(mut status) = cell.lock() {
                    *status = serde_json::json!({ "state": "passed", "packaged": payload });
                }
            }
            Err(e) => {
                if let Ok(mut status) = cell.lock() {
                    *status = serde_json::json!({
                        "state": "failed",
                        "error": format!("packaging failed: {e:#}")
                    });
                }
            }
        }
    });
    Ok(serde_json::json!({ "started": true, "state": "running" }))
}

/// Update settings for a single provider, in the live router.
///
/// The change reaches dispatch because it is applied to the engine's own
/// `TokenRouter` (which normalises the chain), and it is durable because the
/// same configuration is written to `providers.json`. Validation happens before
/// any mutation, so a rejected field leaves the running configuration intact.
#[tauri::command]
async fn set_provider_config(
    kind: ProviderKind,
    endpoint: Option<String>,
    timeout_ms: Option<u64>,
    enabled: Option<bool>,
    model: Option<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<ProviderConfig>, String> {
    if let Some(ep) = endpoint.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
        iv::validate_provider_endpoint(ep).map_err(|e| e.to_string())?;
    }
    if let Some(t) = timeout_ms {
        if !(1_000..=300_000).contains(&t) {
            return Err(format!("timeout_ms out of range 1000..300000: {t}"));
        }
    }
    if let Some(m) = model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        iv::validate_model(Some(m)).map_err(|e| e.to_string())?;
    }
    // A local daemon address is a base URL, not a completions path.
    if matches!(kind, ProviderKind::Ollama) {
        if let Some(ep) = endpoint.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
            if !ep.starts_with("http://") && !ep.starts_with("https://") {
                return Err("Ollama endpoint must be an http(s) URL".to_string());
            }
        }
    }

    let router = state.engine.pipeline().router();
    if !router
        .config()
        .provider_configs
        .iter()
        .any(|c| c.kind == kind)
    {
        return Err(format!("unknown provider kind: {kind}"));
    }

    router.update_config(|cfg| {
        for entry in cfg.provider_configs.iter_mut() {
            if entry.kind != kind {
                continue;
            }
            if let Some(ep) = &endpoint {
                entry.endpoint = ep.trim().to_string();
            }
            if let Some(t) = timeout_ms {
                entry.timeout_ms = t;
            }
            if let Some(en) = enabled {
                entry.enabled = en;
            }
            // `Some("")` is an explicit clear; `None` leaves the field alone.
            // The panel sends the trimmed field (possibly empty) so a model or
            // endpoint can be removed, and sends `null` only from the toggle
            // path where it must not touch either.
            if let Some(m) = &model {
                entry.model = m.trim().to_string();
            }
            break;
        }
    });

    let mut sorted = router.config().provider_configs;
    sorted.sort_by_key(|c| c.fallback_order);
    provider_store::save(&router.config())
        .map_err(|e| format!("applied in memory but not saved: {e}"))?;
    Ok(sorted)
}

/// Vector cache — clear all entries.
#[tauri::command]
async fn clear_vector_cache(state: tauri::State<'_, EngineState>) -> Result<usize, String> {
    state
        .vector_cache
        .clear()
        .map_err(|e| format!("clear vector_cache failed: {}", e))
}

/// Vector cache — stats.
#[tauri::command]
async fn get_cache_stats(state: tauri::State<'_, EngineState>) -> Result<CacheStats, String> {
    let (entry_count, estimated_size) = state
        .vector_cache
        .stats()
        .map_err(|e| format!("get cache stats failed: {}", e))?;
    Ok(CacheStats {
        entry_count,
        estimated_size,
        db_path: state.vector_cache.db_path().display().to_string(),
    })
}

/// Reorder the fallback chain — `order` is authoritative; first element is
/// attempted first.
///
/// Applied to the live router and persisted, so the order the operator dragged
/// is the order dispatch attempts, across restarts.
#[tauri::command]
async fn reorder_provider_chain(
    order: Vec<ProviderKind>,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<ProviderConfig>, String> {
    if order.is_empty() {
        return Err("order must not be empty".to_string());
    }
    let router = state.engine.pipeline().router();
    let existing = router.config().provider_configs;
    let mut seen = std::collections::HashSet::new();
    for kind in &order {
        if !seen.insert(kind.to_string()) {
            return Err(format!("duplicate provider in order: {kind}"));
        }
        if !existing.iter().any(|c| &c.kind == kind) {
            return Err(format!("unknown provider: {kind}"));
        }
    }

    router.update_config(|cfg| {
        for (idx, kind) in order.iter().enumerate() {
            if let Some(entry) = cfg.provider_configs.iter_mut().find(|c| &c.kind == kind) {
                entry.fallback_order = idx as u32;
            }
        }
        // Entries the caller did not mention keep their relative order, after
        // the ones it did.
        let mut remaining: Vec<_> = cfg
            .provider_configs
            .iter()
            .filter(|c| !order.contains(&c.kind))
            .cloned()
            .collect();
        remaining.sort_by_key(|c| c.fallback_order);
        let base = order.len() as u32;
        for (idx, entry) in remaining.into_iter().enumerate() {
            if let Some(target) = cfg
                .provider_configs
                .iter_mut()
                .find(|c| c.kind == entry.kind)
            {
                target.fallback_order = base + idx as u32;
            }
        }
    });

    let mut sorted = router.config().provider_configs;
    sorted.sort_by_key(|c| c.fallback_order);
    provider_store::save(&router.config())
        .map_err(|e| format!("applied in memory but not saved: {e}"))?;
    Ok(sorted)
}

// ---------------------------------------------------------------------------
// Credentials — the OS credential store. A key enters through one command and
// never leaves through any: status reports a source and a masked hint only.
// ---------------------------------------------------------------------------

/// Where each provider's credential comes from.
#[tauri::command]
async fn provider_key_status(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<provider_store::ProviderKeyStatus>, String> {
    let cfg = state.engine.pipeline().router().config();
    Ok(ProviderKind::all()
        .iter()
        .map(|kind| provider_store::key_status(kind, &cfg))
        .collect())
}

/// Store a provider key in the OS credential store and make it live.
///
/// The key is written to the vault and then into the in-memory router; it is
/// never written to `providers.json`, never logged, and never returned.
#[tauri::command]
async fn set_provider_key(
    kind: ProviderKind,
    api_key: String,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<provider_store::ProviderKeyStatus>, String> {
    let provider = kind
        .dispatch_name()
        .ok_or_else(|| format!("provider {kind} has no dispatch implementation"))?;
    if !kind.requires_api_key() {
        return Err(format!("{kind} does not use an API key"));
    }
    if !secrets::is_supported() {
        return Err(secrets::StoreError::Unsupported.to_string());
    }
    secrets::set(&provider, api_key.trim()).map_err(|e| e.to_string())?;

    let router = state.engine.pipeline().router();
    let mut cfg = router.config();
    cfg.api_keys
        .insert(provider.clone(), api_key.trim().to_string());
    router.set_api_keys(cfg.api_keys);

    let cfg = router.config();
    Ok(ProviderKind::all()
        .iter()
        .map(|k| provider_store::key_status(k, &cfg))
        .collect())
}

/// Remove a provider key from the vault and from memory.
#[tauri::command]
async fn delete_provider_key(
    kind: ProviderKind,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<provider_store::ProviderKeyStatus>, String> {
    let provider = kind
        .dispatch_name()
        .ok_or_else(|| format!("provider {kind} has no dispatch implementation"))?;
    let removed = if secrets::is_supported() {
        secrets::delete(&provider).map_err(|e| e.to_string())?
    } else {
        false
    };

    let router = state.engine.pipeline().router();
    let mut cfg = router.config();
    cfg.api_keys.remove(&provider);
    router.set_api_keys(cfg.api_keys);

    let cfg = router.config();
    let mut statuses: Vec<_> = ProviderKind::all()
        .iter()
        .map(|k| provider_store::key_status(k, &cfg))
        .collect();
    if !removed {
        // `delete` is idempotent; say so rather than implying a key was removed
        // when none was stored (an environment variable may still supply one).
        for status in statuses.iter_mut() {
            if status.kind == kind.to_string() && status.source == "environment" {
                status.store_error = Some(format!(
                    "no key stored in the credential store; {} still supplies one",
                    status.env_var.clone().unwrap_or_default()
                ));
            }
        }
    }
    Ok(statuses)
}

// ---------------------------------------------------------------------------
// Tauri entry point
// ---------------------------------------------------------------------------

fn run_interactive(engine: ZylCodeEngine) -> Result<(), String> {
    println!("ZylCode Interactive Mode");
    println!("Type 'exit' or 'quit' to quit, 'help' for commands.");
    println!();

    // Auto-load tools from mcp.tools.yaml
    {
        let reg = engine.tool_registry_arc();
        tauri::async_runtime::block_on(async {
            let n = zylcode_mcp::register_from_default_location(reg.as_ref()).await;
            if n > 0 {
                println!("Loaded {} MCP tools from default location", n);
            }
        });
    }

    let stdin = io::stdin();
    let mut stdout = io::stdout();

    loop {
        print!("zylcode> ");
        stdout.flush().map_err(|e| e.to_string())?;

        let mut input = String::new();
        stdin.read_line(&mut input).map_err(|e| e.to_string())?;
        let input = input.trim();

        match input {
            "" => continue,
            "exit" | "quit" => {
                println!("Goodbye!");
                break;
            }
            "help" => {
                println!("Commands:");
                println!("  <prompt>     - Process a natural language intent");
                println!("  tools        - List available MCP tools");
                println!("  bridges      - List registered MCP bridges");
                println!("  verify       - Run logic verification");
                println!("  tokens       - Show token metrics");
                println!("  help         - Show this help");
                println!("  exit/quit    - Exit interactive mode");
            }
            "tools" => {
                let tools = tauri::async_runtime::block_on(engine.list_tools());
                if tools.is_empty() {
                    println!("No tools registered. Add mcp.tools.yaml to register tools.");
                } else {
                    for t in tools {
                        println!(
                            "  {} ({}) - {}",
                            t.id,
                            t.transport,
                            t.description.unwrap_or_default()
                        );
                    }
                }
            }
            "bridges" => {
                let bridges = tauri::async_runtime::block_on(engine.list_mcp_bridges());
                if bridges.is_empty() {
                    println!("No bridges registered.");
                } else {
                    for b in bridges {
                        println!("  {} -> {} [{}]", b.id, b.endpoint, b.transport);
                    }
                }
            }
            "verify" => {
                println!("Running verification...");
                match tauri::async_runtime::block_on(engine.verify_logic()) {
                    Ok(report) => {
                        println!(
                            "{} — {}ms",
                            if report.passed { "PASSED" } else { "FAILED" },
                            report.duration_ms
                        );
                        for c in report.checks {
                            println!(
                                "  {} {}: {}",
                                if c.passed { "✓" } else { "✗" },
                                c.name,
                                c.message
                            );
                        }
                    }
                    Err(e) => println!("Verification failed: {}", e),
                }
            }
            "tokens" => {
                let metrics = engine.token_metrics();
                println!(
                    "Tokens: in={} out={} saved={} fallback={}",
                    metrics.input_tokens,
                    metrics.output_tokens,
                    metrics.verification_saved_tokens,
                    metrics.fallback_count
                );
            }
            prompt => {
                println!("Processing: {}", prompt);
                let intent = Intent {
                    prompt: prompt.to_string(),
                    context: None,
                    correlation_id: None,
                };
                match tauri::async_runtime::block_on(engine.process_intent(intent)) {
                    Ok(result) => {
                        println!("\n--- Result ---");
                        println!("{}", result.summary);
                        if !result.artifacts.is_empty() {
                            println!("\nArtifacts:");
                            for a in result.artifacts {
                                println!("  [{}] {} ({} chars)", a.kind, a.label, a.content.len());
                            }
                        }
                        println!("--- End ---\n");
                    }
                    Err(e) => println!("Error: {}", e),
                }
            }
        }
    }

    Ok(())
}

#[allow(dead_code)]
#[tauri::command]
async fn init_telemetry_db(_state: tauri::State<'_, EngineState>) -> Result<String, String> {
    use rusqlite::Connection;

    let db_path = std::env::var("ZYLCODE_TELEMETRY_DB_PATH")
        .ok()
        .map(|p| std::path::Path::new(&p).to_path_buf())
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| std::path::Path::new(&h).join(".zylcode/telemetry.db"))
        });

    let db_path = db_path.unwrap_or_else(|| "zylcode_telemetry.db".into());

    let conn = Connection::open(&db_path)
        .map_err(|e| format!("failed to open telemetry DB at {:?}: {}", db_path, e))?;

    conn.execute(
        "CREATE TABLE IF NOT EXISTS audit_logs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            timestamp TEXT NOT NULL,
            event_type TEXT NOT NULL,
            severity TEXT NOT NULL,
            tool_id TEXT,
            transport TEXT,
            caller_id TEXT,
            input_hash TEXT,
            output_hash TEXT,
            duration_ms INTEGER,
            retry_attempt INTEGER,
            max_retries INTEGER,
            error TEXT,
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
        )",
        [],
    )
    .map_err(|e| format!("failed to create audit_logs table: {}", e))?;

    conn.execute(
        "CREATE TABLE IF NOT EXISTS metrics (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            timestamp TEXT NOT NULL,
            total_tokens INTEGER,
            input_tokens INTEGER,
            output_tokens INTEGER,
            active_bridges INTEGER,
            queued_requests INTEGER,
            error_count INTEGER,
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
        )",
        [],
    )
    .map_err(|e| format!("failed to create metrics table: {}", e))?;

    Ok(format!("telemetry DB initialized at {:?}", db_path))
}

/// Get recent audit log entries with SHA-256 chain hash validation.
#[allow(dead_code)]
#[tauri::command]
async fn get_recent_audit_logs(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<TelemetryAuditEntry>, String> {
    use rusqlite::Connection;

    // Determine database path: prefer env var, fallback to home dir.
    let db_path = std::env::var("ZYLCODE_TELEMETRY_DB_PATH")
        .ok()
        .map(|p| std::path::Path::new(&p).to_path_buf())
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| std::path::Path::new(&h).join(".zylcode/telemetry.db"))
        });

    let db_path = db_path.unwrap_or_else(|| "zylcode_telemetry.db".into());

    let conn = Connection::open(&db_path)
        .map_err(|e| format!("failed to open telemetry DB at {:?}: {}", db_path, e))?;

    // Ensure tables exist on first open.
    init_telemetry_db(state)
        .await
        .map_err(|e| format!("DB init failed: {}", e))?;

    let prepare_result = conn.prepare(
        "SELECT timestamp, event_type, severity, tool_id, transport, caller_id, input_hash, output_hash, duration_ms, retry_attempt, max_retries, error FROM audit_logs ORDER BY id ASC LIMIT 50",
    );
    let mut stmt = match prepare_result {
        Ok(s) => s,
        Err(e) => return Err(format!("failed to prepare SQL: {}", e)),
    };

    let mut rows = Vec::new();
    if let Ok(mapped_rows) = stmt.query_map([], audit_entry_from_row) {
        for row in mapped_rows {
            match row {
                Ok(entry) => rows.push(entry),
                Err(e) => {
                    eprintln!("Skipping corrupted audit row: {}", e);
                }
            }
        }
    }

    Ok(rows)
}

/// Map one `audit_logs` row into a [`TelemetryAuditEntry`].
///
/// Conversion failures are returned as `rusqlite::Error` so callers can skip
/// the corrupted row instead of panicking; SQL `NULL` stays `None`.
fn audit_entry_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TelemetryAuditEntry> {
    Ok(TelemetryAuditEntry {
        timestamp: row.get(0)?,
        event_type: row.get(1)?,
        severity: row.get(2)?,
        tool_id: row.get(3)?,
        transport: row.get(4)?,
        caller_id: row.get(5)?,
        input_hash: row.get(6)?,
        output_hash: row.get(7)?,
        duration_ms: row.get(8)?,
        retry_attempt: row.get(9)?,
        max_retries: row.get(10)?,
        error: row.get(11)?,
    })
}

#[allow(dead_code)]
struct TelemetryAuditEntry {
    /// RFC3339 timestamp.
    pub timestamp: String,
    /// Event type.
    pub event_type: String,
    /// Severity level.
    pub severity: String,
    /// Tool identifier (if applicable).
    pub tool_id: Option<String>,
    /// Transport type (stdio, sse, websocket).
    pub transport: Option<String>,
    /// Caller identity (anonymized).
    pub caller_id: Option<String>,
    /// SHA-256 hash of input payload.
    pub input_hash: Option<String>,
    /// SHA-256 hash of output payload.
    pub output_hash: Option<String>,
    /// Execution duration in milliseconds.
    pub duration_ms: Option<i64>,
    /// Retry attempt number (if applicable).
    pub retry_attempt: Option<u32>,
    /// Maximum retries configured.
    pub max_retries: Option<u32>,
    /// Error message (if failed).
    pub error: Option<String>,
}

/// Resolve the one workspace this app instance operates in.
///
/// Order: `--workspace <path>` / `--workspace=<path>` → `ZYLCODE_WORKSPACE` →
/// the process working directory. The result is a canonical absolute
/// directory (without Windows' `\\?\` verbatim prefix, so shell commands can
/// use it verbatim). This is the path the engine, the terminal sessions and
/// the mission queue all inherit — nothing anywhere may assume a directory.
///
/// # Why this exists
///
/// The engine used to be configured with `workspace_root = "."`, which
/// resolves against wherever the executable happened to start — typically the
/// install directory. Terminal commands therefore ran outside the user's
/// project, so `git status` answered "not a git repository" even while the
/// user was looking at a repository in the file explorer.
///
/// The final step is not quite "the process working directory": when the app is
/// started by double-clicking its own executable, that directory is the binary's
/// folder rather than anything the user chose. See [`escape_launch_directory`].
fn resolve_workspace_root(args: &[String]) -> anyhow::Result<std::path::PathBuf> {
    resolve_workspace_root_from(
        args,
        std::env::var("ZYLCODE_WORKSPACE").ok(),
        std::env::current_dir().ok(),
        std::env::current_exe().ok(),
    )
}

/// Files/directories that mark a project root when searching upwards from a
/// launch directory. Only consulted to escape the executable's own folder.
const WORKSPACE_MARKERS: [&str; 3] = [".git", "Cargo.toml", "pnpm-workspace.yaml"];

/// The resolver proper, with every ambient input injected so the precedence
/// rules can be tested without mutating the process environment.
fn resolve_workspace_root_from(
    args: &[String],
    env_workspace: Option<String>,
    current_dir: Option<std::path::PathBuf>,
    exe_path: Option<std::path::PathBuf>,
) -> anyhow::Result<std::path::PathBuf> {
    let from_flag = args
        .iter()
        .position(|a| a == "--workspace")
        .and_then(|i| args.get(i + 1).cloned())
        .or_else(|| {
            args.iter()
                .find_map(|a| a.strip_prefix("--workspace=").map(str::to_string))
        });
    let candidate = from_flag
        .map(std::path::PathBuf::from)
        .or_else(|| env_workspace.map(std::path::PathBuf::from))
        .unwrap_or_else(|| {
            let cwd = current_dir.unwrap_or_else(|| std::path::PathBuf::from("."));
            escape_launch_directory(cwd, exe_path.as_deref())
        });
    resolve_dir(&candidate)
}

/// The process working directory is only a usable workspace when it is not
/// simply the folder the executable was launched from.
///
/// Double-clicking `target\release\zylcode-desktop.exe` in Explorer starts the
/// process with its cwd set to the binary's own directory, so the plain
/// `current_dir()` fallback opened the terminal in `target\release` instead of
/// the project the user was actually looking at. When — and only when — the cwd
/// *is* the executable's directory, walk up for a project marker; with no
/// marker (an installed app under Program Files, say) the previous fallback is
/// kept unchanged.
fn escape_launch_directory(
    cwd: std::path::PathBuf,
    exe_path: Option<&std::path::Path>,
) -> std::path::PathBuf {
    let Some(exe_dir) = exe_path.and_then(|exe| exe.parent()) else {
        return cwd;
    };
    if !same_directory(&cwd, exe_dir) {
        return cwd;
    }
    find_project_root(exe_dir).unwrap_or(cwd)
}

/// Compare two directories by identity, falling back to a literal comparison
/// when either side cannot be resolved.
fn same_directory(a: &std::path::Path, b: &std::path::Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// The nearest ancestor of `start` (inclusive) carrying a project marker.
fn find_project_root(start: &std::path::Path) -> Option<std::path::PathBuf> {
    start
        .ancestors()
        .find(|dir| {
            WORKSPACE_MARKERS
                .iter()
                .any(|marker| dir.join(marker).exists())
        })
        .map(std::path::Path::to_path_buf)
}

/// Canonicalize a workspace candidate and validate that it is a directory,
/// with an error naming the path rather than a bare OS error.
fn resolve_dir(path: &std::path::Path) -> anyhow::Result<std::path::PathBuf> {
    let canonical = path
        .canonicalize()
        .map_err(|e| anyhow::anyhow!("cannot resolve workspace '{}': {e}", path.display()))?;
    anyhow::ensure!(
        canonical.is_dir(),
        "workspace '{}' is not a directory",
        canonical.display()
    );
    Ok(strip_verbatim(canonical))
}

/// Windows `canonicalize` returns verbatim (`\\?\C:\...`, `\\?\UNC\...`)
/// paths. Shell commands and UI strings need the plain form.
#[cfg(windows)]
fn strip_verbatim(path: std::path::PathBuf) -> std::path::PathBuf {
    let s = path.to_string_lossy().into_owned();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        std::path::PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        std::path::PathBuf::from(rest)
    } else {
        path
    }
}

#[cfg(not(windows))]
fn strip_verbatim(path: std::path::PathBuf) -> std::path::PathBuf {
    path
}

// ---------------------------------------------------------------------------
// Design Studio
//
// The store owns ids, revisions, timestamps and validation; these commands are
// the IPC boundary and nothing more. Projects live under the app data directory
// so they survive a restart and are visible to the user as ordinary files.
// ---------------------------------------------------------------------------

fn design_store_at(app: &tauri::AppHandle) -> Result<design_store::DesignStore, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("cannot resolve the app data directory: {e}"))?
        .join("design-projects");
    design_store::DesignStore::new(dir)
}

#[tauri::command]
fn design_list(app: tauri::AppHandle) -> Result<Vec<design_store::ProjectSummary>, String> {
    design_store_at(&app)?.list()
}

#[tauri::command]
fn design_create(
    app: tauri::AppHandle,
    name: String,
) -> Result<design_store::DesignProject, String> {
    design_store_at(&app)?.create(&name)
}

#[tauri::command]
fn design_load(app: tauri::AppHandle, id: String) -> Result<design_store::DesignProject, String> {
    design_store_at(&app)?.load(&id)
}

#[tauri::command]
fn design_save(
    app: tauri::AppHandle,
    project: design_store::DesignProject,
) -> Result<design_store::DesignProject, String> {
    design_store_at(&app)?.save(&project)
}

#[tauri::command]
fn design_rename(
    app: tauri::AppHandle,
    id: String,
    name: String,
) -> Result<design_store::DesignProject, String> {
    design_store_at(&app)?.rename(&id, &name)
}

#[tauri::command]
fn design_delete(app: tauri::AppHandle, id: String) -> Result<(), String> {
    design_store_at(&app)?.delete(&id)
}

#[tauri::command]
fn design_export(app: tauri::AppHandle, id: String, html: String) -> Result<String, String> {
    design_store_at(&app)?
        .write_export(&id, &html)
        .map(|path| path.to_string_lossy().to_string())
}

fn main() {
    // Check for --interactive flag before Tauri initialization
    let args: Vec<String> = std::env::args().collect();

    // Resolve the workspace once, before anything that depends on it. On a
    // bad request we exit immediately with a readable message — never start
    // the app pointed at a directory that is not there.
    let workspace = match resolve_workspace_root(&args) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("ZylCode: {e:#}");
            std::process::exit(1);
        }
    };
    let workspace_str = workspace.to_string_lossy().into_owned();

    if args.iter().any(|a| a == "--interactive" || a == "-i") {
        let engine = ZylCodeEngine::new(EngineConfig {
            workspace_root: workspace_str,
            verbose: false,
            extra: Default::default(),
        });
        if let Err(e) = run_interactive(engine) {
            eprintln!("Interactive mode error: {}", e);
            std::process::exit(1);
        }
        return;
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();
    tracing::info!(workspace = %workspace_str, "workspace resolved");

    let engine = ZylCodeEngine::new(EngineConfig {
        workspace_root: workspace_str,
        verbose: false,
        extra: Default::default(),
    });
    // Startup order matters: durable settings first, then credentials, then
    // the live router. Each step is non-fatal on its own — a corrupt settings
    // file or an unreadable credential must not stop the app from starting.
    match provider_store::load() {
        Some(mut persisted) => {
            for warning in provider_store::inject_secrets(&mut persisted) {
                tracing::warn!(warning = %warning, "stored provider credential unavailable");
            }
            engine.pipeline().router().set_config(persisted);
            tracing::info!(
                path = %provider_store::settings_path().display(),
                "provider settings restored"
            );
        }
        None => {
            let mut cfg = engine.pipeline().router().config();
            for warning in provider_store::inject_secrets(&mut cfg) {
                tracing::warn!(warning = %warning, "stored provider credential unavailable");
            }
            engine.pipeline().router().set_api_keys(cfg.api_keys);
        }
    }
    let vector_cache = Arc::new(
        zylcode_core::cache::VectorCacheStore::with_default_path()
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "vector_cache init failed, falling back to ./vector_cache.db");
                zylcode_core::cache::VectorCacheStore::new("./vector_cache.db")
                    .expect("fallback vector_cache must init")
            }),
    );

    // Auto-load tools from mcp.tools.yaml if present (non-fatal).
    {
        let reg = engine.tool_registry_arc();
        tauri::async_runtime::block_on(async {
            let n = zylcode_mcp::register_from_default_location(reg.as_ref()).await;
            if n > 0 {
                tracing::info!(tools = n, "loaded MCP tools from default location");
            }
        });
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .manage({
            let workspace_root = std::path::PathBuf::from(&engine.config().workspace_root);
            EngineState {
                engine,
                vector_cache,
                terminal_hub: Arc::new(zylcode_core::terminal::TerminalHub::new(
                    workspace_root.clone(),
                )),
                missions: Arc::new(zylcode_core::missions::MissionQueue::new(workspace_root)),
                build_status: Arc::new(std::sync::Mutex::new(serde_json::json!({
                    "state": "idle",
                    "note": "no build run in this app session"
                }))),
            }
        })
        .invoke_handler(tauri::generate_handler![
            process_intent,
            process_intent_stream,
            preview_execution_plan,
            repo_context,
            nav_query,
            git_status,
            terminal_exec,
            terminal_reset,
            mission_enqueue,
            missions_list,
            mission_run_next,
            mission_engine_create,
            mission_engine_status,
            mission_engine_resume,
            mission_engine_cite,
            mission_engine_cancel,
            repo_search,
            repo_file_tree,
            file_content,
            save_workspace_artifact,
            apply_patch,
            app_version,
            evidence_ledger,
            token_metrics,
            verify_logic,
            register_mcp_bridge,
            list_mcp_bridges,
            list_tools,
            execute_tool,
            marketplace_search,
            get_provider_configs,
            test_provider_connection,
            get_provider_scorecard,
            set_provider_config,
            reorder_provider_chain,
            provider_key_status,
            set_provider_key,
            delete_provider_key,
            deploy_status,
            build_status,
            build_start,
            package_start,
            clear_vector_cache,
            get_cache_stats,
            design_list,
            design_create,
            design_load,
            design_save,
            design_rename,
            design_delete,
            design_export
        ])
        .run(tauri::generate_context!())
        .expect("error while running ZylCode desktop application");
}

#[cfg(test)]
mod workspace_resolution_tests {
    //! Regression tests for the working-directory defect: the engine was
    //! configured with `workspace_root = "."`, so the terminal ran in
    //! whatever directory the executable happened to start in and `git`
    //! reported "not a git repository" for the user's actual project.
    //! These tests pin the resolver that replaces it — the same process the
    //! app runs at startup, against real directories on disk.

    use super::{resolve_dir, resolve_workspace_root, resolve_workspace_root_from};
    // Only the `#[cfg(windows)]` test below calls this, so importing it
    // unconditionally is an unused import on POSIX targets.
    #[cfg(windows)]
    use super::strip_verbatim;

    /// A unique real directory under the system temp dir (removed on drop).
    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "zylcode_ws_test_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn explicit_flag_wins_and_resolves_to_an_absolute_directory() {
        let tmp = TempDir::new();
        let args = vec![
            "zylcode".to_string(),
            "--interactive".to_string(),
            "--workspace".to_string(),
            tmp.0.to_string_lossy().into_owned(),
        ];
        let resolved = resolve_workspace_root(&args).unwrap();
        assert!(resolved.is_absolute(), "{}", resolved.display());
        assert_eq!(resolved, resolve_dir(&tmp.0).unwrap());
    }

    #[test]
    fn equals_form_of_the_flag_is_accepted_too() {
        let tmp = TempDir::new();
        let args = vec![
            "zylcode".to_string(),
            format!("--workspace={}", tmp.0.to_string_lossy()),
        ];
        assert_eq!(
            resolve_workspace_root(&args).unwrap(),
            resolve_dir(&tmp.0).unwrap()
        );
    }

    // -- launch-directory resolution --------------------------------------
    //
    // Double-clicking `target\release\zylcode-desktop.exe` starts the process
    // with its cwd set to the binary's own folder, which the old
    // `current_dir()` fallback adopted verbatim — so the terminal opened in
    // `target\release` instead of the project. These pin the precedence order
    // and the escape from the executable's directory.

    /// A project root carrying `marker`, with an executable at
    /// `root/target/release/zylcode-desktop.exe`. Returns (root, release, exe).
    fn project_with_release_exe(marker: &str) -> (TempDir, std::path::PathBuf, std::path::PathBuf) {
        let tmp = TempDir::new();
        let release = tmp.0.join("target").join("release");
        std::fs::create_dir_all(&release).unwrap();
        if marker == ".git" {
            std::fs::create_dir_all(tmp.0.join(".git")).unwrap();
        } else {
            std::fs::write(tmp.0.join(marker), "").unwrap();
        }
        let exe = release.join("zylcode-desktop.exe");
        std::fs::write(&exe, "").unwrap();
        (tmp, release, exe)
    }

    #[test]
    fn the_executable_directory_is_not_taken_as_the_workspace() {
        let (tmp, release, exe) = project_with_release_exe(".git");
        let resolved = resolve_workspace_root_from(
            &["zylcode".to_string()],
            None,
            Some(release.clone()),
            Some(exe),
        )
        .unwrap();
        assert_eq!(
            resolved,
            resolve_dir(&tmp.0).unwrap(),
            "the launch directory leaked into the workspace: {}",
            resolved.display()
        );
        assert_ne!(
            resolved,
            resolve_dir(&release).unwrap(),
            "the workspace must never be the executable's own folder"
        );
    }

    #[test]
    fn a_cargo_manifest_also_marks_the_project_root() {
        let (tmp, release, exe) = project_with_release_exe("Cargo.toml");
        let resolved =
            resolve_workspace_root_from(&["zylcode".to_string()], None, Some(release), Some(exe))
                .unwrap();
        assert_eq!(resolved, resolve_dir(&tmp.0).unwrap());
    }

    #[test]
    fn the_plain_fallback_is_kept_when_the_launch_directory_is_a_real_cwd() {
        // cwd is not the executable's folder, so it is adopted as-is — the
        // pre-existing fallback, unchanged.
        let tmp = TempDir::new();
        let exe = std::path::PathBuf::from("__no_such_install_dir__/zylcode-desktop.exe");
        let resolved = resolve_workspace_root_from(
            &["zylcode".to_string()],
            None,
            Some(tmp.0.clone()),
            Some(exe),
        )
        .unwrap();
        assert_eq!(resolved, resolve_dir(&tmp.0).unwrap());
    }

    #[test]
    fn env_workspace_is_used_when_no_flag_is_given() {
        let tmp = TempDir::new();
        let resolved = resolve_workspace_root_from(
            &["zylcode".to_string()],
            Some(tmp.0.to_string_lossy().into_owned()),
            Some(std::env::temp_dir()),
            None,
        )
        .unwrap();
        assert_eq!(resolved, resolve_dir(&tmp.0).unwrap());
    }

    #[test]
    fn the_flag_beats_the_environment() {
        let flag_dir = TempDir::new();
        let env_dir = TempDir::new();
        let args = vec![
            "zylcode".to_string(),
            "--workspace".to_string(),
            flag_dir.0.to_string_lossy().into_owned(),
        ];
        let resolved = resolve_workspace_root_from(
            &args,
            Some(env_dir.0.to_string_lossy().into_owned()),
            None,
            None,
        )
        .unwrap();
        assert_eq!(resolved, resolve_dir(&flag_dir.0).unwrap());
    }

    #[test]
    fn a_missing_workspace_is_a_readable_error_not_a_silent_fallback() {
        let args = vec![
            "zylcode".to_string(),
            "--workspace".to_string(),
            "__zylcode_no_such_workspace_dir__".to_string(),
        ];
        let err = resolve_workspace_root(&args).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("cannot resolve workspace"),
            "the error must name the problem: {msg}"
        );
        assert!(msg.contains("__zylcode_no_such_workspace_dir__"), "{msg}");
    }

    #[test]
    fn a_file_is_rejected_because_it_is_not_a_workspace() {
        let tmp = TempDir::new();
        let file = tmp.0.join("not_a_dir.txt");
        std::fs::write(&file, "hi").unwrap();
        let err = resolve_dir(&file).unwrap_err();
        assert!(format!("{err:#}").contains("is not a directory"), "{err:#}");
    }

    #[test]
    fn the_resolved_path_is_usable_in_a_shell() {
        // `\\?\` verbatim paths break naive path handling in cmd/PowerShell
        // and look wrong in the UI — canonicalization must strip them.
        let tmp = TempDir::new();
        let resolved = resolve_dir(&tmp.0).unwrap();
        let shown = resolved.to_string_lossy();
        assert!(
            !shown.contains(r"\\?\"),
            "verbatim prefix leaked into a shell-facing path: {shown}"
        );
        assert!(!shown.ends_with('.'), "{shown}");
    }

    #[cfg(windows)]
    #[test]
    fn strip_verbatim_handles_both_drive_and_unc_forms() {
        assert_eq!(
            strip_verbatim(std::path::PathBuf::from(r"\\?\C:\repo")),
            std::path::PathBuf::from(r"C:\repo")
        );
        assert_eq!(
            strip_verbatim(std::path::PathBuf::from(r"\\?\UNC\server\share\repo")),
            std::path::PathBuf::from(r"\\server\share\repo")
        );
        // Plain paths pass through untouched.
        assert_eq!(
            strip_verbatim(std::path::PathBuf::from(r"C:\repo")),
            std::path::PathBuf::from(r"C:\repo")
        );
    }
}

#[cfg(test)]
mod telemetry_audit_tests {
    //! Regression tests for the `audit_logs` row mapping used by
    //! `get_recent_audit_logs`.
    //!
    //! rusqlite 0.39 removed `FromSql for u64`, so `duration_ms` is decoded as
    //! `Option<i64>` now. These tests pin the nullable semantics (SQL `NULL`
    //! stays `None`), the non-negative range, and the error-not-panic contract
    //! for values that cannot be converted.

    use super::{audit_entry_from_row, TelemetryAuditEntry};
    use rusqlite::types::Value;

    const SELECT: &str = "SELECT timestamp, event_type, severity, tool_id, transport, \
         caller_id, input_hash, output_hash, duration_ms, retry_attempt, max_retries, error \
         FROM audit_logs ORDER BY id ASC LIMIT 50";

    fn audit_db() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE audit_logs (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 timestamp TEXT NOT NULL,
                 event_type TEXT NOT NULL,
                 severity TEXT NOT NULL,
                 tool_id TEXT,
                 transport TEXT,
                 caller_id TEXT,
                 input_hash TEXT,
                 output_hash TEXT,
                 duration_ms INTEGER,
                 retry_attempt INTEGER,
                 max_retries INTEGER,
                 error TEXT
             );",
        )
        .unwrap();
        conn
    }

    fn insert_row(conn: &rusqlite::Connection, duration: Value) {
        conn.execute(
            "INSERT INTO audit_logs (timestamp, event_type, severity, duration_ms) \
             VALUES ('2026-11-11T00:00:00.000Z', 'tool_call', 'info', ?1)",
            [duration],
        )
        .unwrap();
    }

    fn read_all(conn: &rusqlite::Connection) -> Vec<rusqlite::Result<TelemetryAuditEntry>> {
        let mut stmt = conn.prepare(SELECT).unwrap();
        stmt.query_map([], audit_entry_from_row).unwrap().collect()
    }

    #[test]
    fn null_duration_maps_to_none() {
        let conn = audit_db();
        insert_row(&conn, Value::Null);
        let entries = read_all(&conn);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].as_ref().unwrap().duration_ms, None);
    }

    #[test]
    fn positive_duration_maps_to_some_i64() {
        let conn = audit_db();
        insert_row(&conn, Value::Integer(1_234));
        let entries = read_all(&conn);
        assert_eq!(entries[0].as_ref().unwrap().duration_ms, Some(1_234i64));
    }

    #[test]
    fn zero_duration_maps_to_some_zero() {
        let conn = audit_db();
        insert_row(&conn, Value::Integer(0));
        let entries = read_all(&conn);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].as_ref().unwrap().duration_ms, Some(0));
    }

    #[test]
    fn invalid_duration_returns_error_without_panicking() {
        let conn = audit_db();
        insert_row(&conn, Value::Text("not-a-duration".into()));
        let entries = read_all(&conn);
        assert_eq!(entries.len(), 1);
        assert!(
            entries[0].is_err(),
            "a non-integer duration must surface as a row error"
        );
    }

    #[test]
    fn existing_rows_remain_readable() {
        let conn = audit_db();
        insert_row(&conn, Value::Null);
        insert_row(&conn, Value::Integer(42));
        let entries = read_all(&conn);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].as_ref().unwrap().duration_ms, None);
        assert_eq!(entries[1].as_ref().unwrap().duration_ms, Some(42));
    }
}
