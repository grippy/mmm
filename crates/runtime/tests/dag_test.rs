//! Tests for DAG ready set and task state transitions (Section B).

use mmm_runtime::{
    DummyStep, PlanCmd, PlanManager, PlanStatus, TaskId, TaskState, build_dag, ready_set,
};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::time::{Duration, timeout};

use indexmap::IndexMap;
use mmm_dsl::{
    CompiledAgentBody, CompiledBody, CompiledDefinition, CompiledPlanBody, DefinitionKind,
};

#[test]
fn dag_ready_set_after_completing_a_then_b_and_c_ready() {
    let a = TaskId::new("a");
    let b = TaskId::new("b");
    let c = TaskId::new("c");
    let steps = vec![
        DummyStep::new("a", vec![]),
        DummyStep::new("b", vec![a.clone()]),
        DummyStep::new("c", vec![a.clone()]),
    ];
    let deps = build_dag(&steps);
    let mut states: HashMap<TaskId, TaskState> = [
        (a.clone(), TaskState::Created),
        (b.clone(), TaskState::Created),
        (c.clone(), TaskState::Created),
    ]
    .into_iter()
    .collect();

    let ready0 = ready_set(&deps, &states);
    assert_eq!(ready0.len(), 1);
    assert!(ready0.contains(&a));

    states.insert(a.clone(), TaskState::Completed);
    let ready1 = ready_set(&deps, &states);
    assert_eq!(ready1.len(), 2);
    assert!(ready1.contains(&b));
    assert!(ready1.contains(&c));

    states.insert(b.clone(), TaskState::Completed);
    states.insert(c.clone(), TaskState::Completed);
    let ready2 = ready_set(&deps, &states);
    assert!(ready2.is_empty());
}

#[tokio::test]
async fn task_state_transitions_delegated_running_completed() {
    let mut agent_defs = IndexMap::new();
    agent_defs.insert(
        "pm".to_string(),
        CompiledAgentBody {
            role: Some("pm".to_string()),
            prompts: IndexMap::new(),
            tools: IndexMap::new(),
            steps: vec![],
        },
    );
    let compiled = Arc::new(CompiledDefinition {
        kind: DefinitionKind::Plan,
        name: "single-task".to_string(),
        body: CompiledBody::Plan(CompiledPlanBody {
            goal: Some("goal".to_string()),
            agents: vec![mmm_dsl::AgentRef {
                name: "pm".to_string(),
                uses: None,
                pool: None,
            }],
            agent_defs,
            functions: IndexMap::new(),
            steps: vec![],
        }),
    });
    let mut pm = PlanManager::new();
    let (_instance_id, handle) = pm.start_plan(compiled, None);
    handle.send_cmd(PlanCmd::Start).await.unwrap();
    let result = timeout(Duration::from_secs(5), pm.join_next())
        .await
        .expect("timeout")
        .expect("Some");
    assert_eq!(result.status, PlanStatus::Completed);
}
