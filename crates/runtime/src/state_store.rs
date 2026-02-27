//! Plan state store: persist orchestrator plan state to workspace (Section O).
//! Path: content_root/logs/orchestrator/state.json

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::types::{InstanceId, PlanId, PlanState, SavedPlan};

/// Error from state store operations.
#[derive(Debug, thiserror::Error)]
pub enum StateStoreError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Serializable record for one plan in the state file.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedPlanRecord {
    plan_id: String,
    instance_id: String,
    plan_name: String,
    state: String,
}

fn plan_state_to_str(s: &PlanState) -> &'static str {
    match s {
        PlanState::Defined => "Defined",
        PlanState::Running => "Running",
        PlanState::Suspended => "Suspended",
        PlanState::Recovering => "Recovering",
        PlanState::Completed => "Completed",
        PlanState::Failed => "Failed",
    }
}

fn str_to_plan_state(s: &str) -> Option<PlanState> {
    match s {
        "Defined" => Some(PlanState::Defined),
        "Running" => Some(PlanState::Running),
        "Suspended" => Some(PlanState::Suspended),
        "Recovering" => Some(PlanState::Recovering),
        "Completed" => Some(PlanState::Completed),
        "Failed" => Some(PlanState::Failed),
        _ => None,
    }
}

/// Persists plan state under the workspace. Single JSON file: array of plan records.
/// Keyed by instance_id for updates (one instance = one run).
pub struct PlanStateStore {
    path: std::path::PathBuf,
}

impl PlanStateStore {
    /// Creates a store that reads/writes the given path (e.g. content_root/logs/orchestrator/state.json).
    /// Caller should create parent dirs when needed; save() will create parent dirs.
    pub fn new(path: impl AsRef<Path>) -> Self {
        PlanStateStore {
            path: path.as_ref().to_path_buf(),
        }
    }

    /// Loads all saved plans from the file. Returns empty vec if file is missing or invalid.
    pub fn load_all(&self) -> Result<Vec<SavedPlan>, StateStoreError> {
        let content = match std::fs::read_to_string(&self.path) {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let records: Vec<SavedPlanRecord> = serde_json::from_str(&content)?;
        let plans: Vec<SavedPlan> = records
            .into_iter()
            .filter_map(|r| {
                let state = str_to_plan_state(&r.state)?;
                Some(SavedPlan {
                    plan_id: PlanId::from_stored_str(&r.plan_id),
                    instance_id: InstanceId::from_stored_str(&r.instance_id),
                    plan_name: r.plan_name,
                    state,
                })
            })
            .collect();
        Ok(plans)
    }

    /// Adds or updates one plan by instance_id (replaces existing entry with same instance_id).
    pub fn add_or_update(&self, plan: &SavedPlan) -> Result<(), StateStoreError> {
        let mut plans = self.load_all()?;
        let key = plan.instance_id.as_str().to_string();
        plans.retain(|p| p.instance_id.as_str() != key);
        plans.push(plan.clone());
        self.write_all(&plans)
    }

    /// Sets the state for a plan identified by plan_id and instance_id.
    /// If no entry exists, returns Ok without adding (call add_or_update to add).
    pub fn set_state(
        &self,
        _plan_id: &PlanId,
        instance_id: &InstanceId,
        state: PlanState,
    ) -> Result<(), StateStoreError> {
        let mut plans = self.load_all()?;
        let instance_str = instance_id.as_str();
        if let Some(p) = plans
            .iter_mut()
            .find(|p| p.instance_id.as_str() == instance_str)
        {
            p.state = state;
            self.write_all(&plans)
        } else {
            Ok(())
        }
    }

    /// Updates state for the given instance_id; keeps plan_id and plan_name from existing entry.
    pub fn set_state_by_instance(
        &self,
        instance_id: &InstanceId,
        state: PlanState,
    ) -> Result<(), StateStoreError> {
        let mut plans = self.load_all()?;
        let instance_str = instance_id.as_str();
        if let Some(p) = plans
            .iter_mut()
            .find(|p| p.instance_id.as_str() == instance_str)
        {
            p.state = state;
            self.write_all(&plans)
        } else {
            Ok(())
        }
    }

    fn write_all(&self, plans: &[SavedPlan]) -> Result<(), StateStoreError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let records: Vec<SavedPlanRecord> = plans
            .iter()
            .map(|p| SavedPlanRecord {
                plan_id: p.plan_id.as_ref().to_string(),
                instance_id: p.instance_id.as_ref().to_string(),
                plan_name: p.plan_name.clone(),
                state: plan_state_to_str(&p.state).to_string(),
            })
            .collect();
        let content = serde_json::to_string_pretty(&records)?;
        std::fs::write(&self.path, content)?;
        Ok(())
    }
}
