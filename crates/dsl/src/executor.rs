//! Async step executor for compiled plan steps (DAG order).
//! See specs/dsl-spec.md and specs/mvp-backend.md Section E/L/M.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use indexmap::IndexMap;

use crate::ast::{
    AgentInterveneStep, AgentReceiveStep, AgentReplyStep, AgentSendStep, CompiledBody,
    CompiledDefinition, ContextSetStep, DefinitionKind, FnCallStep, FnReturnStep, LlmCompleteStep,
    LoopStep, McpCallStep, PromptMergeStep, ScriptRunStep, ShellExecStep, Step, StepNode,
    TemplateExpr, ValidatorRule,
};
use crate::context::{ContextValue, StepContext};
use crate::error::{DslError, InterventionChoice, InterventionRequest};
use crate::script::ScriptEngine;

/// Per-call options for llm.complete (provider, model, temperature, max_tokens).
/// Read from step.with and passed to the runner.
#[derive(Debug, Clone, Default)]
pub struct LlmCompleteOptions {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub temperature: Option<f64>,
    pub max_tokens: Option<u32>,
}

/// Runner for plan-level LLM completion (e.g. llm.complete step).
/// Implemented by the runtime/mmm using tools-llm; dsl does not depend on tools-llm.
#[async_trait]
pub trait LlmRunner: Send + Sync {
    /// Runs the LLM with optional system prompt, user prompt, and per-call options (provider, model, etc.).
    /// Returns a context-friendly response (e.g. map with type, payload).
    async fn complete(
        &self,
        system: Option<&str>,
        user: &str,
        options: Option<&LlmCompleteOptions>,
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

/// Runner for plan-level shell.exec. Implemented by the runtime using tools-shell.
#[async_trait]
pub trait ShellRunner: Send + Sync {
    /// Runs a command with optional working_dir and stdin. Returns stdout, stderr, exit_code.
    async fn run(
        &self,
        command: &str,
        working_dir: Option<&str>,
        stdin: Option<&str>,
    ) -> Result<(String, String, i32), DslError>;
}

/// Registry for MCP tool calls (mcp.call step). Stub or full MCP client; Section R uses stub.
#[async_trait]
pub trait McpCallRegistry: Send + Sync {
    /// Invoke an MCP tool by name with template-rendered args. Returns the result to store in context.
    async fn call(
        &self,
        tool: &str,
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

/// Result of running a loop: either a value to bind, or a step outcome to propagate (Reply/Intervene).
#[derive(Debug)]
pub(crate) enum LoopOutcome {
    Value(ContextValue),
    Propagate(StepOutcome),
}

/// Outcome of running the executor to completion.
#[derive(Debug)]
pub enum ExecutorOutcome {
    Replied(ContextValue),
    Intervened(InterventionRequest),
    Aborted(String),
    Failed(DslError),
}

/// Outcome of running a single step.
#[derive(Debug)]
pub enum StepOutcome {
    Continue,
    Break,
    Intervene(InterventionRequest),
    Reply(ContextValue),
}

/// Optional details to log for a step (e.g. shell.exec command and result summary). Passed to the observer on Completed/Failed.
#[derive(Debug, Clone, Default)]
pub struct StepLogDetails {
    pub payload: Option<String>,
    pub result: Option<String>,
    pub reason: Option<String>,
}

/// Observer for step lifecycle events (Section H: task log). Called by the executor
/// at Delegated, Running, Completed, Failed. Role is the agent role involved (e.g. "to" for agent.send).
/// Optional payload/result/reason are set for steps that produce traceable output (e.g. shell.exec).
pub trait StepObserver: Send + Sync {
    fn step_event(
        &self,
        step_id: &str,
        event: &str,
        role: Option<&str>,
        payload: Option<&str>,
        result: Option<&str>,
        reason: Option<&str>,
    );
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
    /// User-defined functions from plan imports; fn.call resolves here first, then built-in registry.
    user_functions: Option<IndexMap<String, Arc<CompiledDefinition>>>,
    llm_runner: Option<Arc<dyn LlmRunner>>,
    script_engine: Option<ScriptEngine>,
    shell_runner: Option<Arc<dyn ShellRunner>>,
    mcp_registry: Option<Arc<dyn McpCallRegistry>>,
}

impl StepExecutor {
    /// Creates an executor with the given context and backend.
    /// If `fn_registry` is provided, fn.call steps will invoke built-ins; otherwise they error when not a user function.
    /// If `user_functions` is provided, fn.call resolves names there first (user-defined functions from plan imports).
    /// If `llm_runner` is provided, llm.complete steps will invoke it; otherwise they error.
    /// If `script_engine` is provided, script.run and validator script rules will use it.
    /// If `shell_runner` is provided, shell.exec steps will invoke it; otherwise they error.
    /// If `mcp_registry` is provided, mcp.call steps will invoke it; otherwise they error.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ctx: StepContext,
        backend: Arc<dyn ExecutorBackend>,
        fn_registry: Option<Arc<dyn FunctionRegistry>>,
        user_functions: Option<IndexMap<String, Arc<CompiledDefinition>>>,
        llm_runner: Option<Arc<dyn LlmRunner>>,
        script_engine: Option<ScriptEngine>,
        shell_runner: Option<Arc<dyn ShellRunner>>,
        mcp_registry: Option<Arc<dyn McpCallRegistry>>,
    ) -> Self {
        StepExecutor {
            ctx,
            backend,
            fn_registry,
            user_functions,
            llm_runner,
            script_engine,
            shell_runner,
            mcp_registry,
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
                    obs.step_event(
                        step_id.as_str(),
                        "Delegated",
                        role.as_deref(),
                        None,
                        None,
                        None,
                    );
                    obs.step_event(
                        step_id.as_str(),
                        "Running",
                        role.as_deref(),
                        None,
                        None,
                        None,
                    );
                }

                tracing::debug!(step_id = %step_id, "step started");
                match self.run_step(step).await {
                    Ok((outcome, log_details)) => {
                        let payload = log_details.as_ref().and_then(|d| d.payload.as_deref());
                        let result = log_details.as_ref().and_then(|d| d.result.as_deref());
                        let reason = log_details.as_ref().and_then(|d| d.reason.as_deref());
                        match outcome {
                            StepOutcome::Continue => {
                                states.insert(step_id.clone(), StepState::Completed);
                                if let Some(obs) = observer {
                                    obs.step_event(
                                        step_id.as_str(),
                                        "Completed",
                                        role.as_deref(),
                                        payload,
                                        result,
                                        reason,
                                    );
                                }
                            }
                            StepOutcome::Reply(v) => {
                                states.insert(step_id.clone(), StepState::Completed);
                                if let Some(obs) = observer {
                                    obs.step_event(
                                        step_id.as_str(),
                                        "Completed",
                                        role.as_deref(),
                                        payload,
                                        result,
                                        reason,
                                    );
                                }
                                return Ok(ExecutorOutcome::Replied(v));
                            }
                            StepOutcome::Intervene(req) => {
                                return Ok(ExecutorOutcome::Intervened(req));
                            }
                            StepOutcome::Break => {
                                return Err(DslError::Executor(
                                    "loop.break may only be used inside a loop".to_string(),
                                ));
                            }
                        }
                    }
                    Err(e) => {
                        if let Some(obs) = observer {
                            let reason = e.to_string();
                            obs.step_event(
                                step_id.as_str(),
                                "Failed",
                                role.as_deref(),
                                None,
                                None,
                                Some(reason.as_str()),
                            );
                        }
                        return Err(e);
                    }
                }
            }
        }
    }

    /// Runs a single step and updates context with output if present.
    pub async fn run_step(
        &mut self,
        node: &StepNode,
    ) -> Result<(StepOutcome, Option<StepLogDetails>), DslError> {
        if let Some(ref cond) = node.condition
            && !self.ctx.eval_condition(cond)?
        {
            return Ok((StepOutcome::Continue, None));
        }

        let (value, is_reply, log_details) = match &node.inner {
            Step::AgentSend(s) => (self.exec_agent_send(s).await?, false, None),
            Step::AgentReceive(s) => (self.exec_agent_receive(s).await?, false, None),
            Step::AgentReply(s) => (self.exec_agent_reply(s)?, true, None),
            Step::FnCall(s) => (self.exec_fn_call(s).await?, false, None),
            Step::FnReturn(s) => (self.exec_fn_return(s)?, true, None),
            Step::PromptMerge(s) => (self.exec_prompt_merge(s).await?, false, None),
            Step::LlmComplete(s) => (self.exec_llm_complete(s).await?, false, None),
            Step::ScriptRun(s) => (self.exec_script(s).await?, false, None),
            Step::ContextSet(s) => (self.exec_context_set(s)?, false, None),
            Step::ShellExec(s) => {
                let (v, details, pipe_into) = self.exec_shell_exec(s).await?;
                if let Some(into_map) = pipe_into {
                    for (k, val) in into_map {
                        self.ctx.set(&k, ContextValue::String(val));
                    }
                }
                (v, false, details)
            }
            Step::McpCall(s) => (self.exec_mcp_call(s).await?, false, None),
            Step::AgentIntervene(s) => {
                let outcome = self.exec_agent_intervene(s)?;
                return Ok((outcome, None));
            }
            Step::Loop(l) => {
                let loop_outcome = self.run_loop(l).await?;
                match loop_outcome {
                    LoopOutcome::Value(v) => (v, false, None),
                    LoopOutcome::Propagate(o) => return Ok((o, None)),
                }
            }
            Step::LoopBreak => return Ok((StepOutcome::Break, None)),
            Step::UseSequence(_) => {
                return Err(DslError::UnimplementedStep(
                    "UseSequence should be expanded by resolver".to_string(),
                ));
            }
        };

        if let Some(ref out) = node.output {
            self.ctx.set(out, value.clone());
        }

        if tracing::enabled!(tracing::Level::DEBUG)
            && let Some(ref out) = node.output
            && let Some(summary) = context_value_summary_for_log(out, &value)
        {
            tracing::debug!(step_output = %out, summary = %summary, "step output");
        }

        Ok((
            if is_reply {
                StepOutcome::Reply(value)
            } else {
                StepOutcome::Continue
            },
            log_details,
        ))
    }

    async fn exec_agent_send(&self, step: &AgentSendStep) -> Result<ContextValue, DslError> {
        let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
        let with = step.with.as_ref().unwrap_or(&empty);
        let roles = render_with_key_roles(&self.ctx, with, "to")?;
        let payload = render_with_key(&self.ctx, with, "payload")?.unwrap_or_default();
        if roles.len() == 1 {
            let reply = self.backend.send_to_role(&roles[0], payload).await?;
            let mut m = IndexMap::new();
            m.insert("payload".to_string(), ContextValue::String(reply));
            Ok(ContextValue::Map(m))
        } else {
            let mut m = IndexMap::new();
            for role in &roles {
                let reply = self.backend.send_to_role(role, payload.clone()).await?;
                m.insert(role.clone(), ContextValue::String(reply));
            }
            Ok(ContextValue::Map(m))
        }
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
        let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
        let with = step.with.as_ref().unwrap_or(&empty);
        let name = render_with_key(&self.ctx, with, "fn")?.ok_or_else(|| {
            DslError::Executor("fn.call step must specify 'fn' in with".to_string())
        })?;
        let args = render_with_to_args(&self.ctx, with)?;

        // User-defined function: run in child executor with isolated context.
        if let Some(ref uf) = self.user_functions
            && let Some(compiled) = uf.get(&name)
        {
            if compiled.kind != DefinitionKind::Function {
                return Err(DslError::Executor(format!(
                    "fn.call target '{}' is not a function",
                    name
                )));
            }
            let fb = match &compiled.body {
                CompiledBody::Function(b) => b,
                _ => {
                    return Err(DslError::Executor(format!(
                        "fn.call target '{}' has invalid body",
                        name
                    )));
                }
            };
            let child_ctx = self.ctx.child_scope(args);
            let steps = fb.steps.clone();
            let mut child = StepExecutor::new(
                child_ctx,
                self.backend.clone(),
                self.fn_registry.clone(),
                self.user_functions.clone(),
                self.llm_runner.clone(),
                self.script_engine.clone(),
                self.shell_runner.clone(),
                self.mcp_registry.clone(),
            );
            let outcome = Box::pin(async move { child.run(&steps, None, None).await }).await?;
            return match outcome {
                ExecutorOutcome::Replied(v) => Ok(v),
                ExecutorOutcome::Failed(e) => Err(DslError::FunctionCall {
                    name: name.clone(),
                    message: format!("function did not return (missing fn.return): {}", e),
                }),
                ExecutorOutcome::Intervened(req) => Err(DslError::Intervention(req)),
                ExecutorOutcome::Aborted(reason) => {
                    Err(DslError::Executor(format!("function aborted: {}", reason)))
                }
            };
        }

        // Built-in: use registry.
        let registry = self.fn_registry.as_ref().ok_or_else(|| {
            DslError::Executor("fn.call requires a function registry or user function".to_string())
        })?;
        registry.call(&name, args).await.map_err(|e| match &e {
            DslError::UnknownFunction(_) => e,
            _ => DslError::FunctionCall {
                name: name.clone(),
                message: e.to_string(),
            },
        })
    }

    /// Renders `with.value` and returns it as the function return value (StepOutcome::Reply).
    fn exec_fn_return(&self, step: &FnReturnStep) -> Result<ContextValue, DslError> {
        let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
        let with = step.with.as_ref().unwrap_or(&empty);
        let value = render_with_key(&self.ctx, with, "value")?.unwrap_or_default();
        Ok(ContextValue::String(value))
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
        let prompt = render_with_key(&self.ctx, with, "prompt")?.unwrap_or_else(String::new);
        let system = render_with_key(&self.ctx, with, "system").ok().flatten();
        let options = StepExecutor::llm_options_from_with(&self.ctx, with)?;

        // Log LLM input (prompt/system) with bounded previews so workspace.snapshot usage is visible.
        if tracing::enabled!(tracing::Level::DEBUG) {
            let prompt_len = prompt.len();
            let prompt_preview: String = prompt.chars().take(1000).collect();
            tracing::debug!(
                prompt_len,
                prompt_preview = %prompt_preview,
                "llm.complete input"
            );
            if let Some(ref s) = system {
                let system_len = s.len();
                let system_preview: String = s.chars().take(500).collect();
                tracing::debug!(
                    system_len,
                    system_preview = %system_preview,
                    "llm.complete system"
                );
            }
        }

        let start = Instant::now();
        let response = runner
            .complete(system.as_deref(), &prompt, options.as_ref())
            .await?;
        let elapsed = start.elapsed();

        // Log LLM timing and a short payload preview when we have the response.
        if tracing::enabled!(tracing::Level::DEBUG) {
            let (payload_len, payload_preview) = match &response {
                ContextValue::Map(m) => {
                    let payload = m.get("payload").map(|v| v.as_string()).unwrap_or_default();
                    let len = payload.len();
                    let preview: String = payload.chars().take(200).collect();
                    (len, preview)
                }
                _ => (0, String::new()),
            };
            tracing::debug!(
                duration_ms = elapsed.as_millis() as u64,
                payload_len,
                payload_preview = %payload_preview,
                "llm.complete output"
            );
        }

        if let Some(ref rules) = step.validate {
            validate_llm_response(rules, &response, self.script_engine.as_ref())?;
        }
        Ok(response)
    }

    /// Builds LlmCompleteOptions from step.with (provider, model, temperature, max_tokens).
    fn llm_options_from_with(
        ctx: &StepContext,
        with: &IndexMap<String, serde_yaml::Value>,
    ) -> Result<Option<LlmCompleteOptions>, DslError> {
        let provider = render_with_key(ctx, with, "provider").ok().flatten();
        let model = render_with_key(ctx, with, "model").ok().flatten();
        let temperature = render_with_key(ctx, with, "temperature")
            .ok()
            .flatten()
            .and_then(|s| s.parse::<f64>().ok());
        let max_tokens = render_with_key(ctx, with, "max_tokens")
            .ok()
            .flatten()
            .and_then(|s| s.parse::<u32>().ok());
        if provider.is_none() && model.is_none() && temperature.is_none() && max_tokens.is_none() {
            return Ok(None);
        }
        Ok(Some(LlmCompleteOptions {
            provider,
            model,
            temperature,
            max_tokens,
        }))
    }

    async fn exec_script(&self, step: &ScriptRunStep) -> Result<ContextValue, DslError> {
        let engine = self
            .script_engine
            .as_ref()
            .ok_or_else(|| DslError::Executor("script.run requires a script engine".to_string()))?;
        let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
        let with = step.with.as_ref().unwrap_or(&empty);
        let source = if let Some(s) = render_with_key(&self.ctx, with, "source")? {
            s
        } else if let Some(path_str) = render_with_key(&self.ctx, with, "file")? {
            std::fs::read_to_string(&path_str).map_err(DslError::Io)?
        } else {
            return Err(DslError::Executor(
                "script.run step must specify 'source' or 'file' in with".to_string(),
            ));
        };
        engine.run(&source, &self.ctx)
    }

    fn exec_agent_intervene(&self, step: &AgentInterveneStep) -> Result<StepOutcome, DslError> {
        let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
        let with = step.with.as_ref().unwrap_or(&empty);
        let prompt = render_with_key(&self.ctx, with, "prompt")?
            .unwrap_or_else(|| "How would you like to proceed?".to_string());
        let kind =
            render_with_key(&self.ctx, with, "kind")?.unwrap_or_else(|| "choice".to_string());
        let mut choices = Vec::new();
        if let Some(serde_yaml::Value::Sequence(arr)) = with.get("choices") {
            for item in arr {
                if let Some(m) = item.as_mapping() {
                    let key = m
                        .get("key")
                        .and_then(|v| v.as_str())
                        .map(String::from)
                        .unwrap_or_default();
                    let label = m
                        .get("label")
                        .and_then(|v| v.as_str())
                        .map(String::from)
                        .unwrap_or_default();
                    choices.push(InterventionChoice { key, label });
                }
            }
        }
        Ok(StepOutcome::Intervene(InterventionRequest {
            prompt,
            kind: Some(kind),
            choices,
        }))
    }

    async fn exec_shell_exec(
        &self,
        step: &ShellExecStep,
    ) -> Result<
        (
            ContextValue,
            Option<StepLogDetails>,
            Option<IndexMap<String, String>>,
        ),
        DslError,
    > {
        let runner = self
            .shell_runner
            .as_ref()
            .ok_or_else(|| DslError::Executor("shell.exec requires a shell runner".to_string()))?;
        let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
        let with = step.with.as_ref().unwrap_or(&empty);
        let command = render_with_key(&self.ctx, with, "command")?.ok_or_else(|| {
            DslError::Executor("shell.exec step must specify 'command' in with".to_string())
        })?;
        let working_dir = render_with_key(&self.ctx, with, "working_dir")
            .ok()
            .flatten();
        let stdin = render_with_key(&self.ctx, with, "stdin").ok().flatten();
        let (stdout, stderr, exit_code) = runner
            .run(&command, working_dir.as_deref(), stdin.as_deref())
            .await?;
        let result_summary = format!(
            "exit_code={} stdout_len={} stderr_len={}",
            exit_code,
            stdout.len(),
            stderr.len()
        );
        let log_details = StepLogDetails {
            payload: Some(command.clone()),
            result: Some(result_summary),
            reason: None,
        };
        let mut m = IndexMap::new();
        m.insert("stdout".to_string(), ContextValue::String(stdout.clone()));
        m.insert("stderr".to_string(), ContextValue::String(stderr.clone()));
        m.insert("exit_code".to_string(), ContextValue::Num(exit_code as f64));

        // Pipe capture (into): accumulate stream into named context vars. Forward (to) is stub/best-effort.
        let pipe_into = step.pipe.as_ref().and_then(|pipe| {
            let mut into_map = IndexMap::new();
            for (stream_key, targets) in pipe.iter() {
                let content = match stream_key.as_str() {
                    "stdout" => &stdout,
                    "stderr" => &stderr,
                    _ => continue,
                };
                let targets = match targets.as_slice() {
                    [] => continue,
                    _ => targets,
                };
                for target in targets {
                    if let Some(mapping) = target.as_mapping()
                        && let Some(var_val) = mapping.get("into")
                        && let Some(var_name) = var_val.as_str()
                    {
                        into_map.insert(var_name.to_string(), content.clone());
                    }
                    // to: <agent> and level: ignored for this section (stub)
                }
            }
            if into_map.is_empty() {
                None
            } else {
                Some(into_map)
            }
        });

        Ok((ContextValue::Map(m), Some(log_details), pipe_into))
    }

    async fn exec_mcp_call(&self, step: &McpCallStep) -> Result<ContextValue, DslError> {
        let registry = self
            .mcp_registry
            .as_ref()
            .ok_or_else(|| DslError::Executor("mcp.call requires an MCP registry".to_string()))?;
        let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
        let with = step.with.as_ref().unwrap_or(&empty);
        let tool = render_with_key(&self.ctx, with, "tool")?.ok_or_else(|| {
            DslError::Executor("mcp.call step must specify 'tool' in with".to_string())
        })?;
        let args = render_with_to_args_excluding(&self.ctx, with, "tool")?;
        registry.call(&tool, args).await
    }

    async fn run_loop(&mut self, loop_step: &LoopStep) -> Result<LoopOutcome, DslError> {
        let inner_steps = loop_step.steps.as_deref().unwrap_or(&[]);
        let max_iter = loop_step.max.unwrap_or(100);
        let mut last_value = ContextValue::Null;

        for _iter in 0..max_iter {
            if let Some(ref break_expr) = loop_step.break_if
                && self.ctx.eval_condition(break_expr)?
            {
                break;
            }

            for step in inner_steps {
                if let Some(ref cond) = step.condition
                    && !self.ctx.eval_condition(cond)?
                {
                    continue;
                }

                let (outcome, _log_details) = Box::pin(self.run_step(step)).await?;
                match outcome {
                    StepOutcome::Continue => {
                        if let Some(ref out) = step.output {
                            last_value = self
                                .ctx
                                .get(&[out.as_str()])
                                .cloned()
                                .unwrap_or(ContextValue::Null);
                        }
                    }
                    StepOutcome::Break => return Ok(LoopOutcome::Value(last_value)),
                    StepOutcome::Reply(v) => {
                        return Ok(LoopOutcome::Propagate(StepOutcome::Reply(v)));
                    }
                    StepOutcome::Intervene(r) => {
                        return Ok(LoopOutcome::Propagate(StepOutcome::Intervene(r)));
                    }
                }
            }

            if let Some(ref exhausted) = loop_step.on_exhausted {
                let _ = exhausted;
                // MVP: we could run the handler (e.g. Intervene/Abort); for now just continue
            }
        }

        Ok(LoopOutcome::Value(last_value))
    }

    fn exec_context_set(&mut self, step: &ContextSetStep) -> Result<ContextValue, DslError> {
        let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
        let with = step.with.as_ref().unwrap_or(&empty);
        if let (Some(k), Some(v)) = (with.get("key"), with.get("value")) {
            let key_str = k.as_str().map(String::from).unwrap_or_default();
            let val_str = v.as_str().map(String::from).unwrap_or_default();
            let mut key_expr = TemplateExpr::from_raw(key_str);
            if key_expr.parts.is_empty() {
                key_expr.parts = TemplateExpr::compile_parts(&key_expr.raw);
            }
            let mut val_expr = TemplateExpr::from_raw(val_str);
            if val_expr.parts.is_empty() {
                val_expr.parts = TemplateExpr::compile_parts(&val_expr.raw);
            }
            let key_rendered = self.ctx.render(&key_expr)?;
            let val_rendered = self.ctx.render(&val_expr)?;
            self.ctx
                .set(&key_rendered, ContextValue::String(val_rendered));
        } else {
            for (key, v) in with {
                let s = v.as_str().map(String::from).unwrap_or_default();
                let mut expr = TemplateExpr::from_raw(s);
                if expr.parts.is_empty() {
                    expr.parts = TemplateExpr::compile_parts(&expr.raw);
                }
                let rendered = self.ctx.render(&expr)?;
                self.ctx.set(key, ContextValue::String(rendered));
            }
        }
        Ok(ContextValue::Null)
    }
}

/// Runs validation rules on LLM response. Script rules use Rhai when script_engine is provided.
fn validate_llm_response(
    rules: &[ValidatorRule],
    response: &ContextValue,
    script_engine: Option<&ScriptEngine>,
) -> Result<(), DslError> {
    let payload = match response {
        ContextValue::Map(m) => m.get("payload").map(|v| v.as_string()).unwrap_or_default(),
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
            ValidatorRule::PayloadMatches {
                pattern: Some(p), ..
            } => {
                if !payload.contains(p.as_str()) {
                    return Err(DslError::Validate {
                        rule: "payload_matches".to_string(),
                        message: format!("payload does not contain {:?}", p),
                    });
                }
            }
            ValidatorRule::PayloadNotMatches {
                pattern: Some(p), ..
            } => {
                if payload.contains(p.as_str()) {
                    return Err(DslError::Validate {
                        rule: "payload_not_matches".to_string(),
                        message: format!("payload must not contain {:?}", p),
                    });
                }
            }
            ValidatorRule::MaxLength {
                chars: Some(max), ..
            } => {
                if payload.len() > *max {
                    return Err(DslError::Validate {
                        rule: "max_length".to_string(),
                        message: format!("payload length {} exceeds max {}", payload.len(), max),
                    });
                }
            }
            ValidatorRule::MinLength {
                chars: Some(min), ..
            } => {
                if payload.len() < *min {
                    return Err(DslError::Validate {
                        rule: "min_length".to_string(),
                        message: format!("payload length {} below min {}", payload.len(), min),
                    });
                }
            }
            ValidatorRule::Script {
                source: Some(src), ..
            } => {
                let engine = script_engine.ok_or_else(|| {
                    DslError::Executor("validator script requires a script engine".to_string())
                })?;
                let empty_ctx = StepContext::new();
                let ok = engine.run_bool(src, &empty_ctx, &[("llm_response", response.clone())])?;
                if !ok {
                    return Err(DslError::Validate {
                        rule: "script".to_string(),
                        message: "script returned false".to_string(),
                    });
                }
            }
            ValidatorRule::Script { source: None, .. } => {
                return Err(DslError::Validate {
                    rule: "script".to_string(),
                    message: "script rule must specify source".to_string(),
                });
            }
            _ => {}
        }
    }
    Ok(())
}

