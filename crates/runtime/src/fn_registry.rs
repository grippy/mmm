//! Built-in function registry for fn.call steps (workspace.snapshot, dsl.resolve, workspace.write).
//! See specs/mvp-backend.md Section L.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use indexmap::IndexMap;
use mmm_dsl::{ContextValue, DslError, FunctionRegistry};
use mmm_workspace;

/// Builds the function registry when content_root is available; otherwise returns None.
pub fn build_fn_registry(content_root: Option<&Path>) -> Option<Arc<dyn FunctionRegistry>> {
    content_root
        .map(|root| Arc::new(BuiltinRegistry::new(root.to_path_buf())) as Arc<dyn FunctionRegistry>)
}

/// Registry that implements workspace.snapshot, dsl.resolve, and workspace.write.
struct BuiltinRegistry {
    content_root: std::path::PathBuf,
}

impl BuiltinRegistry {
    fn new(content_root: std::path::PathBuf) -> Self {
        BuiltinRegistry { content_root }
    }
}

#[async_trait]
impl FunctionRegistry for BuiltinRegistry {
    async fn call(
        &self,
        name: &str,
        args: IndexMap<String, ContextValue>,
    ) -> Result<ContextValue, DslError> {
        match name {
            "workspace.snapshot" => {
                let snapshot = mmm_workspace::snapshot(&self.content_root).map_err(|e| {
                    DslError::FunctionCall {
                        name: name.to_string(),
                        message: e.to_string(),
                    }
                })?;
                Ok(snapshot_to_context_value(snapshot))
            }
            "dsl.resolve" => {
                let source = args
                    .get("source")
                    .map(|v| v.as_string())
                    .unwrap_or_default();
                let outcome = mmm_dsl::resolve_yaml_string(
                    &source,
                    &mmm_dsl::FileLoader::new(&self.content_root),
                );
                Ok(resolve_outcome_to_context_value(outcome))
            }
            "workspace.write" => {
                let path = args.get("path").map(|v| v.as_string()).unwrap_or_default();
                let content = args
                    .get("content")
                    .map(|v| v.as_string())
                    .unwrap_or_default();
                let written = mmm_workspace::write_content(&self.content_root, &path, &content)
                    .map_err(|e| DslError::FunctionCall {
                        name: name.to_string(),
                        message: e.to_string(),
                    })?;
                let mut m = IndexMap::new();
                m.insert(
                    "path".to_string(),
                    ContextValue::String(written.to_string_lossy().to_string()),
                );
                Ok(ContextValue::Map(m))
            }
            _ => Err(DslError::UnknownFunction(name.to_string())),
        }
    }
}

fn snapshot_to_context_value(snapshot: mmm_workspace::WorkspaceSnapshot) -> ContextValue {
    let mut m = IndexMap::new();
    let agents: Vec<ContextValue> = snapshot
        .agents
        .into_iter()
        .map(|a| {
            let mut am = IndexMap::new();
            am.insert("name".to_string(), ContextValue::String(a.name));
            am.insert("path".to_string(), ContextValue::String(a.path));
            ContextValue::Map(am)
        })
        .collect();
    m.insert("agents".to_string(), ContextValue::List(agents));
    let plans: Vec<ContextValue> = snapshot
        .plans
        .into_iter()
        .map(|p| {
            let mut pm = IndexMap::new();
            pm.insert("name".to_string(), ContextValue::String(p.name));
            pm.insert("path".to_string(), ContextValue::String(p.path));
            ContextValue::Map(pm)
        })
        .collect();
    m.insert("plans".to_string(), ContextValue::List(plans));
    m.insert(
        "dsl_reference".to_string(),
        ContextValue::String(snapshot.dsl_reference),
    );
    ContextValue::Map(m)
}

fn resolve_outcome_to_context_value(outcome: mmm_dsl::ResolveOutcome) -> ContextValue {
    let mut m = IndexMap::new();
    m.insert("name".to_string(), ContextValue::String(outcome.name));
    m.insert(
        "kind".to_string(),
        ContextValue::String(format!("{:?}", outcome.kind)),
    );
    m.insert(
        "suggested_path".to_string(),
        ContextValue::String(outcome.suggested_path),
    );
    let errors: Vec<ContextValue> = outcome
        .errors
        .into_iter()
        .map(ContextValue::String)
        .collect();
    m.insert("errors".to_string(), ContextValue::List(errors));
    ContextValue::Map(m)
}
