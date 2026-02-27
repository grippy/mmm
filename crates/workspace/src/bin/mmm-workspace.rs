//! mmm-workspace binary: init workspace structure and config.
//! Usage: mmm-workspace init [PATH] [--global]

use std::path::PathBuf;

use clap::Parser;
use mmm_workspace::{init_workspace, resolve_global_dir};

#[derive(Parser, Debug)]
#[command(name = "mmm-workspace", about = "MMM workspace directory and config")]
struct Args {
    #[command(subcommand)]
    subcommand: Subcommand,
}

#[derive(clap::Subcommand, Debug)]
enum Subcommand {
    /// Create workspace directory structure and default config.
    Init {
        /// Optional path to init (default: current directory).
        path: Option<PathBuf>,
        /// Init global config at ~/.mmm (path ignored).
        #[arg(long)]
        global: bool,
    },
}

fn main() {
    let args = Args::parse();
    match args.subcommand {
        Subcommand::Init { path, global } => {
            let root = if global {
                let r = resolve_global_dir();
                println!("Initializing global workspace at {}", r.display());
                r
            } else {
                let p = path.unwrap_or_else(|| {
                    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                });
                let root = p.canonicalize().unwrap_or(p);
                println!("Initializing workspace at {}", root.display());
                root
            };
            match init_workspace(&root, global) {
                Ok(()) => {
                    println!("Created config, agents, plans, lib, logs, functions.");
                    if !global {
                        println!(
                            "Marker .mmm created; {} is now a workspace.",
                            root.display()
                        );
                    }
                }
                Err(e) => {
                    eprintln!("init failed: {}", e);
                    std::process::exit(1);
                }
            }
        }
    }
}
