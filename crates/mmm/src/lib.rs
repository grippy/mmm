//! MMM library: run/list plans, config, long-running orchestrator loop.
//! See specs/architecture.md and specs/mvp-backend.md Section J, K, and M.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use indexmap::IndexMap;
use mmm_agent::{run_agent_loop, AgentLoopConfig, StubEcho};
use mmm_dsl::{
    parse_file, resolve, ContextValue, DslError, LlmRunner, CompiledDefinition, DefinitionKind,
    FileLoader,
};
use mmm_runtime::{
    AgentSpawnSpec, InstanceId, PlanCmd, PlanManager, PlanResult, PlanState, PlanStateStore,
    Tool,
};
use mmm_tools_llm::{LlmTool, ProviderType};
use mmm_tools_shell::ShellTool;
use mmm_workspace::{
    load_config, resolve_current_workspace, resolve_plan_path as ws_resolve_plan_path,
    list_plan_names as ws_list_plan_names, workspace_content_root, ListPlansError as WsListPlansError,
    PlanResolutionError,
};
use tokio::sync::mpsc;
use tokio::time::{timeout, Duration as TokioDuration};

/// Runtime configuration: workspace root, content root, cwd, and run timeout.
/// Tool config (timeouts, etc.) is loaded from content_root when building the spawner.
#[derive(Debug, Clone)]
pub struct Config {
    /// Current working directory (used for plan resolution).
    pub cwd: PathBuf,
    /// Workspace root if running inside a workspace (directory containing `.mmm`).
    pub workspace_root: Option<PathBuf>,
    /// Content root (e.g. workspace_root/.mmm) when in a workspace.
    pub content_root: Option<PathBuf>,
    /// Timeout in seconds for waiting for plan completion.
    pub run_timeout_secs: u64,
}

impl Config {
    /// Builds config from the current working directory.
    pub fn from_cwd(cwd: PathBuf) -> Self {
        let workspace_root = resolve_current_workspace(&cwd);
        let content_root = workspace_root.as_ref().map(|ws| workspace_content_root(ws));
        Config {
            cwd,
            workspace_root,
            content_root,
            run_timeout_secs: 30,
        }
    }
}

