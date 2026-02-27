//! Plan agent: runs compiled plan via DSL executor, spawns agent loops via caller-provided spawner.
//! See specs/architecture.md and specs/mvp-backend.md Section E/F/G/H.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use indexmap::IndexMap;
use mmm_dsl::{
    CompiledBody, CompiledDefinition, ContextValue, DefinitionKind, ExecutorBackend,
    ExecutorOutcome, McpCallRegistry, ScriptEngine, ShellRunner, StepContext, StepExecutor,
    StepObserver, StepState,
};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Duration;
use tracing::info;

use crate::mcp_registry::StubMcpRegistry;
use crate::shell_runner::PlanShellRunner;
use crate::task_log::{TaskLog, replay_from_log_dir};
use crate::types::{
    AgentId, Handle, InstanceId, Message, MessageKind, PlanCmd, PlanId, PlanResult, PlanStatus,
    RoleEndpoint,
};

/// Replay state and optional step observer for executor run.
type ReplayStateAndObserver = (
    Option<HashMap<String, StepState>>,
    Option<Box<dyn StepObserver>>,
);

/// Spec for spawning one agent task. Passed to the spawner so the caller (e.g. mmm binary) can run the real agent loop.
pub struct AgentSpawnSpec {
    pub agent_id: AgentId,
    pub inbox: mpsc::Receiver<Message>,
    pub reply_tx: mpsc::Sender<Message>,
    pub system_prompt: Option<String>,
    pub user_prompt: String,
    pub goal: Option<String>,
    /// Tools config from agent definition (e.g. "llm": {}, "shell": {}). Spawner builds `Vec<Arc<dyn Tool>>` from this.
    /// Key order determines tool order; spawner should pass same-order names to the agent loop for dispatch.
    pub tools_config: IndexMap<String, serde_yaml::Value>,
}

/// Spawner called once per agent; typically spawns `mmm_agent::run_agent_loop` with the spec.
pub type AgentSpawner = Arc<dyn Fn(AgentSpawnSpec) + Send + Sync>;

/// Runs the plan agent: receives PlanCmd, on Start runs the DSL executor.
/// If `agent_spawner` is Some, each agent is spawned via it (real agent loop); otherwise simulated echo agents are used.
/// If `content_root` is Some, task log is written and recovery from existing tasks.log is supported.
/// If `llm_runner` is Some, llm.complete steps in the plan will use it.
/// If `heartbeat_tx` is Some, a background task sends (instance_id, ()) every 5s until this agent returns.
pub async fn run_plan_agent(
    compiled: Arc<CompiledDefinition>,
    instance_id: InstanceId,
    mut cmd_rx: mpsc::Receiver<PlanCmd>,
    agent_spawner: Option<AgentSpawner>,
    content_root: Option<std::path::PathBuf>,
    llm_runner: Option<Arc<dyn mmm_dsl::LlmRunner>>,
    heartbeat_tx: Option<mpsc::Sender<(InstanceId, ())>>,
) -> PlanResult {
    let plan_id = PlanId::from_plan_name(&compiled.name);
    info!(
        "plan agent started: {} (plan_id: {}, instance: {})",
        compiled.name, plan_id, instance_id
    );

    // When we drop cancel_tx (on return), the heartbeat task will exit.
    let (cancel_tx, mut cancel_rx) = mpsc::channel::<()>(1);
    if let Some(tx) = heartbeat_tx {
        let instance_id_h = instance_id.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(5));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = cancel_rx.recv() => break,
                    _ = interval.tick() => {
                        if tx.send((instance_id_h.clone(), ())).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
    }
    let _cancel_tx = cancel_tx;

    if compiled.kind != DefinitionKind::Plan {
        return PlanResult {
            plan_id,
            instance_id,
            status: PlanStatus::Failed,
        };
    }

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            PlanCmd::Start => {
                let result = run_compiled_plan(
                    &plan_id,
                    &instance_id,
                    &compiled,
                    agent_spawner.as_ref(),
                    content_root.as_deref(),
                    llm_runner.clone(),
                )
                .await;
                return result;
            }
            PlanCmd::Stop => {
                info!("plan {} stopped", plan_id);
                return PlanResult {
                    plan_id,
                    instance_id: instance_id.clone(),
                    status: PlanStatus::Stopped,
                };
            }
            PlanCmd::Pause => {}
        }
    }

    PlanResult {
        plan_id,
        instance_id,
        status: PlanStatus::Stopped,
    }
}

