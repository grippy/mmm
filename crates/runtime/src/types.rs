//! Core types: PlanId, InstanceId, AgentId, Message, Handle, PlanCmd, PlanResult, Tool.
//! See specs/architecture.md and specs/mvp-backend.md Section G.

use std::collections::hash_map::DefaultHasher;
use std::fmt::Display;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::str::FromStr;
use tokio::sync::mpsc;
use uuid::Uuid;

use chrono::Utc;

/// Plan identifier: at most 4 characters, deterministic from plan name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PlanId(String);

impl PlanId {
    /// Creates a PlanId from a plan name. Same name always yields the same id; length ≤ 4.
    pub fn from_plan_name(name: &str) -> Self {
        let mut hasher = DefaultHasher::new();
        name.hash(&mut hasher);
        let hash = hasher.finish();
        let hex = format!("{:04x}", hash as u16);
        PlanId(hex)
    }

    /// Creates a PlanId from a stored string (e.g. when loading from state store).
    pub fn from_stored_str(s: &str) -> Self {
        s.parse().unwrap()
    }
}

impl FromStr for PlanId {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(PlanId(s.to_string()))
    }
}

impl std::fmt::Display for PlanId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl AsRef<str> for PlanId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Build instance identifier: one run of a plan. New run = new instance; same id = resume/re-run.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct InstanceId(String);

impl InstanceId {
    /// Creates a new unique instance id (e.g. for a fresh run).
    /// Format: `{ISO timestamp};{8-char GUID}` e.g. `2026-02-26T04:30:11.605Z;ba5469ba`.
    pub fn new() -> Self {
        let iso_ts = Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
        let guid_full = Uuid::new_v4().simple().to_string();
        let guid_8 = &guid_full[..8];
        InstanceId(format!("{};{}", iso_ts, guid_8))
    }

    /// Parses an instance id from a string (e.g. for resume or re-run with same folder).
    /// Rejects empty, whitespace, `/`, and `\`. Semicolon `;` is allowed (e.g. new format).
    pub fn parse(s: &str) -> Result<Self, ParseInstanceIdError> {
        if s.is_empty()
            || s.chars()
                .any(|c| c.is_whitespace() || c == '/' || c == '\\')
        {
            return Err(ParseInstanceIdError);
        }
        Ok(InstanceId(s.to_string()))
    }

    /// Returns the inner string for use as a path segment (filesystem-safe).
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Creates an InstanceId from a stored string (e.g. when loading from state store).
    pub fn from_stored_str(s: &str) -> Self {
        s.parse().unwrap()
    }
}

impl FromStr for InstanceId {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(InstanceId(s.to_string()))
    }
}

impl Default for InstanceId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for InstanceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl AsRef<str> for InstanceId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Error when parsing an instance id (e.g. empty or invalid characters).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseInstanceIdError;

impl std::fmt::Display for ParseInstanceIdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid instance id")
    }
}

impl std::error::Error for ParseInstanceIdError {}

/// Returns the directory for a plan run's logs: `content_root/logs/plans/<plan_id>/<instance_id>/`.
///
/// Callers must pass the workspace content root (e.g. `workspace_root/.mmm` for local,
/// or `~/.mmm` for global).
pub fn plan_log_dir(
    content_root: &Path,
    plan_id: &PlanId,
    instance_id: &InstanceId,
) -> std::path::PathBuf {
    content_root
        .join("logs")
        .join("plans")
        .join(plan_id.as_ref())
        .join(instance_id.as_ref())
}

/// Agent identifier: format `{role}-{number}-{plan_id}`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AgentId {
    plan_id: PlanId,
    role: String,
    number: u32,
}

impl AgentId {
    /// Creates an AgentId for a plan, role, and instance number.
    pub fn new(plan_id: PlanId, role: impl Into<String>, number: u32) -> Self {
        AgentId {
            plan_id,
            role: role.into(),
            number,
        }
    }

    /// Plan ID portion.
    pub fn plan_id(&self) -> &PlanId {
        &self.plan_id
    }

    /// Role name.
    pub fn role(&self) -> &str {
        &self.role
    }

