//! Resolver: raw definition + loader -> compiled definition.

use crate::ast::*;
use crate::error::DslError;
use crate::loader::Loader;
use indexmap::IndexMap;
use std::path::Path;
use std::sync::Arc;

/// Symbol table populated from imports (prompts, sequences, functions).
#[derive(Debug, Clone, Default)]
pub struct SymbolTable {
    pub prompts: IndexMap<String, String>,
    pub sequences: IndexMap<String, Vec<StepNode>>,
    pub functions: IndexMap<String, Arc<CompiledDefinition>>,
    /// Raw agent/plan definitions keyed by name or alias (for plan agent refs).
    pub agents: IndexMap<String, RawDefinition>,
    /// Compiled agent definitions (when an agent is imported, it is resolved and stored here).
    pub compiled_agents: IndexMap<String, CompiledDefinition>,
}

/// Resolve a raw definition into a compiled definition using the given loader for imports.
pub fn resolve(
    raw: RawDefinition,
    loader: &impl Loader,
) -> Result<CompiledDefinition, Vec<DslError>> {
    let mut errors = Vec::new();
    let symbol_table = load_imports(&raw, loader, &mut errors)?;
    if !errors.is_empty() {
        return Err(errors);
    }
    let expanded = expand_sequences(&raw, &symbol_table, &mut errors)?;
    if !errors.is_empty() {
        return Err(errors);
    }
    compile_definition(&raw, expanded, &symbol_table, &mut errors)
}

