# Agent & Plan DSL — Implementation

## Overview

The DSL is parsed from YAML into a typed AST, resolved through an import/linking phase, then handed to the executor which drives it as an async step machine. The implementation is divided into four layers:

```
YAML files
    │
    ▼
Parser          — deserialize YAML into raw AST structs
    │
    ▼
Resolver        — resolve imports, inline sequences, validate symbols
    │
    ▼
Compiled AST    — fully linked, self-contained definition
    │
    ▼
Executor        — drives steps as async state machine, owns runtime context
```

---

## Crate Layout

```
crates/
  dsl/
    src/
      ast.rs          — all AST types
      parser.rs       — YAML → raw AST (serde)
      resolver.rs     — import resolution, linking, validation
      executor.rs     — async step runner
      context.rs      — step context map + template engine
      validator.rs    — LLM response validator
      script.rs       — Rhai runtime
      error.rs        — DSL error types
    tests/
```

---

## AST

The AST is the canonical in-memory representation of a parsed and resolved definition. All types derive `serde::Deserialize` for YAML parsing and `Debug` for diagnostics.

### Top-level types

```rust
/// A loaded plan or agent definition after parsing. Not yet resolved.
pub struct RawDefinition {
    pub kind: DefinitionKind,         // Plan | Agent | Function | Library
    pub name: String,
    pub imports: Vec<ImportDecl>,
    pub body: DefinitionBody,
}

pub enum DefinitionKind {
    Plan,
    Agent,
    Function,
    Library,
}

/// A fully resolved, executable definition.
pub struct CompiledDefinition {
    pub kind: DefinitionKind,
    pub name: String,
    pub body: CompiledBody,
}
```

---

### Import declaration

```rust
pub struct ImportDecl {
    pub from: ImportSource,
    pub items: ImportItems,
}

pub enum ImportSource {
    File(PathBuf),                    // lib/prompts.yaml
    Mcp(String),                      // mcp://github
}

pub enum ImportItems {
    Named(Vec<ImportItem>),           // use: [foo, bar]
    Aliased(String),                  // as: build_and_test
}

pub struct ImportItem {
    pub name: String,
    pub alias: Option<String>,
}
```

---

### Steps

Steps are the core unit of execution. The AST represents them as an enum — one variant per step type.

```rust
pub enum Step {
    PromptMerge(PromptMergeStep),
    LlmComplete(LlmCompleteStep),
    ShellExec(ShellExecStep),
    AgentSend(AgentSendStep),
    AgentReceive(AgentReceiveStep),
    AgentReply(AgentReplyStep),
    AgentIntervene(AgentInterveneStep),
    FnCall(FnCallStep),
    McpCall(McpCallStep),
    ScriptRun(ScriptRunStep),
    ContextSet(ContextSetStep),
    LoopBreak,
    UseSequence(UseSequenceStep),     // expands at resolve time → removed post-resolution
    Loop(LoopStep),
}

/// Common fields shared by all steps — represented as a wrapper.
pub struct StepNode {
    pub name: Option<String>,
    pub depends_on: Option<Vec<String>>,   // step names this step depends on (task DAG)
    pub condition: Option<TemplateExpr>,   // `if:`
    pub output: Option<String>,
    pub on_failure: Option<FailureHandler>,
    pub inner: Step,
}
```

---

### Selected step types

```rust
pub struct LlmCompleteStep {
    pub prompt: TemplateExpr,
    pub validators: Vec<ValidatorRule>,
}

pub struct ShellExecStep {
    pub command: TemplateExpr,
    pub working_dir: Option<TemplateExpr>,
    pub stdin: Option<TemplateExpr>,
    pub pipes: Option<PipeConfig>,
}

pub struct PipeConfig {
    pub stdout: Vec<PipeTarget>,
    pub stderr: Vec<PipeTarget>,
}

pub enum PipeTarget {
    ToAgent { name: TemplateExpr, level: Option<LogLevel> },
    Into(String),                     // capture into context var
}

pub struct LoopStep {
    pub max: usize,
    pub break_if: Option<TemplateExpr>,
    pub on_exhausted: Option<FailureHandler>,
    pub steps: Vec<StepNode>,
}

pub struct FnCallStep {
    pub func: String,                 // resolved symbol name
    pub inputs: IndexMap<String, TemplateExpr>,
}
```

