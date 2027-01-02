//! Lets MCP clients that start a server of their own use the one of the
//! running app, so that its pause button, log and permissions cover them too.
//!
//! The bridge answers by itself what the server is and which tools it has, and
//! needs the app only once a tool is called. Every call gets a connection of its
//! own. So the bridge has nothing to restore after the app was restarted, such
//! as by an update, and it is always clear whether a call has reached the app.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rmcp::model::{
    CallToolRequest, CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ServerConfig, ServerResult,
};
use rmcp::service::{PeerRequestOptions, RequestContext, RunningService, ServiceError};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{ErrorData, RoleClient, RoleServer, ServerHandler, ServiceExt, tool_handler};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::time::{Instant, sleep, timeout};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::ComputerUseServer;
use crate::server::server_config;

const POLL: Duration = Duration::from_millis(200);
/// How long the app may take to answer a new connection.
const HANDSHAKE: Duration = Duration::from_secs(5);
/// How long the app may take to start.
const START: Duration = Duration::from_secs(30);
/// How long the app may be away when it restarts, such as for an update.
#[cfg(not(test))]
const RESTART: Duration = Duration::from_secs(20);
#[cfg(test)]
const RESTART: Duration = Duration::from_secs(2);
/// How long `close` waits for the app to hear that calls are cancelled.
const CLOSE: Duration = Duration::from_secs(2);

/// How to reach the app.
pub struct App {
    pub port: u16,
    /// The app creates it when it starts for the first time.
    pub token_file: PathBuf,
    /// Starts the app, or says why it can't, for the agent.
    pub start: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
}

/// An MCP server that passes every tool call on to the app.
pub struct Bridge {
    app: App,
    /// Whether the app has answered before. Locked while connecting, so that
    /// calls at the same time start it only once.
    seen: Mutex<bool>,
    calls: TaskTracker,
    closing: CancellationToken,
}

type Connection = RunningService<RoleClient, ()>;

impl Bridge {
    pub fn new(app: App) -> Self {
        Self { app, seen: Mutex::new(false), calls: TaskTracker::new(), closing: CancellationToken::new() }
    }

    /// Call this before the process exits: it cancels the calls that are still
    /// running, which the app would otherwise finish.
    pub fn close(&self) -> impl Future<Output = ()> + use<> {
        let (calls, closing) = (self.calls.clone(), self.closing.clone());
        async move {
            closing.cancel();
            calls.close();
            let _ = timeout(CLOSE, calls.wait()).await;
        }
    }

    /// Connect to the app, and start it if needed.
    ///
    /// Only before it has answered for the first time. If it goes away later, it
    /// either comes back by itself, as after an update, or the person quit it,
    /// maybe to stop the agent.
    async fn connect(&self) -> Result<Connection, String> {
        let mut seen = self.seen.lock().await;
        let mut connection = self.try_connect().await?;
        if connection.is_none() {
            let wait = if *seen {
                RESTART
            } else {
                let start = self.app.start.clone();
                tokio::task::spawn_blocking(move || start()).await.map_err(|e| e.to_string())??;
                START
            };
            let deadline = Instant::now() + wait;
            while connection.is_none() && Instant::now() < deadline {
                sleep(POLL).await;
                connection = self.try_connect().await?;
            }
        }
        let connection = connection.ok_or(if *seen {
            "The anycomputer app is not running any more. The user may have quit it to stop you: \
             ask them whether to go on, and to open it again if so."
        } else {
            "The anycomputer app does not answer. Ask the user to open it and check what its window says."
        })?;
        *seen = true;
        Ok(connection)
    }

    /// Returns nothing if the app isn't there, or not ready yet.
    async fn try_connect(&self) -> Result<Option<Connection>, String> {
        let url = format!("http://127.0.0.1:{}/mcp", self.app.port);
        if TcpStream::connect(("127.0.0.1", self.app.port)).await.is_err() {
            return Ok(None);
        }
        let token = std::fs::read_to_string(&self.app.token_file).map_err(|e| {
            format!("Can't read the token of the anycomputer app from {}: {e}.", self.app.token_file.display())
        })?;
        // Never through a proxy or to another address: the token is for the app only.
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .pool_max_idle_per_host(0)
            .build()
            .map_err(|e| format!("Can't connect to the anycomputer app: {e}."))?;
        let config = StreamableHttpClientTransportConfig::with_uri(url)
            .auth_header(token.trim())
            .reinit_on_expired_session(false);
        match timeout(HANDSHAKE, ().serve(StreamableHttpClientTransport::with_client(client, config))).await {
            Ok(Ok(connection)) => Ok(Some(connection)),
            Ok(Err(e)) if e.is_authorization_required() => Err(format!(
                "Another program is using port {} of this computer, such as the anycomputer app of another user. \
                 Ask the user to quit it, and then to open their own anycomputer app.",
                self.app.port
            )),
            Ok(Err(e)) => {
                tracing::warn!("can't connect to the app: {e}");
                Ok(None)
            }
            Err(_) => Ok(None),
        }
    }

