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
pub use error::{DslError, InterventionChoice, InterventionRequest};
pub use executor::{
    ExecutorBackend, ExecutorOutcome, FunctionRegistry, LlmCompleteOptions, LlmRunner,
    McpCallRegistry, ShellRunner, StepExecutor, StepLogDetails, StepObserver, StepOutcome,
    StepState, build_dag,
};
pub use loader::{FileLoader, Loader};
pub use parser::{parse_file, parse_steps_from_value, parse_str};
pub use resolver::{ResolveOutcome, SymbolTable, resolve, resolve_yaml_string};
pub use script::ScriptEngine;
