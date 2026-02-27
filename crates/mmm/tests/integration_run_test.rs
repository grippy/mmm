//! Integration tests: run/list plans. Section I/J (library API) and Section K (orchestrator loop).

use std::sync::Arc;
use std::time::Duration;

use mmm::{
    Config, OrchestratorCmd, OrchestratorResponse, list_plans, run_orchestrator_loop, run_plan,
};
use mmm_dsl::{DefinitionKind, FileLoader, parse_file, resolve};
use mmm_runtime::{AgentSpawnSpec, PlanCmd, PlanManager, PlanStatus, plan_log_dir};
use mmm_workspace::init_workspace;
use tokio::sync::mpsc;
use tokio::time::timeout;

const MINIMAL_PLAN_YAML: &str = r#"
name: minimal
goal: "Run receive -> send -> reply (Section E)"
agents:
  - name: chat
  - name: pm
steps:
  - name: receive-input
    run: agent.receive
    from: chat
    output: user_input
  - name: plan-tasks
    run: agent.send
    with:
      to: pm
      payload: "{{ user_input.payload }}"
    output: pm_result
  - name: done
    run: agent.reply
    with:
      payload: "{{ pm_result.payload }}"
"#;

const SHELL_DEMO_PLAN_YAML: &str = r#"
name: shell-demo
goal: "Run shell.exec then reply (traceable in task log)"
agents: []
steps:
  - name: run-shell
    run: shell.exec
    with:
      command: "echo hello from shell"
    output: shell_result
  - name: done
    run: agent.reply
    with:
      payload: "{{ shell_result.stdout }}"
"#;

#[tokio::test]
async fn run_plan_by_name_in_workspace_completes_and_writes_task_log() {
    let temp = tempfile::tempdir().expect("temp dir");
    let root = temp.path();
    init_workspace(root, false).expect("init workspace");
    let content_root = root.join(".mmm");
    let plans_dir = content_root.join("plans");
    std::fs::write(plans_dir.join("minimal.yaml"), MINIMAL_PLAN_YAML).expect("write plan");

    let path = plans_dir.join("minimal.yaml");
    let raw = parse_file(&path).expect("parse");
    let loader = FileLoader::new(path.parent().unwrap());
    let compiled = resolve(raw, &loader).expect("resolve");
    assert_eq!(compiled.kind, DefinitionKind::Plan);
    assert_eq!(compiled.name, "minimal");

    let spawner = Arc::new(move |spec: AgentSpawnSpec| {
        let config = mmm_agent::AgentLoopConfig {
            agent_id: spec.agent_id,
            inbox: spec.inbox,
            reply_tx: spec.reply_tx,
            system_prompt: spec.system_prompt,
            user_prompt: spec.user_prompt,
            tools: vec![Arc::new(mmm_agent::StubEcho)],
            goal: spec.goal,
            tool_names: None,
        };
        tokio::spawn(mmm_agent::run_agent_loop(config));
    });

    let mut pm = PlanManager::with_agent_spawner(spawner);
    let (instance_id, handle) = pm.start_plan(Arc::new(compiled), Some(content_root.clone()));
    handle.send_cmd(PlanCmd::Start).await.expect("send Start");
    let result = timeout(Duration::from_secs(10), pm.join_next())
        .await
        .expect("timeout")
        .expect("plan should complete");

    assert_eq!(result.status, PlanStatus::Completed);
    assert_eq!(result.instance_id, instance_id);

    let log_dir = plan_log_dir(&content_root, &result.plan_id, &result.instance_id);
    let tasks_log = log_dir.join("tasks.log");
    assert!(
        tasks_log.is_file(),
        "tasks.log should exist at {:?}",
        tasks_log
    );
    let contents = std::fs::read_to_string(&tasks_log).expect("read tasks.log");
    let has_expected = contents.contains("\"event\":\"Completed\"")
        || contents.contains("\"event\":\"Delegated\"");
    assert!(
        has_expected,
        "tasks.log should contain Completed or Delegated events: {}",
        contents
    );
}

#[tokio::test]
async fn list_plans_via_library_returns_sorted_names() {
    let temp = tempfile::tempdir().expect("temp dir");
    let root = temp.path().to_path_buf();
    init_workspace(&root, false).expect("init workspace");
    let plans_dir = root.join(".mmm").join("plans");
    std::fs::write(plans_dir.join("beta.yaml"), "name: beta\n").expect("write");
    std::fs::write(plans_dir.join("alpha.yaml"), "name: alpha\n").expect("write");

    let config = Config::from_cwd(root.clone());
    let names = list_plans(&config).expect("list_plans should succeed");
    assert_eq!(names, ["alpha", "beta"]);
}