/// Error from listing plans.
#[derive(Debug, thiserror::Error)]
pub enum ListPlansError {
    #[error("no workspace (run from a directory with .mmm)")]
    NoWorkspace,
    #[error(transparent)]
    List(#[from] WsListPlansError),
}

/// Error from running a plan.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("plan resolution: {0}")]
    Resolution(#[from] PlanResolutionError),
    #[error("load plan: {0}")]
    Load(String),
    #[error("plan execution: {0}")]
    Execution(String),
    #[error("plan did not complete within timeout")]
    Timeout,
}

/// Command sent to the long-running orchestrator loop (Section K).
#[derive(Debug, Clone)]
pub enum OrchestratorCmd {
    /// Run a plan by name or path; wait for completion and return PlanResult.
    Run { target: Option<String> },
    /// List plan names in the workspace.
    List,
    /// Stop a running plan by instance_id.
    Stop { instance_id: String },
    /// Shut down the loop (loop exits after sending ShutdownAck if result_tx is open).
    Shutdown,
}

/// Response from the orchestrator loop for each command.
#[derive(Debug)]
pub enum OrchestratorResponse {
    List(Vec<String>),
    Run(PlanResult),
    StopAck,
    ShutdownAck,
    Error(String),
}

/// Lists plan names in the workspace. Requires a workspace (config.workspace_root must be Some).
pub fn list_plans(config: &Config) -> Result<Vec<String>, ListPlansError> {
    let workspace_root = config
        .workspace_root
        .as_ref()
        .ok_or(ListPlansError::NoWorkspace)?;
    Ok(ws_list_plan_names(workspace_root)?)
}

/// Runs a plan to completion: resolve path, load, build spawner, start, wait for result.
pub async fn run_plan(config: &Config, target: Option<&str>) -> Result<PlanResult, RunError> {
    let (path, content_root) = ws_resolve_plan_path(&config.cwd, target)?;
    let compiled = load_plan(&path).map_err(RunError::Load)?;
    let content_root_for_spawner = content_root.clone();
    let agent_spawner = Arc::new(move |spec: AgentSpawnSpec| {
        let built = build_tools(
            &spec.tools_config,
            spec.system_prompt.as_deref(),
            content_root_for_spawner.as_deref(),
        );
        let tools: Vec<Arc<dyn Tool>> = if built.is_empty() {
            vec![Arc::new(StubEcho)]
        } else {
            built
        };
        let tool_names = Some(spec.tools_config.keys().cloned().collect());
        let agent_config = AgentLoopConfig {
            agent_id: spec.agent_id,
            inbox: spec.inbox,
            reply_tx: spec.reply_tx,
            system_prompt: spec.system_prompt,
            user_prompt: spec.user_prompt,
            tools,
            goal: spec.goal,
            tool_names,
        };
        tokio::spawn(run_agent_loop(agent_config));
    });
    let mut plan_manager = PlanManager::with_agent_spawner(agent_spawner)
        .with_llm_runner(build_llm_runner());
    let (_instance_id, handle) = plan_manager.start_plan(compiled, content_root);
    handle
        .send_cmd(PlanCmd::Start)
        .await
        .map_err(|e| RunError::Execution(format!("send Start: {:?}", e)))?;
    let result = timeout(
        TokioDuration::from_secs(config.run_timeout_secs),
        plan_manager.join_next(),
    )
    .await
    .map_err(|_| RunError::Timeout)?
    .ok_or_else(|| RunError::Execution("plan did not yield a result".to_string()))?;
    Ok(result)
}

/// Heartbeat interval (plan agent sends every 5s).
const HEARTBEAT_INTERVAL_SECS: u64 = 5;
/// Consider plan crashed if no heartbeat for 3× interval.
const HEARTBEAT_STALE_THRESHOLD_SECS: u64 = HEARTBEAT_INTERVAL_SECS * 3;
/// How often to check for stale heartbeats.
const HEARTBEAT_CHECK_INTERVAL_SECS: u64 = 15;

/// Runs the long-running orchestrator loop: receives commands on `cmd_rx`, executes them
/// (List, Run, Stop, Shutdown), and sends one response per command on `result_tx`. Exits when
/// `cmd_rx` is closed (e.g. CLI drops the sender) or when Shutdown is received.
/// When content_root is set: persists plan state, recovers Running/Recovering plans on startup,
/// and tracks heartbeats to detect crashes and restart plan agents (Section O).
pub async fn run_orchestrator_loop(
    config: Config,
    mut cmd_rx: mpsc::Receiver<OrchestratorCmd>,
    result_tx: mpsc::Sender<OrchestratorResponse>,
) {
    let content_root_for_spawner = config.content_root.clone();
    let agent_spawner = Arc::new(move |spec: AgentSpawnSpec| {
        let built = build_tools(
            &spec.tools_config,
            spec.system_prompt.as_deref(),
            content_root_for_spawner.as_deref(),
        );
        let tools: Vec<Arc<dyn Tool>> = if built.is_empty() {
            vec![Arc::new(StubEcho)]
        } else {
            built
        };
        let tool_names = Some(spec.tools_config.keys().cloned().collect());
        let agent_config = AgentLoopConfig {
            agent_id: spec.agent_id,
            inbox: spec.inbox,
            reply_tx: spec.reply_tx,
            system_prompt: spec.system_prompt,
            user_prompt: spec.user_prompt,
            tools,
            goal: spec.goal,
            tool_names,
        };
        tokio::spawn(run_agent_loop(agent_config));
    });

    let state_store = config.content_root.as_ref().map(|root| {
        let path = root.join("logs").join("orchestrator").join("state.json");
        Arc::new(PlanStateStore::new(path))
    });
    let (heartbeat_tx, mut heartbeat_rx) = mpsc::channel::<(InstanceId, ())>(32);
    let mut plan_manager = PlanManager::with_agent_spawner(agent_spawner)
        .with_llm_runner(build_llm_runner())
        .with_state_store(state_store.clone())
        .with_heartbeat_tx(Some(heartbeat_tx));

    // Running plans: instance_id -> (plan_name, last_heartbeat).
    let running: Arc<tokio::sync::Mutex<HashMap<InstanceId, (String, Instant)>>> =
        Arc::new(tokio::sync::Mutex::new(HashMap::new()));
    let mut pending_run: Option<InstanceId> = None;
    let mut heartbeat_check = tokio::time::interval(TokioDuration::from_secs(HEARTBEAT_CHECK_INTERVAL_SECS));
    heartbeat_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    // Startup recovery: restart plans that were Running or Recovering.
    if let (Some(store), Some(content_root)) = (&state_store, &config.content_root) {
        if let Ok(saved) = store.load_all() {
            for plan in saved {
                if plan.state != PlanState::Running && plan.state != PlanState::Recovering {
                    continue;
                }
                let plan_name = plan.plan_name.clone();
                let instance_id = plan.instance_id.clone();
                match ws_resolve_plan_path(&config.cwd, Some(&plan_name)) {
                    Err(_) => continue,
                    Ok((path, _content_root_resolved)) => {
                        match load_plan(&path) {
                            Err(_) => continue,
                            Ok(compiled) => {
                                let (id, handle) = plan_manager.start_plan_with_instance(
                                    compiled,
                                    instance_id.clone(),
                                    Some(content_root.clone()),
                                );
                                if handle.send_cmd(PlanCmd::Start).await.is_ok() {
                                    if let Some(ref store_inner) = state_store {
                                        let _ = store_inner.set_state_by_instance(
                                            &id,
                                            PlanState::Recovering,
                                        );
                                    }
                                    running
                                        .lock()
                                        .await
                                        .insert(id, (plan_name, Instant::now()));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                match cmd {
                    None => if pending_run.is_none() { break },
                    Some(cmd) => match cmd {
                    OrchestratorCmd::Run { target } => {
                        match ws_resolve_plan_path(&config.cwd, target.as_deref()) {
                            Err(e) => {
                                let _ = result_tx.send(OrchestratorResponse::Error(e.to_string())).await;
                            }
                            Ok((path, content_root)) => match load_plan(&path) {
                                Err(e) => {
                                    let _ = result_tx.send(OrchestratorResponse::Error(e)).await;
                                }
                                Ok(compiled) => {
                                    let (instance_id, handle) =
                                        plan_manager.start_plan(compiled.clone(), content_root.clone());
                                    if let Err(e) = handle.send_cmd(PlanCmd::Start).await {
                                        let _ = result_tx
                                            .send(OrchestratorResponse::Error(format!("send Start: {:?}", e)))
                                            .await;
                                    } else {
                                        pending_run = Some(instance_id.clone());
                                        running
                                            .lock()
                                            .await
                                            .insert(instance_id, (compiled.name.clone(), Instant::now()));
                                    }
                                }
                            },
                        }
                    }
                    OrchestratorCmd::List => {
                        let response = match list_plans(&config) {
                            Ok(names) => OrchestratorResponse::List(names),
                            Err(e) => OrchestratorResponse::Error(e.to_string()),
                        };
                        if result_tx.send(response).await.is_err() {
                            break;
                        }
                    }
                    OrchestratorCmd::Stop { ref instance_id } => {
                        let response = match InstanceId::parse(instance_id) {
                            Err(_) => OrchestratorResponse::Error("invalid instance id".to_string()),
                            Ok(id) => {
                                running.lock().await.remove(&id);
                                if plan_manager.stop_plan(&id).await.is_some() {
                                    OrchestratorResponse::StopAck
                                } else {
                                    OrchestratorResponse::Error("instance not found".to_string())
                                }
                            }
                        };
                        if result_tx.send(response).await.is_err() {
                            break;
                        }
                    }
                    OrchestratorCmd::Shutdown => {
                        let _ = result_tx.send(OrchestratorResponse::ShutdownAck).await;
                        break;
                    }
                    },
                }
            }
            result = plan_manager.join_next() => {
                if let Some(res) = result {
                    let _ = plan_manager.record_plan_result(&res);
                    running.lock().await.remove(&res.instance_id);
                    if pending_run.as_ref() == Some(&res.instance_id) {
                        pending_run = None;
                        if result_tx.send(OrchestratorResponse::Run(res)).await.is_err() {
                            break;
                        }
                    }
                }
            }
            hb = heartbeat_rx.recv() => {
                if let Some((instance_id, ())) = hb {
                    let mut guard = running.lock().await;
                    if let Some(entry) = guard.get_mut(&instance_id) {
                        entry.1 = Instant::now();
                    }
                }
            }
            _ = heartbeat_check.tick() => {
                let now = Instant::now();
                let threshold = Duration::from_secs(HEARTBEAT_STALE_THRESHOLD_SECS);
                let stale: Vec<_> = {
                    let guard = running.lock().await;
                    guard
                        .iter()
                        .filter(|(_, (_, t))| now.saturating_duration_since(*t) > threshold)
                        .map(|(id, (name, _))| (id.clone(), name.clone()))
                        .collect()
                };
                for (instance_id, plan_name) in stale {
                    running.lock().await.remove(&instance_id);
                    let _ = plan_manager.stop_plan(&instance_id).await;
                    if let Some(ref store) = state_store {
                        let _ = store.set_state_by_instance(&instance_id, PlanState::Recovering);
                    }
                    match ws_resolve_plan_path(&config.cwd, Some(&plan_name)) {
                        Err(_) => {}
                        Ok((path, content_root_resolved)) => {
                            let cr = content_root_resolved.or_else(|| config.content_root.clone());
                            if let Ok(compiled) = load_plan(&path) {
                                let (id, handle) = plan_manager
                                    .start_plan_with_instance(compiled, instance_id.clone(), cr);
                                if handle.send_cmd(PlanCmd::Start).await.is_ok() {
                                    running
                                        .lock()
                                        .await
                                        .insert(id, (plan_name, Instant::now()));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn load_plan(path: &Path) -> Result<Arc<CompiledDefinition>, String> {
    let raw = parse_file(path).map_err(|e| format!("parse error: {:?}", e))?;
    let base = path.parent().unwrap_or(path);
    let loader = FileLoader::new(base);
    let compiled = resolve(raw, &loader).map_err(|errs| {
        format!(
            "resolve errors: {}",
            errs.iter()
                .map(|e| format!("{:?}", e))
                .collect::<Vec<_>>()
                .join("; ")
        )
    })?;
    if compiled.kind != DefinitionKind::Plan {
        return Err("definition is not a plan".to_string());
    }
    Ok(Arc::new(compiled))
}

/// LLM runner for plan-level llm.complete steps. Wraps LlmTool and builds from env/config.
struct MmmLlmRunner;

#[async_trait]
impl LlmRunner for MmmLlmRunner {
    async fn complete(
        &self,
        system: Option<&str>,
        user: &str,
    ) -> Result<ContextValue, DslError> {
        let tool = LlmTool::new(
            ProviderType::Anthropic,
            None,
            None,
            system.map(String::from),
            None,
        )
        .map_err(|e| DslError::Executor(format!("LLM runner: {}", e)))?;
        let payload = tool
            .run(user)
            .await
            .map_err(|e| DslError::Executor(format!("LLM complete: {}", e.0)))?;
        let mut m = IndexMap::new();
        m.insert("type".to_string(), ContextValue::String("result".to_string()));
        m.insert("payload".to_string(), ContextValue::String(payload.clone()));
        m.insert("prompt".to_string(), ContextValue::String(user.to_string()));
        Ok(ContextValue::Map(m))
    }
}

fn build_llm_runner() -> Option<Arc<dyn LlmRunner>> {
    let runner: Arc<dyn LlmRunner> = Arc::new(MmmLlmRunner);
    if LlmTool::new(
        ProviderType::Anthropic,
        None,
        None,
        None,
        None,
    ).is_ok() {
        Some(runner)
    } else {
        tracing::debug!("LLM runner not available (no API key?)");
        None
    }
}

fn build_tools(
    tools_config: &IndexMap<String, serde_yaml::Value>,
    system_prompt: Option<&str>,
    content_root: Option<&Path>,
) -> Vec<Arc<dyn Tool>> {
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    let shell_timeout = content_root
        .and_then(load_config)
        .and_then(|c| {
            c.defaults
                .as_ref()
                .and_then(|d| d.timeouts.as_ref())
                .and_then(|t| t.shell.as_ref().cloned())
        })
        .and_then(|s| s.trim_end_matches('s').parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(120));

    for (name, _value) in tools_config {
        match name.as_str() {
            "llm" => {
                if let Ok(t) = LlmTool::new(
                    ProviderType::Anthropic,
                    None,
                    None,
                    system_prompt.map(String::from),
                    None,
                ) {
                    tools.push(Arc::new(t));
                } else {
                    tracing::warn!("LLM tool skipped (no API key?)");
                }
            }
            "shell" => {
                tools.push(Arc::new(
                    ShellTool::new().with_timeout(Some(shell_timeout)),
                ));
            }
            _ => {}
        }
    }
    tools
}
