use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(name = "router67", version, about = "Local LLM-routing proxy daemon")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Run the proxy daemon (must be root to bind :443 and to trust already-installed CA).
    Daemon {
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Set up CA trust + /etc/hosts block. Requires root.
    Install {
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Remove /etc/hosts block and untrust the CA. Requires root.
    Uninstall,
    /// Print parsed config summary.
    Status {
        #[arg(long)]
        config: Option<PathBuf>,
    },
}