    /// Returns nothing if the call was cancelled.
    async fn pass_on(
        &self,
        request: CallToolRequestParams,
        cancelled: CancellationToken,
    ) -> Option<Result<CallToolResponse, ErrorData>> {
        let connection = tokio::select! {
            connection = self.connect() => connection,
            _ = cancelled.cancelled() => return None,
        };
        let mut connection = match connection {
            Ok(connection) => connection,
            Err(message) => return Some(failed(message)),
        };
        let request = CallToolRequest::new(request).into();
        let response = match connection.send_cancellable_request(request, PeerRequestOptions::no_options()).await {
            Ok(mut call) => tokio::select! {
                response = &mut call.rx => Some(response.unwrap_or(Err(ServiceError::TransportClosed))),
                _ = cancelled.cancelled() => {
                    let _ = call.cancel(None).await;
                    None
                }
            },
            Err(e) => Some(Err(e)),
        };
        let _ = connection.close_with_timeout(CLOSE).await;
        Some(match response? {
            Ok(ServerResult::CallToolResult(result)) => Ok(result.into()),
            Ok(_) => failed("The anycomputer app gave an answer that doesn't fit the call."),
            Err(ServiceError::McpError(e)) => Err(e),
            Err(e) => failed(format!(
                "The connection to the anycomputer app broke off ({e}), so this action may or may not have happened. \
                 Take a screenshot to see."
            )),
        })
    }
}

fn failed(message: impl Into<String>) -> Result<CallToolResponse, ErrorData> {
    Ok(CallToolResult::error(vec![ContentBlock::text(message)]).into())
}

#[tool_handler(router = ComputerUseServer::tool_router())]
impl ServerHandler for Bridge {
    fn get_info(&self) -> ServerConfig {
        server_config()
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        // Either the client cancels this call, or the bridge closes.
        let cancelled = self.closing.child_token();
        let stop = cancelled.clone();
        let call = self.calls.track_future(self.pass_on(request, cancelled));
        tokio::pin!(call);
        let result = tokio::select! {
            result = &mut call => result,
            _ = context.ct.cancelled() => {
                stop.cancel();
                call.await
            }
        };
        // Nobody gets this answer.
        result.unwrap_or_else(|| Err(ErrorData::internal_error("cancelled", None)))
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr};
    use std::sync::atomic::{AtomicU32, Ordering};

    use anycomputer_protocol::Computer;
    use anycomputer_protocol::v1::perform_request::Action;
    use anycomputer_protocol::v1::perform_response::Result as Outcome;
    use anycomputer_protocol::v1::{CursorPosition, PerformRequest, PerformResponse, Point};
    use serde_json::{Value, json};
    use tokio::sync::mpsc;

    use super::*;
    use crate::http;

    const TOKEN: &str = "the token of the app";