#[tokio::test]
async fn run_plan_via_library_completes_and_writes_task_log() {
    let temp = tempfile::tempdir().expect("temp dir");
    let root = temp.path().to_path_buf();
    init_workspace(&root, false).expect("init workspace");
    let plans_dir = root.join(".mmm").join("plans");
    std::fs::write(plans_dir.join("minimal.yaml"), MINIMAL_PLAN_YAML).expect("write plan");

    let config = Config::from_cwd(root.clone());
    let result = run_plan(&config, Some("minimal"))
        .await
        .expect("run_plan should succeed");

    assert_eq!(result.status, PlanStatus::Completed);

    let content_root = root.join(".mmm");
    let log_dir = plan_log_dir(&content_root, &result.plan_id, &result.instance_id);
    let tasks_log = log_dir.join("tasks.log");
    assert!(
        tasks_log.is_file(),
        "tasks.log should exist at {:?}",
        tasks_log
    );
}

#[tokio::test]
async fn run_plan_with_shell_exec_writes_traceable_task_log() {
    let temp = tempfile::tempdir().expect("temp dir");
    let root = temp.path().to_path_buf();
    init_workspace(&root, false).expect("init workspace");
    let plans_dir = root.join(".mmm").join("plans");
    std::fs::write(plans_dir.join("shell-demo.yaml"), SHELL_DEMO_PLAN_YAML).expect("write plan");

    let config = Config::from_cwd(root.clone());
    let result = run_plan(&config, Some("shell-demo"))
        .await
        .expect("run_plan should succeed");

    assert_eq!(result.status, PlanStatus::Completed);

    let content_root = root.join(".mmm");
    let log_dir = plan_log_dir(&content_root, &result.plan_id, &result.instance_id);
    let tasks_log = log_dir.join("tasks.log");
    assert!(
        tasks_log.is_file(),
        "tasks.log should exist at {:?}",
        tasks_log
    );

    let contents = std::fs::read_to_string(&tasks_log).expect("read tasks.log");
    let run_shell_completed = contents
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|entry| {
            entry.get("task_id").and_then(|v| v.as_str()) == Some("run-shell")
                && entry.get("event").and_then(|v| v.as_str()) == Some("Completed")
        });
    let entry =
        run_shell_completed.expect("tasks.log should contain Completed entry for run-shell");
    assert_eq!(
        entry.get("payload").and_then(|v| v.as_str()),
        Some("echo hello from shell"),
        "Completed entry should have payload = command"
    );
    let result_str = entry
        .get("result")
        .and_then(|v| v.as_str())
        .expect("result should be set");
    assert!(
        result_str.contains("exit_code=0"),
        "result should contain exit_code=0: {}",
        result_str
    );
}

const CONSOLE_LOG_FUNCTION_YAML: &str = r#"
name: console_log
description: "Emit a log line to console and return the message"
inputs:
  message: {}
steps:
  - name: log-to-console
    run: shell.exec
    with:
      command: "echo FUNCTION_LOG: {{ message }}"
    output: _out
  - name: return-message
    run: fn.return
    with:
      value: "{{ message }}"
"#;

const CONSOLE_LOG_PLAN_YAML: &str = r#"
name: console-log
goal: "Call console_log function (logs to console) and reply with its return value"
agents: []
imports:
  - from: .functions/console_log.yaml
    as: console_log
steps:
  - name: call-fn
    run: fn.call
    with:
      fn: console_log
      message: "Hello from plan"
    output: logged_message
  - name: run-shell
    run: shell.exec
    with:
      command: "echo Plan received: {{ logged_message }}"
    output: shell_result
  - name: done
    run: agent.reply
    with:
      payload: "{{ logged_message }}"
"#;

