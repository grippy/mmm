//! State store round-trip tests (Section O).

use mmm_runtime::{PlanId, PlanState, PlanStateStore, SavedPlan};

fn instance_id(s: &str) -> mmm_runtime::InstanceId {
    mmm_runtime::InstanceId::from_stored_str(s)
}

#[test]
fn state_store_round_trip_two_entries() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir
        .path()
        .join("logs")
        .join("orchestrator")
        .join("state.json");
    let store = PlanStateStore::new(&path);

    let p1 = SavedPlan::new(
        PlanId::from_plan_name("alpha"),
        instance_id("inst-1"),
        "alpha".to_string(),
        PlanState::Running,
    );
    let p2 = SavedPlan::new(
        PlanId::from_plan_name("beta"),
        instance_id("inst-2"),
        "beta".to_string(),
        PlanState::Recovering,
    );

    store.add_or_update(&p1).expect("add p1");
    store.add_or_update(&p2).expect("add p2");

    let loaded = store.load_all().expect("load_all");
    assert_eq!(loaded.len(), 2);
    let by_inst: std::collections::HashMap<_, _> = loaded
        .into_iter()
        .map(|p| (p.instance_id.as_str().to_string(), p))
        .collect();
    let l1 = by_inst.get("inst-1").expect("p1");
    let l2 = by_inst.get("inst-2").expect("p2");
    assert_eq!(l1.plan_id.as_ref(), p1.plan_id.as_ref());
    assert_eq!(l1.plan_name, "alpha");
    assert_eq!(l1.state, PlanState::Running);
    assert_eq!(l2.plan_name, "beta");
    assert_eq!(l2.state, PlanState::Recovering);
}

#[test]
fn state_store_set_state_by_instance_updates_existing() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("state.json");
    let store = PlanStateStore::new(&path);

    let p = SavedPlan::new(
        PlanId::from_plan_name("x"),
        instance_id("i1"),
        "x".to_string(),
        PlanState::Running,
    );
    store.add_or_update(&p).expect("add");
    store
        .set_state_by_instance(&instance_id("i1"), PlanState::Completed)
        .expect("set_state");

    let loaded = store.load_all().expect("load_all");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].state, PlanState::Completed);
    assert_eq!(loaded[0].plan_name, "x");
}
