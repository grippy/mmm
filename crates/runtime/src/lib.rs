//! Runtime: orchestrator, plan agent, handles, messages.
//! See specs/architecture.md.

pub mod dag;
pub mod fn_registry;
pub mod mcp_registry;
pub mod orchestrator;
pub mod plan_agent;
pub mod plan_manager;
pub mod shell_runner;
pub mod state_store;
pub mod task_log;
pub mod types;

pub use dag::{build_dag, has_cycle, ready_set};
pub use orchestrator::{Orchestrator, PlanHandle};
pub use plan_manager::PlanManager;
pub use plan_agent::{run_plan_agent, AgentSpawner, AgentSpawnSpec};
pub use mmm_dsl::LlmRunner;
pub use task_log::{
    load_state_snapshot, replay_from_log_dir, replay_tasks_log, ReplayError, TaskLog, TaskLogEntry,
    write_state_snapshot,
};
pub use state_store::{PlanStateStore, StateStoreError};
pub use types::{
    plan_log_dir, plan_status_to_state, AgentId, DummyPlan, DummyStep, Handle, InstanceId, Message,
    MessageKind, ParseInstanceIdError, PlanCmd, PlanId, PlanResult, PlanState, PlanStatus,
    RoleEndpoint, SavedPlan, StubConstant, StubEcho, TaskId, TaskState, Tool, ToolError,
};
