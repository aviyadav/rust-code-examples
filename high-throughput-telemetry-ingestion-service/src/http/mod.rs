//! HTTP transport. `tiny_http` provides the request parsing and connection
//! handling; a fixed pool of worker threads runs the handlers, which are
//! entirely synchronous because the pipeline is too.

pub mod routes;
pub mod routes_admin;
pub mod routes_query;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use crate::service::Service;

/// A running HTTP listener.
pub struct HttpServer {
    addr: String,
    server: Arc<tiny_http::Server>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl HttpServer {
    /// Bind `listen` and start `threads` workers. A port of `0` picks a free
    /// port, which `addr()` reports back (used by tests and benchmarks).
    pub fn start(
        service: Arc<Service>,
        listen: &str,
        threads: usize,
    ) -> Result<HttpServer, String> {
        let addr = resolve_addr(listen)?;
        let server =
            Arc::new(tiny_http::Server::http(&addr).map_err(|e| format!("bind {addr}: {e}"))?);
        let stop = Arc::new(AtomicBool::new(false));
        let mut handles = Vec::with_capacity(threads.max(1));

        for index in 0..threads.max(1) {
            let server = Arc::clone(&server);
            let service = Arc::clone(&service);
            let stop = Arc::clone(&stop);
            let handle = std::thread::Builder::new()
                .name(format!("http-{index}"))
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        match server.recv_timeout(Duration::from_millis(100)) {
                            Ok(Some(request)) => {
                                // A panic in one handler must not take the
                                // listener down with it.
                                let outcome =
                                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                        routes::handle(&service, request)
                                    }));
                                if outcome.is_err() {
                                    eprintln!("telemetryd: panic while handling a request");
                                }
                            }
                            Ok(None) => {}
                            Err(err) => {
                                eprintln!("telemetryd: accept error: {err}");
                                break;
                            }
                        }
                    }
                })
                .map_err(|e| format!("spawn http worker: {e}"))?;
            handles.push(handle);
        }

        Ok(HttpServer {
            addr,
            server,
            stop,
            threads: handles,
        })
    }

    /// The address actually bound, e.g. `127.0.0.1:49152`.
    pub fn addr(&self) -> &str {
        &self.addr
    }

    /// Stop accepting and wait for workers to finish their current request.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.server.unblock();
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        if !self.threads.is_empty() {
            self.shutdown();
        }
    }
}

/// Resolve a listen address, replacing port `0` with a free port.
fn resolve_addr(listen: &str) -> Result<String, String> {
    let listen = if listen.trim().is_empty() {
        "127.0.0.1:8080"
    } else {
        listen.trim()
    };
    if !listen.ends_with(":0") {
        return Ok(listen.to_string());
    }
    let probe = std::net::TcpListener::bind(listen)
        .map_err(|e| format!("probe free port for {listen}: {e}"))?;
    let port = probe
        .local_addr()
        .map_err(|e| format!("probe free port: {e}"))?
        .port();
    drop(probe);
    Ok(format!("{}{}", &listen[..listen.len() - 1], port))
}
