//! Agent loop: receive message, build prompt from template, call tools, send reply.
//! See specs/architecture.md and specs/mvp-backend.md Section F.

use std::sync::Arc;

use mmm_dsl::{ContextValue, StepContext, TemplateExpr};
use mmm_runtime::{AgentId, Message, MessageKind};
use tokio::sync::mpsc;
use tracing::info;

use mmm_runtime::Tool;

/// Configuration for running one agent loop (injected by the plan agent).
pub struct AgentLoopConfig {
    /// This agent's id.
    pub agent_id: AgentId,
    /// Inbox: messages sent to this agent.
    pub inbox: mpsc::Receiver<Message>,
    /// Reply sink: send result messages here (plan's channel).
    pub reply_tx: mpsc::Sender<Message>,
    /// Optional system prompt template (rendered with payload/goal).
    pub system_prompt: Option<String>,
    /// User prompt template (e.g. "{{ payload }}").
    pub user_prompt: String,
    /// Tools this agent can call. For Section F, stubs only.
    pub tools: Vec<Arc<dyn Tool>>,
    /// Optional goal (plan context).
    pub goal: Option<String>,
}

/// Runs the agent loop: recv from inbox, fill prompt, call tool, send reply.
/// Does not return until the inbox is closed.
pub async fn run_agent_loop(mut config: AgentLoopConfig) {
    let agent_id = config.agent_id.clone();
    info!("agent loop started: {}", agent_id);

    while let Some(msg) = config.inbox.recv().await {
        info!("agent {} received from {}", agent_id, msg.from);

        let mut ctx = StepContext::new();
        ctx.set("payload", ContextValue::String(msg.payload.clone()));
        if let Some(ref goal) = config.goal {
            ctx.set("goal", ContextValue::String(goal.clone()));
        }

        let prompt = match render_template(&ctx, &config.user_prompt) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("agent {} template render failed: {:?}, using payload", agent_id, e);
                msg.payload.clone()
            }
        };

        let result = if let Some(ref tool) = config.tools.first() {
            match tool.run(&prompt).await {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!("agent {} tool error: {}", agent_id, e);
                    format!("error: {}", e)
                }
            }
        } else {
            format!("ack: {}", msg.payload)
        };

        let reply = Message::new(agent_id.clone(), MessageKind::Result, result)
            .with_correlation_id(msg.id);
        if config.reply_tx.send(reply).await.is_err() {
            break;
        }
        info!("agent {} replied", agent_id);
    }

    info!("agent loop ended: {}", agent_id);
}

fn render_template(ctx: &StepContext, raw: &str) -> Result<String, mmm_dsl::DslError> {
    let mut expr = TemplateExpr::from_raw(raw.to_string());
    if expr.parts.is_empty() && !expr.raw.is_empty() {
        expr.parts = TemplateExpr::compile_parts(&expr.raw);
    }
    ctx.render(&expr)
}
