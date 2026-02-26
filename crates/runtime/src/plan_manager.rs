//! PlanManager: owns plan instance lifecycle, assigns or accepts instance_id.
//! Ensures all plan logs use instance_id in the path (see plan_log_dir).

use std::path::PathBuf;
use std::sync::Arc;

use mmm_dsl::{CompiledDefinition, LlmRunner};

use crate::orchestrator::{Orchestrator, PlanHandle};
use crate::plan_agent::AgentSpawner;
use crate::types::{InstanceId, PlanResult};

/// Owns plan instance lifecycle: new instance or resume with existing instance_id.
/// Wraps Orchestrator and keys registry by InstanceId.
pub struct PlanManager {
    orchestrator: Orchestrator,
    agent_spawner: Option<AgentSpawner>,
    llm_runner: Option<Arc<dyn LlmRunner>>,
}

impl PlanManager {
    /// Creates a new plan manager (simulated agents only).
    pub fn new() -> Self {
        PlanManager {
            orchestrator: Orchestrator::new(),
            agent_spawner: None,
            llm_runner: None,
        }
    }

    /// Creates a plan manager that uses the given spawner for real agent loops.
    pub fn with_agent_spawner(agent_spawner: AgentSpawner) -> Self {
        PlanManager {
            orchestrator: Orchestrator::new(),
            agent_spawner: Some(agent_spawner),
            llm_runner: None,
        }
    }

    /// Sets the LLM runner for plan-level llm.complete steps. Can be called after with_agent_spawner.
    pub fn with_llm_runner(mut self, llm_runner: Option<Arc<dyn LlmRunner>>) -> Self {
        self.llm_runner = llm_runner;
        self
    }

    /// Starts a plan with a new instance id. Logs for this run go under workspace/logs/plans/<plan_id>/<instance_id>/.
    pub fn start_plan(
        &mut self,
        compiled: Arc<CompiledDefinition>,
        content_root: Option<PathBuf>,
    ) -> (InstanceId, PlanHandle) {
        let instance_id = InstanceId::new();
        self.start_plan_with_instance(compiled, instance_id, content_root)
    }

    /// Starts a plan with the given instance id (e.g. for resume or re-run). Logs go to the same directory.
    pub fn start_plan_with_instance(
        &mut self,
        compiled: Arc<CompiledDefinition>,
        instance_id: InstanceId,
        content_root: Option<PathBuf>,
    ) -> (InstanceId, PlanHandle) {
        let (_plan_id, handle) = self.orchestrator.spawn_plan(
            compiled,
            instance_id.clone(),
            self.agent_spawner.clone(),
            content_root,
            self.llm_runner.clone(),
        );
        (instance_id, handle)
    }

    /// Returns the next completed plan result, if any.
    pub async fn join_next(&mut self) -> Option<PlanResult> {
        self.orchestrator.join_next().await
    }

    /// Sends Stop to the plan agent for the given instance_id. Returns `Some(())` if the
    /// instance was found and Stop was sent; `None` if unknown instance.
    pub async fn stop_plan(&mut self, instance_id: &InstanceId) -> Option<()> {
        self.orchestrator.stop_plan(instance_id).await
    }
}

impl Default for PlanManager {
    fn default() -> Self {
        Self::new()
    }
}