async fn run_compiled_plan(
    plan_id: &PlanId,
    instance_id: &InstanceId,
    compiled: &CompiledDefinition,
    agent_spawner: Option<&AgentSpawner>,
    content_root: Option<&Path>,
    llm_runner: Option<Arc<dyn mmm_dsl::LlmRunner>>,
) -> PlanResult {
    let body = match &compiled.body {
        CompiledBody::Plan(p) => p,
        _ => {
            return PlanResult {
                plan_id: plan_id.clone(),
                instance_id: instance_id.clone(),
                status: PlanStatus::Failed,
            };
        }
    };

    let steps = &body.steps;
    if steps.is_empty() {
        info!("plan {} has no steps; completing", plan_id);
        return PlanResult {
            plan_id: plan_id.clone(),
            instance_id: instance_id.clone(),
            status: PlanStatus::Completed,
        };
    }

    let (plan_tx, plan_rx) = mpsc::channel::<Message>(64);
    let mut handles: HashMap<String, RoleEndpoint> = HashMap::new();
    for agent_ref in body.agents.iter() {
        let role = agent_ref.name.clone();
        let n = match &agent_ref.pool {
            None => 1,
            Some(p) => {
                let min = p.min.unwrap_or(1).max(1);
                let max = p.max.unwrap_or(usize::MAX);
                min.min(max)
            }
        };
        let mut handles_for_role = Vec::with_capacity(n);
        for k in 1..=n {
            let agent_id = AgentId::new(plan_id.clone(), role.clone(), k as u32);
            let (tx, rx) = mpsc::channel(32);
            let handle = Handle::new(agent_id.clone(), tx.clone());
            handles_for_role.push(handle);

            if let Some(spawn) = agent_spawner {
                let agent_def = body
                    .agent_defs
                    .get(&role)
                    .expect("resolver fills agent_defs for each agent ref");
                let system_prompt = agent_def.prompts.get("system").cloned();
                let user_prompt = agent_def
                    .prompts
                    .get("user")
                    .cloned()
                    .unwrap_or_else(|| "{{ payload }}".to_string());
                let spec = AgentSpawnSpec {
                    agent_id: agent_id.clone(),
                    inbox: rx,
                    reply_tx: plan_tx.clone(),
                    system_prompt,
                    user_prompt,
                    goal: body.goal.clone(),
                    tools_config: agent_def.tools.clone(),
                };
                spawn(spec);
            } else {
                let plan_tx_clone = plan_tx.clone();
                tokio::spawn(simulated_agent_loop(agent_id, rx, plan_tx_clone));
            }
        }
        let endpoint = if handles_for_role.len() == 1 {
            RoleEndpoint::Single(handles_for_role.into_iter().next().unwrap())
        } else {
            RoleEndpoint::Pool {
                handles: handles_for_role,
                index: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            }
        };
        handles.insert(agent_ref.name.clone(), endpoint);
    }

    let pending_reply: Arc<tokio::sync::Mutex<Option<oneshot::Sender<String>>>> =
        Arc::new(tokio::sync::Mutex::new(None));
    tokio::spawn(reply_loop(plan_rx, pending_reply.clone()));

    let (receive_tx, receive_rx) = mpsc::channel::<String>(8);
    let handles_for_observer = handles.clone();
    let backend = Arc::new(PlanExecutorBackend {
        handles,
        pending_reply,
        receive_rx: Arc::new(tokio::sync::Mutex::new(Some(receive_rx))),
        reply_value: Arc::new(std::sync::Mutex::new(None)),
    });

    let _ = receive_tx.send("hello from chat".to_string()).await;
    drop(receive_tx);

    let mut ctx = StepContext::new();
    if let Some(ref goal) = body.goal {
        ctx.set("goal", ContextValue::String(goal.clone()));
    }
    let fn_registry = crate::fn_registry::build_fn_registry(content_root);
    let script_engine = Some(ScriptEngine::new());
    let shell_timeout = content_root
        .and_then(mmm_workspace::load_config)
        .and_then(|c| c.defaults)
        .and_then(|d| d.timeouts)
        .and_then(|t| t.shell);
    let shell_runner: std::sync::Arc<dyn ShellRunner> = std::sync::Arc::new(PlanShellRunner::new(
        shell_timeout.as_deref(),
        content_root.map(std::path::PathBuf::from),
    ));
    let mcp_registry: std::sync::Arc<dyn McpCallRegistry> = std::sync::Arc::new(StubMcpRegistry);
    let user_functions = body.functions.clone();
    let mut executor = StepExecutor::new(
        ctx,
        backend,
        fn_registry,
        Some(user_functions),
        llm_runner,
        script_engine,
        Some(shell_runner),
        Some(mcp_registry),
    );

    let (initial_states, observer): ReplayStateAndObserver = if let Some(root) = content_root {
        let task_log = TaskLog::new(root, plan_id.clone(), instance_id.clone());
        let log_dir = crate::types::plan_log_dir(root, plan_id, instance_id);
        let initial_states =
            if log_dir.join("tasks.log").exists() || log_dir.join("state.json").exists() {
                replay_from_log_dir(&log_dir).ok().map(|task_states| {
                    task_states
                        .into_iter()
                        .map(|(task_id, state)| {
                            let step_state = match state {
                                crate::types::TaskState::Completed => StepState::Completed,
                                _ => StepState::Created,
                            };
                            (task_id.as_ref().to_string(), step_state)
                        })
                        .collect()
                })
            } else {
                None
            };
        let obs: Box<dyn StepObserver> = Box::new(TaskLogObserver {
            task_log,
            handles: handles_for_observer,
            plan_id: plan_id.clone(),
        });
        (initial_states, Some(obs))
    } else {
        (None, None)
    };

    let outcome = executor
        .run(steps, initial_states, observer.as_deref())
        .await;

    match outcome {
        Ok(ExecutorOutcome::Replied(_)) => {
            info!("plan {} completed: agent.reply reached", plan_id);
            PlanResult {
                plan_id: plan_id.clone(),
                instance_id: instance_id.clone(),
                status: PlanStatus::Completed,
            }
        }
        Ok(ExecutorOutcome::Intervened(req)) => {
            info!(
                "plan {} suspended for intervention: {}",
                plan_id, req.prompt
            );
            PlanResult {
                plan_id: plan_id.clone(),
                instance_id: instance_id.clone(),
                status: PlanStatus::Failed,
            }
        }
        Ok(ExecutorOutcome::Aborted(reason)) => {
            info!("plan {} aborted: {}", plan_id, reason);
            PlanResult {
                plan_id: plan_id.clone(),
                instance_id: instance_id.clone(),
                status: PlanStatus::Failed,
            }
        }
        Ok(ExecutorOutcome::Failed(e)) => {
            info!("plan {} failed: {:?}", plan_id, e);
            PlanResult {
                plan_id: plan_id.clone(),
                instance_id: instance_id.clone(),
                status: PlanStatus::Failed,
            }
        }
        Err(e) => {
            info!("plan {} error: {:?}", plan_id, e);
            PlanResult {
                plan_id: plan_id.clone(),
                instance_id: instance_id.clone(),
                status: PlanStatus::Failed,
            }
        }
    }
}

