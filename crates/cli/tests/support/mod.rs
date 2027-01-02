//! A small MCP client for the end-to-end tests: it talks to the server the
//! way an agent does, over stdio or HTTP, and shares no code with it.
#![allow(dead_code)] // Each test uses the parts it needs.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Longer than any tool call in the tests takes, so a hung server fails them.
const HTTP_TIMEOUT: Duration = Duration::from_secs(60);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Client {
    transport: Transport,
    next_id: u64,
    /// Stopped when the client is dropped.
    server: Option<Child>,
}

/// The ways MCP clients stop a server.
#[derive(Debug, Clone, Copy)]
pub enum Stop {
    /// Close its input. Over HTTP there is none, so this is `Terminate`.
    CloseInput,
    Terminate,
}

enum Transport {
    Stdio { stdin: Option<ChildStdin>, stdout: BufReader<ChildStdout> },
    Http { port: u16, token: String, session: Option<String> },
}

impl Client {
    /// Start the `anycomputer` binary without the app, and talk to it over stdio.
    pub fn stdio(args: &[&str]) -> Self {
        Self::stdio_with(args, &[])
    }

    /// The same, with environment variables.
    pub fn stdio_with(args: &[&str], env: &[(&str, &str)]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_anycomputer"));
        command.args(["stdio", "--standalone"]).args(args).envs(env.iter().copied());
        Self::start(command)
    }

    /// Start the `anycomputer` binary, which passes calls on to the app that
    /// `ANYCOMPUTER_APP` names.
    pub fn through_app(data: &Path) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_anycomputer"));
        // Where the app keeps its data, on Linux.
        command.arg("stdio").env("XDG_DATA_HOME", data);
        Self::start(command)
    }

    fn start(mut command: Command) -> Self {
        let mut server = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let (stdin, stdout) = (server.stdin.take(), BufReader::new(server.stdout.take().unwrap()));
        Self::initialize(Transport::Stdio { stdin, stdout }, Some(server))
    }

    /// Talk to a server that is listening on `port`. It is stopped with this client.
    pub fn http(port: u16, token: &str, server: Child) -> Self {
        Self::initialize(Transport::Http { port, token: token.into(), session: None }, Some(server))
    }

    fn initialize(transport: Transport, server: Option<Child>) -> Self {
        let mut client = Self { transport, next_id: 1, server };
        let result = client.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
        );
        assert_eq!(result["serverInfo"]["name"], "anycomputer", "{result}");
        client.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        client
    }

    /// Ask the server to stop, and wait until it has.
    pub fn stop(&mut self, how: Stop) {
        let Some(mut server) = self.server.take() else { return };
        match (how, &mut self.transport) {
            (Stop::CloseInput, Transport::Stdio { stdin, .. }) => *stdin = None,
            _ => terminate(&mut server),
        }
        if wait_for(STOP_TIMEOUT, || server.try_wait().unwrap()).is_none() {
            let _ = server.kill();
            let _ = server.wait();
            // A second panic, while a test fails, would end the whole run.
            assert!(std::thread::panicking(), "the server did not stop within {STOP_TIMEOUT:?}");
        }
    }

    /// Send one message. Over HTTP, returns the body of the response.
    fn send(&mut self, message: Value) -> String {
        match &mut self.transport {
            Transport::Stdio { stdin, .. } => {
                writeln!(stdin.as_mut().unwrap(), "{message}").unwrap();
                String::new()
            }
            Transport::Http { port, token, session } => {
                let reply = post(*port, Some(token), session.as_deref(), &message.to_string()).unwrap();
                assert!((200..300).contains(&reply.status), "HTTP {}: {}", reply.status, reply.body);
                if reply.session.is_some() {
                    *session = reply.session;
                }
                reply.body
            }
        }
    }

    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let body = self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let result = |line: &str| {
            let reply: Value = serde_json::from_str(line).ok()?;
            (reply["id"] == id).then(|| reply["result"].clone())
        };
        match &mut self.transport {
            Transport::Stdio { stdout, .. } => loop {
                let mut line = String::new();
                assert!(stdout.read_line(&mut line).unwrap() > 0, "server exited");
                if let Some(result) = result(&line) {
                    return result;
                }
            },
            // A plain JSON body, or server-sent events with one message per `data:` line.
            Transport::Http { .. } => body
                .lines()
                .find_map(|line| result(line.strip_prefix("data:").unwrap_or(line)))
                .unwrap_or_else(|| panic!("no reply to {method} in {body:?}")),
        }
    }

    /// Call a tool and return its result, whether or not it is an error.
    pub fn try_call(&mut self, tool: &str, arguments: Value) -> ToolResult {
        ToolResult(self.request("tools/call", json!({"name": tool, "arguments": arguments})))
    }

    /// Call a tool over stdio without waiting for it to finish.
    pub fn start_call(&mut self, tool: &str, arguments: Value) {
        let params = json!({"name": tool, "arguments": arguments});
        self.send(json!({"jsonrpc": "2.0", "id": self.next_id, "method": "tools/call", "params": params}));
        self.next_id += 1;
    }

    /// Cancel the call that `start_call` started last.
    pub fn cancel_call(&mut self) {
        let params = json!({"requestId": self.next_id - 1});
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": params}));
    }

    /// Call a tool that must succeed.
    #[track_caller]
    pub fn call(&mut self, tool: &str, arguments: Value) -> ToolResult {
        let result = self.try_call(tool, arguments);
        assert!(!result.is_error(), "{tool}: {}", result.text());
        result
    }

    /// Call a tool that must be refused or fail, and return the error text.
    #[track_caller]
    pub fn call_err(&mut self, tool: &str, arguments: Value) -> String {
        let result = self.try_call(tool, arguments);
        assert!(result.is_error(), "{tool} should have failed: {}", result.text());
        result.text()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop(Stop::CloseInput);
    }
}

