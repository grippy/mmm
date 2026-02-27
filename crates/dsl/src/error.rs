//! DSL error types.

use std::path::PathBuf;

/// Request for human intervention (agent.intervene or LLM intervention envelope).
#[derive(Debug, Clone)]
pub struct InterventionRequest {
    pub prompt: String,
    pub kind: Option<String>,
    pub choices: Vec<InterventionChoice>,
}

/// Choice offered in an intervention request.
#[derive(Debug, Clone)]
pub struct InterventionChoice {
    pub key: String,
    pub label: String,
}

/// Errors produced during parse or resolve.
#[derive(Debug, thiserror::Error)]
pub enum DslError {
    #[error("Parse error at {file}:{line:?}: {message}")]
    Parse {
        file: PathBuf,
        line: Option<usize>,
        message: String,
    },

    #[error("Resolve error for symbol '{symbol}': {message}")]
    Resolve { symbol: String, message: String },

    #[error("Template error in '{expr}': {message}")]
    Template { expr: String, message: String },

    #[error("Validate error for rule '{rule}': {message}")]
    Validate { rule: String, message: String },

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Executor: step type not implemented for MVP: {0}")]
    UnimplementedStep(String),

    #[error("Executor: {0}")]
    Executor(String),

    #[error("Unknown function: {0}")]
    UnknownFunction(String),

    #[error("Function call failed ({name}): {message}")]
    FunctionCall { name: String, message: String },

    #[error("Script error: {0}")]
    Script(String),

    #[error("Intervention requested")]
    Intervention(InterventionRequest),
}

impl From<serde_yaml::Error> for DslError {
    fn from(e: serde_yaml::Error) -> Self {
        let (line, message) = if let Some(loc) = e.location() {
            (Some(loc.line()), e.to_string())
        } else {
            (None, e.to_string())
        };
        DslError::Parse {
            file: PathBuf::from("<string>"),
            line,
            message,
        }
    }
}