    /// Instance number.
    pub fn number(&self) -> u32 {
        self.number
    }
}

impl std::fmt::Display for AgentId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "@{}-{}-{}",
            self.role,
            self.number,
            self.plan_id.as_ref()
        )
    }
}

/// Message kind for agent-to-agent communication.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageKind {
    Task,
    Result,
    Query,
    Event,
    Log,
}

/// Message exchanged between agents via handles.
#[derive(Clone, Debug)]
pub struct Message {
    pub id: Uuid,
    pub correlation_id: Option<Uuid>,
    pub from: AgentId,
    pub kind: MessageKind,
    pub payload: String,
}

impl Message {
    /// Creates a new message with a random id.
    pub fn new(from: AgentId, kind: MessageKind, payload: impl Into<String>) -> Self {
        Message {
            id: Uuid::new_v4(),
            correlation_id: None,
            from,
            kind,
            payload: payload.into(),
        }
    }

    /// Sets correlation_id (e.g. for linking a reply to a request).
    pub fn with_correlation_id(mut self, id: Uuid) -> Self {
        self.correlation_id = Some(id);
        self
    }
}

/// Handle to an agent: cloneable sender for peer-to-peer messages.
#[derive(Clone)]
pub struct Handle {
    pub agent_id: AgentId,
    tx: mpsc::Sender<Message>,
}

impl Handle {
    /// Creates a new handle.
    pub fn new(agent_id: AgentId, tx: mpsc::Sender<Message>) -> Self {
        Handle { agent_id, tx }
    }

    /// Sends a message to the agent. Fails if the agent's inbox is closed.
    pub async fn send(&self, msg: Message) -> Result<(), mpsc::error::SendError<Message>> {
        self.tx.send(msg).await
    }
}

impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handle")
            .field("agent_id", &self.agent_id)
            .finish()
    }
}

/// Endpoint for a role: either a single agent or a pool (round-robin dispatch).
/// Plan agent and executor see one endpoint per role; sending uses the picked handle.
#[derive(Clone)]
pub enum RoleEndpoint {
    /// Single agent.
    Single(Handle),
    /// Pool of agents; round-robin via shared atomic index.
    Pool {
        handles: Vec<Handle>,
        index: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    },
}

impl RoleEndpoint {
    /// Returns a handle to use for the next send (single agent or next pool member).
    pub fn pick_sender(&self) -> Handle {
        match self {
            RoleEndpoint::Single(h) => h.clone(),
            RoleEndpoint::Pool { handles, index } => {
                let i = index.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let idx = i % handles.len();
                handles[idx].clone()
            }
        }
    }

    /// Returns the primary agent id for logging (single agent or first pool member).
    pub fn primary_agent_id(&self) -> AgentId {
        match self {
            RoleEndpoint::Single(h) => h.agent_id.clone(),
            RoleEndpoint::Pool { handles, .. } => handles
                .first()
                .map(|h| h.agent_id.clone())
                .unwrap_or_else(|| AgentId::new(PlanId::from_stored_str("????"), "unknown", 0)),
        }
    }
}

impl std::fmt::Debug for RoleEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RoleEndpoint::Single(h) => f.debug_tuple("Single").field(&h).finish(),
            RoleEndpoint::Pool { handles, .. } => {
                f.debug_struct("Pool").field("len", &handles.len()).finish()
            }
        }
    }
}

/// Command sent from orchestrator to a plan agent.
#[derive(Clone, Debug)]
pub enum PlanCmd {
    Start,
    Stop,
    Pause,
}

/// Status of a completed plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanStatus {
    Completed,
    Stopped,
    Failed,
}

/// Result reported by a plan agent when it finishes.
#[derive(Clone, Debug)]
pub struct PlanResult {
    pub plan_id: PlanId,
    pub instance_id: InstanceId,
    pub status: PlanStatus,
}

/// Orchestrator-managed plan lifecycle state (Section O).
/// See specs/architecture.md "Orchestrator — Plan Lifecycle".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanState {
    Defined,
    Running,
    Suspended,
    Recovering,
    Completed,
    Failed,
}

