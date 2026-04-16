use anyhow::{Result, anyhow};
use serde_json::Value;

pub fn extract_model(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    v.get("model")?.as_str().map(|s| s.to_string())
}

pub fn rewrite_model(body: &[u8], new_model: &str) -> Result<Vec<u8>> {
    let mut v: Value = serde_json::from_slice(body)
        .map_err(|e| anyhow!("parsing json body: {e}"))?;
    match v.get_mut("model") {
        Some(slot) => *slot = Value::String(new_model.to_string()),
        None => return Err(anyhow!("body has no `model` field")),
    }
    Ok(serde_json::to_vec(&v)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_model() {
        let body = br#"{"model":"claude-sonnet-4.6","messages":[]}"#;
        assert_eq!(extract_model(body).as_deref(), Some("claude-sonnet-4.6"));
    }

    #[test]
    fn extract_returns_none_on_invalid_json() {
        assert_eq!(extract_model(b"not json"), None);
    }

    #[test]
    fn extract_returns_none_when_missing() {
        assert_eq!(extract_model(br#"{"messages":[]}"#), None);
    }

    #[test]
    fn extract_returns_none_when_not_string() {
        assert_eq!(extract_model(br#"{"model":42}"#), None);
    }

    #[test]
    fn rewrite_replaces_model_and_preserves_rest() {
        let body = br#"{"model":"a","max_tokens":64,"messages":[{"role":"user","content":"hi"}]}"#;
        let out = rewrite_model(body, "anthropic/b").unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["model"], "anthropic/b");
        assert_eq!(v["max_tokens"], 64);
        assert_eq!(v["messages"][0]["content"], "hi");
    }

    #[test]
    fn rewrite_errors_when_field_missing() {
        assert!(rewrite_model(br#"{"messages":[]}"#, "b").is_err());
    }

    #[test]
    fn rewrite_errors_on_invalid_json() {
        assert!(rewrite_model(b"not json", "b").is_err());
    }
}
