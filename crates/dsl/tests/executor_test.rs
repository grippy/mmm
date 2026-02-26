//! Tests for the DSL executor: 3-step sequence (receive, send, reply) with mock backend.

use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use indexmap::IndexMap;
use mmm_dsl::{
    AgentReceiveStep, AgentReplyStep, AgentSendStep, ContextValue, ExecutorBackend, ExecutorOutcome,
    FnCallStep, FunctionRegistry, Step, StepContext, StepExecutor, StepNode,
};
use std::sync::Arc;

struct MockBackend {
    receive_value: String,
    send_reply: String,
    reply_called: Arc<AtomicBool>,
    reply_payload: std::sync::Mutex<Option<String>>,
}

impl MockBackend {
    fn new(receive_value: &str, send_reply: &str) -> Self {
        MockBackend {
            receive_value: receive_value.to_string(),
            send_reply: send_reply.to_string(),
            reply_called: Arc::new(AtomicBool::new(false)),
            reply_payload: std::sync::Mutex::new(None),
        }
    }
}

#[async_trait]
impl ExecutorBackend for MockBackend {
    async fn send_to_role(&self, _role: &str, payload: String) -> Result<String, mmm_dsl::DslError> {
        Ok(format!("{}: {}", self.send_reply, payload))
    }

    async fn receive_from_role(
        &self,
        _from: Option<&str>,
    ) -> Result<String, mmm_dsl::DslError> {
        Ok(self.receive_value.clone())
    }

    fn reply(&self, payload: String) {
        self.reply_called.store(true, Ordering::SeqCst);
        let mut g = self.reply_payload.lock().unwrap();
        *g = Some(payload);
    }
}

fn step_node(name: &str, output: Option<&str>, inner: Step) -> StepNode {
    StepNode {
        name: Some(name.to_string()),
        depends_on: None,
        condition: None,
        output: output.map(String::from),
        on_failure: None,
        inner,
    }
}

#[tokio::test]
async fn executor_runs_three_step_sequence() {
    let backend = Arc::new(MockBackend::new("hello", "ack"));
    let ctx = StepContext::new();
    let mut executor = StepExecutor::new(ctx, backend.clone(), None);

    let steps = vec![
        step_node(
            "receive-input",
            Some("user_input"),
            Step::AgentReceive(AgentReceiveStep {
                from: Some("chat".to_string()),
            }),
        ),
        step_node(
            "send-to-pm",
            Some("pm_result"),
            Step::AgentSend(AgentSendStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "to".to_string(),
                        serde_yaml::Value::String("pm".to_string()),
                    );
                    m.insert(
                        "payload".to_string(),
                        serde_yaml::Value::String("{{ user_input.payload }}".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
        step_node(
            "done",
            None,
            Step::AgentReply(AgentReplyStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "payload".to_string(),
                        serde_yaml::Value::String("{{ pm_result.payload }}".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
    ];

    let outcome = executor.run(&steps, None, None).await.expect("run should succeed");
    match &outcome {
        ExecutorOutcome::Replied(v) => {
            let s = v.as_string();
            assert!(s.contains("ack: hello"), "expected ack: hello in {:?}", s);
        }
        _ => panic!("expected Replied, got {:?}", outcome),
    }
    assert!(backend.reply_called.load(Ordering::SeqCst));
    let payload = backend.reply_payload.lock().unwrap().clone();
    assert_eq!(payload.as_deref(), Some("ack: hello"));
}

/// Mock function registry that returns a fixed map for any call.
struct MockFnRegistry {
    result: ContextValue,
}

#[async_trait::async_trait]
impl FunctionRegistry for MockFnRegistry {
    async fn call(
        &self,
        _name: &str,
        _args: IndexMap<String, ContextValue>,
    ) -> Result<ContextValue, mmm_dsl::DslError> {
        Ok(self.result.clone())
    }
}

#[tokio::test]
async fn executor_runs_fn_call_step_and_stores_result_in_context() {
    let backend = Arc::new(MockBackend::new("ignored", "ignored"));
    let mut ctx = StepContext::new();
    ctx.set("goal", ContextValue::String("test goal".to_string()));

    let mut result_map = IndexMap::new();
    result_map.insert("agents".to_string(), ContextValue::String("[]".to_string()));
    result_map.insert("plans".to_string(), ContextValue::String("[]".to_string()));
    let fn_registry = Arc::new(MockFnRegistry {
        result: ContextValue::Map(result_map),
    });

    let mut executor = StepExecutor::new(ctx, backend.clone(), Some(fn_registry));

    let steps = vec![
        step_node(
            "load-context",
            Some("workspace_context"),
            Step::FnCall(FnCallStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "fn".to_string(),
                        serde_yaml::Value::String("workspace.snapshot".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
        step_node(
            "done",
            None,
            Step::AgentReply(AgentReplyStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "payload".to_string(),
                        serde_yaml::Value::String("{{ workspace_context.agents }}".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
    ];

    let outcome = executor.run(&steps, None, None).await.expect("run should succeed");
    match &outcome {
        ExecutorOutcome::Replied(v) => assert_eq!(v.as_string(), "[]"),
        _ => panic!("expected Replied, got {:?}", outcome),
    }

    // Context should have been updated by the fn.call step
    let ctx = &executor.ctx;
    let workspace_context = ctx.get(&["workspace_context"]);
    assert!(workspace_context.is_some());
    let v = workspace_context.unwrap();
    match v {
        ContextValue::Map(m) => {
            assert_eq!(m.get("agents").map(|x| x.as_string()), Some("[]".to_string()));
            assert_eq!(m.get("plans").map(|x| x.as_string()), Some("[]".to_string()));
        }
        _ => panic!("expected Map, got {:?}", v),
    }
}
