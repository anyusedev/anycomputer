//! Streamable HTTP transport on loopback, protected by a bearer token.
//!
//! Loopback-only plus a token keeps other local processes and web pages
//! (DNS rebinding: rmcp also validates the Host header) from driving the
//! machine. Remote access should go through an authenticated tunnel or relay
//! in front of this, not by binding a public interface.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::ComputerUseServer;

/// Generate a random token for clients to send as `Authorization: Bearer <token>`:
/// 256 bits from the system's secure random generator, in hex.
pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the system's random generator works");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// What the clients that send one token talk to. The token is how we know who
/// they are, so each has sessions of its own.
struct Client {
    token: String,
    service: StreamableHttpService<ComputerUseServer, LocalSessionManager>,
}

async fn pass_to_client(State(clients): State<Arc<Vec<Client>>>, req: Request) -> Response {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    match clients.iter().find(|client| constant_time_eq(token.as_bytes(), client.token.as_bytes())) {
        Some(client) => client.service.handle(req).await.map(Body::new),
        None => (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer")], "missing or wrong bearer token")
            .into_response(),
    }
}

/// `servers` has the server for each token.
pub fn router(servers: Vec<(String, ComputerUseServer)>, cancel: CancellationToken) -> Router {
    let clients = servers.into_iter().map(|(token, server)| {
        let config = StreamableHttpServerConfig::default().with_cancellation_token(cancel.clone());
        let sessions = LocalSessionManager::default().into();
        Client { token, service: StreamableHttpService::new(move || Ok(server.clone()), sessions, config) }
    });
    Router::new().route("/mcp", any(pass_to_client)).with_state(Arc::new(clients.collect::<Vec<_>>()))
}

/// Serve MCP at `http://<addr>/mcp` until `cancel` fires, with the server that
/// belongs to the client's token. Refuses non-loopback addresses.
pub async fn serve(
    addr: SocketAddr,
    servers: Vec<(String, ComputerUseServer)>,
    cancel: CancellationToken,
) -> anyhow::Result<()> {
    anyhow::ensure!(addr.ip().is_loopback(), "refusing to listen on non-loopback address {addr}");
    let listener = TcpListener::bind(addr).await?;
    tracing::info!("MCP server listening on http://{}/mcp", listener.local_addr()?);
    let app = router(servers, cancel.clone());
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
    fn compares_tokens() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }
}
