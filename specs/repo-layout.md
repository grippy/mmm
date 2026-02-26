c# Repository layout

This document defines the layout of the MMM repository: Rust workspace crates, frontend, specs, and top-level files.

---

## Top-level layout

```
mmm/
  Cargo.toml          — workspace root; members = ["crates/*"]
  README.md            — project name, description, link to specs, build/run
  crates/              — all Rust crates (see below)
  frontend/            — Tauri app + xterm.js + portable-pty (see below)
  specs/               — architecture and design docs
```

- **crates/** — All Rust crates. Workspace members are listed in the root `Cargo.toml`. Each crate is small and composable for easy testing.
- **frontend/** — UI application: Tauri (Rust host + web UI), xterm.js for terminal UI, portable-pty for PTY. See [Frontend](#frontend).
- **specs/** — Source of truth for architecture and DSL. See [Specs](#specs).
- **Cargo.toml** — Workspace root; `members = ["crates/*"]`. If the Tauri Rust host lives under frontend, it can be added as a member (e.g. `frontend/src-tauri`).
- **README.md** — Project name (MMM), one-line description, link to `specs/`, and how to build/run (`cargo build`, `cargo run -p mmm`; frontend via Tauri when applicable).

---

## crates/

First-pass set of crates. Each has a single responsibility and minimal dependencies so it can be unit-tested in isolation.

| Crate | Responsibility | Deps (conceptual) |
|-------|----------------|--------------------|
| **dsl** | AST, parser (YAML), resolver (imports, validation), executor (async step machine), context/templates, validator, Rhai script. No orchestrator or I/O. | std, serde, tokio (for executor), etc. |
| **workspace** | Workspace directory resolution: global `~/.mmm`, current workspace (cwd or selected), layering. Config loading (e.g. LLM endpoints, defaults). | std, path/fs only. |
| **runtime** | Orchestrator, Plan agent, Handle, Message types, agent registry, spawn/pool. The async task model from the architecture. | dsl, workspace (for loading definitions). |
| **tools-llm** | LLM tool: provider backends (Anthropic first, then Google, OpenAI); HTTP client, prompt assembly, completion. Common interface for all providers. | runtime (Message / types). |
| **tools-shell** | Shell tool: `tokio::process::Command`, stream or collect stdout/stderr, timeout, working_dir. | runtime. |
| **agent** | Agent loop: receive message, build prompt from template, invoke allowed tools (via traits or concrete tools), send replies via handles. | runtime, dsl, tools-llm, tools-shell. |
| **mmm** | Application binary: CLI/TUI entrypoint; wires workspace, orchestrator, and (when running with UI) frontend. | runtime, workspace, agent, tools-*. |

### Rationale

- **dsl** — Already specified in [dsl-spec.md](dsl-spec.md); testable without runtime.
- **workspace** — Pure path/config logic; testable with temp dirs.
- **runtime** — Core types and orchestration; testable with mock handles.
- **tools-llm** / **tools-shell** — Isolated so they can be tested or stubbed independently; keeps the agent crate focused on the loop. Can be merged into a single **tools** crate with `llm` and `shell` modules for a smaller first pass; split later if needed.
- **agent** — Agent loop only; can be tested with fake tools and handles.
- **mmm** — Thin wiring; no business logic.

---

## Frontend

- **Stack (assumed):** Tauri + xterm.js + portable-pty.
- **Layout:**
  - **frontend/src-tauri/** — Tauri Rust host (or the host can live in a crate such as `crates/tauri-host`).
  - **frontend/src/** (or **frontend/ui/**) — Web assets: HTML/JS/CSS, xterm.js for terminal UI.
  - **portable-pty** — Used from Tauri (Rust) for PTY; xterm.js attaches to the pty for terminal I/O.
- **Interaction with backend:** The application may run headless (CLI) or with Tauri. When the UI is used, the frontend communicates with the orchestrator/agents via Tauri commands/events or IPC. Details are to be covered in the architecture doc.

This section is intentionally short; no implementation detail beyond layout and stack.

---

## Specs

| Document | Purpose |
|----------|---------|
| [architecture.md](architecture.md) | High-level architecture: runtime model, Plan, agents, handles, tools, workspace, TUI, durability. |
| [dsl-spec.md](dsl-spec.md) | Agent & Plan DSL: AST, parser, resolver, executor (implementation-oriented spec). |
| [dsl-implementation.md](dsl-implementation.md) | DSL syntax and behavior: steps, libraries, functions, YAML examples. |
| [repo-layout.md](repo-layout.md) | This document: repository layout and crate responsibilities. |
