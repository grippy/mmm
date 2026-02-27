//! YAML parser: YAML string -> RawDefinition.

use crate::ast::*;
use crate::error::DslError;
use indexmap::IndexMap;
use serde::Deserialize;
use std::path::Path;

/// Parsed form of an import declaration (from YAML).
#[derive(Debug, Deserialize)]
struct ImportDeclRaw {
    from: String,
    #[serde(rename = "use")]
    use_: Option<Vec<String>>,
    #[serde(rename = "as")]
    as_: Option<String>,
}

/// Parse a YAML string into a raw definition.
///
/// `origin` is used for error reporting (file path or "<string>").
pub fn parse_str(src: &str, origin: Option<&Path>) -> Result<RawDefinition, DslError> {
    let file = origin
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("<string>"));
    let raw: serde_yaml::Value = serde_yaml::from_str(src).map_err(|e| with_origin(e, &file))?;
    let kind = detect_kind(&raw)?;
    let name = raw
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let imports = parse_imports(&raw, &file)?;
    let body = deserialize_body(kind, &raw, &file)?;
    Ok(RawDefinition {
        kind,
        name,
        imports,
        body,
    })
}

/// Parse a file from disk.
pub fn parse_file(path: &Path) -> Result<RawDefinition, DslError> {
    let src = std::fs::read_to_string(path)?;
    parse_str(&src, Some(path))
}

/// Parse a YAML value that is a sequence of steps (for library sequences).
pub fn parse_steps_from_value(
    v: &serde_yaml::Value,
    file: &Path,
) -> Result<Vec<crate::ast::StepNode>, DslError> {
    parse_steps(Some(v), file).map(|o| o.unwrap_or_default())
}

fn with_origin(e: serde_yaml::Error, file: &Path) -> DslError {
    let (line, message) = if let Some(loc) = e.location() {
        (Some(loc.line()), e.to_string())
    } else {
        (None, e.to_string())
    };
    DslError::Parse {
        file: file.to_path_buf(),
        line,
        message,
    }
}

fn detect_kind(raw: &serde_yaml::Value) -> Result<DefinitionKind, DslError> {
    let map = raw.as_mapping().ok_or_else(|| DslError::Parse {
        file: std::path::PathBuf::from("<string>"),
        line: None,
        message: "Expected YAML mapping at top level".to_string(),
    })?;
    let has_steps = map.get("steps").is_some();
    let has_goal = map.get("goal").is_some();
    let has_agents = map.get("agents").is_some();
    let has_role = map.get("role").is_some();
    let has_prompts = map.get("prompts").is_some();
    let has_inputs = map.get("inputs").is_some();
    let has_outputs = map.get("outputs").is_some();
    // Library: no "steps" at top level, or top-level keys are named prompts/sequences
    if has_agents && has_goal {
        Ok(DefinitionKind::Plan)
    } else if has_role || (has_prompts && has_steps) {
        Ok(DefinitionKind::Agent)
    } else if has_inputs || has_outputs || (map.get("description").is_some() && has_steps) {
        Ok(DefinitionKind::Function)
    } else if !has_steps
        && (has_prompts
            || map
                .keys()
                .any(|k| k.as_str().map(|s| !s.is_empty()).unwrap_or(false)))
    {
        Ok(DefinitionKind::Library)
    } else if has_steps {
        Ok(DefinitionKind::Plan)
    } else {
        Ok(DefinitionKind::Library)
    }
}

fn parse_imports(raw: &serde_yaml::Value, file: &Path) -> Result<Vec<ImportDecl>, DslError> {
    let arr = match raw.get("imports") {
        Some(serde_yaml::Value::Sequence(s)) => s,
        _ => return Ok(Vec::new()),
    };
    let mut out = Vec::new();
    for (i, v) in arr.iter().enumerate() {
        let decl: ImportDeclRaw = serde_yaml::from_value(v.clone()).map_err(|e| {
            let msg = format!("imports[{}]: {}", i, e);
            DslError::Parse {
                file: file.to_path_buf(),
                line: None,
                message: msg,
            }
        })?;
        let from = decl.from.parse().unwrap();
        let items = if let Some(use_list) = decl.use_ {
            ImportItems::named(
                use_list
                    .into_iter()
                    .map(ImportItem::Name)
                    .collect::<Vec<_>>(),
            )
        } else if let Some(alias) = decl.as_ {
            ImportItems::aliased(alias)
        } else {
            ImportItems::default()
        };
        out.push(ImportDecl { from, items });
    }
    Ok(out)
}

