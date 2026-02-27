//! Stub MCP call registry for mcp.call steps. Full MCP client discovery is deferred (see specs/mvp-backend.md Future).

use async_trait::async_trait;
use indexmap::IndexMap;
use mmm_dsl::{ContextValue, DslError, McpCallRegistry};

/// Stub registry that returns a fixed map for any tool. Used so mcp.call steps do not hit UnimplementedStep.
pub struct StubMcpRegistry;

#[async_trait]
impl McpCallRegistry for StubMcpRegistry {
    async fn call(
        &self,
        tool: &str,
        args: IndexMap<String, ContextValue>,
    ) -> Result<ContextValue, DslError> {
        let mut m = IndexMap::new();
        m.insert(
            "tool".to_string(),
            ContextValue::String(tool.to_string()),
        );
        m.insert(
            "stub".to_string(),
            ContextValue::Bool(true),
        );
        let args_map: IndexMap<String, ContextValue> = args;
        m.insert(
            "args".to_string(),
            ContextValue::Map(args_map),
        );
        Ok(ContextValue::Map(m))
    }
}
