# Backend MVP — Build plan by section

This document breaks the Rust backend MVP into **logical, sectioned build steps** (A through N). Use it for build planning: point to a section (e.g. "Section A") and say "make a build plan for section A" to get implementation tasks scoped to that section. Implement and test each section before moving on.

**Scope:** Rust backend only — crates in `crates/` plus the `mmm` binary. No frontend/Tauri. No persistence until Section H (Durability).

**Reference:** [architecture.md](architecture.md) for types and runtime model; [repo-layout.md](repo-layout.md) for crate responsibilities.

---

## Section A: Orchestrator and simulated plans

**Status: DONE**

**Goal:** Run the orchestrator with **dummy plans** and **simulated agents**; no DSL, no real tools. Binary runs and logs to console; one plan starts, "agents" pass messages, plan completes.

**Crates:** `runtime`, `mmm`.

**Deliverables:**

- **runtime**
  - Types: `PlanId` (4-char deterministic hash of plan name), `AgentId` (`{plan_id}-{role}-{number}`), `Message` (id, from, kind, payload), `Handle` (agent_id, tx), `PlanCmd` (Start, Stop, Pause), `PlanResult`.
  - Orchestrator: `plan_registry: Map<PlanId, Handle>`, `join_set: JoinSet<PlanResult>`, ability to spawn a plan agent and register its handle.
  - Plan agent (stub): holds in-memory dummy plan (name, goal, list of agent roles); on Start, spawns N **simulated agents** (async tasks with mpsc inbox, each has Handle to others); runs a trivial flow (e.g. one send to one agent, that agent replies); reports `PlanResult` to orchestrator; responds to Stop.
- **mmm binary:** Create orchestrator; build 1–2 dummy plans (in-memory structs); send Start for one plan; log to console (e.g. "plan started", "agent X sent to Y", "plan completed"); run until plan completes or timeout; exit.

**Tests:**

1. `PlanId::from_plan_name` is deterministic and length ≤ 4.
2. `AgentId` format.
3. Optional: orchestrator registers plan handle and receives one PlanResult.

**Acceptance:** `cargo run -p mmm` runs and prints console logs showing plan start, simulated message pass, and plan completion.

---

## Section B: Plan agent with in-memory task DAG

**Status: DONE**

**Goal:** Plan agent drives a **task DAG** (in-memory steps with dependencies); still no DSL file. Simulated agents still only echo/pass messages. Multiple tasks can be ready and run concurrently (e.g. two steps that both depend on one prior step).

**Crates:** `runtime`.

**Deliverables:**

- **runtime**
  - DAG representation (task id → list of dependency task ids); build DAG from in-memory step list with `depends_on`.
  - Task states: Created, Delegated, Running, Completed, Failed, Exhausted.
  - Plan agent: maintain `task_graph`, `tasks: Map<TaskId, TaskState>`, **ready set** (tasks whose dependencies are all Completed); on tick, for each ready task, delegate to simulated agent (send message), mark Delegated/Running; when agent replies, mark Completed and recompute ready set; when all tasks terminal, report PlanResult.
- Dummy plan in mmm binary updated to include 2–3 steps with `depends_on` so at least two steps can run in parallel after the first completes.

**Tests:**

1. DAG ready set: after completing task A, tasks B and C that depend only on A are ready.
2. Task state transitions (Delegated → Running → Completed).

**Acceptance:** Binary runs; logs show tasks completing in DAG order and at least two tasks running concurrently where allowed.

---

## Section C: Workspace and config

**Status: DONE**

**Goal:** **Workspace** crate: resolve global dir `~/.mmm`, current workspace (cwd if it contains a workspace marker, e.g. `.mmm` dir). Optional: load config (e.g. LLM endpoints) from workspace. No integration with orchestrator yet beyond possibly passing workspace root into mmm.

**Crates:** `workspace`, optionally `mmm` (read workspace root at startup and log it).

**Deliverables:**

- **workspace:** `resolve_global_dir() -> PathBuf` (~/.mmm), `resolve_current_workspace(cwd) -> Option<PathBuf>`, `load_config(path) -> Option<WorkspaceConfig>` (minimal struct). See [architecture](architecture.md) Workspace section.
- **mmm:** On startup, resolve and log "global: ...", "workspace: ..." (or "no workspace").

**Tests:**

1. With temp dir containing `.mmm`, `resolve_current_workspace` returns that dir.
2. Without marker, returns None.
3. `resolve_global_dir` returns path under env HOME.

**Acceptance:** `cargo run -p mmm` logs workspace paths; unit tests pass.

---

## Section D: DSL — parse and resolve

**Status: DONE**