fn deserialize_body(
    kind: DefinitionKind,
    raw: &serde_yaml::Value,
    file: &Path,
) -> Result<DefinitionBody, DslError> {
    let map = raw.as_mapping().ok_or_else(|| DslError::Parse {
        file: file.to_path_buf(),
        line: None,
        message: "Expected mapping".to_string(),
    })?;
    match kind {
        DefinitionKind::Plan => {
            let goal = map.get("goal").and_then(|v| v.as_str()).map(String::from);
            let agents: Option<Vec<AgentRef>> = map
                .get("agents")
                .and_then(|v| serde_yaml::from_value(v.clone()).ok());
            let steps = parse_steps(map.get("steps"), file)?;
            Ok(DefinitionBody::Plan(PlanBody {
                goal,
                agents,
                steps,
            }))
        }
        DefinitionKind::Agent => {
            let role = map.get("role").and_then(|v| v.as_str()).map(String::from);
            let prompts: Option<IndexMap<String, String>> =
                map.get("prompts").and_then(|v| v.as_mapping()).map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| {
                            k.as_str()
                                .map(|s| (s.to_string(), v.as_str().unwrap_or("").to_string()))
                        })
                        .collect()
                });
            let tools = map.get("tools").cloned().and_then(|v| {
                v.as_mapping().map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| k.as_str().map(|s| (s.to_string(), v.clone())))
                        .collect()
                })
            });
            let steps = parse_steps(map.get("steps"), file)?;
            Ok(DefinitionBody::Agent(AgentBody {
                role,
                prompts,
                tools,
                steps,
            }))
        }
        DefinitionKind::Function => {
            let description = map
                .get("description")
                .and_then(|v| v.as_str())
                .map(String::from);
            let inputs = map.get("inputs").cloned().and_then(|v| {
                v.as_mapping().map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| k.as_str().map(|s| (s.to_string(), v.clone())))
                        .collect()
                })
            });
            let outputs = map.get("outputs").cloned().and_then(|v| {
                v.as_mapping().map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| k.as_str().map(|s| (s.to_string(), v.clone())))
                        .collect()
                })
            });
            let steps = parse_steps(map.get("steps"), file)?;
            Ok(DefinitionBody::Function(FunctionBody {
                description,
                inputs,
                outputs,
                steps,
            }))
        }
        DefinitionKind::Library => {
            let mut entries = IndexMap::new();
            if let Some(m) = raw.as_mapping() {
                for (k, v) in m {
                    if let Some(s) = k.as_str()
                        && s != "imports"
                        && s != "name"
                    {
                        entries.insert(s.to_string(), v.clone());
                    }
                }
            }
            Ok(DefinitionBody::Library(LibraryBody { entries }))
        }
    }
}

fn parse_steps(
    steps_val: Option<&serde_yaml::Value>,
    file: &Path,
) -> Result<Option<Vec<StepNode>>, DslError> {
    let arr = match steps_val {
        Some(serde_yaml::Value::Sequence(a)) => a,
        _ => return Ok(None),
    };
    let mut out = Vec::new();
    for (i, v) in arr.iter().enumerate() {
        let node = parse_step_node(v, file).map_err(|e| DslError::Parse {
            file: file.to_path_buf(),
            line: None,
            message: format!("steps[{}]: {}", i, e),
        })?;
        out.push(node);
    }
    Ok(Some(out))
}

