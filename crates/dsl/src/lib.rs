//! Agent & Plan DSL: AST, parser, resolver, executor.
//! See specs/dsl-spec.md and specs/dsl-implementation.md.

pub mod ast;
pub mod context;
pub mod error;
pub mod executor;
pub mod loader;
pub mod parser;
pub mod resolver;
pub mod script;

pub use ast::*;
pub use context::{ContextValue, StepContext};
pub use error::DslError;
pub use executor::{
    build_dag, ExecutorBackend, ExecutorOutcome, FunctionRegistry, InterventionChoice,
    InterventionRequest, LlmCompleteOptions, LlmRunner, McpCallRegistry, ShellRunner,
    StepExecutor, StepLogDetails, StepObserver, StepOutcome, StepState,
};
pub use script::ScriptEngine;
pub use loader::{FileLoader, Loader};
pub use parser::{parse_file, parse_str, parse_steps_from_value};
pub use resolver::{resolve, resolve_yaml_string, ResolveOutcome, SymbolTable};
