//! Tests for task log: write entries, parse, replay (Section H).

use mmm_runtime::{
    InstanceId, PlanId, TaskId, TaskLog, TaskState, load_state_snapshot, plan_log_dir,
    replay_from_log_dir, replay_tasks_log, write_state_snapshot,
};

#[test]
fn task_log_write_three_entries_read_and_parse() {
    let temp = tempfile::tempdir().expect("temp dir");
    let content_root = temp.path();
    let plan_id = PlanId::from_plan_name("test-plan");
    let instance_id = InstanceId::parse("inst-1").unwrap();

    let task_log = TaskLog::new(content_root, plan_id.clone(), instance_id.clone());
    task_log
        .log_event("step-a", "@coder-1-abcd", "Delegated", None, None, None)
        .expect("write Delegated");
    task_log
        .log_event("step-a", "@coder-1-abcd", "Running", None, None, None)
        .expect("write Running");
    task_log
        .log_event(
            "step-a",
            "@coder-1-abcd",
            "Completed",
            None,
            Some("ok".into()),
            None,
        )
        .expect("write Completed");

    let log_path = plan_log_dir(content_root, &plan_id, &instance_id).join("tasks.log");
    let contents = std::fs::read_to_string(&log_path).expect("read file");
    let lines: Vec<&str> = contents.trim_end().lines().collect();
    assert_eq!(lines.len(), 3, "expected 3 lines");

    for (i, event) in ["Delegated", "Running", "Completed"].iter().enumerate() {
        let entry: serde_json::Value = serde_json::from_str(lines[i]).expect("parse JSON");
        assert_eq!(
            entry.get("plan_id").and_then(|v| v.as_str()),
            Some(plan_id.as_ref())
        );
        assert_eq!(
            entry.get("instance_id").and_then(|v| v.as_str()),
            Some(instance_id.as_ref())
        );
        assert_eq!(
            entry.get("task_id").and_then(|v| v.as_str()),
            Some("step-a")
        );
        assert_eq!(
            entry.get("agent_id").and_then(|v| v.as_str()),
            Some("@coder-1-abcd")
        );
        assert_eq!(entry.get("event").and_then(|v| v.as_str()), Some(*event));
        assert!(entry.get("ts").is_some());
    }
    let third: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
    assert_eq!(third.get("result").and_then(|v| v.as_str()), Some("ok"));
}

#[test]
fn replay_tasks_log_restores_state() {
    let temp = tempfile::tempdir().expect("temp dir");
    let content_root = temp.path();
    let plan_id = PlanId::from_plan_name("replay-plan");
    let instance_id = InstanceId::parse("inst-2").unwrap();

    let task_log = TaskLog::new(content_root, plan_id.clone(), instance_id.clone());
    task_log
        .log_event("step-1", "@pm-1-xy", "Delegated", None, None, None)
        .expect("write");
    task_log
        .log_event("step-1", "@pm-1-xy", "Completed", None, None, None)
        .expect("write");
    task_log
        .log_event("step-2", "@coder-1-xy", "Delegated", None, None, None)
        .expect("write");

    let log_path = plan_log_dir(content_root, &plan_id, &instance_id).join("tasks.log");
    let states = replay_tasks_log(&log_path).expect("replay");
    assert_eq!(states.len(), 2);
    assert_eq!(
        states.get(&TaskId::new("step-1")),
        Some(&TaskState::Completed),
        "last event for step-1 is Completed"
    );
    assert_eq!(
        states.get(&TaskId::new("step-2")),
        Some(&TaskState::Delegated),
        "last event for step-2 is Delegated"
    );
}

#[test]
fn replay_from_log_dir_prefers_state_json() {
    let temp = tempfile::tempdir().expect("temp dir");
    let log_dir = temp.path();
    let mut states = std::collections::HashMap::new();
    states.insert(TaskId::new("a"), TaskState::Completed);
    states.insert(TaskId::new("b"), TaskState::Running);

    let state_path = log_dir.join("state.json");
    write_state_snapshot(log_dir, &states).expect("write state.json");
    assert!(state_path.exists());

    let loaded = load_state_snapshot(&state_path).expect("load");
    assert_eq!(loaded.get(&TaskId::new("a")), Some(&TaskState::Completed));
    assert_eq!(loaded.get(&TaskId::new("b")), Some(&TaskState::Running));

    let replayed = replay_from_log_dir(log_dir).expect("replay_from_log_dir");
    assert_eq!(replayed.get(&TaskId::new("a")), Some(&TaskState::Completed));
    assert_eq!(replayed.get(&TaskId::new("b")), Some(&TaskState::Running));
}

#[test]
fn replay_from_log_dir_falls_back_to_tasks_log_when_no_state_json() {
    let temp = tempfile::tempdir().expect("temp dir");
    let content_root = temp.path();
    let plan_id = PlanId::from_plan_name("fallback");
    let instance_id = InstanceId::parse("inst-3").unwrap();
    let log_dir = plan_log_dir(content_root, &plan_id, &instance_id);
    std::fs::create_dir_all(&log_dir).expect("create dir");

    let task_log = TaskLog::new(content_root, plan_id, instance_id);
    task_log
        .log_event("x", "@agent-1-x", "Completed", None, None, None)
        .expect("write");

    let states = replay_from_log_dir(&log_dir).expect("replay");
    assert_eq!(states.get(&TaskId::new("x")), Some(&TaskState::Completed));
}
