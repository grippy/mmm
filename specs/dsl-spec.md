# Agent & Plan DSL — Spec

## Overview

All agents and plans are defined in YAML. Both share the same core DSL — a `steps:` pipeline that the executor runs top to bottom when a message is received. The difference is in purpose: **agent steps** process a task using tools (LLM, shell), while **plan steps** orchestrate agents.

Shared logic lives in **libraries** (reusable step sequences and functions) that any agent or plan can import. **Functions** are named, callable units of behavior — invoked like tools via `fn.call` — that accept inputs, run their own steps, and return outputs.

---

## File Layout

```
workspace/
  plans/
    my-plan.yaml
  agents/
    chat.yaml
    pm.yaml
    coder.yaml
    qa.yaml
  lib/
    prompts.yaml          # shared prompt fragments
    validators.yaml       # reusable validate blocks
    steps.yaml            # reusable step sequences
    functions.yaml        # callable functions
  functions/
    build-and-test.yaml   # standalone callable function
    summarize.yaml
```

---

## Imports

Any agent, plan, or function file can declare an `imports` block at the top. Imports make named symbols — prompts, validators, step sequences, functions — available by alias within the file.

```yaml
imports:
  - from: lib/prompts.yaml
    use: [rust_system_prompt, code_review_prompt]
  - from: lib/validators.yaml
    use: [envelope_valid, no_unwrap]
  - from: lib/steps.yaml
    use: [merge_and_call_llm]
  - from: .functions/build-and-test.yaml
    as: build_and_test
  - from: .functions/summarize.yaml
    as: summarize
```

Imported symbols are referenced with their name or alias:

```yaml
prompts:
  system: "{{ rust_system_prompt }}"

steps:
  - uses: merge_and_call_llm       # imported step sequence
    with:
      system: "{{ rust_system_prompt }}"
      user: "{{ prompts.user }}"
    output: llm_response
```

---

## Library Files

### Shared prompts (`lib/prompts.yaml`)

```yaml
rust_system_prompt: |
  You are an expert Rust developer. Write clean, idiomatic code.
  Always respond using the structured JSON envelope.

code_review_prompt: |
  Review the following code for correctness, safety, and idiomatic style.
  Flag any use of unwrap(), unsafe blocks, or missing error handling.
```

---

### Shared validators (`lib/validators.yaml`)

```yaml
envelope_valid:
  - rule: envelope
    desc: "Response must be a valid JSON envelope"

no_unwrap:
  - rule: script
    lang: rhai
    source: |
      !llm_response.payload.contains("unwrap()")
    desc: "No unwrap() calls allowed"

must_contain_code:
  - rule: payload_matches
    pattern: "```rust"
    desc: "Response must contain a Rust code block"
```

Used in any agent step:

```yaml
validate:
  - uses: envelope_valid
  - uses: no_unwrap
  - uses: must_contain_code
```

---

### Shared step sequences (`lib/steps.yaml`)

A step sequence is a named, reusable list of steps. It is inlined at the call site — not a function call, no return value, just macro-style expansion with `with` inputs.

```yaml
merge_and_call_llm:
  steps:
    - name: build-prompt
      run: prompt.merge
      with:
        system: "{{ with.system }}"
        user: "{{ with.user }}"
      output: merged_prompt

    - name: call-llm
      run: llm.complete
      with:
        prompt: "{{ merged_prompt }}"
      output: llm_response
```

Used in any agent:

```yaml
steps:
  - uses: merge_and_call_llm
    with:
      system: "{{ rust_system_prompt }}"
      user: "{{ prompts.user }}"
```

---

## Functions

A function is a **named, callable unit of behavior** with a declared interface — inputs, steps, and a return value. Functions are invoked via `fn.call`, behave like tools, and can be called from any agent, plan, or other function. They are defined in `.functions/` or inline in `lib/functions.yaml`.

Unlike step sequences, functions have their own isolated context — they do not inherit the caller's context variables. Inputs are explicitly passed and outputs explicitly returned. Function return is **explicit** only: a function must use a step with `run: fn.return` (and a `value` in `with`) to return a value; there is no implicit "last step output" as the return value.

### Function definition (`.functions/build-and-test.yaml`)

```yaml
name: build-and-test
description: "Compile and run tests for a Rust workspace, returning a structured summary"

