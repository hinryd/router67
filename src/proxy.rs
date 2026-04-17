use std::io::{Read, Write};
use std::sync::Arc;

use tracing::{error, warn};
use ureq::{Agent, AgentBuilder};

use crate::config::Config;
use crate::dns::StubResolver;
use crate::http_io::{
    end_chunks, end_headers, write_chunk, write_error_response, write_header, write_status_line,
};
use crate::providers::Provider;
use crate::router;

const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "host",
    "content-length",
];

const STRIP_FROM_CLIENT: &[&str] = &["authorization", "x-api-key"];

pub fn build_agent() -> Agent {
    AgentBuilder::new()
        .resolver(StubResolver::new())
        .timeout_connect(std::time::Duration::from_secs(10))
        .build()
}

pub struct Proxy {
    pub agent: Agent,
    pub config: Arc<Config>,
}

struct Attempt {
    provider: String,
    upstream_model: String,
    reason: String,
}

impl Proxy {
    pub fn new(config: Arc<Config>) -> Self {
        Self {
            agent: build_agent(),
            config,
        }
    }

    pub fn handle<W: Write>(
        &self,
        client: &mut W,
        method: &str,
        path: &str,
        client_headers: &[(String, String)],
        body: &[u8],
    ) {
        let requested_model = match router::extract_model(body) {
            Some(m) => m,
            None => {
                let err =
                    br#"{"error":"router67: request body must be JSON with a `model` field"}"#;
                let _ = write_error_response(client, 400, "Bad Request", err);
                return;
            }
        };

        let chain = self.config.providers_for_model(&requested_model);
        if chain.is_empty() {
            let err = format!(
                r#"{{"error":"router67: no provider has model `{}`"}}"#,
                requested_model
            );
            let _ = write_error_response(client, 502, "Bad Gateway", err.as_bytes());
            return;
        }

        let mut attempts: Vec<Attempt> = Vec::new();
        for (provider, upstream_model) in chain {
            match self.try_forward(
                client,
                method,
                path,
                client_headers,
                body,
                &requested_model,
                provider,
                upstream_model,
            ) {
                Outcome::Delivered => return,
                Outcome::Failed(reason) => {
                    warn!(
                        provider = %provider.name,
                        model = %upstream_model,
                        %reason,
                        "upstream attempt failed; cascading"
                    );
                    attempts.push(Attempt {
                        provider: provider.name.clone(),
                        upstream_model: upstream_model.to_string(),
                        reason,
                    });
                }
                Outcome::ClientGone => return,
            }
        }

        let summary = attempts
            .iter()
            .map(|a| {
                format!(
                    r#"{{"provider":"{}","model":"{}","error":{}}}"#,
                    a.provider,
                    a.upstream_model,
                    serde_json::to_string(&a.reason).unwrap_or_else(|_| "\"\"".into())
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let body = format!(
            r#"{{"error":"router67: all providers failed","model":"{}","attempts":[{}]}}"#,
            requested_model, summary
        );
        error!(model = %requested_model, attempts = attempts.len(), "all providers failed");
        let _ = write_error_response(client, 502, "Bad Gateway", body.as_bytes());
    }

    fn try_forward<W: Write>(
        &self,
        client: &mut W,
        method: &str,
        path: &str,
        client_headers: &[(String, String)],
        body: &[u8],
        _requested_model: &str,
        provider: &Provider,
        upstream_model: &str,
    ) -> Outcome {
        let rewritten = match router::rewrite_model(body, upstream_model) {
            Ok(b) => b,
            Err(e) => return Outcome::Failed(format!("rewrite: {e}")),
        };

        let url = join_base_and_path(&provider.base_url, path);

        let auth_value = match provider.auth_value() {
            Some(v) => v,
            None => {
                return Outcome::Failed(format!(
                    "provider `{}` has no resolvable auth (check api_key / env var {:?})",
                    provider.name, provider.auth.value_env
                ));
            }
        };

        let mut req = self.agent.request(method, &url);

        for (k, v) in client_headers {
            let kl = k.to_ascii_lowercase();
            if HOP_BY_HOP.contains(&kl.as_str()) {
                continue;
            }
            if STRIP_FROM_CLIENT.contains(&kl.as_str()) {
                continue;
            }
            req = req.set(k, v);
        }
        req = req.set(&provider.auth.header, &auth_value);
        for (k, v) in &provider.extra_headers {
            req = req.set(k, v);
        }

        let response = match req.send_bytes(&rewritten) {
            Ok(resp) => resp,
            Err(ureq::Error::Status(code, resp)) => {
                if code == 429 || (500..=599).contains(&code) {
                    return Outcome::Failed(format!("status {code}"));
                }
                resp
            }
            Err(ureq::Error::Transport(t)) => {
                return Outcome::Failed(format!("transport: {t}"));
            }
        };

        match stream_response(client, response) {
            Ok(()) => Outcome::Delivered,
            Err(e) => {
                error!(error = %e, provider = %provider.name, "failed writing response to client");
                Outcome::ClientGone
            }
        }
    }
}

enum Outcome {
    Delivered,
    Failed(String),
    ClientGone,
}

fn join_base_and_path(base: &str, path: &str) -> String {
    let base = base.trim_end_matches('/');
    if path.starts_with('/') {
        format!("{base}{path}")
    } else {
        format!("{base}/{path}")
    }
}

fn stream_response<W: Write>(client: &mut W, resp: ureq::Response) -> std::io::Result<()> {
    let status = resp.status();
    let status_text = resp.status_text().to_string();

    let header_names: Vec<String> = resp.headers_names();
    let mut headers: Vec<(String, String)> = Vec::with_capacity(header_names.len());
    for name in &header_names {
        if let Some(value) = resp.header(name) {
            headers.push((name.clone(), value.to_string()));
        }
    }
    let has_content_length = headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-length"));

    write_status_line(client, 1, status, &status_text)?;
    for (k, v) in &headers {
        let kl = k.to_ascii_lowercase();
        if HOP_BY_HOP.contains(&kl.as_str()) {
            continue;
        }
        write_header(client, k, v)?;
    }
    if !has_content_length {
        write_header(client, "transfer-encoding", "chunked")?;
    }
    write_header(client, "connection", "close")?;
    end_headers(client)?;
    client.flush()?;

    let mut reader = resp.into_reader();
    let mut buf = [0u8; 8192];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if has_content_length {
            client.write_all(&buf[..n])?;
        } else {
            write_chunk(client, &buf[..n])?;
        }
        client.flush()?;
    }
    if !has_content_length {
        end_chunks(client)?;
    }
    client.flush()?;
    Ok(())
}
