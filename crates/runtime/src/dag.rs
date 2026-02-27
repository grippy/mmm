//! DAG representation and ready set for plan tasks.
//! See specs/mvp-backend.md Section B and specs/architecture.md.

use std::collections::{HashMap, VecDeque};

use crate::types::{DummyStep, TaskId, TaskState};

/// Builds a dependency map from steps: task_id -> list of task ids it depends on.
pub fn build_dag(steps: &[DummyStep]) -> HashMap<TaskId, Vec<TaskId>> {
    let mut deps: HashMap<TaskId, Vec<TaskId>> = HashMap::new();
    for step in steps {
        deps.insert(step.id.clone(), step.depends_on.clone());
    }
    deps
}

/// Returns task ids that are ready: state is Created and all dependencies are Completed.
pub fn ready_set(
    deps: &HashMap<TaskId, Vec<TaskId>>,
    states: &HashMap<TaskId, TaskState>,
) -> Vec<TaskId> {
    let mut ready = Vec::new();
    for (task_id, dep_list) in deps {
        let state = states.get(task_id).unwrap_or(&TaskState::Created);
        if *state != TaskState::Created {
            continue;
        }
        let all_deps_completed = dep_list.iter().all(|d| {
            states
                .get(d)
                .map(|s| *s == TaskState::Completed)
                .unwrap_or(false)
        });
        if all_deps_completed {
            ready.push(task_id.clone());
        }
    }
    ready
}

/// Returns true if the dependency graph has a cycle.
pub fn has_cycle(deps: &HashMap<TaskId, Vec<TaskId>>) -> bool {
    let mut in_degree: HashMap<TaskId, usize> = HashMap::new();
    let mut rev: HashMap<TaskId, Vec<TaskId>> = HashMap::new();
    for (id, dep_list) in deps {
        in_degree.insert(id.clone(), dep_list.len());
        for d in dep_list {
            rev.entry(d.clone()).or_default().push(id.clone());
        }
    }
    let mut queue: VecDeque<TaskId> = in_degree
        .iter()
        .filter(|(_, d)| **d == 0)
        .map(|(id, _)| id.clone())
        .collect();
    let mut removed = 0;
    while let Some(id) = queue.pop_front() {
        removed += 1;
        if let Some(adj) = rev.get(&id) {
            for t in adj {
                if let Some(deg) = in_degree.get_mut(t) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        queue.push_back(t.clone());
                    }
                }
            }
        }
    }
    removed < deps.len()
}