inputs:
  working_dir:
    type: string
    required: true
  inject_errors:
    type: string
    default: ""

outputs:
  summary:
    type: object
    fields: [passed, failed, ok, stderr]

steps:
  - name: build
    run: shell.exec
    with:
      command: "cargo build"
      working_dir: "{{ inputs.working_dir }}"
    output: build_result

  - name: test
    if: "{{ build_result.exit_code == 0 }}"
    run: shell.exec
    with:
      command: "cargo test"
      working_dir: "{{ inputs.working_dir }}"
    pipe:
      stderr:
        - into: test_errors
    output: test_result

  - name: summarize
    run: script.run
    with:
      lang: rhai
      source: |
        let failed = test_result.stderr.contains("FAILED");
        #{
          passed: !failed,
          failed: failed,
          ok: build_result.exit_code == 0 && !failed,
          stderr: test_result.stderr
        }
    output: summary

  - name: return
    run: fn.return
    with:
      value: "{{ summary }}"
```

---

### Calling a function (`fn.call`)

Functions are called from any step context using `fn.call`. The call blocks until the function's steps complete and its return value is available.

```yaml
imports:
  - from: .functions/build-and-test.yaml
    as: build_and_test
  - from: .functions/summarize.yaml
    as: summarize

steps:
  - name: build-prompt
    uses: merge_and_call_llm
    with:
      system: "{{ rust_system_prompt }}"
      user: "{{ prompts.user }}"

  - name: run-build
    run: fn.call
    with:
      fn: build_and_test
      working_dir: "{{ workspace.root }}"
    output: build_summary
    on_failure:
      retry:
        max: 3
        inject: "{{ build_summary.stderr }}"

  - name: summarize-for-user
    if: "{{ build_summary.ok }}"
    run: fn.call
    with:
      fn: summarize
      content: "{{ build_summary }}"
    output: summary_text

  - name: return-result
    run: agent.reply
    with:
      payload: "{{ summary_text.value }}"
```

---

## MCP Tool Calls

Functions integrate with MCP servers the same way as built-in tools. An MCP server exposes a set of callable tools; they are imported and invoked with `mcp.call`.

```yaml
imports:
  - from: mcp://github
    use: [create_pr, list_issues]
  - from: mcp://filesystem
    use: [read_file, write_file]

steps:
  - name: read-source
    run: mcp.call
    with:
      tool: read_file
      path: "{{ workspace.root }}/src/main.rs"
    output: source_file

  - name: open-pr
    run: mcp.call
    with:
      tool: create_pr
      title: "{{ llm_response.payload | first_line }}"
      body: "{{ llm_response.payload }}"
      branch: "fix/{{ task.id }}"
    output: pr_result
```

MCP tools are declared in workspace config and resolved at startup. The import alias matches the server name in config.

---

## Import Resolution Order

1. Inline definitions in the current file
2. Named imports from `lib/` or `.functions/`
3. MCP server tools declared in workspace config

Name collisions are a build error — the executor fails fast at plan/agent load time, not at runtime.

---

## Plan Definition

A plan declares which agents it owns and how it orchestrates them via steps. **Plan steps are nodes in a task DAG.** Dependencies can be **explicit** (optional `depends_on: [step-name, ...]`) or **inferred** from which step `output` names appear in a step's `with`/templates (e.g. a step that uses `{{ pm_result.payload }}` depends on the step with `output: pm_result`). The executor runs a step only when **all its dependencies are satisfied**; multiple steps may run **concurrently** when they are ready.

```yaml
name: my-plan
goal: "Implement the feature described by the user"

agents:
  - name: chat
    uses: agents/chat.yaml
  - name: pm
    uses: agents/pm.yaml
  - name: coder
    uses: agents/coder.yaml
    pool:
      min: 1
      max: 3
  - name: qa
    uses: agents/qa.yaml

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
    on_failure:
      intervene:
        prompt: "PM agent failed to produce a plan. How would you like to proceed?"
        kind: choice
        choices:
          - key: retry
            label: "Retry"
          - key: abort
            label: "Abort plan"

  # delegate-coding and review both depend on plan-tasks; they can run in parallel once plan-tasks completes
  - name: delegate-coding
    depends_on: [plan-tasks]
    run: agent.send
    with:
      to: coder
      payload: "{{ pm_result.payload }}"
    output: coder_result

  - name: review
    depends_on: [plan-tasks]
    run: agent.send
    with:
      to: qa
      payload: "{{ pm_result.payload }}"
    output: qa_result

  # deliver runs only after both delegate-coding and review complete (depends on both outputs if inferred)
  - name: deliver
    depends_on: [delegate-coding, review]
    run: agent.send
    with:
      to: chat
      payload: "{{ coder_result.payload }} / {{ qa_result.payload }}"

  - name: done
    depends_on: [deliver]
    run: agent.reply
    with:
      payload: "{{ qa_result.payload }}"
