//! Integration tests: orchestrator spawns plan and receives PlanResult; PlanManager and plan_log_dir.
//! Section E: parse YAML plan, resolve, run via plan agent.

use indexmap::IndexMap;
use mmm_dsl::{
    CompiledBody, CompiledDefinition, CompiledPlanBody, ContextValue, DefinitionKind, FileLoader,
    LlmRunner, parse_str, resolve,
};
use mmm_runtime::{
    InstanceId, Orchestrator, PlanCmd, PlanId, PlanManager, PlanStatus, plan_log_dir,
};
use std::path::Path;
use std::sync::Arc;
use tokio::time::{Duration, timeout};

/// Mock LLM that returns a minimal valid agent YAML for Section U factory-style plan tests.
struct MockFactoryLlm;
#[async_trait::async_trait]
impl LlmRunner for MockFactoryLlm {
    async fn complete(
        &self,
        _system: Option<&str>,
        _user: &str,
        _options: Option<&mmm_dsl::LlmCompleteOptions>,
    ) -> Result<ContextValue, mmm_dsl::DslError> {
        let yaml = "name: test-agent\nrole: test\n";
        let mut m = IndexMap::new();
        m.insert(
            "type".to_string(),
            ContextValue::String("result".to_string()),
        );
        m.insert(
            "payload".to_string(),
            ContextValue::String(yaml.to_string()),
        );
        Ok(ContextValue::Map(m))
    }
}

fn empty_plan(name: &str, goal: &str) -> Arc<CompiledDefinition> {
    Arc::new(CompiledDefinition {
        kind: DefinitionKind::Plan,
        name: name.to_string(),
        body: CompiledBody::Plan(CompiledPlanBody {
            goal: Some(goal.to_string()),
            agents: vec![],
            agent_defs: IndexMap::new(),
            functions: IndexMap::new(),
            steps: vec![],
        }),
    })
}

#[tokio::test]
async fn orchestrator_registers_plan_and_receives_plan_result() {
    let mut orch = Orchestrator::new();
    let compiled = empty_plan("test-plan", "test goal");
    let instance_id = InstanceId::new();
    let (plan_id, handle) = orch.spawn_plan(compiled, instance_id.clone(), None, None, None, None);
    assert_eq!(handle.instance_id, instance_id);
    handle.send_cmd(PlanCmd::Start).await.unwrap();
    let result = timeout(Duration::from_secs(5), orch.join_next())
        .await
        .expect("timeout waiting for plan result")
        .expect("join_next should return Some");
    assert_eq!(result.plan_id, plan_id);
    assert_eq!(result.instance_id, instance_id);
    assert_eq!(result.status, PlanStatus::Completed);
}

#[tokio::test]
async fn plan_manager_start_plan_returns_instance_id() {
    let mut pm = PlanManager::new();
    let compiled = empty_plan("my-plan", "goal");
    let (instance_id, handle) = pm.start_plan(compiled, None);
    assert_eq!(handle.instance_id, instance_id);
    assert_eq!(handle.plan_id, PlanId::from_plan_name("my-plan"));
    handle.send_cmd(PlanCmd::Start).await.unwrap();
    let result = timeout(Duration::from_secs(5), pm.join_next())
        .await
        .expect("timeout")
        .expect("Some");
    assert_eq!(result.instance_id, instance_id);
    assert_eq!(result.status, PlanStatus::Completed);
}

#[tokio::test]
async fn plan_manager_start_plan_with_instance_uses_same_id() {
    let mut pm = PlanManager::new();
    let compiled = empty_plan("same-instance-plan", "goal");
    let existing = InstanceId::parse("resume-123").unwrap();
    let (instance_id, handle) = pm.start_plan_with_instance(compiled, existing.clone(), None);
    assert_eq!(instance_id, existing);
    assert_eq!(handle.instance_id, existing);
    handle.send_cmd(PlanCmd::Start).await.unwrap();
    let result = timeout(Duration::from_secs(5), pm.join_next())
        .await
        .expect("timeout")
        .expect("Some");
    assert_eq!(result.instance_id, existing);
}

const MINIMAL_PLAN_NO_IMPORTS: &str = r#"
name: minimal-integration
goal: "Receive, send, reply"
agents:
  - name: chat
  - name: pm
steps:
  - name: receive-input
    run: agent.receive
    from: chat
    output: user_input
  - name: send-to-pm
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

#[tokio::test]
async fn parse_yaml_plan_resolve_run_plan_agent_completes() {
    let raw = parse_str(MINIMAL_PLAN_NO_IMPORTS, None).expect("parse");
    let loader = FileLoader::new(Path::new("."));
    let compiled = resolve(raw, &loader).expect("resolve");
    assert_eq!(compiled.kind, DefinitionKind::Plan);
    assert_eq!(compiled.name, "minimal-integration");

    let mut pm = PlanManager::new();
    let (instance_id, handle) = pm.start_plan(Arc::new(compiled), None);
    handle.send_cmd(PlanCmd::Start).await.unwrap();
    let result = timeout(Duration::from_secs(10), pm.join_next())
        .await
        .expect("timeout")
        .expect("plan should complete");
    assert_eq!(result.status, PlanStatus::Completed);
    assert_eq!(result.instance_id, instance_id);
}

