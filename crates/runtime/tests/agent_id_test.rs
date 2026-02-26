//! Tests for AgentId format: @{role}-{number}-{plan_id}.

use mmm_runtime::{AgentId, PlanId};

#[test]
fn agent_id_format() {
    let plan_id = PlanId::from_plan_name("x");
    let agent_id = AgentId::new(plan_id.clone(), "coder", 1);
    let s = agent_id.to_string();
    assert!(s.starts_with("@coder-1-"));
    assert!(s.ends_with(plan_id.as_ref()));
    assert_eq!(s, format!("@coder-1-{}", plan_id.as_ref()));
}

#[test]
fn agent_id_role_and_number() {
    let plan_id = PlanId::from_plan_name("ab");
    let agent_id = AgentId::new(plan_id, "pm", 2);
    assert_eq!(agent_id.role(), "pm");
    assert_eq!(agent_id.number(), 2);
}