```

---

## Agent Definition

An agent declares its identity, prompts, tools, and step pipeline.

```yaml
name: coder
role: coder

prompts:
  system: |
    You are an expert Rust developer. Write clean, idiomatic code.
    Always respond using the structured JSON envelope.
  user: |
    Task: {{ input.payload }}
    Context: {{ input.context }}

tools:
  llm:
    provider: anthropic    # optional; anthropic is default / first-supported. Also: google, openai.
    model: claude-sonnet-4-5
    temperature: 0.2
  shell:
    sandbox:
      network: false
      writable_dirs:
        - "{{ workspace.root }}/src"

steps:
  - name: build-prompt
    run: prompt.merge
    with:
      system: "{{ prompts.system }}"
      user: "{{ prompts.user }}"
    output: merged_prompt

  - name: call-llm
    run: llm.complete
    with:
      prompt: "{{ merged_prompt }}"
    output: llm_response

  - name: run-code
    run: shell.exec
    with:
      command: "cargo build"
      working_dir: "{{ workspace.root }}"
    output: build_result
    on_failure:
      retry:
        max: 3
        inject: "{{ build_result.stderr }}"

  - name: return-result
    run: agent.reply
    with:
      payload: "{{ llm_response.payload }}"
```

---

## Step Schema

Every step shares a common shape:

```yaml
- name: <string>             # unique within the pipeline
  depends_on: [<step-name>]   # optional; explicit dependencies for the task DAG. If omitted, inferred from output refs in with/templates.
  run: <step_type>           # executor verb (see Step Types)
  with: <map>                # inputs — all values are templates
  output: <string>           # name to bind this step's result to in context
  if: <expr>                 # optional condition; step skipped if false
  on_failure: <handler>      # optional; what to do if step fails
```

---

## Step Types

### `prompt.merge`
Combines system and user prompt templates with the current context into a single prompt string.

```yaml
run: prompt.merge
with:
  system: "{{ prompts.system }}"
  user: "{{ prompts.user }}"
output: merged_prompt
```

---

### `llm.complete`
Calls the configured LLM with a prompt. Returns a parsed response envelope. LLM config (in the agent's `tools.llm` block) can include an optional `provider` (or `backend`): `anthropic`, `google`, or `openai`. Anthropic is the default and first-supported; see architecture for provider backends.

```yaml
run: llm.complete
with:
  prompt: "{{ merged_prompt }}"
output: llm_response
```

Output fields: `llm_response.type`, `llm_response.payload`, `llm_response.prompt`, `llm_response.choices`

If `llm_response.type == "intervention"`, the executor automatically suspends the agent and routes the request to the chat agent — no explicit step needed.

---

### `shell.exec`
Runs a sandboxed shell command via bubblewrap. Returns stdout, stderr, and exit code.

```yaml
run: shell.exec
with:
  command: "cargo test"
  working_dir: "{{ workspace.root }}"
output: test_result
```

Output fields: `test_result.stdout`, `test_result.stderr`, `test_result.exit_code`

---

### `agent.send`
Sends a message to a named peer agent and awaits its reply.

```yaml
run: agent.send
with:
  to: qa
  payload: "{{ coder_result.payload }}"
output: qa_result
```

---

### `agent.receive`
Blocks until a message arrives from a named agent (or any agent if `from` is omitted).

```yaml
run: agent.receive
from: chat
output: user_input
```

---

### `agent.reply`
Sends the result back to the calling agent and ACKs the task as complete. Always the final step.

```yaml
run: agent.reply
with:
  payload: "{{ llm_response.payload }}"