**Goal:** **dsl** crate: parse YAML into AST, resolve imports and validate; produce `CompiledDefinition` for Plan/Agent. No executor yet. Plan/agent definitions still not wired into runtime for execution.

**Crates:** `dsl`.

**Deliverables:**

- **dsl:** AST types (per [dsl-spec.md](dsl-spec.md)), parser (YAML → raw AST), resolver (resolve imports, validate symbols), error types. Public API: `parse(yaml_str) -> RawDefinition`, `resolve(raw, loader) -> CompiledDefinition`. Focus on Plan and Agent kinds; minimal Function/Library if needed for imports.

**Tests:**

1. Parse a minimal plan YAML (name, goal, agents, steps with run/with/output).
2. Resolve a plan that imports nothing.
3. Resolve a plan that imports one library or agent; mock file loader.

**Acceptance:** `cargo test -p mmm-dsl` passes; no integration with mmm binary yet.

---

## Section E: DSL — executor and plan integration

**Status: DONE**

**Goal:** **dsl** executor runs a compiled plan's steps (DAG); **runtime** plan agent loads a `CompiledDefinition` (from dsl) and drives execution via executor. For MVP, plan agent runs executor for plan-level steps (agent.send = send to handle, agent.receive = wait for reply); the "agents" are still simulated (echo back) so no real agent loop yet. End-to-end: load one plan from YAML file (in workspace or test fixture), run via orchestrator, complete.

**Crates:** `dsl`, `runtime`, `mmm`.

**Deliverables:**

- **dsl:** Executor (async step runner) for plan steps: context, template engine, step dispatch (agent.send, agent.receive, agent.reply, etc.). For MVP, agent.send/receive/reply use cross-task channels (runtime provides handles). Executor runs steps in DAG order (ready set).
- **runtime:** Plan agent accepts a `CompiledDefinition` (from dsl); builds task DAG from compiled steps; spawns one agent task per agent role (simulated: echo back); plan agent runs executor for plan-level steps.
- **mmm:** Load plan from file (workspace or path arg); parse + resolve; pass to orchestrator; run plan; log completion.

**Tests:**

1. Executor runs a 3-step sequence (receive, send, reply) with mock context.
2. Integration: parse YAML plan, resolve, run plan agent once, verify one completion.

**Acceptance:** `cargo run -p mmm -- path/to/plan.yaml` (or default plan in workspace) runs and plan completes; logs show steps executing.

---

## Section F: Agent loop with stub tools

**Status: DONE**

**Goal:** **agent** crate: agent loop (receive message, build prompt from template, call tools, send reply). Tools are **stubs** (e.g. return fixed string or echo payload). Plan agent spawns real agent tasks that run this loop; replace simulated agents with real agent loop using stub tools.

**Crates:** `agent`, `runtime`, `dsl`, `mmm`.

**Deliverables:**

- **agent:** Agent loop: recv from inbox, fill prompt template from message + context, call `Tool` trait (stub impl returns constant or echo), send result to caller via Handle. Integrate with runtime (Handle, Message) and dsl (template from agent definition). One agent task = one async loop.
- **runtime:** Plan agent spawns agent tasks from compiled plan's agent defs; injects handles; sends task messages; agents run loop and reply.

**Tests:**

1. Agent loop: given one message and stub tool returning "ok", sends reply with expected payload.
2. Two agents: A sends to B, B (stub tool) replies; A receives reply.

**Acceptance:** Plan with two agents (e.g. pm, coder) runs; pm sends task to coder; coder processes with stub tool and replies; plan completes.

---

## Section G: Tools — LLM (Anthropic) and Shell

**Status: DONE**

**Goal:** **tools-llm** (Anthropic client) and **tools-shell** (tokio process); wire into agent via trait or concrete tool type. Plan/agent definitions can specify `llm` or `shell`; agent loop invokes real tool instead of stub.

**Crates:** `tools-llm`, `tools-shell`, `agent`, `runtime` (if tool types live there).

**Deliverables:**

- **tools-llm:** Anthropic API client (async HTTP): assemble messages, call API, return completion. Config: endpoint, model, api key (env or config). Implement `LlmTool` or whatever interface agent expects.
- **tools-shell:** Run command via `tokio::process::Command`, capture or stream stdout/stderr, timeout. Implement `ShellTool`.
- **agent:** Replace stub with dispatch to real LlmTool/ShellTool when agent def allows; fallback or config for "no API key" (e.g. stub or skip).

**Tests:**

1. tools-llm: mock HTTP server returns 200 + completion; client returns parsed response.
2. tools-shell: run `echo hello`, capture stdout.