/// Two agents: pm sends to coder; coder (stub tool) replies; plan completes.
#[tokio::test]
async fn two_agents_pm_sends_to_coder_plan_completes() {
    use mmm_runtime::AgentSpawnSpec;

    let plan_yaml = r#"
name: two-agent
goal: "PM delegates to coder"
agents:
  - name: pm
  - name: coder
steps:
  - name: delegate
    run: agent.send
    with:
      to: coder
      payload: "Implement feature X"
    output: coder_result
  - name: done
    run: agent.reply
    with:
      payload: "{{ coder_result.payload }}"
"#;
    let raw = parse_str(plan_yaml, None).expect("parse");
    let loader = FileLoader::new(Path::new("."));
    let compiled = resolve(raw, &loader).expect("resolve");
    assert_eq!(compiled.name, "two-agent");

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
    let (instance_id, handle) = pm.start_plan(Arc::new(compiled), None);
    handle.send_cmd(PlanCmd::Start).await.unwrap();
    let result = timeout(Duration::from_secs(10), pm.join_next())
        .await
        .expect("timeout")
        .expect("plan should complete");
    assert_eq!(result.status, PlanStatus::Completed);
    assert_eq!(result.instance_id, instance_id);
}

/// Section Q: Plan with one pooled role (coder pool min: 2) runs and completes.
#[tokio::test]
async fn plan_with_pooled_role_completes() {
    let plan_yaml = r#"
name: pool-test
goal: "Send to coder pool"
agents:
  - name: pm
  - name: coder
    pool:
      min: 2
      max: 4
steps:
  - name: receive-input
    run: agent.receive
    from: chat
    output: user_input
  - name: send-to-coder
    run: agent.send
    with:
      to: coder
      payload: "{{ user_input.payload }}"
    output: coder_result
  - name: done
    run: agent.reply
    with:
      payload: "{{ coder_result.payload }}"
"#;
    let raw = parse_str(plan_yaml, None).expect("parse");
    let loader = FileLoader::new(Path::new("."));
    let compiled = resolve(raw, &loader).expect("resolve");
    assert_eq!(compiled.name, "pool-test");

    let mut pm = PlanManager::new();
    let (instance_id, handle) = pm.start_plan(Arc::new(compiled), None);
    handle.send_cmd(PlanCmd::Start).await.unwrap();
    let result = timeout(Duration::from_secs(10), pm.join_next())
        .await
        .expect("timeout")
        .expect("plan should complete");
    assert_eq!(result.status, PlanStatus::Completed);
    assert_eq!(result.instance_id, instance_id);
}

/// Section Q: Plan with send to multiple agents (to: [pm, coder]) completes.
#[tokio::test]
async fn plan_send_to_multiple_agents_completes() {
    let plan_yaml = r#"
name: multi-send-test
goal: "Send to both pm and coder"
agents:
  - name: pm
  - name: coder
steps:
  - name: receive-input
    run: agent.receive
    from: chat
    output: user_input
  - name: send-to-both
    run: agent.send
    with:
      to: [pm, coder]
      payload: "{{ user_input.payload }}"
    output: both_results
  - name: done
    run: agent.reply
    with:
      payload: "pm: {{ both_results.pm }}\ncoder: {{ both_results.coder }}"
"#;
    let raw = parse_str(plan_yaml, None).expect("parse");
    let loader = FileLoader::new(Path::new("."));
    let compiled = resolve(raw, &loader).expect("resolve");
    assert_eq!(compiled.name, "multi-send-test");

    let mut pm = PlanManager::new();
    let (instance_id, handle) = pm.start_plan(Arc::new(compiled), None);
    handle.send_cmd(PlanCmd::Start).await.unwrap();
    let result = timeout(Duration::from_secs(10), pm.join_next())
        .await
        .expect("timeout")
        .expect("plan should complete");
    assert_eq!(result.status, PlanStatus::Completed);
    assert_eq!(result.instance_id, instance_id);
}

#[tokio::test]
async fn plan_manager_stop_plan_by_instance_id_yields_stopped_result() {
    let mut pm = PlanManager::new();
    let compiled = empty_plan("stop-me", "goal");
    let (instance_id, _handle) = pm.start_plan(compiled, None);
    // Do not send Start so the plan is still idle; then Stop and reap.
    let stopped = pm.stop_plan(&instance_id).await;
    assert!(stopped.is_some(), "stop_plan should find the instance");
    let result = timeout(Duration::from_secs(5), pm.join_next())
        .await
        .expect("timeout")
        .expect("plan should finish after Stop");
    assert_eq!(result.instance_id, instance_id);
    assert_eq!(result.status, PlanStatus::Stopped);
}