---

### Failure handlers

```rust
pub enum FailureHandler {
    Retry(RetryConfig),
    Intervene(InterveneConfig),
    Abort { reason: Option<TemplateExpr> },
    Send(AgentSendStep),
}

pub struct RetryConfig {
    pub max: usize,
    pub inject: Option<TemplateExpr>,
}
```

---

### Validators

```rust
pub enum ValidatorRule {
    Envelope,
    TypeIs(String),
    PayloadMatches { pattern: String, is_regex: bool },
    PayloadNotMatches { pattern: String, is_regex: bool },
    MaxLength(usize),
    MinLength(usize),
    JsonPath { path: String, equals: serde_json::Value },
    Script(InlineScript),
}
```

---

### Template expressions

All string values in the DSL that reference context variables are `TemplateExpr`. They are compiled once at resolve time into an efficient form.

```rust
/// Pre-compiled template — parsed from "{{ some.var | filter }}" strings.
pub struct TemplateExpr {
    pub raw: String,
    pub parts: Vec<TemplatePart>,
}

pub enum TemplatePart {
    Literal(String),
    Variable { path: Vec<String>, filters: Vec<Filter> },
}

pub enum Filter {
    FirstLine,
    StripCodeBlocks,
    Extract(String),
    Upper,
    Lower,
    Trim,
}
```

---

## Parser

The parser uses `serde_yaml` + `serde` to deserialize YAML into the raw AST. Because `Step` is an enum with many variants sharing some fields, a custom `Deserialize` impl is needed for `StepNode` — deserializing `inner` based on the `run:` field.

```rust
// parser.rs
pub fn parse_file(path: &Path) -> Result<RawDefinition, DslError> {
    let src = std::fs::read_to_string(path)?;
    parse_str(&src, path)
}

pub fn parse_str(src: &str, origin: &Path) -> Result<RawDefinition, DslError> {
    let raw: serde_yaml::Value = serde_yaml::from_str(src)?;
    let kind = detect_kind(&raw)?;
    let body = deserialize_body(kind, raw)?;
    Ok(RawDefinition { kind, body, ... })
}
```

Step deserialization dispatches on the `run:` string value:

```rust
impl<'de> Deserialize<'de> for Step {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let map = serde_yaml::Mapping::deserialize(d)?;
        let run = map.get("run").and_then(|v| v.as_str());
        match run {
            Some("llm.complete")    => Ok(Step::LlmComplete(...)),
            Some("shell.exec")      => Ok(Step::ShellExec(...)),
            Some("fn.call")         => Ok(Step::FnCall(...)),
            Some("mcp.call")        => Ok(Step::McpCall(...)),
            Some("agent.send")      => Ok(Step::AgentSend(...)),
            Some("loop.break")      => Ok(Step::LoopBreak),
            None if map.has("uses") => Ok(Step::UseSequence(...)),
            None if map.has("loop") => Ok(Step::Loop(...)),
            other => Err(unknown_step(other)),
        }
    }
}
```

---

## Resolver

The resolver takes a `RawDefinition` and a `Registry` (all loaded files) and produces a `CompiledDefinition`. It runs in three passes:

### Pass 1 — Load imports
Walk the `imports` block. For each import source, load and parse the target file (recursively). Populate a local symbol table with the imported names.

```rust
pub struct SymbolTable {
    pub prompts:    HashMap<String, String>,
    pub validators: HashMap<String, Vec<ValidatorRule>>,
    pub sequences:  HashMap<String, Vec<StepNode>>,
    pub functions:  HashMap<String, Arc<CompiledDefinition>>,
    pub mcp_tools:  HashMap<String, McpToolRef>,
}
```

### Pass 2 — Expand sequences
Walk all `StepNode`s. Replace every `Step::UseSequence` with the inlined steps from the symbol table, substituting `with` values into `{{ with.* }}` references. This is macro expansion — the result is a flat list of concrete steps.

### Pass 3 — Validate and compile
- Verify all referenced symbols (agents in plans, functions in `fn.call`, MCP tools) exist
- Compile all `TemplateExpr` strings into their parsed `parts` form
- Verify no circular imports or function calls
- Produce `CompiledDefinition`

