# router67

A local, VPN-like daemon that transparently intercepts LLM API calls from your apps and routes each one to the first available provider that serves the requested model, silently cascading through a fallback chain on transport errors, `429`, or `5xx`.

Apps keep calling `api.anthropic.com` / `api.openai.com` / `openrouter.ai` as usual. `router67` takes over those hostnames via `/etc/hosts` + a locally-trusted MITM CA, inspects the JSON `model` field, and forwards each request to the real upstream with the right auth header injected.

## Status

MVP. macOS only (hosts file + `security` CLI integration). Sync (no tokio) with a bounded thread pool, HTTP/1.1 only.

## Install & run

```bash
cargo build --release

# 0. macOS only: alias the extra loopback address the daemon binds to
sudo ifconfig lo0 alias 127.0.67.1 up

# 1. generate CA, trust it, write /etc/hosts block, seed ~/.router67/config.toml
sudo ./target/release/router67 install

# 2. edit config + export API keys
$EDITOR ~/.router67/config.toml
export ANTHROPIC_API_KEY=sk-ant-...
export OPENROUTER_API_KEY=sk-or-...
export OPENAI_API_KEY=sk-...

# 3. run the daemon (root needed for :443 bind)
sudo -E ./target/release/router67 daemon
```

Any app calling `https://api.anthropic.com/v1/messages` on the same machine will now be intercepted.

To inspect:

```bash
./target/release/router67 status
```

To tear down (removes hosts block + untrusts CA):

```bash
sudo ./target/release/router67 uninstall
```

## Config

See `config.example.toml`. Schema:

```toml
intercept_hosts = ["api.anthropic.com", "api.openai.com", "openrouter.ai"]

[daemon]
listen          = "127.0.67.1:443"   # loopback IP + :443
log_level       = "info"
max_connections = 32

[[providers]]
name     = "anthropic"
base_url = "https://api.anthropic.com"
auth     = { header = "x-api-key", value_env = "ANTHROPIC_API_KEY" }
extra_headers = { "anthropic-version" = "2023-06-01" }

[providers.available_models]
"claude-sonnet-4.6" = "claude-sonnet-4-5-20250929"

[[providers]]
name     = "openrouter"
base_url = "https://openrouter.ai/api"
auth     = { header = "Authorization", prefix = "Bearer ", value_env = "OPENROUTER_API_KEY" }

[providers.available_models]
"claude-sonnet-4.6" = "anthropic/claude-sonnet-4.6"
```

### Auth secret

Each provider's `auth` must specify exactly one of:

- `value_env = "OPENAI_API_KEY"` — read the secret from that environment variable at request time (recommended)
- `api_key = "sk-..."` — hard-coded inline in the config file (convenient for single-user setups; only use if `~/.router67/config.toml` is `0600`-restricted)

## Routing

Provider order defines the fallback chain. For an incoming request with `model = "X"`, `router67` filters the provider list down to those whose `available_models` contains `"X"` and tries them in declaration order. `available_models["X"]` is the name written into the outbound request body.

Failure cascade (next provider is tried) on:

- transport error (DNS fail, TCP reset, TLS handshake fail, …)
- HTTP `429`
- HTTP `5xx`

Any other status is returned to the client untouched. There are no retries against the same provider — application-layer retries own that.

If every provider in the chain fails, `router67` returns `502` with a JSON body listing each attempt.

## How the interception works

- `router67 install` writes a managed block to `/etc/hosts` mapping each `intercept_hosts` entry to the daemon's loopback IP (default `127.0.67.1`).
- A local root CA is generated under `~/.router67/ca/` and added to the System keychain as a trusted root via `security add-trusted-cert`.
- The daemon binds `:443` on the loopback IP and terminates TLS using on-the-fly leaf certs signed by the CA, resolved from the client's SNI.
- The daemon's own upstream calls use a hand-rolled UDP DNS stub pointed at `1.1.1.1` / `8.8.8.8`, bypassing `/etc/hosts` so dialing `api.anthropic.com` resolves to the real origin instead of looping back.

## Layout

```
src/
  main.rs      CLI entry
  cli.rs       clap subcommands
  config.rs    TOML schema + load
  providers.rs Provider struct + auth helper
  ca.rs        CA gen + SNI-keyed leaf cert resolver
  hosts.rs     /etc/hosts managed-block editor
  install.rs   install / uninstall (CA trust + hosts)
  dns.rs       minimal UDP DNS stub (bypasses /etc/hosts)
  pool.rs      bounded thread pool
  http_io.rs   sync HTTP/1.1 request parse + response write helpers
  daemon.rs    TcpListener + rustls accept loop + dispatch
  router.rs    model extraction + rewrite
  proxy.rs     upstream attempt via ureq + fallback cascade
```

## Not yet

- Linux / Windows support
- TUI config + OAuth login
- OAuth flows
- Tray icon
- Config hot-reload
- launchd / systemd units
