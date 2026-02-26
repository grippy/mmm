# MMM (Menagerie of Mechanical Machines)

This document describes the architecture of the MMM (Menagerie of Mechanical Machines) Rust TUI/CLI Agentic Orchestrator.

## Overview

A Rust TUI/CLI application. The orchestrator manages agent lifecycle and hands out handles. Agents communicate peer-to-peer via those handles — the orchestrator is not in the message path at runtime.

The repository is organized into a Rust workspace under `crates/`, a Tauri-based frontend under `frontend/`, and design docs under `specs/`. For the full layout and crate list, see **[Repository layout](repo-layout.md)**.

---

## Runtime Model

```
Orchestrator
  ├── spawns Plan agents
  ├── owns the plan registry (plan_id → Handle)
  └── supervises: restarts crashed plans

Plan agent
  ├── defined by the user (which agents, what goal)
  ├── spawns agent / agent pool per required agent
  ├── owns a local registry (role → Handle) for its agents
  └── supervises its own agents: restarts, reaps, scales pools

Agent (async task)
  ├── owns an inbox (mpsc Receiver)
  ├── exposes a Handle (mpsc Sender clone + metadata)
  ├── communicates peer-to-peer via handles (within the plan)
  ├── calls LLM  ──┐
  └── spawns shell  ┘  (its "tools")
```

Each agent is a long-lived `tokio::spawn`ed task. The orchestrator only knows about Plans. Plans know about their agents. Agents know about each other via handles injected by the Plan at spawn.

---

## Plan

A Plan is an agent. It is the unit of work a user defines and the orchestrator executes.

```
Plan
  ├── id              : PlanId              (4 chars, deterministic hash of name)
  ├── name            : String
  ├── goal            : String              (passed to agents as context)
  ├── agent_defs      : Vec<AgentDef>       (roles, prompts, tools, pool config)
  ├── task_graph      : DAG<TaskId>         (tasks = steps; edges = dependencies)
  ├── rx              : mpsc::Receiver<PlanCmd>
  ├── local_registry  : Map<AgentId, Handle>
  └── join_set        : JoinSet<AgentResult>
```

The plan agent tracks **plan tasks as a DAG (directed acyclic graph)**. Each node is a task (one-to-one with a step in the plan DSL); edges are dependencies (e.g. task B depends on the output of task A). A task is **ready** when all its dependencies have completed. The plan agent **schedules and runs ready tasks**, possibly **multiple at once** (independent/concurrent work). Plan completion is when all tasks in the DAG are in a terminal state (Completed, Exhausted, or skipped per policy). Task state (Created, Delegated, Running, Completed, Failed, Exhausted, Awaiting User) and re-delegation/timeouts apply per task as before.

### ID conventions

- **Plan ID** (`PlanId`): At most **4 characters**. Derived **deterministically** from a hash of the plan name (e.g. first 4 characters of the hex-encoded hash). Same plan name always yields the same plan_id. Used in paths, logs, and registries.
- **Instance ID** (`InstanceId`): Identifies a single **build/run** of a plan. New run = new instance (e.g. UUID); same instance id = resume or re-run (logs go to the same directory). PlanManager assigns or accepts instance_id; all plan logs use **instance_id in the folder path** so runs are partitioned: `workspace/logs/plans/<plan_id>/<instance_id>/`.
- **Agent ID** (`AgentId`): Format **`{agent_role}-{agent_number}-{plan_id}`** where `agent_role` is the role name (e.g. `coder`, `pm`, `chat`), `agent_number` is an integer defaulting to **1**, and `plan_id` is the plan's 4-char ID (e.g. `coder-1-a1b2`, `coder-2-a1b2` for a pool). Assigned when the plan agent spawns agents. The **display form** is prefixed with `@` (e.g. `@coder-1-a1b2`).

The Plan agent's lifecycle:
1. Receives a `Start` command from the orchestrator
2. Builds the task DAG from the plan definition (dependencies from step `depends_on` or inferred from template/output references)
3. Spawns each required agent (or pool) as defined; injects peer handles into agents that need them
4. Schedules **ready** tasks (all dependencies satisfied); may run multiple tasks concurrently
5. Monitors its `JoinSet` — restarts crashed agents; re-delegates failed/timed-out tasks per policy
6. Receives `Stop` or `Pause` from the orchestrator; propagates to its agents
7. When all tasks in the DAG are in a terminal state (or the plan is stopped), reports completion back to the orchestrator