/// Persisted plan entry for state store: plan_id, instance_id, plan_name, state.
/// plan_name is used to resolve the plan YAML on recovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedPlan {
    pub plan_id: PlanId,
    pub instance_id: InstanceId,
    pub plan_name: String,
    pub state: PlanState,
}

impl SavedPlan {
    /// Creates a new saved plan entry.
    pub fn new(
        plan_id: PlanId,
        instance_id: InstanceId,
        plan_name: String,
        state: PlanState,
    ) -> Self {
        SavedPlan {
            plan_id,
            instance_id,
            plan_name,
            state,
        }
    }
}

/// Maps PlanStatus (terminal) to PlanState for persistence.
pub fn plan_status_to_state(status: &PlanStatus) -> PlanState {
    match status {
        PlanStatus::Completed => PlanState::Completed,
        PlanStatus::Stopped => PlanState::Completed,
        PlanStatus::Failed => PlanState::Failed,
    }
}

/// Task identifier (step id in the plan).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TaskId(pub String);

impl TaskId {
    pub fn new(s: impl Into<String>) -> Self {
        TaskId(s.into())
    }
}

impl std::fmt::Display for TaskId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl AsRef<str> for TaskId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// State of a single task in the DAG.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskState {
    Created,
    Delegated,
    Running,
    Completed,
    Failed,
    Exhausted,
}

impl TaskState {
    /// Returns true if no further transitions are expected.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            TaskState::Completed | TaskState::Failed | TaskState::Exhausted
        )
    }
}

/// In-memory step for Section B: id and dependencies.
#[derive(Clone, Debug)]
pub struct DummyStep {
    pub id: TaskId,
    pub depends_on: Vec<TaskId>,
}

impl DummyStep {
    pub fn new(id: impl Into<String>, depends_on: Vec<TaskId>) -> Self {
        DummyStep {
            id: TaskId::new(id),
            depends_on,
        }
    }
}

/// In-memory dummy plan: name, goal, agent roles, and steps (Section B).
#[derive(Clone, Debug)]
pub struct DummyPlan {
    pub name: String,
    pub goal: String,
    pub roles: Vec<String>,
    pub steps: Vec<DummyStep>,
}

impl DummyPlan {
    pub fn new(name: impl Into<String>, goal: impl Into<String>, roles: Vec<String>) -> Self {
        DummyPlan {
            name: name.into(),
            goal: goal.into(),
            roles,
            steps: Vec::new(),
        }
    }

    /// Creates a plan with steps (for Section B DAG).
    pub fn with_steps(
        name: impl Into<String>,
        goal: impl Into<String>,
        roles: Vec<String>,
        steps: Vec<DummyStep>,
    ) -> Self {
        DummyPlan {
            name: name.into(),
            goal: goal.into(),
            roles,
            steps,
        }
    }
}

// -----------------------------------------------------------------------------
// Tool trait and stubs (Section G: agent-invokable tools)
// -----------------------------------------------------------------------------

/// Error from tool execution.
#[derive(Debug)]
pub struct ToolError(pub String);

impl Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for ToolError {}

/// Tool that an agent can invoke (LLM, shell, or stub).
#[async_trait::async_trait]
pub trait Tool: Send + Sync {
    /// Runs the tool with the given input (e.g. message payload or rendered prompt).
    /// Returns the result string to send back as the reply payload.
    async fn run(&self, input: &str) -> Result<String, ToolError>;
}

/// Stub tool that always returns a constant string.
#[derive(Debug, Clone)]
pub struct StubConstant(pub String);

#[async_trait::async_trait]
impl Tool for StubConstant {
    async fn run(&self, _input: &str) -> Result<String, ToolError> {
        Ok(self.0.clone())
    }
}

/// Stub tool that echoes the input (e.g. "ack: {payload}").
#[derive(Debug, Clone)]
pub struct StubEcho;

#[async_trait::async_trait]
impl Tool for StubEcho {
    async fn run(&self, input: &str) -> Result<String, ToolError> {
        Ok(format!("ack: {}", input))
    }
}