**Acceptance:** Plan with one agent that uses `llm` runs against real Anthropic (or mock); plan with one agent that uses `shell` runs a command and returns output.

---

## Section H: Durability — task log and recovery

**Status: DONE**

**Goal:** Plan agent writes **NDJSON task log** (plan_id, instance_id, task_id, agent_id, ts, event, …) to workspace; optional state.json snapshot. On startup, if plan was running, replay log and restore task state (or resume).

**Crates:** `runtime`, `workspace` (for log path).

**Deliverables:**

- **runtime:** TaskLog writer: append one JSON line per event (Delegated, Running, Completed, Failed, …); required fields plan_id, instance_id, task_id, agent_id. Path: `workspace/logs/plans/<plan_id>/<instance_id>/tasks.log` (PlanManager provides instance_id for each run; see [architecture](architecture.md) PlanManager and InstanceId). Plan agent: before each state transition, write log entry; on init, optionally load state from state.json or replay tasks.log.

**Tests:**

1. Write 3 entries, read file, parse lines, assert fields.
2. Replay log into in-memory task state; assert correct states.

**Acceptance:** Run plan; kill; restart (or separate recover path); verify log exists and replay restores state or completes plan.

---

## Section I: End-to-end backend

**Status: DONE**

**Goal:** **Full backend:** workspace resolution, load plan/agents from workspace (YAML), orchestrator, plan agent with DAG and durability, agents with LLM + shell tools, mmm binary with CLI (e.g. `run <plan-name>`, `list`). Consolidate and fix any integration gaps; document runbook.

**Crates:** All. **mmm:** CLI (clap or minimal args), list plans in workspace, run plan by name, log to console and to plan log.

**Deliverables:**

- **mmm:** CLI: `mmm run <plan-name>`, `mmm list` (optional). Load workspace, load plan from `workspace/plans/<name>.yaml` (or agents from workspace/agents), run via orchestrator. Console logging + file logging.
- Integration tests (optional): run a minimal plan from fixtures; assert completion and log lines.

**Acceptance:** From repo root, `cargo run -p mmm -- run my-plan` runs the plan in current workspace; task log written; completion logged.

---

## Section J: Library structure and thin CLI

**Status: DONE**

**Goal:** Move "run" and "list" logic out of the binary into the runtime (or a small core layer) so the **mmm** binary only parses CLI args and instantiates config, then calls into the library. Enables reuse from a future Tauri app.

**Crates:** `runtime`, `workspace`, `mmm`.

**Deliverables:**

- **Library API:** Plan resolution (resolve plan path from workspace + name/path), list plan names; run plan (load, build spawner, start via PlanManager, wait for result or return handle). Config: workspace root, content root, tool config built once from CLI + workspace.
- **mmm:** Reduced to clap parsing, resolve workspace/content root, build config, call library `run_plan` or `list_plans`; no business logic for how to run or list.
- Tests: list plans in temp workspace; run plan from fixture.

**Acceptance:** run/list live in library; mmm parses args and calls library.

---

## Section K: Long-running orchestrator command loop

**Status: DONE**

**Goal:** The orchestrator (or a wrapper) runs as a **long-lived process** that accepts **commands** (Run, List, Stop) over a channel instead of "run once and exit." CLI can start the loop, send one command, and wait or exit; future Tauri app keeps the loop running.

**Crates:** `runtime`, `mmm`.

**Deliverables:**

- **Command type:** e.g. `OrchestratorCmd::Run { target }`, `OrchestratorCmd::List`, `OrchestratorCmd::Stop { instance_id }`, `OrchestratorCmd::Shutdown`.
- **Loop:** Select on command channel and join_set; for Run resolve/start plan and optionally wait for PlanResult; for List return plan names; for Stop send Stop to plan handle.
- **Library API:** e.g. `OrchestratorSession` or `run_orchestrator_loop(config, cmd_rx, result_tx)`. mmm creates session, sends one command, handles response, exits.
- Tests: send List get names; send Run get PlanResult.

**Acceptance:** Command channel (Run, List, Stop); loop runs until shutdown; mmm sends one command.

---

## Section L: Agent factory — built-in functions and fn.call

**Status: DONE**

**Goal:** Enable the **agent factory** pattern: plans can call **built-in functions** (e.g. **workspace.snapshot**, **dsl.resolve**) via a **fn.call** step. Executor and function registry; no TUI yet.

**Crates:** `dsl`, `workspace`, `runtime`.

**Deliverables:**

