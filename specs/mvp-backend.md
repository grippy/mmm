# Backend MVP — Build plan by section

This document breaks the Rust backend MVP into **logical, sectioned build steps** (A through I). Use it for build planning: point to a section (e.g. "Section A") and say "make a build plan for section A" to get implementation tasks scoped to that section. Implement and test each section before moving on.

**Scope:** Rust backend only — crates in `crates/` plus the `mmm` binary. No frontend/Tauri. No persistence until Section H (Durability).

**Reference:** [architecture.md](architecture.md) for types and runtime model; [repo-layout.md](repo-layout.md) for crate responsibilities.

---

## Section A: Orchestrator and simulated plans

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

**Goal:** **Full backend:** workspace resolution, load plan/agents from workspace (YAML), orchestrator, plan agent with DAG and durability, agents with LLM + shell tools, mmm binary with CLI (e.g. `run <plan-name>`, `list`). Consolidate and fix any integration gaps; document runbook.

**Crates:** All. **mmm:** CLI (clap or minimal args), list plans in workspace, run plan by name, log to console and to plan log.

**Deliverables:**

- **mmm:** CLI: `mmm run <plan-name>`, `mmm list` (optional). Load workspace, load plan from `workspace/plans/<name>.yaml` (or agents from workspace/agents), run via orchestrator. Console logging + file logging.
- Integration tests (optional): run a minimal plan from fixtures; assert completion and log lines.

**Acceptance:** From repo root, `cargo run -p mmm -- run my-plan` runs the plan in current workspace; task log written; completion logged.

---

## Summary table

| Section | Focus | Crates | Runnable / testable |
|---------|--------|--------|---------------------|
| A | Orchestrator + dummy plans + simulated agents | runtime, mmm | Binary runs, console logs |
| B | Plan agent task DAG (in-memory) | runtime | Concurrent task execution |
| C | Workspace + config | workspace, mmm | Resolve paths, load config |
| D | DSL parse + resolve | dsl | Parse/resolve YAML |
| E | DSL executor + plan from YAML | dsl, runtime, mmm | Run plan from file |
| F | Agent loop + stub tools | agent, runtime, dsl, mmm | Real agent loop, stub tools |
| G | LLM (Anthropic) + Shell tools | tools-llm, tools-shell, agent | Real tools |
| H | Task log NDJSON + recovery | runtime, workspace | Persist and replay |
| I | End-to-end backend + CLI | all | `mmm run <plan>` |