#[tokio::test]
async fn run_plan_with_user_function_completes_and_task_log_has_fn_call_and_shell() {
    let temp = tempfile::tempdir().expect("temp dir");
    let root = temp.path().to_path_buf();
    init_workspace(&root, false).expect("init workspace");
    let content_root = root.join(".mmm");
    let functions_dir = content_root.join(".functions");
    let plans_dir = content_root.join("plans");
    std::fs::create_dir_all(&functions_dir).expect("create .functions dir");
    std::fs::write(
        functions_dir.join("console_log.yaml"),
        CONSOLE_LOG_FUNCTION_YAML,
    )
    .expect("write function");
    std::fs::write(plans_dir.join("console-log.yaml"), CONSOLE_LOG_PLAN_YAML).expect("write plan");

    let config = Config::from_cwd(root.clone());
    let result = run_plan(&config, Some("console-log"))
        .await
        .expect("run_plan should succeed");

    assert_eq!(result.status, PlanStatus::Completed);

    let log_dir = plan_log_dir(&content_root, &result.plan_id, &result.instance_id);
    let tasks_log = log_dir.join("tasks.log");
    assert!(
        tasks_log.is_file(),
        "tasks.log should exist at {:?}",
        tasks_log
    );

    let contents = std::fs::read_to_string(&tasks_log).expect("read tasks.log");
    let entries: Vec<serde_json::Value> = contents
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();

    let call_fn_completed = entries.iter().find(|e| {
        e.get("task_id").and_then(|v| v.as_str()) == Some("call-fn")
            && e.get("event").and_then(|v| v.as_str()) == Some("Completed")
    });
    assert!(
        call_fn_completed.is_some(),
        "tasks.log should contain Completed entry for call-fn: {}",
        contents
    );

    let run_shell_completed = entries.iter().find(|e| {
        e.get("task_id").and_then(|v| v.as_str()) == Some("run-shell")
            && e.get("event").and_then(|v| v.as_str()) == Some("Completed")
    });
    let shell_entry =
        run_shell_completed.expect("tasks.log should contain Completed entry for run-shell");
    let payload = shell_entry
        .get("payload")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert!(
        payload.contains("Plan received:"),
        "run-shell Completed payload should contain 'Plan received:': {}",
        payload
    );
}

#[tokio::test]
async fn orchestrator_loop_list_returns_plan_names() {
    let temp = tempfile::tempdir().expect("temp dir");
    let root = temp.path().to_path_buf();
    init_workspace(&root, false).expect("init workspace");
    let plans_dir = root.join(".mmm").join("plans");
    std::fs::write(plans_dir.join("alpha.yaml"), "name: alpha\n").expect("write");
    std::fs::write(plans_dir.join("beta.yaml"), "name: beta\n").expect("write");

    let config = Config::from_cwd(root.clone());
    let (cmd_tx, cmd_rx) = mpsc::channel(32);
    let (result_tx, mut result_rx) = mpsc::channel(32);
    tokio::spawn(run_orchestrator_loop(config, cmd_rx, result_tx));

    cmd_tx.send(OrchestratorCmd::List).await.expect("send List");
    drop(cmd_tx);

    let response = result_rx.recv().await.expect("one response");
    match response {
        OrchestratorResponse::List(names) => assert_eq!(names, ["alpha", "beta"]),
        OrchestratorResponse::Error(e) => panic!("expected List, got Error: {}", e),
        _ => panic!("expected List, got {:?}", response),
    }
}

#[tokio::test]
async fn orchestrator_loop_run_returns_plan_result() {
    let temp = tempfile::tempdir().expect("temp dir");
    let root = temp.path().to_path_buf();
    init_workspace(&root, false).expect("init workspace");
    let plans_dir = root.join(".mmm").join("plans");
    std::fs::write(plans_dir.join("minimal.yaml"), MINIMAL_PLAN_YAML).expect("write plan");

    let config = Config::from_cwd(root.clone());
    let (cmd_tx, cmd_rx) = mpsc::channel(32);
    let (result_tx, mut result_rx) = mpsc::channel(32);
    tokio::spawn(run_orchestrator_loop(config, cmd_rx, result_tx));

    cmd_tx
        .send(OrchestratorCmd::Run {
            target: Some("minimal".to_string()),
        })
        .await
        .expect("send Run");
    drop(cmd_tx);

    let response = timeout(Duration::from_secs(15), result_rx.recv())
        .await
        .expect("timeout")
        .expect("one response");
    match response {
        OrchestratorResponse::Run(result) => assert_eq!(result.status, PlanStatus::Completed),
        OrchestratorResponse::Error(e) => panic!("expected Run(PlanResult), got Error: {}", e),
        _ => panic!("expected Run, got {:?}", response),
    }
}