- **Executor:** Add support for **Step::FnCall**: resolve function name and args from `with`, call **function registry**, put result in context.
- **Function registry:** Maps names (e.g. workspace.snapshot, dsl.resolve, workspace.write) to async implementations. Registry built in runtime/dsl and passed into executor or backend.
- **Built-ins:** workspace.snapshot (serialize workspace DSL context for LLM); dsl.resolve (run resolver on YAML string, return resolved def or error); optionally workspace.write (write content under workspace).
- Test: minimal plan with one fn.call step; assert context output.

**Acceptance:** workspace.snapshot, dsl.resolve (and optionally workspace.write); executor runs FnCall and stores result in context.

---

## Section M: Calling tools from plans and agents

**Status: DONE**

**Goal:** Ensure tools are **actually invoked** in (1) the **agent loop** (LLM, shell) and (2) **plan-level steps** (e.g. factory plan using llm.complete and prompt.merge). Solidify tool dispatch; add executor step types so factory can run end-to-end.

**Crates:** `agent`, `dsl`, `runtime`, `tools-llm`, `tools-shell`.

**Deliverables:**

- **Agent loop:** When agent has llm and/or shell, invoke the right tool (not only first); extend to tool selection (e.g. by message kind or named dispatch) so multi-tool agents work.
- **Executor step types:** prompt.merge (merge system + user prompt from context); llm.complete (call LLM with prompt from context, workspace config, optional validation). So a plan with fn.call, prompt.merge, llm.complete, agent.reply can run without delegating to an agent.
- Config (LLM, shell) available where executor runs.
- Tests and acceptance: factory-style plan runs (load context via fn.call, merge prompt, call LLM, reply).

**Acceptance:** Agent loop dispatches to LLM/shell per agent def; executor supports prompt.merge and llm.complete; minimal factory-style plan runs.

---

## Section N: Complete missing DSL features (including Rhai)

**Status: DONE**

**Goal:** Implement all DSL features specified in [dsl-spec.md](dsl-spec.md) and [dsl-implementation.md](dsl-implementation.md) that are not yet implemented. **Rhai is not supported yet** — the dsl crate has no `script.rs` and no `rhai` dependency; the executor only implements AgentSend, AgentReceive, and AgentReply; all other step types return `UnimplementedStep`.

**Crates:** `dsl`.

**Deliverables:**

- **Rhai script engine:** Add `rhai` dependency to mmm-dsl; add `script.rs` module with sandboxed Engine (max operations, no eval), context injection as scope, ContextValue to/from rhai::Dynamic mapping, optional built-ins (e.g. log, send). Executor implements **Step::ScriptRun**: resolve `source` or `file` from `with`, run script with current context, store result in context and optional `output`.
- **Validator execution:** ValidatorRule already has `Script { lang, source }`. When validating LLM output (after LlmComplete steps in Section M), run the step's `validate` list: envelope, payload_matches, payload_not_matches, max/min length, and **script** (when `lang: rhai`, evaluate with llm_response in scope; script returns bool). On first failure, trigger on_failure or return error.
- **Remaining executor step types:** **ContextSet** — bind `with` key/value(s) into context (template-rendered). **AgentIntervene** — produce intervention outcome; backend or executor returns StepOutcome::Intervene so plan agent can suspend and resume. **Loop / LoopBreak** — run steps in a loop until condition or loop.break; executor implements run_loop and StepOutcome::Break (resolver already expands UseSequence and Loop).
- Tests for script.run, validator script rule (e.g. Rhai rejects payload containing "unwrap()"), loop/loop.break, context.set.

**Tests:**

1. script.run with inline source and context vars returns expected value.
2. Validator rule `script` with lang rhai rejects payload containing "unwrap()".
3. Loop with condition and loop.break completes.
4. context.set then next step sees bound value.

**Acceptance:** A plan or agent step can use `run: script.run` with Rhai; LLM steps can use `validate: [ { rule: script, lang: rhai, source: "..." } ]`; loops and context.set work in the executor.

---

The following sections (O–R) extend the backend with durability, multi-LLM config, agent pools, and remaining DSL steps.

## Section O: Orchestrator state store and recovery

**Status: DONE**

**Goal:** Persist plan state to the workspace and recover Running/Recovering plans on startup; add heartbeats from plan agents so the orchestrator can detect crashes and initiate recovery.

**Crates:** `runtime`, `workspace`.

**Deliverables:**