fn parse_step_node(v: &serde_yaml::Value, _file: &Path) -> Result<StepNode, String> {
    let map = v.as_mapping().ok_or("step must be a mapping")?;
    let name = map.get("name").and_then(|x| x.as_str()).map(String::from);
    let depends_on: Option<Vec<String>> =
        map.get("depends_on")
            .and_then(|x| x.as_sequence())
            .map(|s| {
                s.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            });
    let condition = map
        .get("if")
        .and_then(|x| x.as_str())
        .map(|s| TemplateExpr::from_raw(s.to_string()));
    let output = map.get("output").and_then(|x| x.as_str()).map(String::from);
    let on_failure = map
        .get("on_failure")
        .and_then(|v| parse_failure_handler(v).ok());
    let run = map.get("run").and_then(|x| x.as_str()).map(String::from);
    let uses = map.get("uses").and_then(|x| x.as_str()).map(String::from);
    let loop_val = map.get("loop");
    let from = map.get("from").and_then(|x| x.as_str()).map(String::from);
    let with = map.get("with").cloned().and_then(|v| {
        v.as_mapping().map(|m| {
            m.iter()
                .filter_map(|(k, v)| k.as_str().map(|s| (s.to_string(), v.clone())))
                .collect()
        })
    });

    let inner = if let Some(r) = run.as_deref() {
        match r {
            "prompt.merge" => Step::PromptMerge(PromptMergeStep { with }),
            "llm.complete" => Step::LlmComplete(LlmCompleteStep {
                with,
                validate: map
                    .get("validate")
                    .and_then(|v| serde_yaml::from_value(v.clone()).ok()),
            }),
            "shell.exec" => Step::ShellExec(ShellExecStep {
                with,
                pipe: map
                    .get("pipe")
                    .and_then(|v| serde_yaml::from_value(v.clone()).ok()),
            }),
            "agent.send" => Step::AgentSend(AgentSendStep { with }),
            "agent.receive" => Step::AgentReceive(AgentReceiveStep {
                from: from.or_else(|| map.get("from").and_then(|x| x.as_str()).map(String::from)),
            }),
            "agent.reply" => Step::AgentReply(AgentReplyStep { with }),
            "agent.intervene" => Step::AgentIntervene(AgentInterveneStep { with }),
            "fn.call" => Step::FnCall(FnCallStep { with }),
            "fn.return" => Step::FnReturn(FnReturnStep { with }),
            "mcp.call" => Step::McpCall(McpCallStep { with }),
            "script.run" => Step::ScriptRun(ScriptRunStep { with }),
            "context.set" => Step::ContextSet(ContextSetStep { with }),
            "loop.break" => Step::LoopBreak,
            _ => {
                return Err(format!("unknown run: {}", r));
            }
        }
    } else if let Some(seq_name) = uses {
        Step::UseSequence(UseSequenceStep {
            sequence_name: seq_name,
            with,
        })
    } else if let Some(loop_map) = loop_val.and_then(|v| v.as_mapping()) {
        let max = loop_map
            .get("max")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize);
        let break_if = loop_map
            .get("break_if")
            .and_then(|v| v.as_str())
            .map(|s| TemplateExpr::from_raw(s.to_string()));
        let on_exhausted = loop_map
            .get("on_exhausted")
            .and_then(|v| parse_failure_handler(v).ok());
        let steps = loop_map
            .get("steps")
            .and_then(|v| v.as_sequence())
            .map(|arr| {
                arr.iter()
                    .map(|v| parse_step_node(v, _file))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        Step::Loop(LoopStep {
            max,
            break_if,
            on_exhausted,
            steps,
        })
    } else {
        return Err("step must have run, uses, or loop".to_string());
    };

    Ok(StepNode {
        name,
        depends_on,
        condition,
        output,
        on_failure,
        inner,
    })
}

fn parse_failure_handler(v: &serde_yaml::Value) -> Result<FailureHandler, ()> {
    let map = v.as_mapping().ok_or(())?;
    if map.get("retry").is_some() {
        let retry = map.get("retry").and_then(|r| r.as_mapping()).ok_or(())?;
        let max = retry
            .get("max")
            .and_then(|x| x.as_u64())
            .map(|n| n as usize);
        let inject = retry
            .get("inject")
            .and_then(|x| x.as_str())
            .map(|s| TemplateExpr::from_raw(s.to_string()));
        return Ok(FailureHandler::Retry(RetryConfig { max, inject }));
    }
    if map.get("intervene").is_some() {
        let interv = map
            .get("intervene")
            .and_then(|r| r.as_mapping())
            .ok_or(())?;
        let prompt = interv
            .get("prompt")
            .and_then(|x| x.as_str())
            .map(|s| TemplateExpr::from_raw(s.to_string()));
        let kind = interv
            .get("kind")
            .and_then(|x| x.as_str())
            .map(String::from);
        let choices = interv
            .get("choices")
            .and_then(|v| v.as_sequence())
            .map(|s| s.to_vec());
        return Ok(FailureHandler::Intervene(InterveneConfig {
            prompt,
            kind,
            choices,
        }));
    }
    if map.get("abort").is_some() {
        let abort = map.get("abort").and_then(|r| r.as_mapping()).ok_or(())?;
        let reason = abort
            .get("reason")
            .and_then(|x| x.as_str())
            .map(|s| TemplateExpr::from_raw(s.to_string()));
        return Ok(FailureHandler::Abort { reason });
    }
    if map.get("send").is_some() {
        let send = map.get("send").and_then(|r| r.as_mapping()).ok_or(())?;
        let with = send.get("with").cloned().and_then(|v| {
            v.as_mapping().map(|m| {
                m.iter()
                    .filter_map(|(k, v)| k.as_str().map(|s| (s.to_string(), v.clone())))
                    .collect()
            })
        });
        return Ok(FailureHandler::Send(AgentSendStep { with }));
    }
    Err(())
}
