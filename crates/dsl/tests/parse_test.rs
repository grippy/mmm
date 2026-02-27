//! Tests for parsing minimal plan and agent YAML.

use mmm_dsl::{DefinitionKind, Step, parse_str};

const MINIMAL_PLAN: &str = r#"
name: my-plan
goal: "Implement the feature"
agents:
  - name: pm
    uses: agents/pm.yaml
  - name: coder
    uses: agents/coder.yaml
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

#[test]
fn parse_minimal_plan_yaml() {
    let raw = parse_str(MINIMAL_PLAN, None).expect("parse should succeed");
    assert_eq!(raw.kind, DefinitionKind::Plan);
    assert_eq!(raw.name, "my-plan");
    assert!(raw.imports.is_empty());
    let body = match &raw.body {
        mmm_dsl::DefinitionBody::Plan(p) => p,
        _ => panic!("expected Plan body"),
    };
    assert_eq!(body.goal.as_deref(), Some("Implement the feature"));
    assert_eq!(body.agents.as_ref().map(|a| a.len()), Some(2));
    let steps = body.steps.as_ref().expect("steps");
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[0].name.as_deref(), Some("receive-input"));
    assert!(matches!(steps[0].inner, Step::AgentReceive(_)));
    assert_eq!(steps[1].name.as_deref(), Some("plan-tasks"));
    assert!(matches!(steps[1].inner, Step::AgentSend(_)));
    assert_eq!(steps[2].name.as_deref(), Some("done"));
    assert!(matches!(steps[2].inner, Step::AgentReply(_)));
}

/// Agent with tools: { llm: {}, shell: {} } parses and preserves tools for Section G.
const AGENT_WITH_TOOLS: &str = r#"
name: coder
role: coder
tools:
  llm: {}
  shell: {}
"#;

#[test]
fn parse_agent_with_llm_and_shell_tools() {
    let raw = parse_str(AGENT_WITH_TOOLS, None).expect("parse should succeed");
    assert_eq!(raw.kind, DefinitionKind::Agent);
    let body = match &raw.body {
        mmm_dsl::DefinitionBody::Agent(a) => a,
        _ => panic!("expected Agent body"),
    };
    let tools = body.tools.as_ref().expect("tools should be present");
    assert!(tools.contains_key("llm"), "tools should contain llm");
    assert!(tools.contains_key("shell"), "tools should contain shell");
}
