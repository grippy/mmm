//! Tests for the agent loop: one message + stub tool, reply payload and correlation_id.

use std::sync::Arc;

use mmm_agent::{run_agent_loop, AgentLoopConfig, StubConstant, StubEcho};
use mmm_runtime::{AgentId, Message, MessageKind, PlanId, Tool};
use tokio::sync::mpsc;

#[tokio::test]
async fn agent_loop_with_stub_constant_sends_reply_with_expected_payload() {
    let plan_id = PlanId::from_plan_name("test");
    let agent_id = AgentId::new(plan_id, "test-agent", 1);

    let (inbox_tx, inbox_rx) = mpsc::channel(4);
    let (reply_tx, mut reply_rx) = mpsc::channel(4);

    let config = AgentLoopConfig {
        agent_id: agent_id.clone(),
        inbox: inbox_rx,
        reply_tx,
        system_prompt: None,
        user_prompt: "{{ payload }}".to_string(),
        tools: vec![Arc::new(StubConstant("ok".to_string()))],
        goal: None,
        tool_names: None,
    };

    let msg = Message::new(agent_id.clone(), MessageKind::Task, "hello");
    let request_msg_id = msg.id;

    tokio::spawn(run_agent_loop(config));
    inbox_tx.send(msg).await.unwrap();
    drop(inbox_tx);

    let reply = reply_rx.recv().await.expect("one reply");
    assert_eq!(reply.payload, "ok");
    assert_eq!(reply.kind, MessageKind::Result);
    assert_eq!(reply.correlation_id, Some(request_msg_id));
    assert_eq!(reply.from.to_string(), agent_id.to_string());
}

#[tokio::test]
async fn agent_loop_with_stub_echo_returns_echoed_payload() {
    let plan_id = PlanId::from_plan_name("test");
    let agent_id = AgentId::new(plan_id, "echo-agent", 1);

    let (inbox_tx, inbox_rx) = mpsc::channel(4);
    let (reply_tx, mut reply_rx) = mpsc::channel(4);

    let config = AgentLoopConfig {
        agent_id: agent_id.clone(),
        inbox: inbox_rx,
        reply_tx,
        system_prompt: None,
        user_prompt: "{{ payload }}".to_string(),
        tools: vec![Arc::new(StubEcho)],
        goal: None,
        tool_names: None,
    };

    let msg = Message::new(agent_id.clone(), MessageKind::Task, "task payload");

    tokio::spawn(run_agent_loop(config));
    inbox_tx.send(msg).await.unwrap();
    drop(inbox_tx);

    let reply = reply_rx.recv().await.expect("one reply");
    assert_eq!(reply.payload, "ack: task payload");
    assert_eq!(reply.kind, MessageKind::Result);
}

/// With two tools and tool_names, messages without a "name:" prefix use the first tool.
#[tokio::test]
async fn agent_loop_with_two_tools_uses_first_tool_when_no_prefix() {
    let plan_id = PlanId::from_plan_name("test");
    let agent_id = AgentId::new(plan_id, "multi", 1);

    let (inbox_tx, inbox_rx) = mpsc::channel(4);
    let (reply_tx, mut reply_rx) = mpsc::channel(4);

    let tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(StubConstant("from-llm".to_string())),
        Arc::new(StubEcho),
    ];
    let tool_names = Some(vec!["llm".to_string(), "echo".to_string()]);
    let config = AgentLoopConfig {
        agent_id: agent_id.clone(),
        inbox: inbox_rx,
        reply_tx,
        system_prompt: None,
        user_prompt: "{{ payload }}".to_string(),
        tools,
        goal: None,
        tool_names,
    };

    tokio::spawn(run_agent_loop(config));

    inbox_tx
        .send(Message::new(agent_id.clone(), MessageKind::Task, "hello"))
        .await
        .unwrap();
    drop(inbox_tx);

    let reply = reply_rx.recv().await.expect("one reply");
    assert_eq!(reply.payload, "from-llm", "no prefix uses first tool");
    assert_eq!(reply.kind, MessageKind::Result);
}