Errors from all three passes are collected and returned together — the resolver never fails on the first error.

```rust
pub fn resolve(raw: RawDefinition, registry: &Registry) -> Result<CompiledDefinition, Vec<DslError>>
```

---

## Context

The step context is a typed key-value map that accumulates as steps run. It is cloned when entering a function (isolated scope) and merged on return.

```rust
pub struct StepContext {
    vars: IndexMap<String, ContextValue>,
}

pub enum ContextValue {
    String(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Map(IndexMap<String, ContextValue>),
    List(Vec<ContextValue>),
    Null,
}

impl StepContext {
    pub fn get(&self, path: &[&str]) -> Option<&ContextValue>;
    pub fn set(&mut self, key: &str, value: ContextValue);
    pub fn render(&self, expr: &TemplateExpr) -> Result<String, DslError>;
    pub fn eval_condition(&self, expr: &TemplateExpr) -> Result<bool, DslError>;
    pub fn child_scope(&self, inputs: IndexMap<String, ContextValue>) -> StepContext;
}
```

Template rendering walks `TemplateExpr::parts`, resolving `Variable` parts via `get()` and applying filters in order.

---

## Executor

The executor is an async state machine that drives a compiled step list. Each agent runs its own executor instance per received message. For **plans**, the compiled definition has a **task DAG**: nodes are steps, edges come from `depends_on` and/or are inferred from which step outputs a step's templates reference. The plan agent (or executor) schedules by **ready set** — it runs a step only when all its dependencies have completed — and may run multiple steps **concurrently** when they are ready.

```rust
pub struct StepExecutor {
    ctx: StepContext,
    handles: AgentHandles,        // peer agent handles for agent.send etc.
    llm: Arc<dyn LlmClient>,
    script_engine: ScriptEngine,
}

impl StepExecutor {
    pub async fn run(&mut self, steps: &[StepNode]) -> Result<ExecutorOutcome, DslError>;
    async fn run_step(&mut self, node: &StepNode) -> Result<StepOutcome, DslError>;
    async fn run_loop(&mut self, node: &LoopStep) -> Result<StepOutcome, DslError>;
    async fn run_fn(&mut self, node: &FnCallStep) -> Result<StepOutcome, DslError>;
}

pub enum ExecutorOutcome {
    Replied(ContextValue),          // agent.reply reached
    Intervened(InterventionRequest),// agent.intervene reached or LLM returned intervention type
    Aborted(String),                // abort handler fired
    Failed(DslError),               // unhandled error
}

pub enum StepOutcome {
    Continue,
    Break,                          // loop.break
    Intervene(InterventionRequest),
    Reply(ContextValue),
    Abort(String),
}
```

### Step dispatch

```rust
async fn run_step(&mut self, node: &StepNode) -> Result<StepOutcome, DslError> {
    // evaluate `if:` condition — skip if false
    if let Some(cond) = &node.condition {
        if !self.ctx.eval_condition(cond)? {
            return Ok(StepOutcome::Continue);
        }
    }

    let outcome = match &node.inner {
        Step::LlmComplete(s) => self.exec_llm(s).await,
        Step::ShellExec(s)   => self.exec_shell(s).await,
        Step::FnCall(s)      => self.exec_fn(s).await,
        Step::McpCall(s)     => self.exec_mcp(s).await,
        Step::AgentSend(s)   => self.exec_agent_send(s).await,
        Step::AgentReply(s)  => self.exec_agent_reply(s).await,
        Step::AgentIntervene(s) => self.exec_intervene(s).await,
        Step::Loop(s)        => self.run_loop(s).await,
        Step::LoopBreak      => return Ok(StepOutcome::Break),
        Step::ScriptRun(s)   => self.exec_script(s).await,
        Step::ContextSet(s)  => self.exec_context_set(s).await,
        Step::PromptMerge(s) => self.exec_prompt_merge(s).await,
        _ => unreachable!("UseSequence must be expanded at resolve time"),
    };

    // on failure, run handler; on success, bind output to context
    match outcome {
        Ok(value) => {
            if let Some(out) = &node.output {
                self.ctx.set(out, value);
            }
            Ok(StepOutcome::Continue)
        }
        Err(e) => self.handle_failure(node, e).await,
    }
}
```

