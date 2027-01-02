//! `anycomputer stdio` is for local MCP clients that launch servers as
//! subprocesses (Claude Code, Codex, Claude Desktop). It passes their calls on to
//! the desktop app, which it starts if needed. With `--standalone`, it controls
//! the computer by itself, and so does `anycomputer http`, a headless server for
//! clients that connect over Streamable HTTP.
//! `anycomputer auth-headers` is for those that connect to the app over HTTP.
//! `anycomputer extension` is for the extension for Claude Desktop.

mod app;
mod extension;
#[cfg(any(windows, test))]
mod windows_path;

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anycomputer_mcp::{Bridge, ComputerUseServer, http};
use anycomputer_platform::{Controller, DisplaySelector, LocalComputer, ScreenshotBounds};
use clap::{Args, Parser, Subcommand};
use rmcp::{ServerHandler, ServiceExt};
use tokio_util::sync::CancellationToken;

/// How long calls may still run after the client closes our input.
const FINISH_CALLS: Duration = Duration::from_secs(1);

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Speak MCP over stdin/stdout, and let the anycomputer app carry it out (default).
    Stdio {
        /// Control the computer without the app: no pause button, log or frame around the screen.
        #[arg(long)]
        standalone: bool,
        #[command(flatten)]
        options: Options,
    },
    /// Serve MCP over Streamable HTTP at http://127.0.0.1:<port>/mcp, without the app.
    Http {
        #[arg(long, default_value_t = http::APP_PORT)]
        port: u16,
        /// Bearer token clients must send. Default: a fresh random one, printed at startup.
        #[arg(long, env = "ANYCOMPUTER_TOKEN")]
        token: Option<String>,
        #[command(flatten)]
        options: Options,
    },
    /// Print the headers that a client of the app's HTTP server has to send, as JSON.
    ///
    /// For clients that get them from a command, such as Claude Code (`headersHelper`) and Codex
    /// (`http_headers_helper`). Their settings then don't need the token, and it only goes to the
    /// app: this fails if another program listens in its place.
    AuthHeaders,
    /// Run the installed app's executable over stdin/stdout, for Claude Desktop's extension.
    #[command(hide = true)]
    Extension,
    /// Put this executable's folder on the PATH, or take it off. For the installer.
    #[cfg(windows)]
    #[command(hide = true)]
    WindowsPath { action: windows_path::Action },
}

/// How to control the computer without the app.
#[derive(Args, Default, PartialEq)]
struct Options {
    /// Display to control (index into the OS display list). Default: primary.
    #[arg(long)]
    display: Option<usize>,
    /// Largest screenshot width sent to the model. Default: 1920.
    #[arg(long)]
    max_width: Option<u32>,
    /// Largest screenshot height sent to the model. Default: 1080.
    #[arg(long)]
    max_height: Option<u32>,
    /// Don't pause when the pointer is moved by someone else between actions.
    #[arg(long)]
    no_takeover_detection: bool,
}

enum Transport {
    Stdio,
    Http { port: u16, token: Option<String> },
}

fn main() -> anyhow::Result<()> {
    // Logs go to stderr: stdout carries the MCP protocol in stdio mode.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,rmcp=warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    if let Some(Command::Extension) = cli.command {
        extension::hand_over();
    }

    // The HTTP client only talks to the app, without TLS. But if it is built with
    // TLS, as it is together with the app, it wants one of these all the same.
    // Fails only if there is one already. Another one needs more tools to build.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    // On macOS some input calls (keyboard-layout lookups) must run on the
    // main thread, so the main thread services the main dispatch queue and
    // the server runs on another thread.
    #[cfg(target_os = "macos")]
    {
        std::thread::spawn(move || {
            if let Err(e) = run(cli) {
                eprintln!("Error: {e:?}");
                std::process::exit(1);
            }
            std::process::exit(0);
        });
        dispatch2::dispatch_main();
    }
    #[cfg(not(target_os = "macos"))]
    run(cli)
}

fn run(cli: Cli) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let result = runtime.block_on(serve(cli));
    // Don't wait for a pending read of stdin, which can't be cancelled.
    runtime.shutdown_background();
    result
}

/// Wait to be told to stop: Ctrl+C, or SIGTERM from the client or the system.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn serve(cli: Cli) -> anyhow::Result<()> {
    let (transport, options) = match cli.command {
        #[cfg(windows)]
        Some(Command::WindowsPath { action }) => return windows_path::run(action),
        Some(Command::Http { port, token, options }) => (Transport::Http { port, token }, options),
        Some(Command::Stdio { standalone: true, options }) => (Transport::Stdio, options),
        Some(Command::Stdio { standalone: false, options }) => return bridge(options).await,
        Some(Command::AuthHeaders) => {
            let token = app::app()?.verified_token().await.map_err(anyhow::Error::msg)?;
            println!("{}", serde_json::json!({"Authorization": format!("Bearer {token}")}));
            return Ok(());
        }
        // The extension gets here only if the installed app couldn't take over.
        Some(Command::Extension) | None => return bridge(Options::default()).await,
    };
    let display = options.display.map_or(DisplaySelector::Primary, DisplaySelector::Index);
    let default = ScreenshotBounds::default();
    let bounds = ScreenshotBounds {
        max_width: options.max_width.unwrap_or(default.max_width),
        max_height: options.max_height.unwrap_or(default.max_height),
    };
    let controller = Arc::new(Controller::new(!options.no_takeover_detection));
    let computer = Arc::new(LocalComputer::new(display, bounds, controller, None));
    let server = ComputerUseServer::new(computer.clone());
    let result = serve_over(transport, server).await;
    computer.close();
    result
}

/// Pass everything on to the app.
async fn bridge(options: Options) -> anyhow::Result<()> {
    // Rather than ignore them: the app has settings of its own.
    anyhow::ensure!(
        options == Options::default(),
        "--display, --max-width, --max-height and --no-takeover-detection only \
         work with --standalone, as the app controls the computer otherwise"
    );
    let bridge = Bridge::new(app::app()?);
    let close = bridge.close();
    let result = serve_stdio(bridge).await;
    close.await;
    result
}

async fn serve_stdio(server: impl ServerHandler) -> anyhow::Result<()> {
    // Pass the input through a pipe, to see when the client closes it: rmcp then
    // lets running calls go on for 5 seconds, which is long for an agent that
    // nobody is connected to any more.
    let (mut pipe, input) = tokio::io::duplex(64 * 1024);
    let client_gone = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut tokio::io::stdin(), &mut pipe).await;
        drop(pipe);
        tokio::time::sleep(FINISH_CALLS).await;
    });
    let running = server.serve((input, tokio::io::stdout())).await?;
    tokio::select! {
        stopped = running.waiting() => { stopped?; }
        _ = client_gone => {}
        _ = stop_signal() => {}
    }
    Ok(())
}

async fn serve_over(transport: Transport, server: ComputerUseServer) -> anyhow::Result<()> {
    match transport {
        Transport::Stdio => serve_stdio(server).await?,
        Transport::Http { port, token } => {
            let token = token.unwrap_or_else(|| {
                let t = http::generate_token();
                eprintln!("Bearer token: {t}");
                t
            });
            let cancel = CancellationToken::new();
            let on_signal = cancel.clone();
            tokio::spawn(async move {
                stop_signal().await;
                on_signal.cancel();
            });
            let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
            http::serve(addr, server, token, cancel).await?;
        }
    }
    Ok(())
}
