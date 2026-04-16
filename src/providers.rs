use std::collections::HashMap;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Auth {
    pub header: String,
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub value_env: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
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

impl Auth {
    pub fn resolve_secret(&self) -> Option<String> {
        if let Some(k) = self.api_key.as_ref().filter(|s| !s.is_empty()) {
            return Some(k.clone());
        }
        let var = self.value_env.as_ref().filter(|s| !s.is_empty())?;
        std::env::var(var).ok()
    }
}

impl Provider {
    pub fn upstream_model(&self, requested: &str) -> Option<&str> {
        self.available_models.get(requested).map(|s| s.as_str())
    }

    pub fn auth_value(&self) -> Option<String> {
        let raw = self.auth.resolve_secret()?;
        Some(format!("{}{}", self.auth.prefix, raw))
    }
}
