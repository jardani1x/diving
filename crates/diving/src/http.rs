//! `diving serve`: the tools over Streamable HTTP, for agent apps that cannot
//! start a process. Loopback addresses only (the configuration refuses any
//! other), a bearer token on every request, foreign `Host` and `Origin`
//! headers refused (DNS-rebinding and browser protection).
//!
//! Each HTTP session is its own agent connection: its "allow for this
//! session" answers are its own and end with it, and the log names it. All
//! sessions share one engine, though, so element refs are shared too: use one
//! agent per HTTP server, or stdio (`diving mcp`), one process per agent.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

use crate::mcp::Hub;
use crate::setup::{self, ServeOpts};

/// Request bodies larger than this are refused (tool arguments are small).
const MAX_BODY: usize = 1 << 20;

pub fn run(opts: &ServeOpts) -> ExitCode {
    let setup = match setup::build(opts, "http") {
        Ok(s) => s,
        Err(e) => {
            eprintln!("diving: {e}");
            return ExitCode::from(2);
        }
    };
    // Config::validate has already refused anything but a loopback address.
    let addr: SocketAddr = match setup.config.http.bind.parse() {
        Ok(a) => a,
        Err(_) => {
            eprintln!("diving: http.bind is not an address:port");
            return ExitCode::from(2);
        }
    };
    let token_path = setup.paths.data_dir.join("http-token");
    let token = match load_or_create_token(&token_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!(
                "diving: cannot prepare the token in {}: {e}",
                token_path.display()
            );
            return ExitCode::from(2);
        }
    };
    let hub = Arc::new(Hub::new(setup.engine.clone()));
    let inflight = hub.inflight();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("diving: cannot start: {e}");
            return ExitCode::from(2);
        }
    };
    let origins = setup.config.http.allowed_origins.clone();
    let code = runtime.block_on(async move {
        let listener = match tokio::net::TcpListener::bind(addr).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("diving: cannot listen on {addr}: {e}");
                return ExitCode::from(2);
            }
        };
        let local = listener.local_addr().unwrap_or(addr);
        let config = StreamableHttpServerConfig::default()
            .with_allowed_origins(origins)
            .enforce_origin_validation()
            .with_max_request_body_bytes(MAX_BODY);
        let stop_sessions = config.cancellation_token.clone();
        // rmcp makes a server per HTTP session (and throwaway ones, e.g. to
        // look up a tool's schema): each is its own agent connection.
        let connections = hub.clone();
        let service = StreamableHttpService::new(
            move || Ok(connections.connect()),
            Arc::new(LocalSessionManager::default()),
            config,
        );
        let gate = Gate {
            token: Arc::from(token),
            hub: hub.clone(),
        };
        let app = axum::Router::new()
            .route_service("/mcp", service)
            .layer(middleware::from_fn_with_state(gate, require_token));
        eprintln!(
            "Diving serves MCP at http://{local}/mcp\n\
             Send the header `Authorization: Bearer <token>`; the token is in {}.",
            token_path.display()
        );
        let served = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = tokio::signal::ctrl_c().await;
                hub.cancel_all();
                stop_sessions.cancel();
            })
            .await;
        match served {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("diving: the HTTP server failed: {e}");
                ExitCode::from(1)
            }
        }
    });
    runtime.shutdown_timeout(std::time::Duration::from_millis(500));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while inflight.load(std::sync::atomic::Ordering::SeqCst) > 0
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    setup.engine.close();
    drop(setup);
    code
}

#[derive(Clone)]
struct Gate {
    token: Arc<str>,
    hub: Arc<Hub>,
}

async fn require_token(State(gate): State<Gate>, req: Request, next: Next) -> Response {
    let given = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !same(given.as_bytes(), gate.token.as_bytes()) {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            "Diving needs its token: send the header `Authorization: Bearer <token>`.\n",
        )
            .into_response();
    }
    // A client ending its session wants its calls to end now. (A dropped
    // connection is not a cancellation in MCP: the client may resume.)
    if req.method() == Method::DELETE
        && let Some(id) = req
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
    {
        gate.hub.cancel_session(id);
    }
    next.run(req).await
}

/// Compare without stopping at the first difference, so response timing
/// does not reveal how much of a guessed token was right.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The token in `path`, or a new one: 32 bytes from the operating system's
/// random source (no fallback: a guessable token is worse than none), stored
/// so that only the current user can read it.
pub fn load_or_create_token(path: &Path) -> std::io::Result<String> {
    if let Ok(text) = fs::read_to_string(path) {
        let t = text.trim();
        if t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(t.to_string());
        }
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    write_private(path, &token)?;
    Ok(token)
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp: PathBuf = path.with_extension("tmp");
    let _ = fs::remove_file(&tmp);
    {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        // Restrict the file before the secret goes in.
        #[cfg(windows)]
        diving_windows::restrict_to_current_user(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_compare_in_full() {
        assert!(same(b"abcd", b"abcd"));
        assert!(!same(b"abcd", b"abce"));
        assert!(!same(b"abcd", b"abc"));
        assert!(!same(b"", b"a"));
    }

    #[test]
    fn the_token_is_created_once_and_private() {
        let dir = std::env::temp_dir().join(format!("diving-token-{}", std::process::id()));
        let path = dir.join("http-token");
        let _ = fs::remove_dir_all(&dir);
        let first = load_or_create_token(&path).unwrap();
        assert_eq!(first.len(), 64);
        assert_eq!(load_or_create_token(&path).unwrap(), first);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        #[cfg(windows)]
        assert_eq!(diving_windows::acl_entry_count(&path).unwrap(), 1);
        // A damaged file is replaced, not trusted.
        fs::write(&path, "short").unwrap();
        let second = load_or_create_token(&path).unwrap();
        assert_ne!(second, first);
        assert_eq!(second.len(), 64);
        let _ = fs::remove_dir_all(&dir);
    }
}