- **State store:** New type (e.g. `PlanStateStore` or under `workspace`) that reads/writes plan state under the workspace (e.g. `workspace/logs/orchestrator/state.json` or per-plan state files). States: Defined, Running, Suspended, Recovering, Completed, Failed (per [architecture.md](architecture.md) "Orchestrator — Plan Lifecycle").
- **Orchestrator:** On startup, load state store; for each plan in Running or Recovering, call a recover path (spawn plan agent with recover flag so it replays task log and resumes). Leave Suspended/Completed/Failed as-is.
- **Heartbeats:** Plan agents periodically send a heartbeat to the orchestrator (e.g. over a dedicated channel or with PlanResult::Heartbeat). Orchestrator tracks last heartbeat per plan; if N consecutive heartbeats are missed, treat plan as crashed and initiate recovery (restart plan agent, replay log).
- **Persistence:** On plan start/stop/suspend/complete/fail, orchestrator updates state store.

**Tests:** State store round-trip; orchestrator startup with one saved Running plan restarts it; (optional) missed heartbeats trigger recovery.

**Acceptance:** Restart mmm after starting a plan; orchestrator reloads state and restarts the plan in Recovering; task log replay used to restore task state.

---

## Section P: Multi-LLM providers and config

**Status: DONE**

**Goal:** Support multiple LLM providers (Anthropic, Google, OpenAI, Ollama) via workspace config and per-call options; pass provider, model, and params (temperature, max_tokens, etc.) when invoking LLM from agent loop and from plan-level llm.complete.

**Crates:** `workspace`, `tools-llm`, `agent`, `dsl`, `runtime`, `mmm`.

**Deliverables:**

- **Workspace config:** Extend [WorkspaceConfig](crates/workspace/src/lib.rs) (or config schema) with per-provider settings: e.g. `llm.providers.anthropic`, `llm.providers.openai`, etc., each with optional `endpoint`, `api_key_env`, `default_model`, and optional `defaults` (temperature, max_tokens). Optional named profiles that reference a provider + overrides.
- **Agent/plan LLM config:** When building tools and when running llm.complete, read agent/plan `tools.llm` (and step-level overrides if specified in spec): `provider`, `model`, `temperature`, `max_tokens`, and any other supported params. Resolve provider and model from workspace config when not fully specified.
- **LlmRunner / build_tools:** Plan-level `LlmRunner` and agent `build_tools` use config + optional step/agent overrides to select provider (e.g. `create_provider` in [tools-llm](crates/tools-llm/src/llm.rs)), model, and params for each call. Remove hardcoded Anthropic-only path.
- **Threshold and other settings:** Document or add any "threshold" and other settings used by the product (e.g. max_tokens, temperature, top_p) in config and in DSL so they can be passed through to each LLM provider.

**Tests:** Config load with multiple providers; build_tools / LlmRunner use specified provider and model from config and from agent YAML.

**Acceptance:** Workspace config defines two providers (e.g. Anthropic and OpenAI); a plan or agent can specify `provider: openai` and `model: gpt-4` and the correct backend is used with the right params.

---

## Section Q: Agent pools

**Status: DONE**

**Goal:** Plan agent spawns **pools** when an agent def has `pool` config; pool exposes a single logical handle with round-robin (or least-busy) dispatch; support sending messages to multiple agents (e.g. broadcast to pool or explicit list of roles).

**Crates:** `runtime`, `dsl`, `mmm`.

**Deliverables:**

- **Pool runtime:** When spawning agents from a plan, if `AgentRef` has `pool: { min, max }`, spawn `min` (or 1) agent tasks and maintain a pool handle that dispatches incoming messages to one member (round-robin or least-busy). Implement spawn_one/reap_one for scaling within min/max if time permits.
- **Single logical handle:** Plan agent and executor see one handle per role (e.g. "coder"); internally it is either one agent or a pool. No change to executor step semantics for single `to:`.
- **Send to multiple agents:** Extend `agent.send` semantics so `to` can be a list of agent names (e.g. `to: [coder, qa]`). Executor sends to each and gathers replies (e.g. collect into a list in context, or define a clear output shape). AST/parser: allow `to` as string or list of strings; executor and backend resolve to multiple handles and fan-out.
- **Two-agent plan update:** Modify [.mmm/plans/two-agent.yaml](.mmm/plans/two-agent.yaml) (or add a variant like `two-agent-pool.yaml`): make one role a pool (e.g. coder with `pool: { min: 2, max: 4 }`), and add at least one step that sends to multiple agents (e.g. send to both pm and coder, or to pool) to demonstrate pools and multi-recipient send.

**Tests:** Plan with one pooled role runs; messages are dispatched to pool members; send to list of two agents yields two replies and correct context output.

**Acceptance:** `mmm run two-agent-pool` (or updated two-agent) runs with coder as a pool; one step sends to multiple agents and plan completes with combined behavior.

---

## Section R: Remaining DSL features (shell.exec, mcp.call)

**Status: DONE**