/// One-line summary of a context value for debug logging (e.g. resolved.suggested_path and errors).
fn context_value_summary_for_log(out: &str, v: &ContextValue) -> Option<String> {
    let m = match v {
        ContextValue::Map(map) => map,
        _ => return None,
    };
    match out {
        "resolved" => {
            let path = m
                .get("suggested_path")
                .map(|x| x.as_string())
                .unwrap_or_default();
            let errors = match m.get("errors") {
                Some(ContextValue::List(list)) => {
                    list.iter().map(|e| e.as_string()).collect::<Vec<_>>()
                }
                _ => vec![],
            };
            let err_preview = if errors.is_empty() {
                "".to_string()
            } else {
                let first = errors[0].chars().take(200).collect::<String>();
                format!(" first_error={:?}", first)
            };
            Some(format!(
                "suggested_path={:?} errors_len={}{}",
                path,
                errors.len(),
                err_preview
            ))
        }
        "llm_response" => {
            let payload = m.get("payload").map(|x| x.as_string()).unwrap_or_default();
            let len = payload.len();
            let preview = if len > 120 {
                format!("{}... ({} chars)", &payload[..120], len)
            } else {
                payload
            };
            Some(format!("payload_len={} preview={:?}", len, preview))
        }
        "write_result" => {
            let path = m.get("path").map(|x| x.as_string()).unwrap_or_default();
            Some(format!("path={:?}", path))
        }
        _ => {
            let keys: Vec<&str> = m.keys().map(String::as_str).collect();
            Some(format!("keys=[{}]", keys.join(", ")))
        }
    }
}