The user builds a Plan definition in the TUI — selecting roles, writing prompts, configuring pools — before handing it to the orchestrator to run. A Plan definition is serializable (TOML/JSON) so it can be saved and replayed.

```
AgentDef
  ├── role          : AgentRole
  ├── system_prompt : String
  ├── user_prompt   : String
  ├── allowed_tools : Set<Tool>
  └── pool          : Option<PoolConfig>   (min/max if pooled)
```

---

## DSL

Plans, agents, libraries, and functions are defined in a YAML-based DSL. Definitions are parsed into an AST, resolved (imports, symbols, validation), then executed as an async step machine. The orchestrator and plan agents consume the resolved definitions to spawn and run agents.

Plan steps in the DSL form a **task DAG**: execution order is determined by dependencies. A step can declare `depends_on: [step-name, ...]` explicitly, or dependencies are inferred from which step `output` names appear in its `with`/templates. Steps with no unsatisfied dependencies can run concurrently. See [dsl-implementation.md](dsl-implementation.md) for the Plan Definition and `depends_on`.

For syntax, AST, resolver, and executor details, see the **[Agent & Plan DSL specification](dsl-spec.md)**.

For implementation details, see the **[Agent & Plan DSL implementation](dsl-implementation.md)**.

---

## Handle

A handle is the public interface to an agent. It wraps a channel sender and is cheap to clone and share. The `agent_id` follows the convention `{agent_role}-{agent_number}-{plan_id}` (see [ID conventions](#id-conventions)).

```
Handle
  ├── agent_id    : AgentId    (format: {role}-{number}-{plan_id})
  ├── role        : AgentRole enum
  ├── tx          : mpsc::Sender<Message>
  └── send(msg)   : async fn  (ergonomic wrapper)
```

The orchestrator maintains a registry of all live handles. When an agent needs to reach another agent, it either:
- receives the target handle at spawn time (injected dependency), or
- requests it from the orchestrator registry by role/ID

---

## Agent

Each agent is an async task that owns an `id` that is its `AgentId` (see [ID conventions](#id-conventions)).

```
Agent
  ├── id            : AgentId  (format: {role}-{number}-{plan_id})
  ├── role          : AgentRole
  ├── system_prompt : String
  ├── user_prompt   : String (template)
  ├── allowed_tools : Set<Tool>
  ├── rx            : mpsc::Receiver<Message>  (private inbox)
  └── handles       : Map<AgentId, Handle>     (peers it knows about)
```

The agent loop:
1. `recv()` a message from inbox
2. Build prompt from message + system/user prompt templates
3. Invoke allowed tools (LLM call, shell spawn)
4. Send results directly to peer handles

---

## Agent Pools

Some roles warrant a pool of identical agents (e.g. multiple `coder` instances running in parallel). The orchestrator manages pools as a unit:

```
AgentPool
  ├── role        : AgentRole
  ├── min / max   : pool size bounds
  ├── handles     : Vec<Handle>       (round-robin or least-busy dispatch)
  └── spawn_one() / reap_one()
```

A pool exposes a single logical handle. The pool itself is a lightweight async task that dispatches incoming messages to members.

---

## Tools

Tools are capabilities an agent may invoke. Declared at definition time; enforced at runtime.

### LLM Tool
- Assembles system + user prompt
- Calls a configured LLM endpoint (async HTTP)
- Returns completion text back into the agent's flow

**Provider backends:** The LLM tool supports multiple providers: **Anthropic**, **Google**, and **OpenAI**. Implementation order: **Anthropic first** (API shape, auth, model names); Google and OpenAI follow the same pattern (endpoint, model, params) and are added later. Config includes endpoint (or provider-specific base URL), model, params (temperature, etc.), and optionally a `provider` or `backend` field (`anthropic`, `google`, `openai`) so the tool can dispatch. Workspace config (Config View) holds LLM endpoint/config per provider or per named profile.

### Shell Tool
- Spawns a subprocess via `tokio::process::Command`
- Streams or collects stdout/stderr
- Returns exit code + output as a result message
- Shell agents are ephemeral — spawned per invocation, not long-lived agents

```
Tool
  ├── Llm   { provider?: Anthropic | Google | OpenAI, endpoint?, model, params }
  └── Shell { command, args, timeout, working_dir }
```

---

## Message

```
Message
  ├── id             : Uuid
  ├── correlation_id : Option<Uuid>   (links reply to request)
  ├── from           : AgentId
  ├── kind           : Task | Result | Query | Event | Log
  └── payload        : String
```

Messages flow directly between agents via handles. Log-kind messages are sent by agents themselves to the log agent handles they were given at spawn.

---

## Orchestrator

The orchestrator runs at startup and on demand. It does **not** sit in the message path and does **not** manage agents directly — Plans do.

Responsibilities:
- Accept Plan definitions from the TUI
- Spawn Plan agents and register their handles
- Monitor Plan health (via `JoinSet`); restart on crash
- Expose a control interface (TUI commands: run plan, stop plan, inspect)

```
Orchestrator
  ├── plan_registry  : Map<PlanId, Handle>
  ├── join_set       : JoinSet<PlanResult>
  └── control_tx     : Sender<OrchestratorCmd>   (from TUI)
```

Agents are entirely invisible to the orchestrator. It only sees Plans.

---

## PlanManager

The **PlanManager** owns **plan instance lifecycle** and ensures all plan logs are partitioned by instance_id.

Responsibilities:
- **Assign or accept instance_id** when starting a plan: `start_plan(plan)` creates a new InstanceId; `start_plan_with_instance(plan, instance_id)` uses the given id (e.g. for resume or re-run).
- Pass instance_id into the plan agent so the plan agent (and TaskLog) write under `workspace/logs/plans/<plan_id>/<instance_id>/`.
- Registry is keyed by InstanceId so multiple runs of the same plan can coexist; PlanManager wraps the Orchestrator and delegates spawn/join.

```
PlanManager
  ├── orchestrator     : Orchestrator
  ├── registry         : Map<InstanceId, PlanHandle>   (or delegate to orchestrator keyed by instance_id)
  ├── start_plan()     → (InstanceId, PlanHandle)
  └── start_plan_with_instance(plan, instance_id)  → (InstanceId, PlanHandle)
```

---

## Agent Roles (Initial Set)

| Role | Tools | Notes |
|---|---|---|
| `chat` | send | User I/O bridge; forwards input to agents, relays intervention requests to user |
| `pm` | llm, send | Plans, decomposes tasks, delegates |
| `coder` | llm, shell, send | Writes code; runs shell to test/build |
| `qa` | llm, shell, send | Validates output, runs tests |
| `reviewer` | llm, send | Reviews plans/code |
| `sys_logger` | — | Writes system/infra events to disk/buffer |
| `task_logger` | — | Writes task lifecycle events to disk/buffer |

### Chat agent — Human Intervention

Any agent can trigger a human intervention simply by returning a structured response from the LLM. The executor parses every LLM response and dispatches based on its `type` field — no rules needed.

**LLM Response Envelope**

All agents are instructed (via system prompt) to return JSON matching this envelope:

```json
{
  "type": "result" | "intervention" | "message",
  "payload": "..."
}
```

For interventions specifically:

```json
{
  "type": "intervention",
  "prompt": "The requirements mention both REST and GraphQL. Which should I target?",
  "kind": "choice",
  "choices": [
    { "key": "a", "label": "REST only" },
    { "key": "b", "label": "GraphQL only" },
    { "key": "c", "label": "Both, with an abstraction layer" }
  ]
}
```

Or for open-ended clarification:

```json
{
  "type": "intervention",
  "prompt": "What is the expected error handling strategy for external API calls?",
  "kind": "free_text"
}
```

The agent executor handles this transparently:
1. LLM returns a response
2. Executor deserializes the envelope
3. If `type == intervention` → sends `InterventionRequest` to chat agent, agent suspends on a oneshot channel
4. User responds in TUI → chat agent sends `InterventionResponse` back → agent resumes with the answer injected into its next prompt
5. If `type == result` or `message` → normal routing continues

The system prompt fragment that enforces this is injected automatically by the executor — agent YAML authors don't write it. Rules still exist for shell output and other conditions, but intervention is no longer their concern.

```
User defines Plan
  [chat, pm, coder x2, qa]
       │
       ▼
  Orchestrator
  spawns Plan agent
       │
       ▼
   Plan agent
   spawns agents, injects handles
       │
  ┌────┴──────────────────────────┐
  ▼                               ▼
Chat agent ──msg──▶ PM agent ──msg──▶ Coder Pool (x2)
                                           │
                                      QA agent ◀──msg──┘
                                           │
                                      Chat agent ◀──msg──┘
                                           │
                                      TUI Display
```

---

## Workspace

A Workspace is the top-level container for everything. It is the unit of persistence — saved to disk as a directory.

```
Workspace
  ├── name            : String
  ├── lib/            : shared library definitions (YAML)
    |_ prompts.yaml   : shared prompt fragments
    |_ validators.yaml: reusable validate blocks
    |_ steps.yaml     : reusable step sequences
    |_ functions.yaml : callable functions
  |── functions/      : standalone callable functions (YAML)
  ├── agents/         : saved Agent definitions (YAML)
  ├── plans/          : saved Plan definitions (YAML)
  ├── config/         : workspace-level config (LLM endpoints, env, defaults)
  └── logs/           : system + task logs scoped to this workspace
```

The TUI operates within an active workspace. Multiple workspaces can exist on disk; the user switches between them. Each workspace runs its own orchestrator instance.

### Workspace directories and runtime resolution

At runtime the effective context is the combination of a **global** directory and the **current workspace**.

- **Global workspace directory**: `~/.mmm` (in the user's home). Shared across all workspaces. Holds shared definitions and config (e.g. agents, libraries, defaults) that every workspace can use. It uses the same structure as a workspace (`agents/`, `plans/`, `config/`, `lib/`) or a subset. Resolvers and the TUI treat it as a read-only or lower-priority layer.
- **Current workspace**: If the current working directory contains a workspace (e.g. a `.mmm` directory), that directory is used as the active workspace; otherwise the user selects or opens a workspace as usual.
- **Layering**: Definitions (agents, plans, libs) are resolved by looking in both global and current workspace. The current workspace overrides or extends the global one (e.g. same-named agent in both → use workspace version). Logs and plan state are written only to the current workspace directory, not to `~/.mmm`.

Paths:

- Global: `~/.mmm`
- Current workspace: cwd when cwd contains a workspace, else user-selected workspace directory

---

## TUI Layout

The TUI is organized around the active workspace. The sidebar navigates between the four workspace areas.

```
┌──────────┬──────────────────────────────────────────────────┐
│ WORKSPACE│                                                  │
│ my-proj  │                                                  │
│──────────│           (main panel — context dependent)       │
│ > Plans  │                                                  │
│  Orches- │                                                  │
│  tration │                                                  │
│  Config  │                                                  │
│──────────│                                                  │
│ PLANS    │                                                  │
│ ○ plan-a │                                                  │
│ ● plan-b │                                                  │
│──────────┴──────────────────────────────────────────────────┤
│  System Log                                                 │
└─────────────────────────────────────────────────────────────┘
```

### Plans View (active plan selected)
```
┌──────┬──────────────────────────┬──────────────────────────┐
│ nav  │  Chat                    │  Agent Activity Feed     │
│      │  (chat agent I/O)        │  (live message stream)   │
│      │                          │  [chat] [pm] [coder ●●]  │
│      ├──────────────────────────┴──────────────────────────┤
│      │  Task Log                                           │
│      ├─────────────────────────────────────────────────────┤
│      │ > _                                          [send] │
└──────┴─────────────────────────────────────────────────────┘
```

### Orchestration View
```
┌──────┬─────────────────────────────────────────────────────┐
│ nav  │  Running Plans                                      │
│      │  ● plan-b  [agents: chat pm coder×2 qa]  [stop]    │
│      │  ○ plan-a  (idle)                         [run]     │
│      │─────────────────────────────────────────────────────│
│      │  Agent Graph  (plan-b selected)                     │
│      │  chat ──▶ pm ──▶ coder-pool ──▶ qa ──▶ chat        │
└──────┴─────────────────────────────────────────────────────┘
```

### Config View
```
┌──────┬─────────────────────────────────────────────────────┐
│ nav  │  LLM Endpoints   Shell Sandbox   Env Vars   Defaults│
└──────┴─────────────────────────────────────────────────────┘
```

---

## Durability & Failure Recovery

### Principle

The system is designed around the assumption that agents will fail — LLM calls time out, shell commands crash, tasks get stuck. Durability is not bolted on; it is part of the execution model. Every task has a known state at all times, and every failure has a defined recovery path.

---

### Task State Machine

Every task delegated by a plan agent moves through a state machine. The plan agent owns and persists this state.

```
Created
   │
   ▼
Delegated ──── timeout / agent crash ────▶ Failed
   │                                          │
   ▼                                          ▼
Running ───── max retries exceeded ──────▶ Exhausted
   │                                          │
   ├── intervention requested ──────────▶ Awaiting User
   │         │ user responds                  │
   │         └────────────────────────────────┘
   ▼
Completed
```

States are written to the plan's durable task log before any action is taken. The task log and state snapshot persist enough to **reconstruct the DAG** (task set and dependencies) and each task's state. A plan that restarts after a crash reads its task log (and any persisted state.json), rebuilds the task graph and task states, and resumes by scheduling ready tasks.

---

### Task Log

Each plan agent maintains a task log — an append-only record of all task lifecycle events. It is written to disk inside the **current workspace** directory (where logs and plan state live), not in the global `~/.mmm`, and is the source of truth for recovery.

**Format:** Each log entry is a single JSON object serialized as one line (NDJSON), appended to the plan log file. Every entry must include **plan_id**, **instance_id**, **task_id**, and **agent_id** (see [ID conventions](#id-conventions)). Optional fields include `ts`, `event`, `payload`, `reason`, `result`, etc. No other format is mixed in the same file.

**Path:** Logs are partitioned by instance_id so each build run has its own directory. PlanManager provides the instance_id for each run.

```
workspace/
  logs/
    plans/
      <plan-id>/
        <instance-id>/
          tasks.log       # append-only NDJSON (one JSON object per line)
          state.json      # latest snapshot of all task states
```

Example log lines:

```json
{"ts":"2025-02-25T12:00:00Z","plan_id":"a1b2","instance_id":"550e8400-e29b-41d4-a716-446655440000","task_id":"delegate-coding","agent_id":"coder-1-a1b2","event":"Delegated","payload":"..."}
{"ts":"2025-02-25T12:00:05Z","plan_id":"a1b2","instance_id":"550e8400-e29b-41d4-a716-446655440000","task_id":"delegate-coding","agent_id":"coder-1-a1b2","event":"Running"}
{"ts":"2025-02-25T12:00:30Z","plan_id":"a1b2","instance_id":"550e8400-e29b-41d4-a716-446655440000","task_id":"delegate-coding","agent_id":"coder-1-a1b2","event":"Completed","result":"..."}
```

On restart the plan agent replays the log (parses each JSON line), rebuilds its in-memory task state, and rejects or treats as legacy any entry missing required `plan_id`/`instance_id`/`task_id`/`agent_id`. Tasks in `Delegated` or `Running` state at restart time are treated as timed-out and re-delegated. Any separate agent or system log under the same plan uses the same JSON-line format and includes `plan_id` (and `agent_id` where applicable).

---

### Plan agent — Failure Detection

The plan agent supervises its agents via a `JoinSet`. It also tracks a per-task deadline using a timeout map.

```rust
struct PlanAgent {
    task_graph: DAG<TaskId>,           // task set + dependencies; used to compute ready set
    tasks:      IndexMap<TaskId, TaskState>,
    join_set:   JoinSet<AgentResult>,
    timeouts:   HashMap<TaskId, Instant>,
    task_log:   TaskLog,
}
```

Detection happens in the plan agent's main loop, which selects over three sources:

```rust
loop {
    select! {
        // agent completed or crashed
        result = join_set.join_next() => handle_agent_exit(result),

        // incoming message (task result, intervention, ack)
        msg = inbox.recv()            => handle_message(msg),

        // periodic sweep for timed-out tasks
        _ = timeout_tick.tick()       => sweep_timeouts(),
    }
}
```

---

### Re-delegation

When a task fails, times out, or its agent crashes, the plan agent re-delegates it. Re-delegation picks a healthy agent from the same role — from a pool if available — or spawns a fresh one if none exist.

```
Task failure detected
        │
        ├── retries remaining?
        │       YES → pick next available agent for role
        │               → log Delegated(new_agent)
        │               → send task message to new agent handle
        │
        └── retries exhausted?
                → log Exhausted
                → invoke on_exhausted handler (intervene / abort / escalate)
```

Re-delegation policy is configurable per step in the plan DSL:

```yaml
steps:
  - name: delegate-coding
    run: agent.send
    with:
      to: coder
      payload: "{{ pm_result.payload }}"
    output: coder_result
    timeout: 5m
    on_failure:
      retry:
        max: 3
        inject: "Previous attempt failed: {{ error.message }}"
    on_exhausted:
      intervene:
        prompt: "Coder failed after 3 attempts. How should we proceed?"
        kind: choice
        choices:
          - key: retry
            label: "Try again"
          - key: skip
            label: "Skip this task"
          - key: abort
            label: "Abort the plan"
```

---

### Orchestrator — Plan Lifecycle

The orchestrator manages plans as durable units. It is not in the message path but it is responsible for plan health and recovery across process restarts.

```
Orchestrator
  ├── plan_registry  : Map<PlanId, PlanState>
  ├── join_set       : JoinSet<PlanResult>
  └── state_store    : PlanStateStore       ← persisted to workspace
```

**Plan states managed by the orchestrator:**

```
Defined       ← user has created the plan but not started it
Running       ← plan agent is live
Suspended     ← user explicitly paused; state preserved
Recovering    ← restarting after crash; replaying task log
Completed     ← all steps reached agent.reply
Failed        ← plan aborted or unrecoverable error
```

On startup the orchestrator reads the state store and:
- Plans in `Running` or `Recovering` state at shutdown → restarted and moved to `Recovering`
- Plans in `Suspended` → left in `Suspended` until user resumes
- Plans in `Completed` or `Failed` → left as-is for inspection

```rust
impl Orchestrator {
    async fn start(&mut self) {
        let saved = self.state_store.load_all().await?;
        for plan in saved {
            match plan.state {
                PlanState::Running | PlanState::Recovering => {
                    self.recover_plan(plan).await;
                }
                PlanState::Suspended => {
                    self.registry.insert(plan.id, plan); // await user resume
                }
                _ => {
                    self.registry.insert(plan.id, plan); // history only
                }
            }
        }
    }

    async fn recover_plan(&mut self, plan: SavedPlan) {
        self.state_store.set_state(plan.id, PlanState::Recovering).await;
        let handle = spawn_plan_agent(plan, recover: true);
        self.registry.insert(plan.id, handle);
    }
}
```

**Heartbeats** — plan agents emit a heartbeat to the orchestrator on a regular interval. If the orchestrator misses N consecutive heartbeats from a plan, it treats the plan agent as crashed and initiates recovery.

---

### Timeouts

Timeouts are declared at the step level in plan and agent DSL. The executor enforces them.

```yaml
- name: call-llm
  run: llm.complete
  with:
    prompt: "{{ merged_prompt }}"
  timeout: 30s
  output: llm_response
  on_failure:
    retry:
      max: 2
      inject: "Previous attempt timed out. Be more concise."
```

Global defaults can be set in workspace config and overridden per step:

```yaml
# config/workspace.yaml
defaults:
  timeouts:
    llm: 60s
    shell: 120s
    agent_send: 300s
```

A timed-out step is treated identically to a failed step — the `on_failure` handler fires, and the task state machine advances accordingly.

The Agent Factory is a built-in agent that generates new agent and plan definitions from natural language input. It is itself defined in the DSL — just an agent with access to a special set of tools — and runs inside any workspace.

### What it does

The user describes what they want in plain language. The factory loads the current workspace's full DSL context (existing agents, plans, libraries, functions, MCP tools) and uses an LLM to produce a new YAML definition. The output is written to the workspace, validated by the resolver, and immediately available for use.

```
User: "I need an agent that takes a GitHub PR URL, fetches the diff,
       reviews it for security issues, and sends a summary to the chat agent"

Factory:
  → loads workspace DSL context
  → discovers: mcp://github, {workspace}/lib/validators.yaml, {workspace}/agents/chat.yaml
  → generates: {workspace}/agents/security-reviewer.yaml
  → resolves + validates the output
  → writes to workspace
```

### Factory agent definition (`.agents/factory.yaml`)

```yaml
name: factory
role: factory

prompts:
  system: |
    You are an expert at writing agent and plan definitions in the workspace DSL.
    You will be given:
      - A description of the desired agent or plan
      - The full DSL reference
      - All available libraries, functions, agents, and MCP tools in this workspace

    Produce a single valid YAML definition. Output only the YAML, nothing else.
    Do not invent symbols. Only use imports and tools that exist in the provided context.

  user: |
    Request: {{ input.payload }}

    Workspace context:
    {{ workspace_context }}

tools:
  llm:
    model: claude-sonnet-4-5
    temperature: 0.1

steps:
  - name: load-context
    run: fn.call
    with:
      fn: workspace.snapshot
    output: workspace_context

  - name: build-prompt
    run: prompt.merge
    with:
      system: "{{ prompts.system }}"
      user: "{{ prompts.user }}"
    output: merged_prompt

  - name: generate-definition
    run: llm.complete
    with:
      prompt: "{{ merged_prompt }}"
    validate:
      - rule: payload_matches
        pattern: "^name:"
        desc: "Output must be a YAML definition starting with name:"
      - rule: script
        lang: rhai
        source: |
          !llm_response.payload.contains("uses: unknown")
        desc: "Definition must not reference unknown symbols"
    output: llm_response
    on_failure:
      retry:
        max: 2
        inject: "Invalid definition. Error: {{ error.message }}. Correct and try again."

  - name: validate-definition
    run: fn.call
    with:
      fn: dsl.resolve
      source: "{{ llm_response.payload }}"
    output: resolved
    on_failure:
      intervene:
        prompt: "Generated definition failed DSL validation: {{ error.message }}. How should we proceed?"
        kind: choice
        choices:
          - key: retry
            label: "Ask the LLM to fix it"
          - key: edit
            label: "Open in editor"
          - key: abort
            label: "Abort"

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
```

### Built-in factory functions

Two built-in functions support the factory:

**`workspace.snapshot`** — serializes the workspace's full DSL context into a structured string the LLM can reason over: all agent names/roles, available library symbols, function signatures, MCP tool schemas, and the DSL reference itself.

```yaml
# output shape
{
  agents:    [{ name, role, inputs, outputs }],
  functions: [{ name, inputs, outputs }],
  libraries: { prompts: [...], validators: [...], sequences: [...] },
  mcp_tools: [{ server, tool, description, schema }],
  dsl_reference: "..."     # condensed DSL spec injected as text
}
```

**`dsl.resolve`** — runs the resolver against a YAML string in memory and returns the resolved definition or a structured error. This is the same resolver used at load time, exposed as a callable function so the factory can validate before writing.

```yaml
# inputs
source: string   # raw YAML text

# outputs
name:             string
kind:             Agent | Plan | Function
suggested_path:   string      # e.g. .agents/security-reviewer.yaml
errors:           string[]    # empty if valid
```

### Iterative refinement

Because the factory is just an agent, it can be used inside a plan with a feedback loop — generate, validate, test, refine:

```yaml
# plans/build-agent.yaml
name: build-agent
goal: "Generate and refine a new agent definition from user description"

agents:
  - name: chat
    uses: .agents/chat.yaml
  - name: factory
    uses: .agents/factory.yaml

steps:
  - name: get-description
    run: agent.receive
    from: chat
    output: user_input

  - name: generate
    run: agent.send
    with:
      to: factory
      payload: "{{ user_input.payload }}"
    output: factory_result

  - name: confirm-with-user
    run: agent.intervene
    with:
      prompt: |
        Generated agent at {{ factory_result.payload }}.
        Would you like to refine it?
      kind: choice
      choices:
        - key: done
          label: "Looks good"
        - key: refine
          label: "Refine it"

  - name: loop-refine
    if: "{{ intervention.response == 'refine' }}"
    run: agent.send
    with:
      to: chat
      payload: "Describe what to change:"
    output: refinement_input

  - name: done
    run: agent.reply
    with:
      payload: "{{ factory_result.payload }}"
```
