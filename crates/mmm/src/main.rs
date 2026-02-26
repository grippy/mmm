//! MMM (Magical Maker Machine) — CLI/TUI entrypoint.
//! See specs/architecture.md and specs/repo-layout.md.
//! Section I: end-to-end backend with CLI (run, list), plan-by-name, task log.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::{Parser, Subcommand};
use indexmap::IndexMap;
use mmm_agent::{run_agent_loop, AgentLoopConfig, StubEcho};
use mmm_dsl::{parse_file, resolve, CompiledDefinition, DefinitionKind, FileLoader};
use mmm_runtime::{AgentSpawnSpec, PlanCmd, PlanManager, Tool};
use mmm_tools_llm::{LlmTool, ProviderType};
use mmm_tools_shell::ShellTool;
use mmm_workspace::{
    load_config, resolve_current_workspace, resolve_global_dir, workspace_content_root,
};
use tokio::time::{timeout, Duration as TokioDuration};
use tracing::info;

#[derive(Parser)]
#[command(name = "mmm")]
#[command(about = "MMM (Magical Maker Machine) — agentic orchestrator")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run a plan by name (from workspace/plans/) or by path.
    Run {
        /// Plan name (e.g. minimal) or path (e.g. path/to/plan.yaml).
        #[arg(default_value = None)]
        target: Option<String>,
    },
    /// List plan names in the current workspace.
    List,
}

/// Resolves plan path and content_root for logging.
/// For plan name: requires workspace; path = workspace/plans/<name>.yaml (.yml fallback).
/// For path: loads from path; content_root = current workspace if cwd is in one.
fn resolve_plan_path(
    cwd: &Path,
    target: Option<&str>,
) -> Result<(PathBuf, Option<PathBuf>), String> {
    let workspace = resolve_current_workspace(cwd);
    let content_root = workspace.as_ref().map(|ws| workspace_content_root(ws));

    let target = match target {
        Some(t) => t,
        None => {
            return Err(
                "missing plan name or path. Usage: mmm run <plan-name>  or  mmm run path/to/plan.yaml"
                    .to_string(),
            );
        }
    };

    let looks_like_path = target.contains(std::path::MAIN_SEPARATOR)
        || target.contains('/')
        || target.contains('\\');
    let path_buf = PathBuf::from(target);
    let is_existing_file = path_buf.is_file();

    if looks_like_path || is_existing_file {
        if !path_buf.exists() {
            return Err(format!("plan file not found: {}", path_buf.display()));
        }
        if !path_buf.is_file() {
            return Err(format!("not a file: {}", path_buf.display()));
        }
        return Ok((path_buf, content_root));
    }

    let ws = workspace.ok_or_else(|| {
        "no workspace (run from a directory with .mmm, or use: mmm run path/to/plan.yaml)"
            .to_string()
    })?;
    let root = workspace_content_root(&ws);
    let plans_dir = root.join("plans");
    let yaml = plans_dir.join(target).with_extension("yaml");
    let yml = plans_dir.join(target).with_extension("yml");
    if yaml.is_file() {
        return Ok((yaml, Some(root)));
    }
    if yml.is_file() {
        return Ok((yml, Some(root)));
    }
    Err(format!(
        "plan not found: {} (looked in {}/plans/)",
        target,
        root.display()
    ))
}

/// Lists plan names (stems) in workspace/plans/ (.yaml and .yml).
fn list_plan_names(workspace_root: &Path) -> Result<Vec<String>, String> {
    let content = workspace_content_root(workspace_root);
    let plans_dir = content.join("plans");
    if !plans_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut names: Vec<String> = std::fs::read_dir(&plans_dir)
        .map_err(|e| format!("failed to read plans dir: {}", e))?
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.path()
                .extension()
                .map_or(false, |ext| ext == "yaml" || ext == "yml")
        })
        .filter_map(|e| e.path().file_stem().map(|s| s.to_string_lossy().into_owned()))
        .collect();
    names.sort();
    Ok(names)
}

/// Builds a list of tools from agent tools_config. Falls back to empty so caller can use StubEcho.
fn build_tools(
    tools_config: &IndexMap<String, serde_yaml::Value>,
    system_prompt: Option<&str>,
    content_root: Option<&Path>,
) -> Vec<Arc<dyn Tool>> {
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    let shell_timeout = content_root
        .and_then(load_config)
        .and_then(|c| {
            c.defaults
                .as_ref()
                .and_then(|d| d.timeouts.as_ref())
                .and_then(|t| t.shell.as_ref().cloned())
        })
        .and_then(|s| s.trim_end_matches('s').parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(120));

    for (name, _value) in tools_config {
        match name.as_str() {
            "llm" => {
                match LlmTool::new(
                    ProviderType::Anthropic,
                    None,
                    None,
                    system_prompt.map(String::from),
                    None,
                ) {
                    Ok(t) => tools.push(Arc::new(t)),
                    Err(e) => {
                        tracing::warn!("LLM tool skipped (no API key?): {}", e);
                    }
                }
            }
            "shell" => {
                tools.push(Arc::new(
                    ShellTool::new().with_timeout(Some(shell_timeout)),
                ));
            }
            _ => {}
        }
    }
    tools
}

