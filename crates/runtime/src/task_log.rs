//! Task log: NDJSON append-only log and replay for durability (Section H).
//! See specs/mvp-backend.md and specs/architecture.md (Task Log, Durability).

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::types::{InstanceId, PlanId, TaskId, TaskState};
use crate::types::plan_log_dir;

/// One NDJSON log line: required plan_id, instance_id, task_id, agent_id, ts, event.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskLogEntry {
    pub plan_id: String,
    pub instance_id: String,
    pub task_id: String,
    pub agent_id: String,
    pub ts: String,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl TaskLogEntry {
    /// Builds an entry with required fields. Optional fields can be set on the struct.
    pub fn new(
        plan_id: &PlanId,
        instance_id: &InstanceId,
        task_id: &str,
        agent_id: &str,
        event: &str,
    ) -> Self {
        TaskLogEntry {
            plan_id: plan_id.as_ref().to_string(),
            instance_id: instance_id.as_ref().to_string(),
            task_id: task_id.to_string(),
            agent_id: agent_id.to_string(),
            ts: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
            event: event.to_string(),
            payload: None,
            result: None,
            reason: None,
        }
    }
}

/// Append-only task log at `content_root/logs/plans/<plan_id>/<instance_id>/tasks.log`.
/// Create parent dir on first write; each write is flushed for durability.
pub struct TaskLog {
    path: std::path::PathBuf,
    plan_id: PlanId,
    instance_id: InstanceId,
}

impl TaskLog {
    /// Creates a TaskLog for the given content root, plan, and instance.
    /// Does not create the file until the first write.
    pub fn new(content_root: &Path, plan_id: PlanId, instance_id: InstanceId) -> Self {
        let dir = plan_log_dir(content_root, &plan_id, &instance_id);
        let path = dir.join("tasks.log");
        TaskLog {
            path,
            plan_id,
            instance_id,
        }
    }

    /// Appends one JSON line to the log file. Creates parent directory and file if needed.
    /// Flushes after each write. Uses sync I/O; do not hold across long awaits.
    pub fn write_entry(&self, entry: &TaskLogEntry) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        let line = serde_json::to_string(entry).map_err(|e| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, e)
        })?;
        writeln!(f, "{}", line)?;
        f.sync_all()
    }

    /// Convenience: log a simple event (Delegated, Running, Completed, Failed, Exhausted).
    pub fn log_event(
        &self,
        task_id: &str,
        agent_id: &str,
        event: &str,
        payload: Option<String>,
        result: Option<String>,
        reason: Option<String>,
    ) -> std::io::Result<()> {
        let mut entry = TaskLogEntry::new(
            &self.plan_id,
            &self.instance_id,
            task_id,
            agent_id,
            event,
        );
        entry.payload = payload;
        entry.result = result;
        entry.reason = reason;
        self.write_entry(&entry)
    }
}

/// Writes a state snapshot to `state.json` in the given log directory.
/// Used for faster recovery: replay prefers state.json if present and valid.
pub fn write_state_snapshot(
    log_dir: &Path,
    states: &HashMap<TaskId, TaskState>,
) -> std::io::Result<()> {
    let path = log_dir.join("state.json");
    let obj: HashMap<String, String> = states
        .iter()
        .map(|(k, v)| (k.as_ref().to_string(), task_state_to_str(v)))
        .collect();
    let s = serde_json::to_string(&obj).map_err(|e| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, e)
    })?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, s)
}

/// Loads task state from a `state.json` file. Returns error if file missing or invalid.
pub fn load_state_snapshot(path: &Path) -> Result<HashMap<TaskId, TaskState>, ReplayError> {
    let s = std::fs::read_to_string(path).map_err(ReplayError::Io)?;
    let obj: HashMap<String, String> = serde_json::from_str(&s).map_err(ReplayError::Parse)?;
    let mut states = HashMap::new();
    for (task_id, state_str) in obj {
        let state = str_to_task_state(&state_str)?;
        states.insert(TaskId::new(task_id), state);
    }
    Ok(states)
}

/// Replays from the plan log directory: prefers `state.json` if present and valid, else `tasks.log`.
pub fn replay_from_log_dir(log_dir: &Path) -> Result<HashMap<TaskId, TaskState>, ReplayError> {
    let state_path = log_dir.join("state.json");
    if state_path.exists() {
        if let Ok(states) = load_state_snapshot(&state_path) {
            return Ok(states);
        }
    }
    let log_path = log_dir.join("tasks.log");
    if log_path.exists() {
        return replay_tasks_log(&log_path);
    }
    Ok(HashMap::new())
}

fn task_state_to_str(s: &TaskState) -> String {
    match s {
        TaskState::Created => "Created",
        TaskState::Delegated => "Delegated",
        TaskState::Running => "Running",
        TaskState::Completed => "Completed",
        TaskState::Failed => "Failed",
        TaskState::Exhausted => "Exhausted",
    }
    .to_string()
}

fn str_to_task_state(s: &str) -> Result<TaskState, ReplayError> {
    event_to_task_state(s)
}

/// Replays `tasks.log` and returns the latest task state per task_id.
/// Each line must have plan_id, instance_id, task_id, agent_id, event; last event wins per task.
pub fn replay_tasks_log(path: &Path) -> Result<HashMap<TaskId, TaskState>, ReplayError> {
    let f = std::fs::File::open(path).map_err(ReplayError::Io)?;
    let mut states: HashMap<TaskId, TaskState> = HashMap::new();
    for line in BufReader::new(f).lines() {
        let line = line.map_err(ReplayError::Io)?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let entry: TaskLogEntry = serde_json::from_str(line).map_err(ReplayError::Parse)?;
        let task_id = TaskId::new(entry.task_id);
        let state = event_to_task_state(&entry.event)?;
        states.insert(task_id, state);
    }
    Ok(states)
}

fn event_to_task_state(event: &str) -> Result<TaskState, ReplayError> {
    match event {
        "Created" => Ok(TaskState::Created),
        "Delegated" => Ok(TaskState::Delegated),
        "Running" => Ok(TaskState::Running),
        "Completed" => Ok(TaskState::Completed),
        "Failed" => Ok(TaskState::Failed),
        "Exhausted" => Ok(TaskState::Exhausted),
        _ => Err(ReplayError::UnknownEvent(event.to_string())),
    }
}

/// Error when replaying the task log.
#[derive(Debug)]
pub enum ReplayError {
    Io(std::io::Error),
    Parse(serde_json::Error),
    UnknownEvent(String),
}

impl std::fmt::Display for ReplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReplayError::Io(e) => write!(f, "io: {}", e),
            ReplayError::Parse(e) => write!(f, "parse: {}", e),
            ReplayError::UnknownEvent(s) => write!(f, "unknown event: {}", s),
        }
    }
}

impl std::error::Error for ReplayError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ReplayError::Io(e) => Some(e),
            ReplayError::Parse(e) => Some(e),
            ReplayError::UnknownEvent(_) => None,
        }
    }
}
