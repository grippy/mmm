//! Rhai script engine for DSL script.run and validator rules.
//! See specs/dsl-spec.md and specs/dsl-implementation.md.

use std::sync::Arc;

use indexmap::IndexMap;
use rhai::{Dynamic, Engine, Scope};

use crate::context::{ContextValue, StepContext};
use crate::error::DslError;

const MAX_OPERATIONS: u64 = 100_000;

/// Sandboxed Rhai engine: context injection, ContextValue mapping, optional built-ins.
#[derive(Clone)]
pub struct ScriptEngine {
    engine: Arc<Engine>,
}

impl ScriptEngine {
    /// Creates a new sandboxed script engine.
    /// Sets max operations and registers optional built-ins (log, send as no-op).
    pub fn new() -> Self {
        let mut engine = Engine::new();
        engine.set_max_operations(MAX_OPERATIONS);
        engine.register_fn("log", |_level: &str, _msg: &str| {});
        engine.register_fn("send", |_agent: &str, _payload: &str| {});
        Self {
            engine: Arc::new(engine),
        }
    }

    /// Runs a script with the current step context in scope.
    /// Pushes all context vars, evals the script, converts result to ContextValue.
    pub fn run(&self, src: &str, ctx: &StepContext) -> Result<ContextValue, DslError> {
        let mut scope = Scope::new();
        for (k, v) in &ctx.vars {
            scope.push_dynamic(k.clone(), context_value_to_dynamic(v));
        }
        let result = self
            .engine
            .as_ref()
            .eval_with_scope::<Dynamic>(&mut scope, src)
            .map_err(|e| DslError::Script(e.to_string()))?;
        Ok(dynamic_to_context_value(&result))
    }

    /// Runs a script that is expected to return a boolean (e.g. validator rule).
    /// Extra bindings can be provided (e.g. llm_response for validation).
    pub fn run_bool(
        &self,
        src: &str,
        ctx: &StepContext,
        extra: &[(&str, ContextValue)],
    ) -> Result<bool, DslError> {
        let mut scope = Scope::new();
        for (k, v) in &ctx.vars {
            scope.push_dynamic(k.clone(), context_value_to_dynamic(v));
        }
        for (k, v) in extra {
            scope.push_dynamic((*k).to_string(), context_value_to_dynamic(v));
        }
        let result = self
            .engine
            .as_ref()
            .eval_with_scope::<Dynamic>(&mut scope, src)
            .map_err(|e| DslError::Validate {
                rule: "script".to_string(),
                message: e.to_string(),
            })?;
        Ok(result.as_bool().ok().unwrap_or(false))
    }
}

impl Default for ScriptEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// Converts ContextValue to rhai::Dynamic for script scope.
fn context_value_to_dynamic(v: &ContextValue) -> Dynamic {
    match v {
        ContextValue::String(s) => Dynamic::from(s.clone()),
        ContextValue::Num(n) => Dynamic::from(*n),
        ContextValue::Bool(b) => Dynamic::from(*b),
        ContextValue::Null => Dynamic::UNIT,
        ContextValue::Map(m) => {
            let map: rhai::Map = m
                .iter()
                .map(|(k, v)| (k.clone().into(), context_value_to_dynamic(v)))
                .collect();
            Dynamic::from(map)
        }
        ContextValue::List(l) => {
            let arr: Vec<Dynamic> = l.iter().map(context_value_to_dynamic).collect();
            Dynamic::from(arr)
        }
    }
}

/// Converts rhai::Dynamic result back to ContextValue.
fn dynamic_to_context_value(d: &Dynamic) -> ContextValue {
    if d.is_unit() {
        return ContextValue::Null;
    }
    if let Ok(i) = d.as_int() {
        return ContextValue::Num(i as f64);
    }
    if let Ok(f) = d.as_float() {
        return ContextValue::Num(f);
    }
    if let Ok(b) = d.as_bool() {
        return ContextValue::Bool(b);
    }
    if let Ok(s) = d.clone().into_string() {
        return ContextValue::String(s);
    }
    if let Ok(arr) = d.clone().into_array() {
        let list: Vec<ContextValue> = arr.iter().map(dynamic_to_context_value).collect();
        return ContextValue::List(list);
    }
    if let Some(map) = d.clone().try_cast::<rhai::Map>() {
        let im: IndexMap<String, ContextValue> = map
            .into_iter()
            .map(|(k, v)| (k.to_string(), dynamic_to_context_value(&v)))
            .collect();
        return ContextValue::Map(im);
    }
    ContextValue::Null
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_engine_run_returns_value() {
        let engine = ScriptEngine::new();
        let mut ctx = StepContext::new();
        ctx.set("x", ContextValue::Num(10.0));
        ctx.set("y", ContextValue::Num(2.0));
        let result = engine.run("x + y", &ctx).unwrap();
        assert!(matches!(result, ContextValue::Num(n) if (n - 12.0).abs() < 1e-9));
    }

    #[test]
    fn script_engine_run_bool() {
        let engine = ScriptEngine::new();
        let ctx = StepContext::new();
        let result = engine.run_bool("true", &ctx, &[]).unwrap();
        assert!(result);
        let result = engine.run_bool("1 + 1 == 2", &ctx, &[]).unwrap();
        assert!(result);
    }
}