/// Observer that writes step lifecycle events to the task log (Section H).
struct TaskLogObserver {
    task_log: TaskLog,
    handles: HashMap<String, RoleEndpoint>,
    plan_id: PlanId,
}

impl StepObserver for TaskLogObserver {
    fn step_event(
        &self,
        step_id: &str,
        event: &str,
        role: Option<&str>,
        payload: Option<&str>,
        result: Option<&str>,
        reason: Option<&str>,
    ) {
        let agent_id = role
            .and_then(|r| self.handles.get(r))
            .map(|e| e.primary_agent_id().to_string())
            .unwrap_or_else(|| format!("plan-{}", self.plan_id));
        let payload_owned = payload.map(String::from);
        let result_owned = result.map(String::from);
        let reason_owned = reason.map(String::from);
        if let Err(e) = self.task_log.log_event(
            step_id,
            &agent_id,
            event,
            payload_owned,
            result_owned,
            reason_owned,
        ) {
            tracing::warn!("task log write failed: {}", e);
        }
    }
}

struct PlanExecutorBackend {
    handles: HashMap<String, RoleEndpoint>,
    pending_reply: Arc<tokio::sync::Mutex<Option<oneshot::Sender<String>>>>,
    receive_rx: Arc<tokio::sync::Mutex<Option<mpsc::Receiver<String>>>>,
    reply_value: Arc<std::sync::Mutex<Option<String>>>,
}