### LLM step — envelope detection

After every LLM call, the executor checks the response type before binding output:

```rust
async fn exec_llm(&mut self, step: &LlmCompleteStep) -> Result<ContextValue, DslError> {
    let prompt = self.ctx.render(&step.prompt)?;
    let raw = self.llm.complete(&prompt).await?;

    let envelope: LlmEnvelope = serde_json::from_str(&raw)
        .unwrap_or_else(|_| LlmEnvelope::result(raw));

    // run validators before returning
    self.validate(&envelope, &step.validators)?;

    // intervention is an outcome, not an error — surface it upward
    if envelope.kind == EnvelopeKind::Intervention {
        return Err(DslError::Intervention(envelope.into()));
    }

    Ok(ContextValue::from(envelope))
}
```

### Function calls — isolated scope

```rust
async fn exec_fn(&mut self, step: &FnCallStep) -> Result<ContextValue, DslError> {
    let func = self.handles.resolve_fn(&step.func)?;

    // render inputs in caller's context, create isolated child scope
    let inputs = step.inputs.iter()
        .map(|(k, v)| Ok((k.clone(), self.ctx.render(v)?.into())))
        .collect::<Result<IndexMap<_, _>, DslError>>()?;

    let child_ctx = self.ctx.child_scope(inputs);

    // run function's steps in child executor
    let mut child = StepExecutor { ctx: child_ctx, ..self.clone() };
    let outcome = child.run(&func.body.steps).await?;

    match outcome {
        ExecutorOutcome::Replied(val) => Ok(val),
        ExecutorOutcome::Intervened(req) => Err(DslError::Intervention(req)),
        ExecutorOutcome::Aborted(reason) => Err(DslError::Aborted(reason)),
        ExecutorOutcome::Failed(e) => Err(e),
    }
}
```

Function return is **explicit** only: the executor treats a step with `run: fn.return` as the only way to produce a function return value. When the child executor runs a function's steps and hits `fn.return`, it yields `StepOutcome::Reply(value)` and the top-level `run()` returns `ExecutorOutcome::Replied(val)`; there is no implicit last-step output.

---

## Script Engine

Rhai is embedded as a sandboxed engine. Context variables are injected as a scope; side-effecting calls are registered as engine functions.

```rust
pub struct ScriptEngine {
    engine: rhai::Engine,
}

impl ScriptEngine {
    pub fn new(handles: AgentHandles) -> Self {
        let mut engine = rhai::Engine::new();

        // disable filesystem and network access
        engine.set_max_operations(100_000);
        engine.disable_symbol("eval");

        // register side-effecting built-ins
        engine.register_fn("log", move |level: &str, msg: &str| { ... });
        engine.register_fn("send", move |agent: &str, payload: &str| { ... });

        Self { engine }
    }

    pub fn run(&self, src: &str, ctx: &StepContext) -> Result<ContextValue, DslError> {
        let mut scope = rhai::Scope::new();
        for (k, v) in ctx.vars.iter() {
            scope.push_dynamic(k, to_rhai(v));
        }
        let result = self.engine.eval_with_scope::<rhai::Dynamic>(&mut scope, src)?;
        Ok(from_rhai(result))
    }
}
```

---

## Error Model

DSL errors are structured and carry source location where possible.

```rust
pub enum DslError {
    Parse     { file: PathBuf, line: usize, message: String },
    Resolve   { symbol: String, message: String },
    Template  { expr: String, message: String },
    Validate  { rule: String, message: String },
    Script    { message: String },
    Shell     { exit_code: i32, stderr: String },
    Llm       { message: String },
    Intervention(InterventionRequest),   // not a true error — bubbles up as outcome
    Aborted   { reason: String },
    Timeout   { step: String },
}
```

`Intervention` is carried as a `DslError` internally so it can bubble up through the step call stack without being caught by failure handlers — only the top-level executor loop handles it.

---

## Open Questions

- Template engine: roll a minimal one or use `tera` / `minijinja` for a battle-tested impl?
- Function versioning and pinning for shared `lib` and `.functions`
- Hot-reload: watch YAML files for changes and re-resolve without restarting the process?
- Should loops support `for item in {{ list }}` iteration, or only `while`-style `break_if`?