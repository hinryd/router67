use std::collections::HashMap;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Auth {
    pub header: String,
    #[serde(default)]
    pub prefix: String,
    pub value_env: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Provider {
    pub name: String,
    pub base_url: String,
    pub auth: Auth,
    #[serde(default)]
    pub extra_headers: HashMap<String, String>,
    #[serde(default)]
    pub available_models: HashMap<String, String>,
}

impl Provider {
    pub fn upstream_model(&self, requested: &str) -> Option<&str> {
        self.available_models.get(requested).map(|s| s.as_str())
    }

    pub fn auth_value(&self) -> Option<String> {
        let raw = std::env::var(&self.auth.value_env).ok()?;
        Some(format!("{}{}", self.auth.prefix, raw))
    }
}
