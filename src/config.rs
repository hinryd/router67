use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;

use crate::providers::Provider;

#[derive(Debug, Clone, Deserialize)]
pub struct DaemonConfig {
    pub listen: SocketAddr,
    #[serde(default = "default_log_level")]
    pub log_level: String,
    #[serde(default = "default_max_connections")]
    pub max_connections: usize,
}

fn default_log_level() -> String {
    "info".into()
}

fn default_max_connections() -> usize {
    32
}

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub daemon: DaemonConfig,
    #[serde(default)]
    pub intercept_hosts: Vec<String>,
    #[serde(default)]
    pub providers: Vec<Provider>,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("reading config at {}", path.display()))?;
        let cfg: Config = toml::from_str(&raw)
            .with_context(|| format!("parsing config at {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<()> {
        if self.providers.is_empty() {
            return Err(anyhow!("config has no providers"));
        }
        let mut seen = std::collections::HashSet::new();
        for p in &self.providers {
            if !seen.insert(&p.name) {
                return Err(anyhow!("duplicate provider name: {}", p.name));
            }
            let has_env = p.auth.value_env.as_ref().is_some_and(|s| !s.is_empty());
            let has_key = p.auth.api_key.as_ref().is_some_and(|s| !s.is_empty());
            match (has_env, has_key) {
                (false, false) => {
                    return Err(anyhow!(
                        "provider `{}` auth: set either `value_env` or `api_key`",
                        p.name
                    ));
                }
                (true, true) => {
                    return Err(anyhow!(
                        "provider `{}` auth: `value_env` and `api_key` are mutually exclusive",
                        p.name
                    ));
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn providers_for_model(&self, model: &str) -> Vec<(&Provider, &str)> {
        self.providers
            .iter()
            .filter_map(|p| p.upstream_model(model).map(|m| (p, m)))
            .collect()
    }
}

pub fn config_dir() -> Result<PathBuf> {
    let home = crate::sudo_user::invoking_user()
        .and_then(|u| crate::sudo_user::home_dir_for(&u.name))
        .or_else(dirs::home_dir)
        .ok_or_else(|| anyhow!("cannot resolve home directory"))?;
    Ok(home.join(".router67"))
}

pub fn config_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("config.toml"))
}

pub fn ca_dir() -> Result<PathBuf> {
    Ok(config_dir()?.join("ca"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../config.example.toml");

    fn parse(text: &str) -> Config {
        let cfg: Config = toml::from_str(text).expect("parse");
        cfg.validate().expect("validate");
        cfg
    }

    #[test]
    fn example_config_parses() {
        let cfg = parse(EXAMPLE);
        assert_eq!(cfg.daemon.listen.to_string(), "127.0.67.1:443");
        assert_eq!(cfg.daemon.max_connections, 32);
        assert_eq!(cfg.intercept_hosts.len(), 3);
        assert_eq!(cfg.providers.len(), 3);
        assert_eq!(cfg.providers[0].name, "anthropic");
    }

    #[test]
    fn routing_orders_by_provider_declaration() {
        let cfg = parse(EXAMPLE);
        let chain: Vec<_> = cfg
            .providers_for_model("claude-sonnet-4.6")
            .into_iter()
            .map(|(p, m)| (p.name.clone(), m.to_string()))
            .collect();
        assert_eq!(
            chain,
            vec![
                ("anthropic".into(), "claude-sonnet-4-5-20250929".into()),
                ("openrouter".into(), "anthropic/claude-sonnet-4.6".into()),
            ]
        );
    }

    #[test]
    fn routing_skips_providers_without_model() {
        let cfg = parse(EXAMPLE);
        let chain: Vec<_> = cfg
            .providers_for_model("claude-opus-4.1")
            .into_iter()
            .map(|(p, _)| p.name.clone())
            .collect();
        assert_eq!(
            chain,
            vec!["anthropic".to_string(), "openrouter".to_string()]
        );
    }

    #[test]
    fn routing_unknown_model_is_empty() {
        let cfg = parse(EXAMPLE);
        assert!(cfg.providers_for_model("nonexistent-9").is_empty());
    }

    #[test]
    fn duplicate_provider_names_rejected() {
        let text = r#"
intercept_hosts = []
[daemon]
listen = "127.0.0.1:8443"
[[providers]]
name = "x"
base_url = "https://a"
auth = { header = "a", value_env = "A" }
[[providers]]
name = "x"
base_url = "https://b"
auth = { header = "a", value_env = "A" }
"#;
        let cfg: Config = toml::from_str(text).unwrap();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn empty_providers_rejected() {
        let text = r#"
intercept_hosts = []
[daemon]
listen = "127.0.0.1:8443"
"#;
        let cfg: Config = toml::from_str(text).unwrap();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn auth_requires_env_or_api_key() {
        let text = r#"
intercept_hosts = []
[daemon]
listen = "127.0.0.1:8443"
[[providers]]
name = "x"
base_url = "https://a"
auth = { header = "Authorization" }
"#;
        let cfg: Config = toml::from_str(text).unwrap();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn auth_rejects_both_env_and_api_key() {
        let text = r#"
intercept_hosts = []
[daemon]
listen = "127.0.0.1:8443"
[[providers]]
name = "x"
base_url = "https://a"
auth = { header = "Authorization", value_env = "X", api_key = "sk-..." }
"#;
        let cfg: Config = toml::from_str(text).unwrap();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn auth_accepts_inline_api_key() {
        let text = r#"
intercept_hosts = []
[daemon]
listen = "127.0.0.1:8443"
[[providers]]
name = "x"
base_url = "https://a"
auth = { header = "Authorization", prefix = "Bearer ", api_key = "sk-inline" }
"#;
        let cfg = parse(text);
        assert_eq!(
            cfg.providers[0].auth_value().as_deref(),
            Some("Bearer sk-inline")
        );
    }
}
