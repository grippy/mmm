//! MMM (Magical Maker Machine) — CLI/TUI entrypoint.
//! See specs/architecture.md and specs/repo-layout.md.
//! Section G: load plan, run with real agent loop and LLM/shell tools.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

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

fn plan_path_from_args() -> Option<PathBuf> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 2 {
        let p = PathBuf::from(&args[1]);
        if p.exists() {
            return Some(p);
        }
        if args[1] == "run" && args.len() >= 3 {
            let p = PathBuf::from(&args[2]);
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

fn default_plan_path() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let ws = resolve_current_workspace(&cwd)?;
    let content = workspace_content_root(&ws);
    let plans_dir = content.join("plans");
    if plans_dir.is_dir() {
        let mut entries: Vec<_> = std::fs::read_dir(&plans_dir)
            .ok()?
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().map_or(false, |ext| ext == "yaml" || ext == "yml"))
            .collect();
        entries.sort_by_key(|e| e.path());
        return entries.first().map(|e| e.path());
    }
    None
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

    info!("MMM — Magical Maker Machine (Section G: agent loop + LLM/shell tools)");

    let global = resolve_global_dir();
    info!("global: {:?}", global);

    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if let Some(ws) = resolve_current_workspace(&cwd) {
        info!("workspace: {:?}", ws);
        if load_config(&workspace_content_root(&ws)).is_some() {
            info!("config loaded from workspace");
        }
    }

    let plan_path = plan_path_from_args().or_else(default_plan_path);
    let path = match plan_path {
        Some(p) => p,
        None => {
            eprintln!("Usage: mmm [path/to/plan.yaml]  or  mmm run <path>");
            eprintln!("Or place a plan in workspace plans/ directory.");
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

    let content_root = resolve_current_workspace(&cwd).map(|ws| workspace_content_root(&ws));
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
