mod ca;
mod cli;
mod config;
mod daemon;
mod dns;
mod hosts;
mod http_io;
mod install;
mod pool;
mod providers;
mod proxy;
mod router;
mod shutdown;
mod sudo_user;

use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use clap::Parser;
use tracing_subscriber::EnvFilter;

use crate::cli::{Cli, Command};

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Daemon { config } => cmd_daemon(config),
        Command::Install { config } => {
            init_tracing("info");
            install::install(config)
        }
        Command::Uninstall => {
            init_tracing("info");
            install::uninstall()
        }
        Command::Status { config } => cmd_status(config),
    }
}

fn cmd_daemon(config_path: Option<PathBuf>) -> Result<()> {
    let path = match config_path {
        Some(p) => p,
        None => config::config_path()?,
    };
    let cfg = config::Config::load(&path)?;
    init_tracing(&cfg.daemon.log_level);
    let resolved = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    tracing::info!(config = %resolved.display(), "loaded config");
    daemon::run(cfg)
}

fn cmd_status(config_path: Option<PathBuf>) -> Result<()> {
    init_tracing("info");
    let path = match config_path {
        Some(p) => p,
        None => config::config_path()?,
    };
    let cfg = config::Config::load(&path)?;
    let running = daemon_is_running(cfg.daemon.listen);
    println!("config:           {}", path.display());
    println!("listen:           {}", cfg.daemon.listen);
    println!(
        "daemon:           {}",
        if running { "running" } else { "not running" }
    );
    println!("max_connections:  {}", cfg.daemon.max_connections);
    println!("log_level:        {}", cfg.daemon.log_level);
    println!("intercept_hosts:  {:?}", cfg.intercept_hosts);
    println!("providers:");
    for p in &cfg.providers {
        println!("  - {} -> {}", p.name, p.base_url);
        let mut models: Vec<(&String, &String)> = p.available_models.iter().collect();
        models.sort_by(|a, b| a.0.cmp(b.0));
        for (requested, upstream) in models {
            println!("      {requested}  =>  {upstream}");
        }
    }
    Ok(())
}

fn daemon_is_running(listen: SocketAddr) -> bool {
    TcpStream::connect_timeout(&listen, Duration::from_millis(200)).is_ok()
}

fn init_tracing(level: &str) {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(format!("router67={level},warn")));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}
