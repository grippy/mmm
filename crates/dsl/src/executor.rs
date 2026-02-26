//! Async step executor for compiled plan steps (DAG order).
//! See specs/dsl-spec.md and specs/mvp-backend.md Section E/L/M.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use indexmap::IndexMap;

use crate::ast::{
    AgentReceiveStep, AgentReplyStep, AgentSendStep, FnCallStep, LlmCompleteStep,
    PromptMergeStep, Step, StepNode, TemplateExpr, ValidatorRule,
};
use crate::context::{ContextValue, StepContext};
use crate::error::DslError;

/// Runner for plan-level LLM completion (e.g. llm.complete step).
/// Implemented by the runtime/mmm using tools-llm; dsl does not depend on tools-llm.
#[async_trait]
pub trait LlmRunner: Send + Sync {
    /// Runs the LLM with optional system prompt and user prompt. Returns a context-friendly response (e.g. map with type, payload).
    async fn complete(
        &self,
        system: Option<&str>,
        user: &str,
    ) -> Result<ContextValue, DslError>;
}

/// Registry for built-in functions callable via fn.call steps (e.g. workspace.snapshot, dsl.resolve).
/// Implemented by the runtime and passed into the executor.
#[async_trait]
pub trait FunctionRegistry: Send + Sync {
    /// Invoke a function by name with template-rendered args. Returns the result to store in context.
    async fn call(
        &self,
        name: &str,
        args: IndexMap<String, ContextValue>,
    ) -> Result<ContextValue, DslError>;
}

/// Backend for executor I/O: send to agent, receive from agent, reply.
/// Implemented by the runtime (plan agent) so that the dsl crate does not depend on runtime types.
#[async_trait]
pub trait ExecutorBackend: Send + Sync {
    /// Sends a message to the given role and returns the reply payload.
    async fn send_to_role(&self, role: &str, payload: String) -> Result<String, DslError>;

    /// Receives a message from the given role (or any if from is None). Returns payload.
    async fn receive_from_role(&self, from: Option<&str>) -> Result<String, DslError>;

    /// Sends the plan reply (final result). Called by agent.reply step.
    fn reply(&self, payload: String);
}

/// Outcome of running the executor to completion.
#[derive(Debug)]
pub enum ExecutorOutcome {
    Replied(ContextValue),
    Aborted(String),
    Failed(DslError),
}

/// Outcome of running a single step.
#[derive(Debug)]
pub enum StepOutcome {
    Continue,
    Reply(ContextValue),
}

/// Observer for step lifecycle events (Section H: task log). Called by the executor
/// at Delegated, Running, Completed, Failed. Role is the agent role involved (e.g. "to" for agent.send).
pub trait StepObserver: Send + Sync {
    fn step_event(&self, step_id: &str, event: &str, role: Option<&str>);
}

/// Builds dependency map from steps: step_id -> list of step ids it depends on.
/// Step id is step.name or index as string. Requires all steps to have names for plan execution.
pub fn build_dag(steps: &[StepNode]) -> Result<HashMap<String, Vec<String>>, DslError> {
    let mut deps: HashMap<String, Vec<String>> = HashMap::new();
    for (i, step) in steps.iter().enumerate() {
        let id = step
            .name
            .as_deref()
            .map(String::from)
            .unwrap_or_else(|| i.to_string());
        let dep_list = step.depends_on.clone().unwrap_or_default();
        deps.insert(id, dep_list);
    }
    Ok(deps)
}

/// Returns step ids that are ready: state is Created and all dependencies are Completed.
pub(crate) fn ready_set(
    steps: &[StepNode],
    deps: &HashMap<String, Vec<String>>,
    states: &HashMap<String, StepState>,
) -> Vec<String> {
    let mut ready = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        let id = step
            .name
            .as_deref()
            .map(String::from)
            .unwrap_or_else(|| i.to_string());
        let state = states.get(&id).copied().unwrap_or(StepState::Created);
        if state != StepState::Created {
            continue;
        }
        let dep_list = deps.get(&id).map(|v| v.as_slice()).unwrap_or(&[]);
        let all_deps_done = dep_list.iter().all(|d| {
            states
                .get(d)
                .map(|s| *s == StepState::Completed)
                .unwrap_or(false)
        });
        if all_deps_done {
            ready.push(id);
        }
    }
    ready
}

/// Step state for DAG execution and resume (Section H).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Created,
    Completed,
}