#[cfg(unix)]
fn terminate(server: &mut Child) {
    // SIGTERM, which a process can act on; `Child::kill` sends SIGKILL.
    let _ = Command::new("kill").arg(server.id().to_string()).status();
}

#[cfg(not(unix))]
fn terminate(server: &mut Child) {
    let _ = server.kill();
}

pub struct ToolResult(Value);

impl ToolResult {
    pub fn is_error(&self) -> bool {
        // A protocol error has no result at all.
        self.0["isError"] == true || self.0.is_null()
    }

    fn content(&self) -> impl Iterator<Item = &Value> {
        self.0["content"].as_array().into_iter().flatten()
    }

    pub fn text(&self) -> String {
        self.content().filter_map(|c| c["text"].as_str()).collect()
    }

    /// The image in the result, in base64.
    pub fn image(&self) -> &str {
        let image = self.content().find(|c| c["type"] == "image").expect("an image in the result");
        let data = image["data"].as_str().unwrap();
        let mime_type = if data.starts_with("iVBORw0KGgo") { "image/png" } else { "image/jpeg" };
        assert_eq!(image["mimeType"], mime_type);
        // Claude Desktop refuses more.
        assert!(data.len() < 1_000_000, "the image is too large: {}", data.len());
        data
    }
}

pub struct HttpReply {
    pub status: u16,
    pub body: String,
    session: Option<String>,
}

/// POST one MCP message to a server on this machine.
pub fn post(port: u16, token: Option<&str>, session: Option<&str>, message: &str) -> std::io::Result<HttpReply> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(HTTP_TIMEOUT))?;
    // HTTP/1.0, so the body isn't chunked and ends when the connection closes.
    let mut request = format!(
        "POST /mcp HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nContent-Length: {}\r\n",
        message.len()
    );
    if let Some(token) = token {
        request += &format!("Authorization: Bearer {token}\r\n");
    }
    if let Some(session) = session {
        request += &format!("Mcp-Session-Id: {session}\r\nMcp-Protocol-Version: 2025-06-18\r\n");
    }
    stream.write_all(format!("{request}\r\n{message}").as_bytes())?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    let (head, body) = reply.split_once("\r\n\r\n").expect("an HTTP response");
    let header = |name: &str| {
        head.lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim())
    };
    Ok(HttpReply {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        session: header("mcp-session-id").map(Into::into),
        body: body.into(),
    })
}

/// Poll `check` until it returns something, for at most `limit`.
pub fn wait_for<T>(limit: Duration, mut check: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(found) = check() {
            return Some(found);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