/// Returns the agent role for observer logging: AgentSend -> first "to", AgentReceive -> "from", AgentReply -> None, FnCall -> "fn", PromptMerge/LlmComplete -> None.
fn role_for_step(node: &StepNode, ctx: &StepContext) -> Option<String> {
    match &node.inner {
        Step::AgentSend(s) => {
            let empty: IndexMap<String, serde_yaml::Value> = IndexMap::new();
            let with = s.with.as_ref().unwrap_or(&empty);
            render_with_key_roles(ctx, with, "to")
                .ok()
                .and_then(|v| v.into_iter().next())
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
    let s = v.as_str().ok_or_else(|| DslError::Template {
        expr: key.to_string(),
        message: "expected string value".to_string(),
    })?;
    let mut expr = TemplateExpr::from_raw(s.to_string());
    if expr.parts.is_empty() {
        expr.parts = TemplateExpr::compile_parts(&expr.raw);
    }
    ctx.render(&expr).map(Some)
}

/// Renders the "to" key as one or many role names. Value may be a string (template) or a sequence of strings.
/// Returns a non-empty vec (or vec with "unknown" if missing).
fn render_with_key_roles(
    ctx: &StepContext,
    with: &IndexMap<String, serde_yaml::Value>,
    key: &str,
) -> Result<Vec<String>, DslError> {
    let v = match with.get(key) {
        Some(v) => v,
        None => return Ok(vec!["unknown".to_string()]),
    };
    if let Some(s) = v.as_str() {
        let mut expr = TemplateExpr::from_raw(s.to_string());
        if expr.parts.is_empty() {
            expr.parts = TemplateExpr::compile_parts(&expr.raw);
        }
        let rendered = ctx.render(&expr)?;
        return Ok(if rendered.is_empty() {
            vec!["unknown".to_string()]
        } else {
            vec![rendered]
        });
    }
    if let Some(seq) = v.as_sequence() {
        let mut roles = Vec::with_capacity(seq.len());
        for item in seq {
            let s = item.as_str().map(String::from).unwrap_or_default();
            let mut expr = TemplateExpr::from_raw(s);
            if expr.parts.is_empty() {
                expr.parts = TemplateExpr::compile_parts(&expr.raw);
            }
            roles.push(ctx.render(&expr)?);
        }
        return Ok(if roles.is_empty() {
            vec!["unknown".to_string()]
        } else {
            roles
        });
    }
    Err(DslError::Template {
        expr: key.to_string(),
        message: "expected string or sequence for 'to'".to_string(),
    })
}

/// Renders all keys in "with" except "fn" into an args map (template-rendered strings as ContextValue).
fn render_with_to_args(
    ctx: &StepContext,
    with: &IndexMap<String, serde_yaml::Value>,
) -> Result<IndexMap<String, ContextValue>, DslError> {
    render_with_to_args_excluding(ctx, with, "fn")
}

/// Renders all keys in "with" except the given key into an args map (template-rendered strings as ContextValue).
fn render_with_to_args_excluding(
    ctx: &StepContext,
    with: &IndexMap<String, serde_yaml::Value>,
    exclude_key: &str,
) -> Result<IndexMap<String, ContextValue>, DslError> {
    let mut args = IndexMap::new();
    for (key, v) in with {
        if key == exclude_key {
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