/// Async step executor: runs steps in DAG order using a backend for agent I/O.
pub struct StepExecutor {
    pub ctx: StepContext,
    backend: Arc<dyn ExecutorBackend>,
    fn_registry: Option<Arc<dyn FunctionRegistry>>,
    llm_runner: Option<Arc<dyn LlmRunner>>,
}

impl StepExecutor {
    /// Creates an executor with the given context and backend.
    /// If `fn_registry` is provided, fn.call steps will invoke it; otherwise they error.
    /// If `llm_runner` is provided, llm.complete steps will invoke it; otherwise they error.
    pub fn new(
        ctx: StepContext,
        backend: Arc<dyn ExecutorBackend>,
        fn_registry: Option<Arc<dyn FunctionRegistry>>,
        llm_runner: Option<Arc<dyn LlmRunner>>,
    ) -> Self {
        StepExecutor {
            ctx,
            backend,
            fn_registry,
            llm_runner,
        }
    }

    /// Runs all steps in DAG order (ready set). Returns when agent.reply is reached or an error.
    /// If `initial_states` is provided (e.g. from replay), steps already Completed are skipped (resume).
    /// If `observer` is provided, lifecycle events (Delegated, Running, Completed, Failed) are reported.
    pub async fn run(
        &mut self,
        steps: &[StepNode],
        initial_states: Option<HashMap<String, StepState>>,
        observer: Option<&dyn StepObserver>,
    ) -> Result<ExecutorOutcome, DslError> {
        if steps.is_empty() {
            return Ok(ExecutorOutcome::Failed(DslError::Executor(
                "no steps to run".to_string(),
            )));
        }
        let deps = build_dag(steps)?;
        let mut states: HashMap<String, StepState> = if let Some(initial) = initial_states {
            let mut m = HashMap::new();
            for (i, step) in steps.iter().enumerate() {
                let id = step
                    .name
                    .as_deref()
                    .map(String::from)
                    .unwrap_or_else(|| i.to_string());
                let state = *initial.get(&id).unwrap_or(&StepState::Created);
                m.insert(id, state);
            }
            m
        } else {
            let mut m = HashMap::new();
            for (i, step) in steps.iter().enumerate() {
                let id = step
                    .name
                    .as_deref()
                    .map(String::from)
                    .unwrap_or_else(|| i.to_string());
                m.insert(id, StepState::Created);
            }
            m
        };

        let id_to_idx: HashMap<String, usize> = steps
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let id = s
                    .name
                    .as_deref()
                    .map(String::from)
                    .unwrap_or_else(|| i.to_string());
                (id, i)
            })
            .collect();

        loop {
            let ready = ready_set(steps, &deps, &states);
            if ready.is_empty() {
                let all_done = states.values().all(|s| *s == StepState::Completed);
                if all_done {
                    return Ok(ExecutorOutcome::Failed(DslError::Executor(
                        "plan finished without agent.reply".to_string(),
                    )));
                }
                return Ok(ExecutorOutcome::Failed(DslError::Executor(
                    "deadlock: no ready steps".to_string(),
                )));
            }

            for step_id in ready {
                let &idx = id_to_idx.get(&step_id).unwrap_or(&0);
                if idx >= steps.len() {
                    continue;
                }
                let step = &steps[idx];
                let role = role_for_step(step, &self.ctx);

                if let Some(obs) = observer {
                    obs.step_event(step_id.as_str(), "Delegated", role.as_deref());
                    obs.step_event(step_id.as_str(), "Running", role.as_deref());
                }

                match self.run_step(step).await {
                    Ok(outcome) => {
                        states.insert(step_id.clone(), StepState::Completed);
                        if let Some(obs) = observer {
                            obs.step_event(step_id.as_str(), "Completed", role.as_deref());
                        }
                        match outcome {
                            StepOutcome::Continue => {}
                            StepOutcome::Reply(v) => return Ok(ExecutorOutcome::Replied(v)),
                        }
                    }
                    Err(e) => {
                        if let Some(obs) = observer {
                            obs.step_event(step_id.as_str(), "Failed", role.as_deref());
                        }
                        return Err(e);
                    }
                }
            }
        }
    }

    /// Runs a single step and updates context with output if present.
    pub async fn run_step(&mut self, node: &StepNode) -> Result<StepOutcome, DslError> {
        if let Some(ref cond) = node.condition {
            if !self.ctx.eval_condition(cond)? {
                return Ok(StepOutcome::Continue);
            }
        }

        let (value, is_reply) = match &node.inner {
            Step::AgentSend(s) => (self.exec_agent_send(s).await?, false),
            Step::AgentReceive(s) => (self.exec_agent_receive(s).await?, false),
            Step::AgentReply(s) => (self.exec_agent_reply(s)?, true),
            Step::FnCall(s) => (self.exec_fn_call(s).await?, false),
            Step::PromptMerge(s) => (self.exec_prompt_merge(s).await?, false),
            Step::LlmComplete(s) => (self.exec_llm_complete(s).await?, false),
            _ => {
                return Err(DslError::UnimplementedStep(format!("{:?}", node.inner)));
            }
        };

        if let Some(ref out) = node.output {
            self.ctx.set(out, value.clone());
        }

        Ok(if is_reply {
            StepOutcome::Reply(value)
        } else {
            StepOutcome::Continue
        })
    }

    async fn exec_agent_send(&self, step: &AgentSendStep) -> Result<ContextValue, DslError> {
        let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
        let with = step.with.as_ref().unwrap_or(&empty);
        let to = render_with_key(&self.ctx, with, "to")?.unwrap_or_else(|| "unknown".to_string());
        let payload = render_with_key(&self.ctx, with, "payload")?.unwrap_or_default();
        let reply = self.backend.send_to_role(&to, payload).await?;
        let mut m = IndexMap::new();
        m.insert("payload".to_string(), ContextValue::String(reply));
        Ok(ContextValue::Map(m))
    }

    async fn exec_agent_receive(&self, step: &AgentReceiveStep) -> Result<ContextValue, DslError> {
        let from = step.from.as_deref();
        let payload = self.backend.receive_from_role(from).await?;
        let mut m = IndexMap::new();
        m.insert("payload".to_string(), ContextValue::String(payload));
        Ok(ContextValue::Map(m))
    }

    fn exec_agent_reply(&self, step: &AgentReplyStep) -> Result<ContextValue, DslError> {
        let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
        let with = step.with.as_ref().unwrap_or(&empty);
        let payload = render_with_key(&self.ctx, with, "payload")?.unwrap_or_default();
        self.backend.reply(payload.clone());
        Ok(ContextValue::String(payload))
    }

    async fn exec_fn_call(&self, step: &FnCallStep) -> Result<ContextValue, DslError> {
        let registry = self
            .fn_registry
            .as_ref()
            .ok_or_else(|| DslError::Executor("fn.call requires a function registry".to_string()))?;
        let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
        let with = step.with.as_ref().unwrap_or(&empty);
        let name = render_with_key(&self.ctx, with, "fn")?
            .ok_or_else(|| DslError::Executor("fn.call step must specify 'fn' in with".to_string()))?;
        let args = render_with_to_args(&self.ctx, with)?;
        registry
            .call(&name, args)
            .await
            .map_err(|e| match &e {
                DslError::UnknownFunction(_) => e,
                _ => DslError::FunctionCall {
                    name: name.clone(),
                    message: e.to_string(),
                },
            })
    }

    async fn exec_prompt_merge(&self, step: &PromptMergeStep) -> Result<ContextValue, DslError> {
        let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
        let with = step.with.as_ref().unwrap_or(&empty);
        let system = render_with_key(&self.ctx, with, "system")?.unwrap_or_default();
        let user = render_with_key(&self.ctx, with, "user")?.unwrap_or_default();
        let merged = if system.is_empty() {
            user
        } else {
            format!("System:\n{}\n\nUser:\n{}", system, user)
        };
        Ok(ContextValue::String(merged))
    }

    async fn exec_llm_complete(&self, step: &LlmCompleteStep) -> Result<ContextValue, DslError> {
        let runner = self
            .llm_runner
            .as_ref()
            .ok_or_else(|| DslError::Executor("llm.complete requires an LLM runner".to_string()))?;
        let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
        let with = step.with.as_ref().unwrap_or(&empty);
        let prompt = render_with_key(&self.ctx, with, "prompt")?
            .unwrap_or_else(|| String::new());
        let system = render_with_key(&self.ctx, with, "system").ok().flatten();
        let response = runner
            .complete(system.as_deref(), &prompt)
            .await?;
        if let Some(ref rules) = step.validate {
            validate_llm_response(rules, &response)?;
        }
        Ok(response)
    }
}

