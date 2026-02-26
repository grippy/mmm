//! MMM (Menagerie of Mechanical Machines) — CLI entrypoint. Section J/K: thin CLI; orchestrator loop in library.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use mmm::{
    run_orchestrator_loop, Config, OrchestratorCmd, OrchestratorResponse,
};
use mmm_workspace::{load_config, resolve_current_workspace, resolve_global_dir, workspace_content_root};
use tokio::sync::mpsc;
use tracing::info;

#[derive(Parser)]
#[command(name = "mmm")]
#[command(about = "MMM (Menagerie of Mechanical Machines) — agentic orchestrator")]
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

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env().add_directive("info".parse().unwrap()),
        )
        .init();

    let cli = Cli::parse();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let config = Config::from_cwd(cwd.clone());
    let workspace = resolve_current_workspace(&cwd);

    info!("MMM — Menagerie of Mechanical Machines (Section K: orchestrator loop)");
    info!("global: {:?}", resolve_global_dir());
    if let Some(ref ws) = workspace {
        info!("workspace: {:?}", ws);
        if load_config(&workspace_content_root(ws)).is_some() {
            info!("config loaded from workspace");
        }
    } else {
        info!("no workspace");
    }

    let (cmd_tx, cmd_rx) = mpsc::channel(32);
    let (result_tx, mut result_rx) = mpsc::channel(32);
    tokio::spawn(run_orchestrator_loop(config.clone(), cmd_rx, result_tx));

    match &cli.command {
        Command::List => {
            let _ = cmd_tx.send(OrchestratorCmd::List).await;
            drop(cmd_tx);
            match result_rx.recv().await {
                Some(OrchestratorResponse::List(names)) => {
                    for name in names {
                        println!("{}", name);
                    }
                }
                Some(OrchestratorResponse::Error(e)) => {
                    eprintln!("{}", e);
                    std::process::exit(1);
                }
                _ => {
                    eprintln!("unexpected response");
                    std::process::exit(1);
                }
            }
        }
        Command::Run { target } => {
            let _ = cmd_tx
                .send(OrchestratorCmd::Run {
                    target: target.clone(),
                })
                .await;
            drop(cmd_tx);
            match result_rx.recv().await {
                Some(OrchestratorResponse::Run(result)) => {
                    info!(
                        "plan:{} instance:{} status:{:?}",
                        result.plan_id,
                        result.instance_id,
                        result.status
                    );
                }
                Some(OrchestratorResponse::Error(e)) => {
                    eprintln!("{}", e);
                    std::process::exit(1);
                }
                _ => {
                    eprintln!("unexpected response");
                    std::process::exit(1);
                }
            }
        }
    }
}