```

---

### `agent.intervene`
Explicitly raises a question to the user via the chat agent. Suspends until the user responds. (Also triggered automatically when `llm_response.type == "intervention"`.)

```yaml
run: agent.intervene
with:
  prompt: "Which implementation strategy should I use?"
  kind: choice
  choices:
    - key: a
      label: "Async traits"
    - key: b
      label: "Channels + message passing"
output: user_choice
```

Output fields: `user_choice.response` (the chosen key or free text value)

---

### `context.set`
Sets an arbitrary variable in the step context for use in downstream steps.

```yaml
run: context.set
with:
  key: retry_count
  value: 0
```

---

## Shell Pipes

Shell steps can declare a `pipe` block to route stdout and stderr to other destinations — agents, log agents, or subsequent steps. Pipes are processed in real time as the subprocess streams output.

```yaml
- name: run-tests
  run: shell.exec
  with:
    command: "cargo test"
    working_dir: "{{ workspace.root }}"
  pipe:
    stdout:
      - to: task_logger
        level: info
      - to: qa              # stream test output directly to QA agent
    stderr:
      - to: sys_logger
        level: error
      - into: test_errors   # capture stderr into a named context variable
  output: test_result
```

### Pipe targets

| Target | Meaning |
|---|---|
| `to: <agent>` | forward each line as a message to a named agent |
| `into: <var>` | accumulate all output into a named context variable |
| `level: info \| warn \| error` | used alongside `to` for log agents |

`into` and `to` can coexist on the same stream — the output is both captured and forwarded.

### Piping between shell steps

The `stdin` field lets a step receive piped input from a prior step's captured output:

```yaml
- name: format-output
  run: shell.exec
  with:
    command: "jq '.'"
    stdin: "{{ test_errors }}"   # pipe captured stderr from prior step
  output: formatted_errors
```

---

## Loops

Any sequence of steps can be wrapped in a `loop` block. The loop repeats its inner steps until a `break_if` condition is met or `max` iterations are exhausted.

```yaml
- name: build-fix-loop
  loop:
    max: 5
    break_if: "{{ build_result.exit_code == 0 }}"
    on_exhausted:
      intervene:
        prompt: "Build still failing after 5 attempts. How should we proceed?"
        kind: choice
        choices:
          - key: retry
            label: "Keep trying"
          - key: abort
            label: "Abort"
  steps:
    - name: call-llm
      run: llm.complete
      with:
        prompt: "{{ merged_prompt }}"
      output: llm_response

    - name: apply-fix
      run: shell.exec
      with:
        command: "cargo build"
        working_dir: "{{ workspace.root }}"
      output: build_result

    - name: inject-error
      if: "{{ build_result.exit_code != 0 }}"
      run: context.set
      with:
        key: merged_prompt
        value: "{{ merged_prompt }}\n\nBuild error:\n{{ build_result.stderr }}"
```

### Loop context variables

| Variable | Meaning |
|---|---|
| `{{ loop.index }}` | current iteration (0-based) |
| `{{ loop.count }}` | current iteration (1-based) |
| `{{ loop.is_last }}` | true if `max` will be hit on next iteration |

### `break` step

A `loop.break` step can exit the loop from anywhere inside the steps list:

```yaml
    - name: exit-if-clean
      if: "{{ llm_response.payload contains 'LGTM' }}"
      run: loop.break
```

---

## Scripting (`script.run`)

For logic too complex for template expressions, agents can execute inline scripts. The scripting runtime is **Rhai** — a lightweight, sandboxed scripting language native to Rust — with no filesystem or network access by default.

Scripts receive the current step context as a plain object and return an updated context map.

```yaml
- name: parse-test-results
  run: script.run
  with:
    lang: rhai
    source: |
      let lines = input.stdout.split("\n");
      let passed = 0;
      let failed = 0;
      for line in lines {
        if line.contains("test result: ok") { passed += 1; }
        if line.contains("FAILED") { failed += 1; }
      }
      #{ passed: passed, failed: failed, ok: failed == 0 }
  output: test_summary
```

Scripts return a map which is merged into context under the `output` name.

### Available in script context

| Binding | Value |
|---|---|
| All current context variables | accessible as plain variables |
| `log(level, msg)` | emit a log message |
| `send(agent, payload)` | fire-and-forget message to an agent |

Side-effecting calls (`log`, `send`) are async-safe — they enqueue and execute after the script returns.

### External script files

For longer scripts, reference a file instead of inlining:

```yaml
- name: analyze-output
  run: script.run
  with:
    lang: rhai
    file: "{{ workspace.root }}/scripts/analyze.rhai"
  output: analysis
