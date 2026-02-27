//! AST types for parsed and resolved definitions.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

// ----------------------------------------------------------------------------
// Top-level definitions
// ----------------------------------------------------------------------------

/// A loaded plan or agent definition after parsing. Not yet resolved.
#[derive(Debug, Clone, Serialize)]
pub struct RawDefinition {
    pub kind: DefinitionKind,
    pub name: String,
    pub imports: Vec<ImportDecl>,
    pub body: DefinitionBody,
}

/// Kind of definition (plan, agent, library, function).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DefinitionKind {
    Plan,
    Agent,
    Function,
    Library,
}

/// A fully resolved, executable definition.
#[derive(Debug, Clone)]
pub struct CompiledDefinition {
    pub kind: DefinitionKind,
    pub name: String,
    pub body: CompiledBody,
}

// ----------------------------------------------------------------------------
// Definition bodies (raw)
// ----------------------------------------------------------------------------

/// Body of a raw definition; variant depends on kind.
/// Built by parser from YAML; not deserialized directly (steps need custom parsing).
#[derive(Debug, Clone, Serialize)]
pub enum DefinitionBody {
    Plan(PlanBody),
    Agent(AgentBody),
    Function(FunctionBody),
    Library(LibraryBody),
}

/// Plan definition body: goal, agents, steps.
#[derive(Debug, Clone, Default, Serialize)]
pub struct PlanBody {
    pub goal: Option<String>,
    pub agents: Option<Vec<AgentRef>>,
    pub steps: Option<Vec<StepNode>>,
}

/// Reference to an agent (in a plan).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRef {
    pub name: String,
    pub uses: Option<String>,
    pub pool: Option<PoolConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolConfig {
    pub min: Option<usize>,
    pub max: Option<usize>,
}

/// Agent definition body: role, prompts, tools, steps.
#[derive(Debug, Clone, Default, Serialize)]
pub struct AgentBody {
    pub role: Option<String>,
    pub prompts: Option<IndexMap<String, String>>,
    pub tools: Option<IndexMap<String, serde_yaml::Value>>,
    pub steps: Option<Vec<StepNode>>,
}

/// Function definition body: inputs, outputs, steps.
#[derive(Debug, Clone, Default, Serialize)]
pub struct FunctionBody {
    pub description: Option<String>,
    pub inputs: Option<IndexMap<String, serde_yaml::Value>>,
    pub outputs: Option<IndexMap<String, serde_yaml::Value>>,
    pub steps: Option<Vec<StepNode>>,
}

/// Library definition body: named prompts, validators, step sequences.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LibraryBody {
    /// Top-level keys that are not "steps" or known keys become prompts or sequences.
    #[serde(flatten)]
    pub entries: IndexMap<String, serde_yaml::Value>,
}

// ----------------------------------------------------------------------------
// Compiled bodies
// ----------------------------------------------------------------------------

/// Body of a compiled definition (no UseSequence, templates compiled).
#[derive(Debug, Clone)]
pub enum CompiledBody {
    Plan(CompiledPlanBody),
    Agent(CompiledAgentBody),
    Function(CompiledFunctionBody),
    Library(CompiledLibraryBody),
}

#[derive(Debug, Clone)]
pub struct CompiledPlanBody {
    pub goal: Option<String>,
    pub agents: Vec<AgentRef>,
    /// Resolved agent definitions keyed by role name (from AgentRef.name). Stub body when not imported.
    pub agent_defs: IndexMap<String, CompiledAgentBody>,
    /// Resolved function definitions from plan imports (for fn.call at run time).
    pub functions: IndexMap<String, Arc<CompiledDefinition>>,
    pub steps: Vec<StepNode>,
}

#[derive(Debug, Clone)]
pub struct CompiledAgentBody {
    pub role: Option<String>,
    pub prompts: IndexMap<String, String>,
    pub tools: IndexMap<String, serde_yaml::Value>,
    pub steps: Vec<StepNode>,
}

#[derive(Debug, Clone)]
pub struct CompiledFunctionBody {
    pub description: Option<String>,
    pub inputs: IndexMap<String, serde_yaml::Value>,
    pub outputs: IndexMap<String, serde_yaml::Value>,
    pub steps: Vec<StepNode>,
}

