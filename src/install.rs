use std::net::IpAddr;
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use tracing::{info, warn};

use crate::ca::Ca;
use crate::config::{Config, ca_dir, config_dir, config_path};
use crate::hosts;
use crate::sudo_user;

pub fn install(config_override: Option<std::path::PathBuf>) -> Result<()> {
    let cfg = load_or_bootstrap_config(config_override)?;

    std::fs::create_dir_all(config_dir()?)?;
    let ca = Ca::load_or_generate(&ca_dir()?)?;
    info!(cert = %ca.cert_path.display(), "CA ready");

    trust_ca(&ca)?;

    ensure_loopback_alias(cfg.daemon.listen.ip());

    if let Some(user) = sudo_user::invoking_user() {
        let dir = config_dir()?;
        match sudo_user::chown_recursive(&dir, user.uid, user.gid) {
            Ok(()) => {
                info!(user = %user.name, path = %dir.display(), "chowned config dir to invoking user")
            }
            Err(e) => warn!(error = %e, "failed to chown config dir to invoking user"),
        }
    }

    info!("install complete; run `router67 daemon` to start intercepting");
    Ok(())
}

pub fn uninstall() -> Result<()> {
    let listen_ip = Config::load(&config_path()?)
        .ok()
        .map(|c| c.daemon.listen.ip());

    hosts::remove_block(&hosts::hosts_path())?;
    info!("removed /etc/hosts block");

    match listen_ip {
        Some(ip) => remove_loopback_alias(ip),
        None => warn!(
            "no config found; skipping lo0 alias removal. run manually: sudo ifconfig lo0 -alias <ip>"
        ),
    }

    if let Err(err) = untrust_ca() {
        warn!(%err, "failed to untrust CA (may not have been trusted)");
    }
    Ok(())
}

fn load_or_bootstrap_config(config_override: Option<std::path::PathBuf>) -> Result<Config> {
    let path = match config_override {
        Some(p) => p,
        None => config_path()?,
    };
    if !path.exists() {
        let parent = path
            .parent()
            .ok_or_else(|| anyhow!("config path has no parent"))?;
        std::fs::create_dir_all(parent)?;
        let example = include_str!("../config.example.toml");
        std::fs::write(&path, example)?;
        info!(path = %path.display(), "wrote starter config");
    }
    Config::load(&path)
}

#[cfg(target_os = "macos")]
fn trust_ca(ca: &Ca) -> Result<()> {
    let status = Command::new("security")
        .args([
            "add-trusted-cert",
            "-d",
            "-r",
            "trustRoot",
            "-k",
            "/Library/Keychains/System.keychain",
        ])
        .arg(&ca.cert_path)
        .status()
        .context("spawning `security add-trusted-cert`")?;
    if !status.success() {
        bail!("security add-trusted-cert exited with {status}");
    }
    info!("added router67 CA to System.keychain as trusted root");
    Ok(())
}

#[cfg(target_os = "macos")]
fn untrust_ca() -> Result<()> {
    let cert_path = crate::config::ca_dir()?.join("root.crt");
    if !cert_path.exists() {
        return Ok(());
    }
    let status = Command::new("security")
        .arg("remove-trusted-cert")
        .arg("-d")
        .arg(&cert_path)
        .status()
        .context("spawning `security remove-trusted-cert`")?;
    if !status.success() {
        bail!("security remove-trusted-cert exited with {status}");
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn trust_ca(ca: &Ca) -> Result<()> {
    warn!(
        cert = %ca.cert_path.display(),
        "automatic CA trust not implemented for this OS; trust the cert manually"
    );
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn untrust_ca() -> Result<()> {
    Ok(())
}

#[cfg(target_os = "macos")]
fn ensure_loopback_alias(ip: IpAddr) {
    if ip == IpAddr::V4(std::net::Ipv4Addr::LOCALHOST) {
        return;
    }
    let ip_str = ip.to_string();
    match Command::new("ifconfig")
        .args(["lo0", "alias"])
        .arg(&ip_str)
        .arg("up")
        .status()
    {
        Ok(s) if s.success() => info!(%ip, "ensured lo0 alias"),
        Ok(s) => warn!(
            %ip,
            status = %s,
            "ifconfig lo0 alias exited non-zero (likely already present)"
        ),
        Err(e) => warn!(
            %ip,
            error = %e,
            "failed to spawn ifconfig; add the alias manually: sudo ifconfig lo0 alias {ip_str} up"
        ),
    }
}

#[cfg(not(target_os = "macos"))]
fn ensure_loopback_alias(_ip: IpAddr) {}

#[cfg(target_os = "macos")]
fn remove_loopback_alias(ip: IpAddr) {
    if ip == IpAddr::V4(std::net::Ipv4Addr::LOCALHOST) {
        return;
    }
    let ip_str = ip.to_string();
    match Command::new("ifconfig")
        .args(["lo0", "-alias"])
        .arg(&ip_str)
        .status()
    {
        Ok(s) if s.success() => info!(%ip, "removed lo0 alias"),
        Ok(s) => warn!(
            %ip,
            status = %s,
            "ifconfig lo0 -alias exited non-zero (alias may have already been absent)"
        ),
        Err(e) => warn!(
            %ip,
            error = %e,
            "failed to spawn ifconfig; remove the alias manually: sudo ifconfig lo0 -alias {ip_str}"
        ),
    }
}

#[cfg(not(target_os = "macos"))]
fn remove_loopback_alias(_ip: IpAddr) {}
