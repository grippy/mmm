//! Orchestrator: spawns plan agents, registry, JoinSet.
//! See specs/architecture.md.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use mmm_dsl::{CompiledDefinition, LlmRunner};

use crate::plan_agent::{AgentSpawner, run_plan_agent};
use crate::types::{InstanceId, PlanCmd, PlanId, PlanResult};

/// Handle to a running plan: send commands; completion is observed via JoinSet.
pub struct PlanHandle {
    pub plan_id: PlanId,
    pub instance_id: InstanceId,
    cmd_tx: mpsc::Sender<PlanCmd>,
}

impl PlanHandle {
    /// Sends a command to the plan agent.
    pub async fn send_cmd(&self, cmd: PlanCmd) -> Result<(), mpsc::error::SendError<PlanCmd>> {
        self.cmd_tx.send(cmd).await
    }
}

/// Orchestrator: maintains plan registry and join set for plan results.
pub struct Orchestrator {
    plan_registry: HashMap<InstanceId, mpsc::Sender<PlanCmd>>,
    join_set: JoinSet<PlanResult>,
}

impl Orchestrator {
    /// Creates a new orchestrator.
    pub fn new() -> Self {
        Orchestrator {
            plan_registry: HashMap::new(),
            join_set: JoinSet::new(),
        }
    }

    /// Spawns a plan agent for the given compiled plan and instance id; registers by instance_id.
    /// If `agent_spawner` is Some, real agent loops are used; otherwise simulated echo agents.
    /// If `content_root` is Some, task log is written and recovery from tasks.log is supported.
    /// If `llm_runner` is Some, plan-level llm.complete steps will use it.
    /// If `heartbeat_tx` is Some, the plan agent will send heartbeats on it every 5s.
    pub fn spawn_plan(
        &mut self,
        compiled: Arc<CompiledDefinition>,
        instance_id: InstanceId,
        agent_spawner: Option<AgentSpawner>,
        content_root: Option<PathBuf>,
        llm_runner: Option<Arc<dyn LlmRunner>>,
        heartbeat_tx: Option<mpsc::Sender<(InstanceId, ())>>,
    ) -> (PlanId, PlanHandle) {
        let plan_id = PlanId::from_plan_name(&compiled.name);
        let (cmd_tx, cmd_rx) = mpsc::channel(16);
        self.join_set.spawn(run_plan_agent(
            compiled,
            instance_id.clone(),
            cmd_rx,
            agent_spawner,
            content_root,
            llm_runner,
            heartbeat_tx,
        ));
        self.plan_registry
            .insert(instance_id.clone(), cmd_tx.clone());
        let handle = PlanHandle {
            plan_id: plan_id.clone(),
            instance_id,
            cmd_tx,
        };
        (plan_id, handle)
    }

    /// Returns the next completed plan result, if any.
    pub async fn join_next(&mut self) -> Option<PlanResult> {
        self.join_set.join_next().await.and_then(|r| r.ok())
    }

    /// Sends Stop to the plan agent for the given instance_id. Returns `Some(())` if the
    /// instance was found and Stop was sent; `None` if unknown instance.
    pub async fn stop_plan(&mut self, instance_id: &InstanceId) -> Option<()> {
        let cmd_tx = self.plan_registry.get(instance_id)?;
        cmd_tx.send(PlanCmd::Stop).await.ok()?;
        Some(())
    }
}

impl Default for Orchestrator {
    fn default() -> Self {
        Self::new()
    }
}
