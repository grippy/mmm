# MMM Runbook

How to run the MMM backend from the CLI, where files live, and where logs are written.

## How to run

From the repo root (or any directory under a workspace):

```bash
cargo run -p mmm -- run <plan-name>
```

Example: run the `minimal` plan in the current workspace:

```bash
cargo run -p mmm -- run minimal
```

To run a plan by file path instead of name:

```bash
cargo run -p mmm -- run path/to/plan.yaml
```

Plan-by-name requires a current workspace (a directory that contains `.mmm`). Plan-by-path works from any directory; if the current directory is inside a workspace, the task log is still written under that workspace.

## List plans

List plan names in the current workspace (stems of `.yaml`/`.yml` files under `workspace/plans/`):

```bash
cargo run -p mmm -- list
```

Requires a current workspace. Output is one plan name per line.

## Workspace layout

- **Current workspace:** The directory that contains a `.mmm` marker directory. Resolved by walking up from the current working directory.
- **Content root:** For a local workspace, the content root is `workspace_root/.mmm`. It contains:
  - `config/` — workspace config (e.g. `config/workspace.yaml`)
  - `plans/` — plan YAML files (`<name>.yaml` or `<name>.yml`)
  - `agents/` — agent definitions
  - `lib/`, `functions/` — shared libraries/functions
  - `logs/` — plan run logs

Plan files live at `workspace/plans/<name>.yaml` (or `.yml`).

## Task log

When a plan runs and a workspace is present, the plan agent writes an NDJSON task log to:

```
workspace/logs/plans/<plan_id>/<instance_id>/tasks.log
```

- `plan_id` is a short deterministic id derived from the plan name (e.g. 4 characters).
- `instance_id` identifies a single run; each run gets a new instance id unless a resume flow is used.

Each line is a JSON object with fields such as `plan_id`, `instance_id`, `task_id`, `agent_id`, `ts`, `event` (e.g. Delegated, Running, Completed).

## Acceptance

From repo root, `cargo run -p mmm -- run my-plan` runs the plan in the current workspace, writes the task log under `workspace/logs/plans/...`, and logs completion to the console.