#[async_trait::async_trait]
impl ExecutorBackend for PlanExecutorBackend {
    async fn send_to_role(&self, role: &str, payload: String) -> Result<String, mmm_dsl::DslError> {
        let endpoint = self
            .handles
            .get(role)
            .ok_or_else(|| mmm_dsl::DslError::Executor(format!("unknown role: {}", role)))?;
        let handle = endpoint.pick_sender();
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self.pending_reply.lock().await;
            *guard = Some(tx);
        }
        let msg = Message::new(handle.agent_id.clone(), MessageKind::Task, payload.clone());
        handle
            .send(msg)
            .await
            .map_err(|_| mmm_dsl::DslError::Executor("send to agent failed".to_string()))?;
        let reply = rx
            .await
            .map_err(|_| mmm_dsl::DslError::Executor("reply channel closed".to_string()))?;
        Ok(reply)
    }

    async fn receive_from_role(&self, _from: Option<&str>) -> Result<String, mmm_dsl::DslError> {
        let mut guard = self.receive_rx.lock().await;
        let mut rx = guard
            .take()
            .ok_or_else(|| mmm_dsl::DslError::Executor("receive channel closed".to_string()))?;
        drop(guard);
        rx.recv()
            .await
            .ok_or_else(|| mmm_dsl::DslError::Executor("receive channel closed".to_string()))
    }

    fn reply(&self, payload: String) {
        let mut guard = self.reply_value.lock().unwrap();
        *guard = Some(payload);
    }
}

async fn reply_loop(
    mut plan_rx: mpsc::Receiver<Message>,
    pending_reply: Arc<tokio::sync::Mutex<Option<oneshot::Sender<String>>>>,
) {
    while let Some(msg) = plan_rx.recv().await {
        info!("plan received reply from {}", msg.from);
        let mut guard = pending_reply.lock().await;
        if let Some(tx) = guard.take() {
            let _ = tx.send(msg.payload);
        }
    }
}

async fn simulated_agent_loop(
    agent_id: AgentId,
    mut inbox: mpsc::Receiver<Message>,
    reply_tx: mpsc::Sender<Message>,
) {
    while let Some(msg) = inbox.recv().await {
        info!("agent {} received from {}", agent_id, msg.from);
        let reply = Message::new(
            agent_id.clone(),
            MessageKind::Result,
            format!("ack: {}", msg.payload),
        )
        .with_correlation_id(msg.id);
        let _ = reply_tx.send(reply).await;
        info!("agent {} replied", agent_id);
    }
}
