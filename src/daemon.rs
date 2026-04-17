use std::io;
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use tracing::{error, info, warn};

use crate::ca::{Ca, CertResolver};
use crate::config::{Config, ca_dir};
use crate::hosts;
use crate::http_io::{self, write_error_response};
use crate::pool::Pool;
use crate::proxy::Proxy;
use crate::shutdown;

pub fn run(config: Config) -> Result<()> {
    install_crypto_provider();
    shutdown::install_handlers();

    let ca = Ca::load_or_generate(&ca_dir()?).context("loading CA")?;
    let resolver = Arc::new(CertResolver::new(&ca).context("building cert resolver")?);

    let mut tls_config = ServerConfig::builder()
        .with_no_client_auth()
        .with_cert_resolver(resolver);
    tls_config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let tls_config = Arc::new(tls_config);

    let listener = TcpListener::bind(config.daemon.listen).map_err(|e| {
        if e.raw_os_error() == Some(49) {
            anyhow::anyhow!(
                "binding {addr} failed: {e}\n\
                 hint: on macOS the loopback interface only routes 127.0.0.1 by default.\n\
                       run `router67 install` (which adds it), or manually:\n\
                       sudo ifconfig lo0 alias {ip} up",
                addr = config.daemon.listen,
                ip = config.daemon.listen.ip(),
            )
        } else {
            anyhow::anyhow!("binding {}: {e}", config.daemon.listen)
        }
    })?;
    listener
        .set_nonblocking(true)
        .context("setting listener non-blocking")?;
    info!(addr = %config.daemon.listen, "router67 listening");

    let hosts_path = hosts::hosts_path();
    let listen_ip = config.daemon.listen.ip();
    hosts::write_block(&hosts_path, listen_ip, &config.intercept_hosts)
        .context("writing /etc/hosts block")?;
    info!(
        count = config.intercept_hosts.len(),
        "wrote /etc/hosts block (will be removed on shutdown)"
    );

    let pool = Pool::new(config.daemon.max_connections);
    let proxy = Arc::new(Proxy::new(Arc::new(config)));

    let result = accept_loop(&listener, &tls_config, &pool, &proxy);

    match hosts::remove_block(&hosts_path) {
        Ok(()) => info!("restored /etc/hosts"),
        Err(e) => warn!(error = %e, "failed to restore /etc/hosts"),
    }

    result
}

fn accept_loop(
    listener: &TcpListener,
    tls_config: &Arc<ServerConfig>,
    pool: &Pool,
    proxy: &Arc<Proxy>,
) -> Result<()> {
    while !shutdown::is_requested() {
        match listener.accept() {
            Ok((stream, _)) => {
                if let Err(e) = stream.set_nonblocking(false) {
                    warn!(error = %e, "failed to set stream blocking");
                    continue;
                }
                let tls_config = tls_config.clone();
                let proxy = proxy.clone();
                pool.spawn(move || {
                    if let Err(e) = handle_connection(stream, tls_config, proxy) {
                        warn!(error = %e, "connection ended with error");
                    }
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                warn!(error = %e, "accept failed");
            }
        }
    }
    info!("shutdown signal received, draining");
    Ok(())
}

fn handle_connection(
    stream: std::net::TcpStream,
    tls_config: Arc<ServerConfig>,
    proxy: Arc<Proxy>,
) -> Result<()> {
    stream.set_nodelay(true).ok();
    let peer = stream.peer_addr().ok();
    let conn = ServerConnection::new(tls_config).context("creating server connection")?;
    let mut tls = StreamOwned::new(conn, stream);

    let request = match http_io::read_request(&mut tls) {
        Ok(r) => r,
        Err(e) => {
            warn!(?peer, error = %e, "failed to read request");
            let _ = write_error_response(
                &mut tls,
                400,
                "Bad Request",
                b"{\"error\":\"router67: malformed request\"}",
            );
            return Ok(());
        }
    };

    let host = request.host().map(str::to_string);
    let path = request.path.clone();
    let method = request.method.clone();
    info!(
        method = %method,
        ?host,
        path = %path,
        body_len = request.body.len(),
        "inbound"
    );

    if let Err(e) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        proxy.handle(&mut tls, &method, &path, &request.headers, &request.body);
    })) {
        error!(?e, "proxy handler panicked");
    }

    Ok(())
}

fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