**Goal:** Implement the remaining executor step types so no step hits `UnimplementedStep`: **shell.exec** at plan/agent level, and **mcp.call** (stub or full MCP client). Optionally complete any small DSL gaps (e.g. filters, validator edge cases) noted in dsl-spec/dsl-implementation.

**Crates:** `dsl`, `runtime`, `tools-shell`, optionally new `mcp` or `tools-mcp` crate.

**Deliverables:**

- **shell.exec in executor:** Add `Step::ShellExec(s) => self.exec_shell_exec(s).await` in the executor. Resolve `command`, `working_dir`, `stdin`, `pipes` from step `with` (templates). Call a shell runner (runtime or tools-shell) and return stdout, stderr, exit_code in context. Reuse or mirror agent loop's shell tool behavior; workspace config for timeouts/sandbox if needed.
- **mcp.call in executor:** Add `Step::McpCall(s) => self.exec_mcp_call(s).await`. Minimal: resolve tool name and args from `with`, call a registry of MCP tool stubs or a real MCP client, return result in context. Full: MCP client crate, discover tools from workspace/config, register in function/tool registry and pass schemas to workspace.snapshot; if scope is "stub only," document that full MCP discovery is deferred to a later section.
- **DSL gaps:** If dsl-spec or dsl-implementation lists missing filters, validator rules, or step options, add them in this section or call out in "Tests" so they are not forgotten.

**Tests:** Executor test for shell.exec (mock or real `echo`); executor test for mcp.call (stub registry returns fixed value). Integration: plan with one shell.exec and one mcp.call step completes.

**Acceptance:** A plan or agent step can use `run: shell.exec` and `run: mcp.call` without UnimplementedStep; results bound to context as specified in the spec.

---

## Section S: DSL feature complete (pipes, explicit fn.return; filters skipped)

**Status:** (new)

**Goal:** Make the DSL feature-complete for the next batch: add **shell.exec pipe** support and **explicit function return** (`fn.return`). Defer template filters.

**Crates:** `dsl`, `runtime`, `tools-shell` (if pipe execution touches shell runner).

**Deliverables:**

- **fn.return step**
  - **AST:** Add `FnReturn(FnReturnStep)` to [crates/dsl/src/ast.rs](crates/dsl/src/ast.rs); `FnReturnStep { with }` (e.g. `value` key). Parser: handle `run: fn.return` in [crates/dsl/src/parser.rs](crates/dsl/src/parser.rs).
  - **Executor:** In [crates/dsl/src/executor.rs](crates/dsl/src/executor.rs), add `Step::FnReturn(s) => ...`; implement `exec_fn_return`: render `with.value`, return `StepOutcome::Reply(value)` so that when the executor is running a function's steps, completion is treated as `ExecutorOutcome::Replied(val)` and returned to the caller. Resolver: allow `fn.return` only inside Function bodies (optional validation).
  - **Spec:** Document in [dsl-spec.md](dsl-spec.md) / [dsl-implementation.md](dsl-implementation.md) that function return is **explicit** (no implicit last-step output); close the open question in dsl-implementation.

- **Shell exec pipes**
  - **Spec:** Pipes already described in [dsl-spec.md](dsl-spec.md) (Shell Pipes): `pipe.stdout` / `pipe.stderr` with `to: <agent>`, `into: <var>`, optional `level`. AST already has `ShellExecStep.pipe` (e.g. in [crates/dsl/src/ast.rs](crates/dsl/src/ast.rs) as optional pipe structure).
  - **Executor:** In `exec_shell_exec`, if `pipe` is present:
    - Run the command with stdout/stderr streaming (e.g. via `tokio::process::Command` and line-by-line or chunk reading).
    - For each `into: <var>`: accumulate that stream into a string and set it on context (or merge into step output map so `output` can still be the usual `{ stdout, stderr, exit_code }` plus any pipe-captured vars).
    - For each `to: <agent>`: optionally forward lines/chunks to the backend (send to role); if backend does not support streaming, document that `to` is best-effort or defer full agent streaming to a later section.
  - **Scope:** Implement at least **capture** (`into`) so that subsequent steps can use `{{ test_errors }}`; **forward to agent** (`to`) can be stub or best-effort to unblock factory flows. Skip filters (e.g. template filters beyond existing) for this section.

- **Skip:** Template filters beyond what exists; no new filter types in this section.

**Tests:**

1. `fn.return`: function with one step that does `run: fn.return` with `value: "{{ x }}"`; caller gets that value in context.
2. `shell.exec` with `pipe.stderr.into: err`; assert context has captured stderr in the named var and step output still has exit_code/stdout/stderr.

**Acceptance:** A plan or agent can call a function that ends with `fn.return` and receives the returned value; shell.exec with `pipe` populates context (and optionally forwards to agent) per spec.