```

---

## LLM Response Validators

A `validate` block on `llm.complete` steps asserts that the response meets criteria before the pipeline continues. If validation fails, the `on_failure` handler runs (or the step retries by default with the validation error injected back into the prompt).

```yaml
- name: call-llm
  run: llm.complete
  with:
    prompt: "{{ merged_prompt }}"
  output: llm_response
  validate:
    - rule: envelope
      desc: "Response must be valid JSON envelope"

    - rule: type_is
      value: result
      desc: "Expected a result, not an intervention"

    - rule: payload_matches
      pattern: "```rust"
      desc: "Response must contain a Rust code block"

    - rule: script
      lang: rhai
      source: |
        !llm_response.payload.contains("unwrap()")
      desc: "No unwrap() calls allowed"

    - rule: max_length
      chars: 8000
      desc: "Response must not exceed 8000 characters"

  on_failure:
    retry:
      max: 2
      inject: "Validation failed: {{ error.message }}. Please correct your response."
```

### Built-in validator rules

| Rule | Params | Checks |
|---|---|---|
| `envelope` | — | response is valid JSON matching the envelope schema |
| `type_is` | `value` | `type` field equals the given value |
| `payload_matches` | `pattern` | payload contains the string or regex |
| `payload_not_matches` | `pattern` | payload does not contain the string or regex |
| `max_length` | `chars` | payload is under the character limit |
| `min_length` | `chars` | payload is over the character limit |
| `json_path` | `path`, `equals` | a JSONPath expression in the payload equals a value |
| `script` | `lang`, `source` | arbitrary Rhai returning a boolean |

Multiple rules are AND'd — all must pass. The first failure sets `error.message` and triggers `on_failure`.

---

## Failure Handlers (`on_failure`)

Each step can declare an `on_failure` block. If the step fails (non-zero exit, LLM error, timeout, etc.), the handler runs instead of halting the pipeline.

### `retry`
Re-runs the step, optionally injecting context from the failure into the next attempt.

```yaml
on_failure:
  retry:
    max: 3
    inject: "{{ build_result.stderr }}"   # appended to the next prompt
```

### `intervene`
Suspends and asks the user how to proceed.

```yaml
on_failure:
  intervene:
    prompt: "The QA agent failed. How should we proceed?"
    kind: choice
    choices:
      - key: retry
        label: "Retry"
      - key: skip
        label: "Skip QA and deliver anyway"
      - key: abort
        label: "Abort"
```

### `abort`
Immediately cancels the agent or plan with a reason.

```yaml
on_failure:
  abort:
    reason: "Shell command failed after max retries"
```

### `send`
Routes the failure to another agent (e.g. escalate to PM).

```yaml
on_failure:
  send:
    to: pm
    payload: "Step {{ step.name }} failed: {{ error.message }}"
```

---

## Conditional Steps (`if`)

Any step can be conditionally skipped:

```yaml
- name: escalate-build-failure
  if: "{{ build_result.exit_code != 0 }}"
  run: agent.send
  with:
    to: pm
    payload: "Build failed: {{ build_result.stderr }}"
```

---

## LLM Response Envelope

All agents are instructed via their system prompt to return JSON in this shape. The executor parses it automatically.

```json
{
  "type": "result | intervention | message",
  "payload": "...",

  // intervention only:
  "prompt": "...",
  "kind": "choice | free_text",
  "choices": [
    { "key": "a", "label": "..." }
  ]
}
```

If the LLM returns malformed JSON, the executor treats the raw text as `type: result` and passes it through.

---

## Step Context & Template Variables

Context accumulates across the pipeline. Every step's `output` is available to all subsequent steps by name.

| Variable | Source |
|---|---|
| `{{ input.* }}` | fields of the incoming message |
| `{{ prompts.* }}` | agent's declared prompts |
| `{{ workspace.root }}` | workspace directory path |
| `{{ agent.id }}`, `{{ agent.role }}` | this agent's metadata |
| `{{ step.name }}` | currently executing step name |
| `{{ error.message }}` | failure message (inside `on_failure` blocks) |
| `{{ intervention.response }}` | user's reply after an intervene step |
| `{{ <output_name>.* }}` | any prior step's declared output |