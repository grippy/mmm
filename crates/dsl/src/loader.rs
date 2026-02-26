//! Loader abstraction for resolving imports.

use crate::ast::ImportSource;
use crate::error::DslError;
use crate::parser;
use std::path::PathBuf;

/// Loads a definition from an import source (e.g. file path or MCP).
/// Used by the resolver to satisfy imports; tests can mock this.
pub trait Loader: Send + Sync {
    /// Load and parse the definition for the given source.
    /// For `ImportSource::File(path)`, typically reads the file and parses YAML.
    fn load(&self, source: &ImportSource) -> Result<crate::ast::RawDefinition, DslError>;
}

/// Loader that reads from the filesystem relative to a base path.
#[derive(Debug, Clone)]
pub struct FileLoader {
    pub base: PathBuf,
}

impl FileLoader {
    pub fn new(base: impl Into<PathBuf>) -> Self {
        FileLoader { base: base.into() }
    }
}

impl Loader for FileLoader {
    fn load(&self, source: &ImportSource) -> Result<crate::ast::RawDefinition, DslError> {
        match source {
            ImportSource::File(path) => {
                let full = if path.is_absolute() {
                    path.clone()
                } else {
                    self.base.join(path)
                };
                parser::parse_file(&full)
            }
            ImportSource::Mcp(_) => Err(DslError::Resolve {
                symbol: format!("{:?}", source),
                message: "MCP imports not supported yet".to_string(),
            }),
        }
    }
}