/// Pass 1: load all imports into the symbol table.
fn load_imports(
    raw: &RawDefinition,
    loader: &impl Loader,
    errors: &mut Vec<DslError>,
) -> Result<SymbolTable, Vec<DslError>> {
    let mut table = SymbolTable::default();
    let file = std::path::PathBuf::from("<import>");
    for decl in &raw.imports {
        let loaded = match loader.load(&decl.from) {
            Ok(d) => d,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        match &decl.items.use_ {
            Some(items) => {
                for item in items {
                    let name = match item {
                        ImportItem::Name(n) => n.clone(),
                        ImportItem::WithAlias { name: n, alias } => {
                            alias.as_ref().unwrap_or(n).clone()
                        }
                    };
                    merge_into_table(&mut table, &loaded, Some(&name), loader, &file, errors);
                }
            }
            None => {
                let alias = decl
                    .items
                    .as_
                    .clone()
                    .unwrap_or_else(|| loaded.name.clone());
                merge_into_table(&mut table, &loaded, Some(&alias), loader, &file, errors);
            }
        }
    }
    if errors.is_empty() {
        Ok(table)
    } else {
        Err(std::mem::take(errors))
    }
}

fn merge_into_table(
    table: &mut SymbolTable,
    def: &RawDefinition,
    alias: Option<&String>,
    loader: &impl Loader,
    file: &Path,
    errors: &mut Vec<DslError>,
) {
    let name = alias.unwrap_or(&def.name).clone();
    match &def.body {
        DefinitionBody::Library(LibraryBody { entries }) => {
            for (k, v) in entries {
                if let Some(s) = v.as_str() {
                    table.prompts.insert(k.clone(), s.to_string());
                } else if let Some(seq) = v.get("steps").and_then(|s| s.as_sequence()) {
                    match crate::parser::parse_steps_from_value(
                        &serde_yaml::Value::Sequence(seq.clone()),
                        file,
                    ) {
                        Ok(steps) if !steps.is_empty() => {
                            table.sequences.insert(k.clone(), steps);
                        }
                        _ => {}
                    }
                }
            }
        }
        DefinitionBody::Function(_) => {
            let compiled = match resolve(def.clone(), loader) {
                Ok(c) => c,
                Err(e) => {
                    errors.extend(e);
                    return;
                }
            };
            table.functions.insert(name, Arc::new(compiled));
        }
        DefinitionBody::Agent(_) => {
            table.agents.insert(name.clone(), def.clone());
            if let Ok(compiled) = resolve(def.clone(), loader) {
                table.compiled_agents.insert(name, compiled);
            }
        }
        DefinitionBody::Plan(_) => {
            table.agents.insert(name, def.clone());
        }
    }
}

/// Pass 2: expand UseSequence steps into concrete steps.
fn expand_sequences(
    raw: &RawDefinition,
    table: &SymbolTable,
    errors: &mut Vec<DslError>,
) -> Result<Option<Vec<StepNode>>, Vec<DslError>> {
    let steps = match &raw.body {
        DefinitionBody::Plan(p) => p.steps.as_ref(),
        DefinitionBody::Agent(a) => a.steps.as_ref(),
        DefinitionBody::Function(f) => f.steps.as_ref(),
        DefinitionBody::Library(_) => return Ok(None),
    };
    let steps = match steps {
        Some(s) => s,
        None => return Ok(None),
    };
    let mut out = Vec::new();
    for node in steps {
        expand_step_node(node, table, &mut out, errors)?;
    }
    Ok(Some(out))
}

fn expand_step_node(
    node: &StepNode,
    table: &SymbolTable,
    out: &mut Vec<StepNode>,
    _errors: &mut Vec<DslError>,
) -> Result<(), Vec<DslError>> {
    match &node.inner {
        Step::UseSequence(UseSequenceStep {
            sequence_name,
            with,
        }) => {
            let with_map = with.clone().unwrap_or_default();
            let seq = table.sequences.get(sequence_name).ok_or_else(|| {
                vec![DslError::Resolve {
                    symbol: sequence_name.clone(),
                    message: "sequence not found".to_string(),
                }]
            })?;
            for step in seq {
                let mut cloned = step.clone();
                substitute_with(&mut cloned, &with_map);
                out.push(cloned);
            }
        }
        Step::Loop(l) => {
            if let Some(inner_steps) = &l.steps {
                let mut expanded_inner = Vec::new();
                for s in inner_steps {
                    expand_step_node(s, table, &mut expanded_inner, _errors)?;
                }
                out.push(StepNode {
                    name: node.name.clone(),
                    depends_on: node.depends_on.clone(),
                    condition: node.condition.clone(),
                    output: node.output.clone(),
                    on_failure: node.on_failure.clone(),
                    inner: Step::Loop(LoopStep {
                        max: l.max,
                        break_if: l.break_if.clone(),
                        on_exhausted: l.on_exhausted.clone(),
                        steps: Some(expanded_inner),
                    }),
                });
            } else {
                out.push(compile_step_node(node));
            }
        }
        _ => out.push(compile_step_node(node)),
    }
    Ok(())
}

fn compile_step_node(node: &StepNode) -> StepNode {
    let condition = node.condition.as_ref().map(|t| {
        let mut c = t.clone();
        c.parts = TemplateExpr::compile_parts(&c.raw);
        c
    });
    StepNode {
        name: node.name.clone(),
        depends_on: node.depends_on.clone(),
        condition,
        output: node.output.clone(),
        on_failure: node.on_failure.clone(),
        inner: compile_step_inner(&node.inner),
    }
}

fn compile_step_inner(step: &Step) -> Step {
    use Step::*;
    match step {
        PromptMerge(s) => PromptMerge(compile_with_step(s)),
        LlmComplete(s) => LlmComplete(LlmCompleteStep {
            with: s.with.clone(),
            validate: s.validate.clone(),
        }),
        ShellExec(s) => ShellExec(s.clone()),
        AgentSend(s) => AgentSend(s.clone()),
        AgentReceive(s) => AgentReceive(s.clone()),
        AgentReply(s) => AgentReply(s.clone()),
        AgentIntervene(s) => AgentIntervene(s.clone()),
        FnCall(s) => FnCall(s.clone()),
        FnReturn(s) => FnReturn(s.clone()),
        McpCall(s) => McpCall(s.clone()),
        ScriptRun(s) => ScriptRun(s.clone()),
        ContextSet(s) => ContextSet(s.clone()),
        LoopBreak => LoopBreak,
        UseSequence(_) => unreachable!("UseSequence should be expanded"),
        Loop(l) => Loop(LoopStep {
            max: l.max,
            break_if: l.break_if.as_ref().map(|t| {
                let mut c = t.clone();
                c.parts = TemplateExpr::compile_parts(&c.raw);
                c
            }),
            on_exhausted: l.on_exhausted.clone(),
            steps: l
                .steps
                .as_ref()
                .map(|steps| steps.iter().map(compile_step_node).collect()),
        }),
    }
}

fn compile_with_step<T>(s: &T) -> T
where
    T: Clone,
{
    s.clone()
}

fn substitute_with(node: &mut StepNode, with: &IndexMap<String, serde_yaml::Value>) {
    if let Some(ref mut t) = node.condition {
        substitute_template(t, with);
    }
    substitute_step_inner(&mut node.inner, with);
}

fn substitute_template(t: &mut TemplateExpr, with: &IndexMap<String, serde_yaml::Value>) {
    if t.raw.contains("{{ with.") {
        let mut new_raw = t.raw.clone();
        for (k, v) in with {
            let placeholder = format!("{{{{ with.{} }}}}", k);
            let val: String = v
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| serde_yaml::to_string(v).unwrap_or_default());
            new_raw = new_raw.replace(&placeholder, val.trim());
        }
        t.raw = new_raw;
        t.parts = TemplateExpr::compile_parts(&t.raw);
    }
}