/// Runs simple validation rules on LLM response. Script rules are not supported until Section N.
fn validate_llm_response(rules: &[ValidatorRule], response: &ContextValue) -> Result<(), DslError> {
    let payload = match response {
        ContextValue::Map(m) => m
            .get("payload")
            .map(|v| v.as_string())
            .unwrap_or_default(),
        ContextValue::String(s) => s.clone(),
        _ => String::new(),
    };
    for rule in rules {
        match rule {
            ValidatorRule::Envelope => {
                if !matches!(response, ContextValue::Map(_)) {
                    return Err(DslError::Validate {
                        rule: "envelope".to_string(),
                        message: "expected map response with type/payload".to_string(),
                    });
                }
            }
            ValidatorRule::PayloadMatches { pattern: Some(p), .. } => {
                if !payload.contains(p.as_str()) {
                    return Err(DslError::Validate {
                        rule: "payload_matches".to_string(),
                        message: format!("payload does not contain {:?}", p),
                    });
                }
            }
            ValidatorRule::PayloadNotMatches { pattern: Some(p), .. } => {
                if payload.contains(p.as_str()) {
                    return Err(DslError::Validate {
                        rule: "payload_not_matches".to_string(),
                        message: format!("payload must not contain {:?}", p),
                    });
                }
            }
            ValidatorRule::MaxLength { chars: Some(max), .. } => {
                if payload.len() > *max {
                    return Err(DslError::Validate {
                        rule: "max_length".to_string(),
                        message: format!("payload length {} exceeds max {}", payload.len(), max),
                    });
                }
            }
            ValidatorRule::MinLength { chars: Some(min), .. } => {
                if payload.len() < *min {
                    return Err(DslError::Validate {
                        rule: "min_length".to_string(),
                        message: format!("payload length {} below min {}", payload.len(), min),
                    });
                }
            }
            ValidatorRule::Script { .. } => {
                return Err(DslError::Executor(
                    "validator script not supported until Section N".to_string(),
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Returns the agent role for observer logging: AgentSend -> "to", AgentReceive -> "from", AgentReply -> None, FnCall -> "fn", PromptMerge/LlmComplete -> None.
fn role_for_step(node: &StepNode, ctx: &StepContext) -> Option<String> {
    match &node.inner {
        Step::AgentSend(s) => {
            let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
            let with = s.with.as_ref().unwrap_or(&empty);
            render_with_key(ctx, with, "to").ok().and_then(|o| o)
        }
        Step::AgentReceive(s) => s.from.clone(),
        Step::AgentReply(_) => None,
        Step::FnCall(s) => {
            let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
            let with = s.with.as_ref().unwrap_or(&empty);
            render_with_key(ctx, with, "fn").ok().flatten()
        }
        Step::PromptMerge(_) | Step::LlmComplete(_) => None,
        _ => None,
    }
}

/// Renders a key from a "with" map using context. Value must be a string (template).
fn render_with_key(
    ctx: &StepContext,
    with: &IndexMap<String, serde_yaml::Value>,
    key: &str,
) -> Result<Option<String>, DslError> {
    let v = match with.get(key) {
        Some(v) => v,
        None => return Ok(None),
    };
    let s = v.as_str().ok_or_else(|| {
        DslError::Template {
            expr: key.to_string(),
            message: "expected string value".to_string(),
        }
    })?;
    let mut expr = TemplateExpr::from_raw(s.to_string());
    if expr.parts.is_empty() {
        expr.parts = TemplateExpr::compile_parts(&expr.raw);
    }
    ctx.render(&expr).map(Some)
}

/// Renders all keys in "with" except "fn" into an args map (template-rendered strings as ContextValue).
fn render_with_to_args(
    ctx: &StepContext,
    with: &IndexMap<String, serde_yaml::Value>,
) -> Result<IndexMap<String, ContextValue>, DslError> {
    let mut args = IndexMap::new();
    for (key, v) in with {
        if key == "fn" {
            continue;
        }
        let s = v.as_str().map(String::from).unwrap_or_default();
        let mut expr = TemplateExpr::from_raw(s);
        if expr.parts.is_empty() {
            expr.parts = TemplateExpr::compile_parts(&expr.raw);
        }
        let rendered = ctx.render(&expr)?;
        args.insert(key.clone(), ContextValue::String(rendered));
    }
    Ok(args)
}
