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
    /// Tools this agent can call. Order must match `tool_names` when provided.
    pub tools: Vec<Arc<dyn Tool>>,
    /// Optional goal (plan context).
    pub goal: Option<String>,
    /// Optional names for each tool (same order as `tools`). Used for dispatch: e.g. payload "shell: cmd" uses tool named "shell".
    pub tool_names: Option<Vec<String>>,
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
                tracing::warn!(
                    "agent {} template render failed: {:?}, using payload",
                    agent_id,
                    e
                );
                msg.payload.clone()
            }
        };

        let (tool, input) = select_tool_and_input(&config, &prompt);
        let result = if let Some(tool) = tool {
            match tool.run(input).await {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!("agent {} tool error: {}", agent_id, e);
                    format!("error: {}", e)
                }
            }
        } else {
            format!("ack: {}", msg.payload)
        };

        let reply =
            Message::new(agent_id.clone(), MessageKind::Result, result).with_correlation_id(msg.id);
        if config.reply_tx.send(reply).await.is_err() {
            break;
        }
        info!("agent {} replied", agent_id);
    }

    info!("agent loop ended: {}", agent_id);
}

/// Selects which tool to use and the input to pass. Uses payload prefix "name:" when tool_names is set; else first tool.
pub(crate) fn select_tool_and_input<'a>(
    config: &AgentLoopConfig,
    prompt: &'a str,
) -> (Option<Arc<dyn Tool>>, &'a str) {
    let tools = &config.tools;
    if tools.is_empty() {
        return (None, prompt);
    }
    if let Some(ref names) = config.tool_names {
        for (i, name) in names.iter().enumerate() {
            let prefix = format!("{}:", name);
            if prompt.starts_with(&prefix) {
                let input = prompt[prefix.len()..].trim_start();
                if let Some(tool) = tools.get(i) {
                    return (Some(Arc::clone(tool)), input);
                }
            }
        }
    }
    (tools.first().map(Arc::clone), prompt)
}

fn render_template(ctx: &StepContext, raw: &str) -> Result<String, mmm_dsl::DslError> {
    let mut expr = TemplateExpr::from_raw(raw.to_string());
    if expr.parts.is_empty() && !expr.raw.is_empty() {
        expr.parts = TemplateExpr::compile_parts(&expr.raw);
    }
    ctx.render(&expr)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use mmm_runtime::{StubConstant, StubEcho};

    #[test]
    fn select_tool_and_input_uses_prefix_when_match() {
        let (_, inbox_rx) = tokio::sync::mpsc::channel(1);
        let (reply_tx, _) = tokio::sync::mpsc::channel(1);
        let tools: Vec<Arc<dyn mmm_runtime::Tool>> = vec![
            Arc::new(StubConstant("first".to_string())),
            Arc::new(StubEcho),
        ];
        let config = AgentLoopConfig {
            agent_id: mmm_runtime::AgentId::new(mmm_runtime::PlanId::from_plan_name("p"), "a", 1),
            inbox: inbox_rx,
            reply_tx,
            system_prompt: None,
            user_prompt: String::new(),
            tools,
            goal: None,
            tool_names: Some(vec!["llm".to_string(), "echo".to_string()]),
        };
        let (tool, input) = select_tool_and_input(&config, "echo: hi there");
        assert!(tool.is_some(), "should select second tool");
        assert_eq!(input, "hi there");
    }
}
