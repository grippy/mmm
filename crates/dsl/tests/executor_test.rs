//! Tests for the DSL executor: 3-step sequence (receive, send, reply) with mock backend.

use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use indexmap::IndexMap;
use mmm_dsl::{
    AgentReceiveStep, AgentReplyStep, AgentSendStep, CompiledBody, CompiledDefinition,
    CompiledFunctionBody, ContextSetStep, ContextValue, DefinitionKind, ExecutorBackend,
    ExecutorOutcome, FnCallStep, FnReturnStep, FunctionRegistry, LlmCompleteOptions,
    LlmCompleteStep, LlmRunner, LoopStep, McpCallRegistry, McpCallStep, PromptMergeStep,
    ScriptEngine, ScriptRunStep, ShellExecStep, ShellRunner, Step, StepContext, StepExecutor,
    StepNode, StepObserver,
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
    async fn send_to_role(
        &self,
        _role: &str,
        payload: String,
    ) -> Result<String, mmm_dsl::DslError> {
        Ok(format!("{}: {}", self.send_reply, payload))
    }

    async fn receive_from_role(&self, _from: Option<&str>) -> Result<String, mmm_dsl::DslError> {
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
    let mut executor = StepExecutor::new(ctx, backend.clone(), None, None, None, None, None, None);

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

    let outcome = executor
        .run(&steps, None, None)
        .await
        .expect("run should succeed");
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

/// Section Q: agent.send with to: [pm, coder] yields map with both role keys in context.
#[tokio::test]
async fn executor_agent_send_to_multiple_roles_returns_map() {
    struct MultiSendMockBackend {
        reply_called: Arc<AtomicBool>,
        reply_payload: std::sync::Mutex<Option<String>>,
    }
    #[async_trait::async_trait]
    impl ExecutorBackend for MultiSendMockBackend {
        async fn send_to_role(
            &self,
            role: &str,
            _payload: String,
        ) -> Result<String, mmm_dsl::DslError> {
            Ok(format!("reply-{}", role))
        }
        async fn receive_from_role(
            &self,
            _from: Option<&str>,
        ) -> Result<String, mmm_dsl::DslError> {
            Ok("user-msg".to_string())
        }
        fn reply(&self, payload: String) {
            self.reply_called.store(true, Ordering::SeqCst);
            let mut g = self.reply_payload.lock().unwrap();
            *g = Some(payload);
        }
    }
    let backend = Arc::new(MultiSendMockBackend {
        reply_called: Arc::new(AtomicBool::new(false)),
        reply_payload: std::sync::Mutex::new(None),
    });
    let ctx = StepContext::new();
    let mut executor = StepExecutor::new(ctx, backend.clone(), None, None, None, None, None, None);

    let steps = vec![
        step_node(
            "receive-input",
            Some("user_input"),
            Step::AgentReceive(AgentReceiveStep {
                from: Some("chat".to_string()),
            }),
        ),
        step_node(
            "send-to-both",
            Some("both_results"),
            Step::AgentSend(AgentSendStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "to".to_string(),
                        serde_yaml::Value::Sequence(vec![
                            serde_yaml::Value::String("pm".to_string()),
                            serde_yaml::Value::String("coder".to_string()),
                        ]),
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
                        serde_yaml::Value::String(
                            "pm: {{ both_results.pm }}\ncoder: {{ both_results.coder }}"
                                .to_string(),
                        ),
                    );
                    Some(m)
                },
            }),
        ),
    ];

    let outcome = executor
        .run(&steps, None, None)
        .await
        .expect("run should succeed");
    match &outcome {
        ExecutorOutcome::Replied(v) => {
            let s = v.as_string();
            assert!(s.contains("reply-pm"), "expected reply-pm in {:?}", s);
            assert!(s.contains("reply-coder"), "expected reply-coder in {:?}", s);
        }
        _ => panic!("expected Replied, got {:?}", outcome),
    }
    assert!(backend.reply_called.load(Ordering::SeqCst));
    let payload = backend.reply_payload.lock().unwrap().clone();
    assert_eq!(payload.as_deref(), Some("pm: reply-pm\ncoder: reply-coder"));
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

    let mut executor = StepExecutor::new(
        ctx,
        backend.clone(),
        Some(fn_registry),
        None,
        None,
        None,
        None,
        None,
    );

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

    let outcome = executor
        .run(&steps, None, None)
        .await
        .expect("run should succeed");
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
            assert_eq!(
                m.get("agents").map(|x| x.as_string()),
                Some("[]".to_string())
            );
            assert_eq!(
                m.get("plans").map(|x| x.as_string()),
                Some("[]".to_string())
            );
        }
        _ => panic!("expected Map, got {:?}", v),
    }
}

