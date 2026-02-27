//! Tests for PlanId: deterministic, length ≤ 4.

use mmm_runtime::PlanId;

#[test]
fn from_plan_name_is_deterministic() {
    let a = PlanId::from_plan_name("foo");
    let b = PlanId::from_plan_name("foo");
    assert_eq!(a, b);
}

#[test]
fn from_plan_name_length_at_most_four() {
    let id = PlanId::from_plan_name("foo");
    assert!(
        id.as_ref().len() <= 4,
        "expected len <= 4, got {}",
        id.as_ref().len()
    );
    let id_long = PlanId::from_plan_name("very-long-plan-name");
    assert!(id_long.as_ref().len() <= 4);
}

#[test]
fn from_plan_name_different_names_different_ids() {
    let a = PlanId::from_plan_name("plan-a");
    let b = PlanId::from_plan_name("plan-b");
    assert_ne!(a, b);
}