fn load_plan(path: &PathBuf) -> Result<Arc<CompiledDefinition>, String> {
    let raw = parse_file(path).map_err(|e| format!("parse error: {:?}", e))?;
    let base = path.parent().unwrap_or(path);
    let loader = FileLoader::new(base);
    let compiled = resolve(raw, &loader).map_err(|errs| {
        format!(
            "resolve errors: {}",
            errs.iter()
                .map(|e| format!("{:?}", e))
                .collect::<Vec<_>>()
                .join("; ")
        )
    })?;
    if compiled.kind != DefinitionKind::Plan {
        return Err("definition is not a plan".to_string());
    }
    Ok(Arc::new(compiled))
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env().add_directive("info".parse().unwrap()),
        )
        .init();

    let cli = Cli::parse();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let workspace = resolve_current_workspace(&cwd);

    match &cli.command {
        Command::List => {
            info!("MMM — Magical Maker Machine (Section I: end-to-end backend)");
            let global = resolve_global_dir();
            info!("global: {:?}", global);
            if let Some(ref ws) = workspace {
                info!("workspace: {:?}", ws);
                if load_config(&workspace_content_root(ws)).is_some() {
                    info!("config loaded from workspace");
                }
            } else {
                info!("no workspace");
            }
            let ws = workspace.ok_or_else(|| {
                "no workspace (run from a directory with .mmm)".to_string()
            });
            let ws = match ws {
                Ok(w) => w,
                Err(e) => {
                    eprintln!("{}", e);
                    std::process::exit(1);
                }
            };
            let names = match list_plan_names(&ws) {
                Ok(n) => n,
                Err(e) => {
                    eprintln!("{}", e);
                    std::process::exit(1);
                }
            };
            for name in names {
                println!("{}", name);
            }
            return;
        }
        Command::Run { target } => {
            info!("MMM — Magical Maker Machine (Section I: end-to-end backend)");
            let global = resolve_global_dir();
            info!("global: {:?}", global);
            if let Some(ref ws) = workspace {
                info!("workspace: {:?}", ws);
                if load_config(&workspace_content_root(ws)).is_some() {
                    info!("config loaded from workspace");
                }
            } else {
                info!("no workspace");
            }
            let (path, content_root) = match resolve_plan_path(&cwd, target.as_deref()) {
                Ok(x) => x,
                Err(e) => {
                    eprintln!("{}", e);
                    std::process::exit(1);
                }
            };

            info!("loading plan from {:?}", path);
            let compiled = match load_plan(&path) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("Failed to load plan: {}", e);
                    std::process::exit(1);
                }
            };

            let content_root_for_spawner = content_root.clone();
            let agent_spawner = Arc::new(move |spec: AgentSpawnSpec| {
                let built = build_tools(
                    &spec.tools_config,
                    spec.system_prompt.as_deref(),
                    content_root_for_spawner.as_deref(),
                );
                let tools: Vec<Arc<dyn Tool>> = if built.is_empty() {
                    vec![Arc::new(StubEcho)]
                } else {
                    built
                };
                let config = AgentLoopConfig {
                    agent_id: spec.agent_id,
                    inbox: spec.inbox,
                    reply_tx: spec.reply_tx,
                    system_prompt: spec.system_prompt,
                    user_prompt: spec.user_prompt,
                    tools,
                    goal: spec.goal,
                };
                tokio::spawn(run_agent_loop(config));
            });
            let mut plan_manager = PlanManager::with_agent_spawner(agent_spawner);
            let (instance_id, handle) = plan_manager.start_plan(compiled, content_root);
            info!(
                "plan:{} instance:{} status:{}",
                handle.plan_id,
                instance_id,
                "Started",
            );
            handle.send_cmd(PlanCmd::Start).await.expect("send Start");

            let result = timeout(TokioDuration::from_secs(30), plan_manager.join_next())
                .await
                .expect("timeout waiting for plan result")
                .expect("plan should complete");

            info!(
                "plan:{} instance:{} status:{:?}",
                result.plan_id,
                result.instance_id,
                result.status
            );
        }
    }
}