#[derive(Debug, Clone)]
pub struct CompiledLibraryBody {
    pub prompts: IndexMap<String, String>,
    pub sequences: IndexMap<String, Vec<StepNode>>,
}

// ----------------------------------------------------------------------------
// Imports
// ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportDecl {
    pub from: ImportSource,
    #[serde(flatten)]
    pub items: ImportItems,
}

#[derive(Debug, Clone, Serialize)]
pub enum ImportSource {
    File(PathBuf),
    Mcp(String),
}

impl FromStr for ImportSource {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(if s.starts_with("mcp://") {
            ImportSource::Mcp(s.to_string())
        } else {
            ImportSource::File(PathBuf::from(s))
        })
    }
}

impl<'de> Deserialize<'de> for ImportSource {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Ok(s.parse().unwrap())
    }
}

impl ImportSource {
    pub fn file(path: impl Into<PathBuf>) -> Self {
        ImportSource::File(path.into())
    }
}

/// Import items: either named list (use: [a, b]) or single alias (as: x).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImportItems {
    pub use_: Option<Vec<ImportItem>>,
    pub as_: Option<String>,
}

impl ImportItems {
    pub fn named(items: Vec<ImportItem>) -> Self {
        ImportItems {
            use_: Some(items),
            as_: None,
        }
    }
    pub fn aliased(alias: String) -> Self {
        ImportItems {
            use_: None,
            as_: Some(alias),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ImportItem {
    Name(String),
    WithAlias { name: String, alias: Option<String> },
}

// Serde expects "use" and "as" in YAML; we use use_ and as_ with rename.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportDeclRaw {
    pub from: ImportSource,
    #[serde(rename = "use")]
    pub use_: Option<Vec<String>>,
    #[serde(rename = "as")]
    pub as_: Option<String>,
}

// ----------------------------------------------------------------------------
// Steps
// ----------------------------------------------------------------------------

/// Common wrapper for all steps (name, depends_on, condition, output, on_failure, inner).
/// Parser sets `inner` from YAML `run` / `uses` / `loop`; not deserialized directly.
#[derive(Debug, Clone, Serialize)]
pub struct StepNode {
    pub name: Option<String>,
    pub depends_on: Option<Vec<String>>,
    pub condition: Option<TemplateExpr>,
    pub output: Option<String>,
    pub on_failure: Option<FailureHandler>,
    pub inner: Step,
}

/// Inner step variant (built by parser from run/uses/loop).
#[derive(Debug, Clone, Serialize)]
pub enum Step {
    PromptMerge(PromptMergeStep),
    LlmComplete(LlmCompleteStep),
    ShellExec(ShellExecStep),
    AgentSend(AgentSendStep),
    AgentReceive(AgentReceiveStep),
    AgentReply(AgentReplyStep),
    AgentIntervene(AgentInterveneStep),
    FnCall(FnCallStep),
    FnReturn(FnReturnStep),
    McpCall(McpCallStep),
    ScriptRun(ScriptRunStep),
    ContextSet(ContextSetStep),
    LoopBreak,
    UseSequence(UseSequenceStep),
    Loop(LoopStep),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PromptMergeStep {
    pub with: Option<IndexMap<String, serde_yaml::Value>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LlmCompleteStep {
    pub with: Option<IndexMap<String, serde_yaml::Value>>,
    pub validate: Option<Vec<ValidatorRule>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShellExecStep {
    pub with: Option<IndexMap<String, serde_yaml::Value>>,
    pub pipe: Option<IndexMap<String, Vec<serde_yaml::Value>>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentSendStep {
    pub with: Option<IndexMap<String, serde_yaml::Value>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentReceiveStep {
    pub from: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentReplyStep {
    pub with: Option<IndexMap<String, serde_yaml::Value>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentInterveneStep {
    pub with: Option<IndexMap<String, serde_yaml::Value>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FnCallStep {
    pub with: Option<IndexMap<String, serde_yaml::Value>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FnReturnStep {
    pub with: Option<IndexMap<String, serde_yaml::Value>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct McpCallStep {
    pub with: Option<IndexMap<String, serde_yaml::Value>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScriptRunStep {
    pub with: Option<IndexMap<String, serde_yaml::Value>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextSetStep {
    pub with: Option<IndexMap<String, serde_yaml::Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UseSequenceStep {
    pub sequence_name: String,
    pub with: Option<IndexMap<String, serde_yaml::Value>>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LoopStep {
    pub max: Option<usize>,
    pub break_if: Option<TemplateExpr>,
    pub on_exhausted: Option<FailureHandler>,
    pub steps: Option<Vec<StepNode>>,
}

// ----------------------------------------------------------------------------
// Failure handlers and validators
// ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FailureHandler {
    Retry(RetryConfig),
    Intervene(InterveneConfig),
    Abort { reason: Option<TemplateExpr> },
    Send(AgentSendStep),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RetryConfig {
    pub max: Option<usize>,
    pub inject: Option<TemplateExpr>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InterveneConfig {
    pub prompt: Option<TemplateExpr>,
    pub kind: Option<String>,
    pub choices: Option<Vec<serde_yaml::Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ValidatorRule {
    Envelope,
    TypeIs {
        rule: String,
        value: Option<String>,
    },
    PayloadMatches {
        rule: String,
        pattern: Option<String>,
    },
    PayloadNotMatches {
        rule: String,
        pattern: Option<String>,
    },
    MaxLength {
        rule: String,
        chars: Option<usize>,
    },
    MinLength {
        rule: String,
        chars: Option<usize>,
    },
    Script {
        rule: String,
        lang: Option<String>,
        source: Option<String>,
    },
    Other(IndexMap<String, serde_yaml::Value>),
}

// ----------------------------------------------------------------------------
// Template expressions
// ----------------------------------------------------------------------------

/// Template string: raw form and compiled parts (parts filled at resolve time).
#[derive(Debug, Clone, Default, Serialize)]
pub struct TemplateExpr {
    pub raw: String,
    #[serde(default)]
    pub parts: Vec<TemplatePart>,
}

impl TemplateExpr {
    pub fn from_raw(raw: String) -> Self {
        TemplateExpr {
            raw: raw.clone(),
            parts: Vec::new(),
        }
    }

    /// Compile raw string into parts (literal + variable segments).
    /// Variable syntax: `{{ path.to.var | filter1 | filter2 }}`.
    pub fn compile_parts(raw: &str) -> Vec<TemplatePart> {
        let mut parts = Vec::new();
        let mut rest = raw;
        while let Some(start) = rest.find("{{") {
            if start > 0 {
                parts.push(TemplatePart::Literal(rest[..start].to_string()));
            }
            rest = &rest[start + 2..];
            let end = rest.find("}}").unwrap_or(rest.len());
            let inner = rest[..end].trim();
            rest = rest.get(end + 2..).unwrap_or("");
            if inner.is_empty() {
                continue;
            }
            let (path_str, filter_str) = match inner.find('|') {
                Some(i) => (inner[..i].trim(), inner[i + 1..].trim()),
                None => (inner, ""),
            };
            let path: Vec<String> = path_str
                .split('.')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let filters: Vec<Filter> = filter_str
                .split('|')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(|s| match s {
                    "first_line" => Filter::FirstLine,
                    "strip_code_blocks" => Filter::StripCodeBlocks,
                    "upper" => Filter::Upper,
                    "lower" => Filter::Lower,
                    "trim" => Filter::Trim,
                    _ if s.starts_with("extract:") => Filter::Extract(s[7..].trim().to_string()),
                    _ => Filter::Trim,
                })
                .collect();
            parts.push(TemplatePart::Variable { path, filters });
        }
        if !rest.is_empty() {
            parts.push(TemplatePart::Literal(rest.to_string()));
        }
        parts
    }
}

impl<'de> Deserialize<'de> for TemplateExpr {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(deserializer).unwrap_or_default();
        Ok(TemplateExpr {
            raw: s,
            parts: Vec::new(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TemplatePart {
    Literal(String),
    Variable {
        path: Vec<String>,
        #[serde(default)]
        filters: Vec<Filter>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Filter {
    FirstLine,
    StripCodeBlocks,
    Extract(String),
    Upper,
    Lower,
    Trim,
}