---

## Section T: User-defined functions and fn.call

**Status:** (new)

**Goal:** Allow **user-defined functions** (from `.functions/*.yaml` and `lib/functions.yaml`) to be **called** via `fn.call`. The registry resolves both built-ins and compiled user definitions; for user functions, run the function's steps in a child executor with isolated context and return on `fn.return`.

**Crates:** `dsl`, `runtime`, `workspace`.

**Deliverables:**

- **Loading and resolution**
  - Ensure the resolver and loader (e.g. in runtime or workspace) load **function** definitions from the workspace (e.g. `functions/*.yaml`, `lib/functions.yaml`) and that they are part of the **registry** or a **symbol table** available at plan run time. Plans/agents that `import` a function already get it in the symbol table; the executor's `fn.call` currently only uses the **built-in** registry.
  - **Unified function registry:** Extend the concept of "function registry" so that `fn.call` can resolve a name to either (a) a built-in (workspace.snapshot, dsl.resolve, workspace.write) or (b) a compiled user function (CompiledDefinition with kind Function). Reference: [dsl-implementation.md](dsl-implementation.md) "Function calls — isolated scope".

- **Execution of user functions**
  - When the registry's `call(name, args)` is invoked for a **user function**: build a child context from the function's declared `inputs` (map args to context, e.g. `inputs.working_dir` → context var); run the function's **steps** in a child executor (same executor type, with child context and no agent handles / or pass-through as needed); run until completion. When a step is **FnReturn**, executor returns `StepOutcome::Reply(value)` and the top-level `run()` yields `ExecutorOutcome::Replied(val)`; that value is the result of the function call. If the function ends without `fn.return`, treat as error or implicit return of last output (spec: explicit return only, so require at least one fn.return on success path).
  - **Runtime:** Build a registry implementation (e.g. in [crates/runtime/src/fn_registry.rs](crates/runtime/src/fn_registry.rs)) that holds both built-ins and a map of compiled user functions (name → CompiledDefinition). When building the plan, resolve all imported functions and register them; pass this combined registry into the executor.

- **Inputs/outputs**
  - Function `inputs` from YAML are passed via `with` in `fn.call`; map them into the child context (e.g. `inputs.working_dir` → `working_dir` in context for templates). Function `outputs` are declarative; the actual return value is what `fn.return` provides (single value or structured map).

**Tests:**

1. User function in `.functions/` with `inputs` and steps ending in `fn.return`; plan step `fn.call` with `fn: my_func`, args in `with`; assert context after call has the returned value.
2. Built-in and user function in the same plan; both succeed.

**Acceptance:** A plan can `import` a function from `.functions/` and call it with `fn.call`; the function's steps run in isolation and the return value from `fn.return` is stored in the plan's context.

---

## Section U: Agent factory readiness and first agent flows

**Status:** (new)

**Goal:** Confirm **what's missing** before starting work on the Agent Factory and first agent flows; implement any small gaps and add a short verification or checklist so the factory plan from [architecture.md](architecture.md) can run end-to-end.

**Crates:** All relevant (dsl, runtime, workspace, mmm).

**Deliverables:**

- **Readiness checklist (document in this section)**
  - **Done by S–T:** (1) DSL has explicit `fn.return` and shell exec pipes (capture, and optionally `to` agent). (2) User-defined functions are callable via `fn.call` (registry includes user functions; child executor runs steps and returns on `fn.return`). (3) Factory steps already supported: `fn.call` (workspace.snapshot, dsl.resolve, workspace.write), prompt.merge, llm.complete, validate, agent.reply.
  - **Still deferred (call out explicitly):** Human intervention flow (agent returns intervention envelope → chat/TUI → user responds → resume); full MCP integration; TUI/frontend. So "first agent flows" means: run the **factory plan** from the CLI (e.g. `mmm run factory-plan`) with a minimal description and have it generate and validate a definition and write to workspace; no TUI yet.

- **Verification**
  - Add or update a **factory-style plan** (e.g. in `.mmm/plans/` or fixtures) that: receives input (e.g. agent.receive from chat or a stub), loads context (fn.call workspace.snapshot), merges prompt, calls LLM, validates, calls dsl.resolve, optionally workspace.write, agent.reply. Optionally add a minimal "first agent" plan that uses a user-defined function (e.g. a small helper) to show functions and pipes in use.
  - Document in this section: "After S and T, we can start implementing the Agent Factory agent definition and wiring it into the orchestrator; Section U verifies the backend is ready."

- **Gaps to fix in U (if any)**
  - Any small integration gaps discovered when running the factory-style plan (e.g. suggested_path format, workspace.write path resolution, or snapshot shape expected by the factory). Fix only what's necessary to run the factory plan from architecture.