fn substitute_step_inner(step: &mut Step, with: &IndexMap<String, serde_yaml::Value>) {
    match step {
        Step::PromptMerge(s) => {
            if let Some(ref mut w) = s.with {
                for (_, v) in w.iter_mut() {
                    if let Some(s) = v.as_str() {
                        let mut t = TemplateExpr::from_raw(s.to_string());
                        substitute_template(&mut t, with);
                        *v = serde_yaml::Value::String(t.raw);
                    }
                }
            }
        }
        Step::LlmComplete(s) => {
            if let Some(ref mut w) = s.with {
                for (_, v) in w.iter_mut() {
                    if let Some(s) = v.as_str() {
                        let mut t = TemplateExpr::from_raw(s.to_string());
                        substitute_template(&mut t, with);
                        *v = serde_yaml::Value::String(t.raw);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Returns a minimal stub agent body for a role not resolved from imports.
fn stub_agent_body(role_name: &str) -> CompiledAgentBody {
    let mut prompts = IndexMap::new();
    prompts.insert("user".to_string(), "{{ payload }}".to_string());
    let mut tools = IndexMap::new();
    tools.insert("stub".to_string(), serde_yaml::Value::Null);
    CompiledAgentBody {
        role: Some(role_name.to_string()),
        prompts,
        tools,
        steps: Vec::new(),
    }
}

/// Pass 3: build CompiledDefinition with compiled templates.
fn compile_definition(
    raw: &RawDefinition,
    expanded_steps: Option<Vec<StepNode>>,
    table: &SymbolTable,
    _errors: &mut Vec<DslError>,
) -> Result<CompiledDefinition, Vec<DslError>> {
    let steps = match expanded_steps {
        Some(s) => s.iter().map(compile_step_node).collect(),
        None => match &raw.body {
            DefinitionBody::Plan(p) => p
                .steps
                .clone()
                .unwrap_or_default()
                .into_iter()
                .map(|n| compile_step_node(&n))
                .collect(),
            DefinitionBody::Agent(a) => a
                .steps
                .clone()
                .unwrap_or_default()
                .into_iter()
                .map(|n| compile_step_node(&n))
                .collect(),
            DefinitionBody::Function(f) => f
                .steps
                .clone()
                .unwrap_or_default()
                .into_iter()
                .map(|n| compile_step_node(&n))
                .collect(),
            _ => Vec::new(),
        },
    };

    let body = match &raw.body {
        DefinitionBody::Plan(p) => {
            let agents = p.agents.clone().unwrap_or_default();
            let mut agent_defs = IndexMap::new();
            for ref_ in &agents {
                let body = table
                    .compiled_agents
                    .get(&ref_.name)
                    .and_then(|c| match &c.body {
                        CompiledBody::Agent(a) => Some(a.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| stub_agent_body(&ref_.name));
                agent_defs.insert(ref_.name.clone(), body);
            }
            CompiledBody::Plan(CompiledPlanBody {
                goal: p.goal.clone(),
                agents: agents.clone(),
                agent_defs,
                functions: table.functions.clone(),
                steps,
            })
        }
        DefinitionBody::Agent(a) => CompiledBody::Agent(CompiledAgentBody {
            role: a.role.clone(),
            prompts: a.prompts.clone().unwrap_or_default(),
            tools: a.tools.clone().unwrap_or_default(),
            steps,
        }),
        DefinitionBody::Function(f) => CompiledBody::Function(CompiledFunctionBody {
            description: f.description.clone(),
            inputs: f.inputs.clone().unwrap_or_default(),
            outputs: f.outputs.clone().unwrap_or_default(),
            steps,
        }),
        DefinitionBody::Library(LibraryBody { entries }) => {
            let mut prompts = IndexMap::new();
            let mut sequences = IndexMap::new();
            let file = std::path::PathBuf::from("<library>");
            for (k, v) in entries {
                if let Some(s) = v.as_str() {
                    prompts.insert(k.clone(), s.to_string());
                } else if let Some(seq_val) = v.get("steps")
                    && let Ok(step_nodes) = crate::parser::parse_steps_from_value(seq_val, &file)
                    && !step_nodes.is_empty()
                {
                    sequences.insert(
                        k.clone(),
                        step_nodes
                            .into_iter()
                            .map(|n| compile_step_node(&n))
                            .collect(),
                    );
                }
            }
            CompiledBody::Library(CompiledLibraryBody { prompts, sequences })
        }
    };

    Ok(CompiledDefinition {
        kind: raw.kind,
        name: raw.name.clone(),
        body,
    })
}

/// Outcome of resolving a YAML string (for dsl.resolve built-in). Always returned; errors are in the `errors` field.
#[derive(Debug, Clone)]
pub struct ResolveOutcome {
    pub name: String,
    pub kind: String,
    pub suggested_path: String,
    pub errors: Vec<String>,
}

/// Resolves a YAML definition string with the given loader. Returns a ResolveOutcome with name, kind, suggested_path, and any errors.
pub fn resolve_yaml_string(src: &str, loader: &impl Loader) -> ResolveOutcome {
    let raw = match crate::parser::parse_str(src, None) {
        Ok(r) => r,
        Err(e) => {
            return ResolveOutcome {
                name: String::new(),
                kind: String::new(),
                suggested_path: String::new(),
                errors: vec![e.to_string()],
            };
        }
    };
    match resolve(raw.clone(), loader) {
        Ok(compiled) => ResolveOutcome {
            name: compiled.name.clone(),
            kind: format!("{:?}", compiled.kind),
            suggested_path: suggested_path_for(&compiled),
            errors: vec![],
        },
        Err(errors) => ResolveOutcome {
            name: raw.name,
            kind: format!("{:?}", raw.kind),
            suggested_path: String::new(),
            errors: errors.into_iter().map(|e| e.to_string()).collect(),
        },
    }
}

fn suggested_path_for(compiled: &CompiledDefinition) -> String {
    let name = &compiled.name;
    match compiled.kind {
        DefinitionKind::Plan => format!("plans/{}.yaml", name),
        DefinitionKind::Agent => format!("agents/{}.yaml", name),
        DefinitionKind::Function => format!("functions/{}.yaml", name),
        DefinitionKind::Library => format!("lib/{}.yaml", name),
    }
}