/// User-defined function: fn.call resolves to user_functions map, runs in child executor, returns fn.return value.
#[tokio::test]
async fn executor_fn_call_user_function_returns_value_in_context() {
    let backend = Arc::new(MockBackend::new("ignored", "ignored"));
    let ctx = StepContext::new();

    let user_func = Arc::new(CompiledDefinition {
        kind: DefinitionKind::Function,
        name: "my_helper".to_string(),
        body: CompiledBody::Function(CompiledFunctionBody {
            description: None,
            inputs: {
                let mut m = IndexMap::new();
                m.insert("x".to_string(), serde_yaml::Value::String("".to_string()));
                m
            },
            outputs: IndexMap::new(),
            steps: vec![step_node(
                "return",
                None,
                Step::FnReturn(FnReturnStep {
                    with: {
                        let mut m = IndexMap::new();
                        m.insert(
                            "value".to_string(),
                            serde_yaml::Value::String("{{ x }}-world".to_string()),
                        );
                        Some(m)
                    },
                }),
            )],
        }),
    });
    let mut user_functions = IndexMap::new();
    user_functions.insert("my_helper".to_string(), user_func);

    let mut executor = StepExecutor::new(
        ctx,
        backend.clone(),
        None,
        Some(user_functions),
        None,
        None,
        None,
        None,
    );

    let steps = vec![
        step_node(
            "call-helper",
            Some("my_result"),
            Step::FnCall(FnCallStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "fn".to_string(),
                        serde_yaml::Value::String("my_helper".to_string()),
                    );
                    m.insert(
                        "x".to_string(),
                        serde_yaml::Value::String("hello".to_string()),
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
                        serde_yaml::Value::String("{{ my_result }}".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
    ];

    let outcome = executor
        .run(&steps, None, None)
        .await
        .expect("run should succeed");
    match &outcome {
        ExecutorOutcome::Replied(v) => assert_eq!(v.as_string(), "hello-world"),
        _ => panic!("expected Replied(hello-world), got {:?}", outcome),
    }
    let got = executor.ctx.get(&["my_result"]);
    assert!(got.is_some());
    assert_eq!(got.unwrap().as_string(), "hello-world");
}

/// Built-in and user function in the same plan; both succeed.
#[tokio::test]
async fn executor_fn_call_builtin_and_user_function_both_succeed() {
    let backend = Arc::new(MockBackend::new("ignored", "ignored"));
    let mut ctx = StepContext::new();
    ctx.set("goal", ContextValue::String("test".to_string()));

    let builtin_result = {
        let mut m = IndexMap::new();
        m.insert("agents".to_string(), ContextValue::String("[]".to_string()));
        m.insert("plans".to_string(), ContextValue::String("[]".to_string()));
        ContextValue::Map(m)
    };
    let fn_registry = Arc::new(MockFnRegistry {
        result: builtin_result.clone(),
    });

    let user_func = Arc::new(CompiledDefinition {
        kind: DefinitionKind::Function,
        name: "add_one".to_string(),
        body: CompiledBody::Function(CompiledFunctionBody {
            description: None,
            inputs: IndexMap::new(),
            outputs: IndexMap::new(),
            steps: vec![step_node(
                "return",
                None,
                Step::FnReturn(FnReturnStep {
                    with: {
                        let mut m = IndexMap::new();
                        m.insert(
                            "value".to_string(),
                            serde_yaml::Value::String("42".to_string()),
                        );
                        Some(m)
                    },
                }),
            )],
        }),
    });
    let mut user_functions = IndexMap::new();
    user_functions.insert("add_one".to_string(), user_func);

    let mut executor = StepExecutor::new(
        ctx,
        backend.clone(),
        Some(fn_registry),
        Some(user_functions),
        None,
        None,
        None,
        None,
    );

    let steps = vec![
        step_node(
            "builtin",
            Some("snapshot"),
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
            "user-fn",
            Some("n"),
            Step::FnCall(FnCallStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "fn".to_string(),
                        serde_yaml::Value::String("add_one".to_string()),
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
                        serde_yaml::Value::String("{{ snapshot.agents }} {{ n }}".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
    ];

    let outcome = executor
        .run(&steps, None, None)
        .await
        .expect("run should succeed");
    match &outcome {
        ExecutorOutcome::Replied(v) => {
            assert_eq!(v.as_string(), "[] 42");
        }
        _ => panic!("expected Replied, got {:?}", outcome),
    }
}

/// Mock LLM runner that returns a fixed response map for plan-level llm.complete steps.
/// Optionally records the last options passed for tests.
struct MockLlmRunner {
    response_payload: String,
    pub last_options: std::sync::Mutex<Option<LlmCompleteOptions>>,
}

#[async_trait::async_trait]
impl LlmRunner for MockLlmRunner {
    async fn complete(
        &self,
        _system: Option<&str>,
        _user: &str,
        options: Option<&LlmCompleteOptions>,
    ) -> Result<ContextValue, mmm_dsl::DslError> {
        if let Some(o) = options {
            *self.last_options.lock().unwrap() = Some(o.clone());
        }
        let mut m = IndexMap::new();
        m.insert(
            "type".to_string(),
            ContextValue::String("result".to_string()),
        );
        m.insert(
            "payload".to_string(),
            ContextValue::String(self.response_payload.clone()),
        );
        Ok(ContextValue::Map(m))
    }
}

#[tokio::test]
async fn executor_runs_prompt_merge_llm_complete_reply_sequence() {
    let backend = Arc::new(MockBackend::new("unused", "unused"));
    let mut ctx = StepContext::new();
    ctx.set("with", {
        let mut m = IndexMap::new();
        m.insert(
            "system".to_string(),
            ContextValue::String("You are helpful.".to_string()),
        );
        m.insert(
            "user".to_string(),
            ContextValue::String("Hello".to_string()),
        );
        ContextValue::Map(m)
    });

    let llm_runner: Arc<dyn LlmRunner> = Arc::new(MockLlmRunner {
        response_payload: "mock completion".to_string(),
        last_options: std::sync::Mutex::new(None),
    });
    let mut executor =
        StepExecutor::new(ctx, backend, None, None, Some(llm_runner), None, None, None);

    let steps = vec![
        step_node(
            "build-prompt",
            Some("merged_prompt"),
            Step::PromptMerge(PromptMergeStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "system".to_string(),
                        serde_yaml::Value::String("You are helpful.".to_string()),
                    );
                    m.insert(
                        "user".to_string(),
                        serde_yaml::Value::String("Hello".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
        step_node(
            "call-llm",
            Some("llm_response"),
            Step::LlmComplete(LlmCompleteStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "prompt".to_string(),
                        serde_yaml::Value::String("{{ merged_prompt }}".to_string()),
                    );
                    Some(m)
                },
                validate: None,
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
                        serde_yaml::Value::String("{{ llm_response.payload }}".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
    ];

    let outcome = executor
        .run(&steps, None, None)
        .await
        .expect("run should succeed");
    match &outcome {
        ExecutorOutcome::Replied(v) => assert_eq!(v.as_string(), "mock completion"),
        _ => panic!("expected Replied, got {:?}", outcome),
    }
    assert_eq!(
        executor.ctx.get(&["merged_prompt"]).map(|v| v.as_string()),
        Some("System:\nYou are helpful.\n\nUser:\nHello".to_string())
    );
    assert_eq!(
        executor
            .ctx
            .get(&["llm_response", "payload"])
            .map(|v| v.as_string()),
        Some("mock completion".to_string())
    );
}

#[tokio::test]
async fn executor_llm_complete_forwards_provider_and_model_options() {
    let backend = Arc::new(MockBackend::new("ignored", "ignored"));
    let ctx = StepContext::new();
    let mock = Arc::new(MockLlmRunner {
        response_payload: "ok".to_string(),
        last_options: std::sync::Mutex::new(None),
    });
    let runner: Arc<dyn LlmRunner> = mock.clone();
    let mut executor = StepExecutor::new(ctx, backend, None, None, Some(runner), None, None, None);

    let steps = vec![
        step_node(
            "call-llm",
            Some("llm_response"),
            Step::LlmComplete(LlmCompleteStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "prompt".to_string(),
                        serde_yaml::Value::String("hello".to_string()),
                    );
                    m.insert(
                        "provider".to_string(),
                        serde_yaml::Value::String("openai".to_string()),
                    );
                    m.insert(
                        "model".to_string(),
                        serde_yaml::Value::String("gpt-4".to_string()),
                    );
                    Some(m)
                },
                validate: None,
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
                        serde_yaml::Value::String("{{ llm_response.payload }}".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
    ];

    let _ = executor
        .run(&steps, None, None)
        .await
        .expect("run should succeed");
    let options = mock
        .last_options
        .lock()
        .unwrap()
        .clone()
        .expect("options should be set");
    assert_eq!(options.provider.as_deref(), Some("openai"));
    assert_eq!(options.model.as_deref(), Some("gpt-4"));
}

#[tokio::test]
async fn executor_script_run_puts_result_in_context() {
    let backend = Arc::new(MockBackend::new("ignored", "ignored"));
    let mut ctx = StepContext::new();
    ctx.set("x", ContextValue::Num(10.0));
    ctx.set("y", ContextValue::Num(2.0));
    let script_engine = Some(ScriptEngine::new());
    let mut executor = StepExecutor::new(
        ctx,
        backend.clone(),
        None,
        None,
        None,
        script_engine,
        None,
        None,
    );

    let steps = vec![
        step_node(
            "compute-sum",
            Some("sum"),
            Step::ScriptRun(ScriptRunStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "lang".to_string(),
                        serde_yaml::Value::String("rhai".to_string()),
                    );
                    m.insert(
                        "source".to_string(),
                        serde_yaml::Value::String("x + y".to_string()),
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
                        serde_yaml::Value::String("{{ sum }}".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
    ];

    let outcome = executor
        .run(&steps, None, None)
        .await
        .expect("run should succeed");
    match &outcome {
        ExecutorOutcome::Replied(v) => {
            let s = v.as_string();
            assert!(s.contains("12"), "expected 12 in {:?}", s);
        }
        _ => panic!("expected Replied, got {:?}", outcome),
    }
}

#[tokio::test]
async fn validator_script_rejects_payload_containing_unwrap() {
    let backend = Arc::new(MockBackend::new("ignored", "ignored"));
    let ctx = StepContext::new();
    let script_engine = Some(ScriptEngine::new());
    let llm_runner = Arc::new(MockLlmRunner {
        response_payload: "here is code: unwrap()".to_string(),
        last_options: std::sync::Mutex::new(None),
    });
    let mut executor = StepExecutor::new(
        ctx,
        backend.clone(),
        None,
        None,
        Some(llm_runner),
        script_engine,
        None,
        None,
    );

    let steps = vec![
        step_node(
            "call-llm",
            Some("llm_response"),
            Step::LlmComplete(LlmCompleteStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "prompt".to_string(),
                        serde_yaml::Value::String("test".to_string()),
                    );
                    Some(m)
                },
                validate: Some(vec![mmm_dsl::ValidatorRule::Script {
                    rule: "script".to_string(),
                    lang: Some("rhai".to_string()),
                    source: Some("!llm_response.payload.contains(\"unwrap()\")".to_string()),
                }]),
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
                        serde_yaml::Value::String("{{ llm_response.payload }}".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
    ];

    let result = executor.run(&steps, None, None).await;
    assert!(
        result.is_err(),
        "expected validation to fail, got {:?}",
        result
    );
}

#[tokio::test]
async fn executor_context_set_then_next_step_sees_value() {
    let backend = Arc::new(MockBackend::new("ignored", "ignored"));
    let ctx = StepContext::new();
    let mut executor = StepExecutor::new(ctx, backend.clone(), None, None, None, None, None, None);

    let steps = vec![
        step_node(
            "set-foo",
            None,
            Step::ContextSet(ContextSetStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "key".to_string(),
                        serde_yaml::Value::String("foo".to_string()),
                    );
                    m.insert(
                        "value".to_string(),
                        serde_yaml::Value::String("bar".to_string()),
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
                        serde_yaml::Value::String("{{ foo }}".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
    ];

    let outcome = executor
        .run(&steps, None, None)
        .await
        .expect("run should succeed");
    match &outcome {
        ExecutorOutcome::Replied(v) => assert_eq!(v.as_string(), "bar"),
        _ => panic!("expected Replied, got {:?}", outcome),
    }
}

#[tokio::test]
async fn executor_loop_with_break_completes() {
    let backend = Arc::new(MockBackend::new("ignored", "ignored"));
    let mut ctx = StepContext::new();
    ctx.set("counter", ContextValue::Num(0.0));
    let script_engine = Some(ScriptEngine::new());
    let mut executor = StepExecutor::new(
        ctx,
        backend.clone(),
        None,
        None,
        None,
        script_engine,
        None,
        None,
    );

    let inner_steps = vec![
        step_node(
            "inc",
            Some("counter"),
            Step::ScriptRun(ScriptRunStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "lang".to_string(),
                        serde_yaml::Value::String("rhai".to_string()),
                    );
                    m.insert(
                        "source".to_string(),
                        serde_yaml::Value::String("counter + 1".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
        step_node("maybe-break", None, Step::LoopBreak),
    ];

    let steps = vec![
        step_node(
            "loop",
            Some("loop_result"),
            Step::Loop(LoopStep {
                max: Some(5),
                break_if: Some(mmm_dsl::TemplateExpr {
                    raw: "{{ counter >= 1 }}".to_string(),
                    parts: mmm_dsl::TemplateExpr::compile_parts("{{ counter >= 1 }}"),
                }),
                on_exhausted: None,
                steps: Some(inner_steps),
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
                        serde_yaml::Value::String("done".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
    ];

    let outcome = executor
        .run(&steps, None, None)
        .await
        .expect("run should succeed");
    match &outcome {
        ExecutorOutcome::Replied(v) => assert_eq!(v.as_string(), "done"),
        _ => panic!("expected Replied, got {:?}", outcome),
    }
}

#[tokio::test]
async fn executor_fn_return_returns_rendered_value() {
    let backend = Arc::new(MockBackend::new("", ""));
    let mut ctx = StepContext::new();
    ctx.set("x", ContextValue::String("returned_foo".to_string()));
    let mut executor = StepExecutor::new(ctx, backend, None, None, None, None, None, None);
    let steps = vec![step_node(
        "return",
        None,
        Step::FnReturn(FnReturnStep {
            with: {
                let mut m = IndexMap::new();
                m.insert(
                    "value".to_string(),
                    serde_yaml::Value::String("{{ x }}".to_string()),
                );
                Some(m)
            },
        }),
    )];
    let outcome = executor
        .run(&steps, None, None)
        .await
        .expect("run should succeed");
    match &outcome {
        ExecutorOutcome::Replied(v) => assert_eq!(v.as_string(), "returned_foo"),
        _ => panic!("expected Replied with value, got {:?}", outcome),
    }
}

struct MockShellRunner {
    stdout: String,
    stderr: String,
    exit_code: i32,
}

#[async_trait]
impl ShellRunner for MockShellRunner {
    async fn run(
        &self,
        _command: &str,
        _working_dir: Option<&str>,
        _stdin: Option<&str>,
    ) -> Result<(String, String, i32), mmm_dsl::DslError> {
        Ok((self.stdout.clone(), self.stderr.clone(), self.exit_code))
    }
}

#[tokio::test]
async fn executor_shell_exec_binds_stdout_stderr_exit_code() {
    let backend = Arc::new(MockBackend::new("", ""));
    let ctx = StepContext::new();
    let shell_runner = Arc::new(MockShellRunner {
        stdout: "hello from shell".to_string(),
        stderr: "warn".to_string(),
        exit_code: 0,
    });
    let mut executor = StepExecutor::new(
        ctx,
        backend.clone(),
        None,
        None,
        None,
        None,
        Some(shell_runner),
        None,
    );
    let steps = vec![
        step_node(
            "run-shell",
            Some("shell_result"),
            Step::ShellExec(ShellExecStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "command".to_string(),
                        serde_yaml::Value::String("echo hello".to_string()),
                    );
                    Some(m)
                },
                pipe: None,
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
                        serde_yaml::Value::String("{{ shell_result.stdout }}".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
    ];
    let outcome = executor
        .run(&steps, None, None)
        .await
        .expect("run should succeed");
    match &outcome {
        ExecutorOutcome::Replied(v) => assert_eq!(v.as_string(), "hello from shell"),
        _ => panic!("expected Replied with stdout, got {:?}", outcome),
    }
    let bound = executor
        .ctx
        .get(&["shell_result"])
        .expect("shell_result should be set");
    let m = match bound {
        ContextValue::Map(m) => m,
        _ => panic!("expected Map"),
    };
    assert_eq!(
        m.get("stdout").map(|v| v.as_string()),
        Some("hello from shell".to_string())
    );
    assert_eq!(
        m.get("stderr").map(|v| v.as_string()),
        Some("warn".to_string())
    );
    match m.get("exit_code") {
        Some(ContextValue::Num(n)) => assert_eq!(*n, 0.0),
        _ => panic!("expected exit_code 0"),
    }
}

#[tokio::test]
async fn executor_shell_exec_pipe_into_binds_stderr_to_context_var() {
    let backend = Arc::new(MockBackend::new("", ""));
    let ctx = StepContext::new();
    let shell_runner = Arc::new(MockShellRunner {
        stdout: "out".to_string(),
        stderr: "stderr content".to_string(),
        exit_code: 0,
    });
    let mut executor = StepExecutor::new(
        ctx,
        backend.clone(),
        None,
        None,
        None,
        None,
        Some(shell_runner),
        None,
    );
    let pipe_target: serde_yaml::Value = serde_yaml::from_str("{ into: err }").unwrap();
    let mut pipe = IndexMap::new();
    pipe.insert("stderr".to_string(), vec![pipe_target]);
    let steps = vec![
        step_node(
            "run-shell",
            Some("shell_result"),
            Step::ShellExec(ShellExecStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "command".to_string(),
                        serde_yaml::Value::String("echo test".to_string()),
                    );
                    Some(m)
                },
                pipe: Some(pipe),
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
                        serde_yaml::Value::String("{{ err }}".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
    ];
    let outcome = executor
        .run(&steps, None, None)
        .await
        .expect("run should succeed");
    match &outcome {
        ExecutorOutcome::Replied(v) => assert_eq!(v.as_string(), "stderr content"),
        _ => panic!(
            "expected Replied with pipe-captured stderr, got {:?}",
            outcome
        ),
    }
    let bound = executor
        .ctx
        .get(&["err"])
        .expect("err should be set from pipe.into");
    assert_eq!(bound.as_string(), "stderr content");
    let result = executor
        .ctx
        .get(&["shell_result"])
        .expect("shell_result should be set");
    let m = match result {
        ContextValue::Map(m) => m,
        _ => panic!("expected Map"),
    };
    assert_eq!(
        m.get("stdout").map(|v| v.as_string()),
        Some("out".to_string())
    );
    assert_eq!(
        m.get("stderr").map(|v| v.as_string()),
        Some("stderr content".to_string())
    );
    match m.get("exit_code") {
        Some(ContextValue::Num(n)) => assert_eq!(*n, 0.0),
        _ => panic!("expected exit_code 0"),
    }
}

/// Records the last Completed step_event call that had payload/result (e.g. shell.exec).
struct RecordingObserver {
    last_completed_id: std::sync::Mutex<Option<String>>,
    last_payload: std::sync::Mutex<Option<String>>,
    last_result: std::sync::Mutex<Option<String>>,
}

impl RecordingObserver {
    fn new() -> Self {
        Self {
            last_completed_id: std::sync::Mutex::new(None),
            last_payload: std::sync::Mutex::new(None),
            last_result: std::sync::Mutex::new(None),
        }
    }
}

impl StepObserver for RecordingObserver {
    fn step_event(
        &self,
        step_id: &str,
        event: &str,
        _role: Option<&str>,
        payload: Option<&str>,
        result: Option<&str>,
        _reason: Option<&str>,
    ) {
        if event == "Completed" && (payload.is_some() || result.is_some()) {
            *self.last_completed_id.lock().unwrap() = Some(step_id.to_string());
            *self.last_payload.lock().unwrap() = payload.map(String::from);
            *self.last_result.lock().unwrap() = result.map(String::from);
        }
    }
}

#[tokio::test]
async fn executor_shell_exec_logs_command_and_result_to_observer() {
    let backend = Arc::new(MockBackend::new("", ""));
    let ctx = StepContext::new();
    let shell_runner = Arc::new(MockShellRunner {
        stdout: "hello".to_string(),
        stderr: "".to_string(),
        exit_code: 0,
    });
    let observer = Arc::new(RecordingObserver::new());
    let mut executor = StepExecutor::new(
        ctx,
        backend.clone(),
        None,
        None,
        None,
        None,
        Some(shell_runner),
        None,
    );
    let steps = vec![
        step_node(
            "run-shell",
            Some("shell_result"),
            Step::ShellExec(ShellExecStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "command".to_string(),
                        serde_yaml::Value::String("echo hello".to_string()),
                    );
                    Some(m)
                },
                pipe: None,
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
                        serde_yaml::Value::String("ok".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
    ];
    let _ = executor
        .run(&steps, None, Some(observer.as_ref()))
        .await
        .expect("run should succeed");
    assert_eq!(
        *observer.last_completed_id.lock().unwrap(),
        Some("run-shell".to_string())
    );
    assert_eq!(
        *observer.last_payload.lock().unwrap(),
        Some("echo hello".to_string())
    );
    let result = observer
        .last_result
        .lock()
        .unwrap()
        .clone()
        .expect("result should be set");
    assert!(
        result.contains("exit_code=0"),
        "result should contain exit_code=0: {}",
        result
    );
    assert!(
        result.contains("stdout_len=5"),
        "result should contain stdout_len=5: {}",
        result
    );
}

struct MockMcpRegistry {
    result: ContextValue,
}

#[async_trait]
impl McpCallRegistry for MockMcpRegistry {
    async fn call(
        &self,
        _tool: &str,
        _args: IndexMap<String, ContextValue>,
    ) -> Result<ContextValue, mmm_dsl::DslError> {
        Ok(self.result.clone())
    }
}

#[tokio::test]
async fn executor_mcp_call_binds_result() {
    let backend = Arc::new(MockBackend::new("", ""));
    let ctx = StepContext::new();
    let mcp_registry = Arc::new(MockMcpRegistry {
        result: ContextValue::String("stub content".to_string()),
    });
    let mut executor = StepExecutor::new(
        ctx,
        backend.clone(),
        None,
        None,
        None,
        None,
        None,
        Some(mcp_registry),
    );
    let steps = vec![
        step_node(
            "mcp-read",
            Some("mcp_result"),
            Step::McpCall(McpCallStep {
                with: {
                    let mut m = IndexMap::new();
                    m.insert(
                        "tool".to_string(),
                        serde_yaml::Value::String("read_file".to_string()),
                    );
                    m.insert(
                        "path".to_string(),
                        serde_yaml::Value::String("/tmp/x".to_string()),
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
                        serde_yaml::Value::String("{{ mcp_result }}".to_string()),
                    );
                    Some(m)
                },
            }),
        ),
    ];
    let outcome = executor
        .run(&steps, None, None)
        .await
        .expect("run should succeed");
    match &outcome {
        ExecutorOutcome::Replied(v) => assert_eq!(v.as_string(), "stub content"),
        _ => panic!("expected Replied with mcp result, got {:?}", outcome),
    }
}
