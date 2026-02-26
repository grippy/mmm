# MMM (Menagerie of Mechanical Machines)

A Rust TUI/CLI agentic orchestrator: agents, plans, and a DSL for defining them.

## Specs

Architecture and design docs live in **[specs/](specs/)**:

- **[architecture.md](specs/architecture.md)** — Runtime model, Plan, agents, handles, tools, workspace, TUI, durability.
- **[repo-layout.md](specs/repo-layout.md)** — Repository layout and crate responsibilities.
- **[dsl-spec.md](specs/dsl-spec.md)** — Agent & Plan DSL (AST, parser, resolver, executor).
- **[dsl-implementation.md](specs/dsl-implementation.md)** — DSL syntax and behavior.

## Build and run

Crates are scaffolded; see [specs/repo-layout.md](specs/repo-layout.md) for the crate list.

```bash
cargo build
cargo run -p mmm
```

The frontend (Tauri + xterm.js + portable-pty) will be under `frontend/` when added; run via Tauri as documented in the frontend directory.
