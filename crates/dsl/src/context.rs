//! Step context and template engine for the DSL executor.
//! See specs/dsl-spec.md.

use indexmap::IndexMap;

use crate::ast::{Filter, TemplateExpr, TemplatePart};
use crate::error::DslError;

/// Runtime value stored in step context (and bound to step outputs).
#[derive(Debug, Clone)]
pub enum ContextValue {
    String(String),
    Num(f64),
    Bool(bool),
    Map(IndexMap<String, ContextValue>),
    List(Vec<ContextValue>),
    Null,
}

impl ContextValue {
    /// Coerce to bool for condition evaluation.
    pub fn as_bool(&self) -> bool {
        match self {
            ContextValue::String(s) => !s.is_empty(),
            ContextValue::Num(n) => *n != 0.0,
            ContextValue::Bool(b) => *b,
            ContextValue::Map(m) => !m.is_empty(),
            ContextValue::List(l) => !l.is_empty(),
            ContextValue::Null => false,
        }
    }

    /// Coerce to string for rendering.
    pub fn as_string(&self) -> String {
        match self {
            ContextValue::String(s) => s.clone(),
            ContextValue::Num(n) => n.to_string(),
            ContextValue::Bool(b) => b.to_string(),
            ContextValue::Null => String::new(),
            ContextValue::Map(_) | ContextValue::List(_) => {
                // For MVP, nested values in templates could be JSON; keep simple.
                String::new()
            }
        }
    }
}

impl From<String> for ContextValue {
    fn from(s: String) -> Self {
        ContextValue::String(s)
    }
}

impl From<&str> for ContextValue {
    fn from(s: &str) -> Self {
        ContextValue::String(s.to_string())
    }
}

/// Mutable step context: named variables and template rendering.
#[derive(Debug, Clone, Default)]
pub struct StepContext {
    pub vars: IndexMap<String, ContextValue>,
}

impl StepContext {
    /// Creates an empty context.
    pub fn new() -> Self {
        StepContext {
            vars: IndexMap::new(),
        }
    }

    /// Gets a value by path (e.g. `["foo", "bar"]` => vars["foo"] then map["bar"]).
    pub fn get(&self, path: &[&str]) -> Option<&ContextValue> {
        if path.is_empty() {
            return None;
        }
        let mut current = self.vars.get(path[0])?;
        for segment in path.iter().skip(1) {
            current = match current {
                ContextValue::Map(m) => m.get(*segment)?,
                _ => return None,
            };
        }
        Some(current)
    }

    /// Sets a top-level variable.
    pub fn set(&mut self, key: &str, value: ContextValue) {
        self.vars.insert(key.to_string(), value);
    }

    /// Renders a template expression: resolve variables and apply filters.
    pub fn render(&self, expr: &TemplateExpr) -> Result<String, DslError> {
        if expr.parts.is_empty() && !expr.raw.is_empty() {
            // Parts not compiled; use raw as literal.
            return Ok(expr.raw.clone());
        }
        let mut out = String::new();
        for part in &expr.parts {
            match part {
                TemplatePart::Literal(s) => out.push_str(s),
                TemplatePart::Variable { path, filters } => {
                    let path_refs: Vec<&str> = path.iter().map(String::as_str).collect();
                    let value = self
                        .get(&path_refs)
                        .map(|v| v.as_string())
                        .unwrap_or_default();
                    let value = apply_filters(value, filters);
                    out.push_str(&value);
                }
            }
        }
        Ok(out)
    }

    /// Evaluates a condition expression: render then coerce to bool.
    pub fn eval_condition(&self, expr: &TemplateExpr) -> Result<bool, DslError> {
        let s = self.render(expr)?;
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        if trimmed.eq_ignore_ascii_case("true") || trimmed == "1" {
            return Ok(true);
        }
        if trimmed.eq_ignore_ascii_case("false") || trimmed == "0" {
            return Ok(false);
        }
        Ok(!trimmed.is_empty())
    }

    /// Returns a child scope with the given inputs (for function calls).
    pub fn child_scope(&self, inputs: IndexMap<String, ContextValue>) -> StepContext {
        StepContext {
            vars: inputs,
        }
    }
}

fn apply_filters(mut value: String, filters: &[Filter]) -> String {
    for f in filters {
        value = match f {
            Filter::Trim => value.trim().to_string(),
            Filter::FirstLine => value.lines().next().unwrap_or("").to_string(),
            Filter::StripCodeBlocks => {
                if value.contains("```") {
                    value
                        .split("```")
                        .skip(1)
                        .next()
                        .map(|s| s.trim().to_string())
                        .unwrap_or(value)
                } else {
                    value
                }
            }
            Filter::Upper => value.to_uppercase(),
            Filter::Lower => value.to_lowercase(),
            Filter::Extract(_) => value,
        };
    }
    value
}