    /// Says where the pointer is, and holds keys until it is stopped.
    struct FakeComputer(mpsc::UnboundedSender<&'static str>);

    struct Holding(mpsc::UnboundedSender<&'static str>);

    impl Drop for Holding {
        fn drop(&mut self) {
            let _ = self.0.send("let go");
        }
    }

    #[async_trait::async_trait]
    impl Computer for FakeComputer {
        async fn perform(&self, request: PerformRequest) -> PerformResponse {
            if let Some(Action::HoldKeys(_)) = request.action {
                let _holding = Holding(self.0.clone());
                self.0.send("holding").unwrap();
                std::future::pending::<()>().await;
            }
            Outcome::CursorPosition(CursorPosition { point: Some(Point { x: 1, y: 2 }) }).into()
        }
    }

    /// An app that isn't running yet.
    struct FakeApp {
        addr: SocketAddr,
        token_file: PathBuf,
        computer: Arc<FakeComputer>,
        events: mpsc::UnboundedReceiver<&'static str>,
        starts: Arc<AtomicU32>,
    }

    impl FakeApp {
        fn new(name: &str) -> Self {
            // When built together with `anycomputer update`, the HTTP client has
            // TLS, and wants this even where it doesn't use it.
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
            let token_file = std::env::temp_dir().join(format!("anycomputer-bridge-{name}-{}", std::process::id()));
            std::fs::write(&token_file, format!("{TOKEN}\n")).unwrap();
            let free = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let (sender, events) = mpsc::unbounded_channel();
            Self {
                addr: free.local_addr().unwrap(),
                token_file,
                computer: Arc::new(FakeComputer(sender)),
                events,
                starts: Arc::default(),
            }
        }

        /// Run until the token is cancelled.
        fn run(&self) -> CancellationToken {
            let cancel = CancellationToken::new();
            let server = ComputerUseServer::new(self.computer.clone());
            tokio::spawn(http::serve(self.addr, server, TOKEN.into(), cancel.clone()));
            cancel
        }

        /// A bridge that takes a while to start this app.
        fn bridge(&self) -> Bridge {
            let (addr, computer, starts) = (self.addr, self.computer.clone(), self.starts.clone());
            let start = move || {
                starts.fetch_add(1, Ordering::SeqCst);
                let server = ComputerUseServer::new(computer.clone());
                tokio::spawn(async move {
                    sleep(Duration::from_millis(300)).await;
                    http::serve(addr, server, TOKEN.into(), CancellationToken::new()).await
                });
                Ok(())
            };
            Bridge::new(App { port: self.addr.port(), token_file: self.token_file.clone(), start: Arc::new(start) })
        }

        async fn event(&mut self) -> &'static str {
            timeout(Duration::from_secs(5), self.events.recv()).await.expect("an event").unwrap()
        }
    }

    impl Drop for FakeApp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.token_file);
        }
    }

    /// What a client that starts the bridge has.
    async fn client_of(bridge: Bridge) -> Connection {
        let (client_io, server_io) = tokio::io::duplex(4096);
        tokio::spawn(async move { bridge.serve(server_io).await.unwrap().waiting().await });
        ().serve(client_io).await.unwrap()
    }

    fn hold_key() -> CallToolRequestParams {
        let arguments = json!({"text": "shift", "duration": 10});
        CallToolRequestParams::new("computer_hold_key").with_arguments(arguments.as_object().unwrap().clone())
    }

    async fn ask(client: &Connection) -> Value {
        let result = client.call_tool(CallToolRequestParams::new("computer_cursor_position")).await.unwrap();
        serde_json::to_value(result).unwrap()
    }

    fn text(result: &Value) -> &str {
        result["content"][0]["text"].as_str().unwrap()
    }

    #[tokio::test]
    async fn starts_the_app_for_the_first_call() {
        let app = FakeApp::new("start");
        let client = client_of(app.bridge()).await;
        // The same as when a client talks to the app itself.
        assert_eq!(client.peer_info().unwrap().instructions, server_config().instructions);
        assert_eq!(client.list_all_tools().await.unwrap(), ComputerUseServer::tool_router().list_all());
        assert_eq!(app.starts.load(Ordering::SeqCst), 0);

        let (first, second) = tokio::join!(ask(&client), ask(&client));
        assert_eq!((text(&first), text(&second)), ("[1, 2]", "[1, 2]"));
        assert_eq!(app.starts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn finds_the_app_again_but_does_not_start_it_again() {
        let app = FakeApp::new("restart");
        let running = app.run();
        while TcpStream::connect(app.addr).await.is_err() {
            sleep(POLL).await;
        }
        let client = client_of(app.bridge()).await;
        assert_eq!(text(&ask(&client).await), "[1, 2]");

        // As after an update, while the agent goes on.
        running.cancel();
        while TcpStream::connect(app.addr).await.is_ok() {
            sleep(POLL).await;
        }
        let (result, running) = tokio::join!(ask(&client), async {
            sleep(Duration::from_millis(500)).await;
            app.run()
        });
        assert_eq!(text(&result), "[1, 2]");

        // The person quits it.
        running.cancel();
        while TcpStream::connect(app.addr).await.is_ok() {
            sleep(POLL).await;
        }
        let result = ask(&client).await;
        assert!(result["isError"] == true && text(&result).contains("not running any more"), "{result}");
        assert_eq!(app.starts.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn cancels_calls_in_the_app() {
        let mut app = FakeApp::new("cancel");
        let bridge = app.bridge();
        let close = bridge.close();
        let client = client_of(bridge).await;
        let call = async || {
            let request = CallToolRequest::new(hold_key()).into();
            client.send_cancellable_request(request, PeerRequestOptions::no_options()).await.unwrap()
        };

        // The client stops the agent.
        let first = call().await;
        assert_eq!(app.event().await, "holding");
        first.cancel(None).await.unwrap();
        assert_eq!(app.event().await, "let go");

        // The client goes away.
        let _second = call().await;
        assert_eq!(app.event().await, "holding");
        close.await;
        assert_eq!(app.event().await, "let go");
    }

    #[tokio::test]
    async fn says_why_it_cannot_reach_the_app() {
        let app = FakeApp::new("unreachable");
        let (port, token_file) = (app.addr.port(), app.token_file.clone());
        let start = Arc::new(|| Err("It isn't installed.".to_string()));
        let client = client_of(Bridge::new(App { port, token_file, start })).await;
        let result = ask(&client).await;
        assert!(result["isError"] == true && text(&result) == "It isn't installed.", "{result}");

        // Someone else's app, with another token.
        std::fs::write(&app.token_file, "another token").unwrap();
        let _running = app.run();
        while TcpStream::connect(app.addr).await.is_err() {
            sleep(POLL).await;
        }
        let result = ask(&client).await;
        assert!(result["isError"] == true && text(&result).contains("another user"), "{result}");
    }
}