**Tests:**

1. Run factory-style plan from CLI: load context, merge prompt, llm.complete, validate, dsl.resolve on a minimal YAML string, workspace.write a file; assert file exists and content is valid.
2. Optional: plan that calls one user function and one shell.exec with pipe `into`; assert completion and context correctness.

**Acceptance:** Factory-style plan runs from `mmm run`; backend is ready to add the formal Agent Factory agent and first agent flows; remaining work (intervention, MCP, TUI) is clearly listed in Future.

---

## Future — backend work after Sections S–U

Backend work that remains after the sectioned build (S through U) is complete. Reference [architecture.md](architecture.md) for details.

- **Human intervention flow** — Agent returns intervention envelope; executor surfaces to plan agent; chat agent or TUI receives prompt/choices; user responds; response injected and agent resumes. Backend: intervention outcome type, suspension/resume, (with TUI) channel to frontend.
- **TUI / frontend integration** — Tauri app; backend long-lived loop (Section K); frontend sends commands (run, list, stop) and receives events (plan status, task log, intervention requests).
- **MCP full integration** — If Section R delivered only mcp.call stub: full MCP client, discovery from workspace/config, schemas in workspace.snapshot and agent context.
- **Shell exec pipes — full routing** — Section S adds pipe capture (`into`) and optionally forward (`to`). Any remaining real-time routing refinements (e.g. line-level to log agents, level filtering) and performance considerations.
- **Plan-level durability refinements** — state.json snapshot format and replay semantics; optional resume of in-flight plans with finer granularity.
- **Function versioning and hot-reload** — dsl-spec open questions: function versioning/pinning; watch YAML and re-resolve without restart.
- **Template filters** — Additional filters beyond those implemented in executor context (deferred from Section S).
- **Testing and runbooks** — Integration test suite; runbook for "run plan from workspace," "recover after kill," "factory generates and validates agent," "multi-provider and pool plans."

---

## Summary table

| Section | Status | Focus | Crates | Runnable / testable |
|---------|--------|--------|--------|---------------------|
| A | DONE | Orchestrator + dummy plans + simulated agents | runtime, mmm | Binary runs, console logs |
| B | DONE | Plan agent task DAG (in-memory) | runtime | Concurrent task execution |
| C | DONE | Workspace + config | workspace, mmm | Resolve paths, load config |
| D | DONE | DSL parse + resolve | dsl | Parse/resolve YAML |
| E | DONE | DSL executor + plan from YAML | dsl, runtime, mmm | Run plan from file |
| F | DONE | Agent loop + stub tools | agent, runtime, dsl, mmm | Real agent loop, stub tools |
| G | DONE | LLM (Anthropic) + Shell tools | tools-llm, tools-shell, agent | Real tools |
| H | DONE | Task log NDJSON + recovery | runtime, workspace | Persist and replay |
| I | DONE | End-to-end backend + CLI | all | `mmm run <plan>` |
| J | DONE | Library structure + thin CLI | runtime, workspace, mmm | run/list in library |
| K | DONE | Long-running orchestrator loop | runtime, mmm | Command channel, loop until shutdown |
| L | DONE | Agent factory: built-in functions + fn.call | dsl, workspace, runtime | workspace.snapshot, dsl.resolve, FnCall |
| M | DONE | Calling tools (agent + plan steps) | agent, dsl, runtime, tools-* | prompt.merge, llm.complete, factory-style plan |
| N | DONE | Complete missing DSL (Rhai, validators, loop) | dsl | script.run, validators, context.set, intervene, loop |
| O | DONE | Orchestrator state store + recovery + heartbeats | runtime, workspace | Restart recovers plans; heartbeats |
| P | DONE | Multi-LLM providers + workspace/config + per-call params | workspace, tools-llm, agent, dsl, runtime, mmm | Multi-provider and model selection |
| Q | DONE | Agent pools + send-to-multiple + two-agent variant | runtime, dsl, mmm | Pool dispatch; two-agent-pool run |
| R | DONE | shell.exec, mcp.call (and small DSL gaps) | dsl, runtime, tools-shell, (mcp) | shell.exec and mcp.call steps run |
| S | (new) | DSL feature complete: shell exec pipes, fn.return (explicit); skip filters | dsl, runtime, tools-shell | fn.return in function; shell pipe into/to |
| T | (new) | User-defined functions: load, resolve, fn.call runs user functions | dsl, runtime, workspace | fn.call to .functions/ definition |
| U | (new) | Agent factory readiness; first agent flows; verification | all | Factory-style plan runs from CLI |
