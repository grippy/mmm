//! Agent loop: receive message, build prompt from template, call tools, send replies.
//! See specs/architecture.md and specs/mvp-backend.md Section F/G.

pub mod agent_loop;

pub use agent_loop::{run_agent_loop, AgentLoopConfig};
pub use mmm_runtime::{StubConstant, StubEcho, Tool, ToolError};