#[test]
fn plan_log_dir_contains_instance_id_in_path() {
    let content_root = Path::new("/tmp/workspace");
    let plan_id = PlanId::from_plan_name("x");
    let instance_id = InstanceId::parse("inst-abc").unwrap();
    let dir = plan_log_dir(content_root, &plan_id, &instance_id);
    let s = dir.to_string_lossy();
    assert!(s.contains("plans"));
    assert!(s.contains(plan_id.as_ref()));
    assert!(s.contains(instance_id.as_ref()));
    assert!(s.ends_with("inst-abc") || s.contains("/inst-abc"));
}

/// Plan with fn.call (workspace.snapshot) then agent.reply; requires content_root so registry is built.
#[tokio::test]
async fn plan_with_fn_call_workspace_snapshot_completes() {
    let temp = tempfile::tempdir().expect("temp dir");
    let root = temp.path();
    mmm_workspace::init_workspace(root, false).expect("init");
    let content_root = root.join(".mmm");

    const PLAN_FN_CALL: &str = r#"
name: fn-call-test
goal: "Load workspace context and reply"
agents: []
steps:
  - name: load-context
    run: fn.call
    with:
      fn: workspace.snapshot
    output: workspace_context
  - name: done
    run: agent.reply
    with:
      payload: "snapshot loaded"
"#;
    let raw = parse_str(PLAN_FN_CALL, None).expect("parse");
    let loader = FileLoader::new(content_root.clone());
    let compiled = resolve(raw, &loader).expect("resolve");
    assert_eq!(compiled.name, "fn-call-test");

    let mut pm = PlanManager::new();
    let (instance_id, handle) = pm.start_plan(Arc::new(compiled), Some(content_root));
    handle.send_cmd(PlanCmd::Start).await.unwrap();
    let result = timeout(Duration::from_secs(10), pm.join_next())
        .await
        .expect("timeout")
        .expect("plan should complete");
    assert_eq!(result.status, PlanStatus::Completed);
    assert_eq!(result.instance_id, instance_id);
}

/// Section U: Factory-style plan (context.set -> snapshot -> prompt.merge -> llm.complete -> dsl.resolve -> workspace.write -> agent.reply) completes; mock LLM returns valid agent YAML; file is written.
#[tokio::test]
async fn factory_style_plan_completes_and_writes_file() {
    let temp = tempfile::tempdir().expect("temp dir");
    let root = temp.path();
    mmm_workspace::init_workspace(root, false).expect("init");
    let content_root = root.join(".mmm");

    const FACTORY_PLAN: &str = r#"
name: factory-demo-test
goal: "Factory pipeline with stub input"
agents: []
steps:
  - name: stub-input
    run: context.set
    with:
      user_request: "Create a minimal agent YAML with name: test-agent and role: test."
  - name: load-context
    run: fn.call
    with:
      fn: workspace.snapshot
    output: workspace_context
  - name: build-prompt
    run: prompt.merge
    with:
      system: "You produce valid YAML. Output only YAML."
      user: "Request: {{ user_request }}\n\nContext: {{ workspace_context }}"
    output: merged_prompt
  - name: generate-definition
    run: llm.complete
    with:
      prompt: "{{ merged_prompt }}"
    validate:
      - rule: payload_matches
        pattern: "^name:"
        desc: "Output must start with name:"
    output: llm_response
    on_failure:
      retry:
        max: 2
        inject: "Error: {{ error.message }}"
  - name: validate-definition
    run: fn.call
    with:
      fn: dsl.resolve
      source: "{{ llm_response.payload }}"
    output: resolved
  - name: write-file
    run: fn.call
    with:
      fn: workspace.write
      path: "{{ resolved.suggested_path }}"
      content: "{{ llm_response.payload }}"
    output: write_result
  - name: confirm
    run: agent.reply
    with:
      payload: "Created {{ resolved.kind }} '{{ resolved.name }}' at {{ write_result.path }}"
"#;

    let raw = parse_str(FACTORY_PLAN, None).expect("parse");
    let loader = FileLoader::new(content_root.clone());
    let compiled = resolve(raw, &loader).expect("resolve");
    assert_eq!(compiled.name, "factory-demo-test");

    let llm_runner: Arc<dyn LlmRunner> = Arc::new(MockFactoryLlm);
    let mut pm = PlanManager::new().with_llm_runner(Some(llm_runner));
    let (instance_id, handle) = pm.start_plan(Arc::new(compiled), Some(content_root.clone()));
    handle.send_cmd(PlanCmd::Start).await.unwrap();
    let result = timeout(Duration::from_secs(15), pm.join_next())
        .await
        .expect("timeout")
        .expect("plan should complete");
    assert_eq!(result.status, PlanStatus::Completed);
    assert_eq!(result.instance_id, instance_id);

    let written_path = content_root.join("agents/test-agent.yaml");
    assert!(
        written_path.is_file(),
        "agents/test-agent.yaml should exist under content_root"
    );
    let content = std::fs::read_to_string(&written_path).expect("read written file");
    assert!(content.contains("name: test-agent"));
    assert!(content.contains("role: test"));
}
