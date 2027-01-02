//! Streamable HTTP transport on loopback, protected by a bearer token.
//!
//! Loopback-only plus a token keeps other local processes and web pages
//! (DNS rebinding: rmcp also validates the Host header) from driving the
//! machine. Remote access should go through an authenticated tunnel or relay
//! in front of this, not by binding a public interface.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use hmac::{Hmac, KeyInit, Mac};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use sha2::Sha256;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::ComputerUseServer;

/// Where the desktop app serves MCP.
pub const APP_PORT: u16 = 8765;
/// The file with the app's token, in the user's data directory. The folder is
/// the `identifier` in tauri.conf.json.
pub const APP_TOKEN_FILE: &str = "dev.anyuse.anycomputer/token";

/// Generate a random token for clients to send as `Authorization: Bearer <token>`:
/// 256 bits from the system's secure random generator, in hex.
pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the system's random generator works");
    hex(&bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What only a server that knows the token can answer to `challenge`, at
/// `/identity/<challenge>`. A client can ask for it before it sends the token:
/// while the app isn't running, another user's program could listen on its port.
pub fn identity(token: &str, challenge: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(token.as_bytes()).expect("any length is fine");
    mac.update(b"anycomputer identity:");
    mac.update(challenge.as_bytes());
    hex(&mac.finalize().into_bytes())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn require_token(State(token): State<Arc<String>>, req: Request, next: Next) -> Response {
    let ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|t| constant_time_eq(t.as_bytes(), token.as_bytes()));
    if ok {
        next.run(req).await
    } else {
        (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer")], "missing or wrong bearer token")
            .into_response()
    }
}

pub fn router(server: ComputerUseServer, token: String, cancel: CancellationToken) -> Router {
    let config = StreamableHttpServerConfig::default().with_cancellation_token(cancel);
    let service = StreamableHttpService::new(move || Ok(server.clone()), LocalSessionManager::default().into(), config);
    let token = Arc::new(token);
    let answer =
        |State(token): State<Arc<String>>, Path(challenge): Path<String>| async move { identity(&token, &challenge) };
    Router::new()
        .nest_service("/mcp", service)
        .layer(middleware::from_fn_with_state(token.clone(), require_token))
        // After the layer, so without the token.
        .route("/identity/{challenge}", get(answer).with_state(token))
}

/// Serve MCP at `http://<addr>/mcp` until `cancel` fires. Refuses
/// non-loopback addresses.
pub async fn serve(
    addr: SocketAddr,
    server: ComputerUseServer,
    token: String,
    cancel: CancellationToken,
) -> anyhow::Result<()> {
    anyhow::ensure!(addr.ip().is_loopback(), "refusing to listen on non-loopback address {addr}");
    let listener = TcpListener::bind(addr).await?;
    tracing::info!("MCP server listening on http://{}/mcp", listener.local_addr()?);
    let app = router(server, token, cancel.clone());
    axum::serve(listener, app).with_graceful_shutdown(async move { cancel.cancelled().await }).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_long_and_distinct() {
        let a = generate_token();
        let b = generate_token();
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn identity_depends_on_both() {
        let answer = identity("token", "challenge");
        assert_eq!(answer, identity("token", "challenge"));
        assert_ne!(answer, identity("another", "challenge"));
        assert_ne!(answer, identity("token", "another"));
    }

    #[test]
    fn compares_tokens() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }
}
