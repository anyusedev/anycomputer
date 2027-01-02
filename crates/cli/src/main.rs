//! Headless server: `anycomputer stdio` for local MCP clients that
//! launch servers as subprocesses (Claude Code, Codex, Claude Desktop), or
//! `anycomputer http` for clients that connect over Streamable HTTP.
//! `anycomputer update` replaces the executable with the latest release, unless
//! it is the one inside the app, which the app updates.

mod record;
mod update;
#[cfg(any(windows, test))]
mod windows_path;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anycomputer_mcp::{ComputerUseServer, http};
use anycomputer_platform::{Controller, DisplaySelector, LocalComputer, ScreenshotBounds};
use anycomputer_record::{Event, Record};
use clap::{Parser, Subcommand};
use rmcp::ServiceExt;
use tokio_util::sync::CancellationToken;

/// How long calls may still run after the client closes our input.
const FINISH_CALLS: Duration = Duration::from_secs(1);

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    /// Display to control (index into the OS display list). Default: primary.
    #[arg(long, global = true)]
    display: Option<usize>,
    /// Largest screenshot width sent to the model.
    #[arg(long, global = true, default_value_t = 1920)]
    max_width: u32,
    /// Largest screenshot height sent to the model.
    #[arg(long, global = true, default_value_t = 1080)]
    max_height: u32,
    /// Don't pause when the pointer is moved by someone else between actions.
    #[arg(long, global = true, env = "ANYCOMPUTER_NO_TAKEOVER_DETECTION")]
    no_takeover_detection: bool,
    /// Prototype: add what agents do to this record, which `record new` made.
    #[arg(long, global = true, env = "ANYCOMPUTER_RECORD")]
    record: Option<PathBuf>,
    /// Delete the record's pictures after this many days.
    #[arg(long, global = true, default_value_t = 7)]
    keep_pictures_days: u64,
}

#[derive(Subcommand)]
enum Command {
    /// Speak MCP over stdin/stdout (default).
    Stdio,
    /// Serve MCP over Streamable HTTP at http://127.0.0.1:<port>/mcp.
    Http {
        #[arg(long, default_value_t = 8765)]
        port: u16,
        /// Bearer token clients must send. Default: a fresh random one, printed at startup.
        #[arg(long, env = "ANYCOMPUTER_TOKEN")]
        token: Option<String>,
    },
    /// Prototype: a record of what agents did, that shows if anyone changed it.
    Record {
        #[command(subcommand)]
        action: record::Action,
    },
    /// Update this executable to the latest release.
    Update,
    /// Put this executable's folder on the PATH, or take it off. For the installer.
    #[cfg(windows)]
    #[command(hide = true)]
    WindowsPath { action: windows_path::Action },
}

enum Transport {
    Stdio,
    Http { port: u16, token: Option<String> },
}

fn main() -> anyhow::Result<()> {
    // Logs go to stderr: stdout carries the MCP protocol in stdio mode.
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();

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
    let transport = match cli.command.unwrap_or(Command::Stdio) {
        Command::Record { action } => return record::run(action),
        Command::Update => return update::run().await,
        #[cfg(windows)]
        Command::WindowsPath { action } => return windows_path::run(action),
        Command::Stdio => Transport::Stdio,
        Command::Http { port, token } => Transport::Http { port, token },
    };
    let display = cli.display.map_or(DisplaySelector::Primary, DisplaySelector::Index);
    let bounds = ScreenshotBounds { max_width: cli.max_width, max_height: cli.max_height };
    let mut controller = Controller::new(!cli.no_takeover_detection);
    let record = match &cli.record {
        Some(dir) => {
            let keep = Duration::from_secs(cli.keep_pictures_days * 24 * 60 * 60);
            let record = Arc::new(Record::open(dir)?.keep_pictures_for(keep));
            record.add(&Event::Started { version: env!("CARGO_PKG_VERSION").into() })?;
            controller = controller.with_record(record.clone());
            Some(record)
        }
        None => None,
    };
    let controller = Arc::new(controller);
    let computer = Arc::new(LocalComputer::new(display, bounds, controller, None));
    let server = ComputerUseServer::new(computer.clone());
    let result = serve_over(transport, server).await;
    computer.close();
    if let Some(record) = record {
        record.add(&Event::Stopped)?;
    }
    result
}

async fn serve_over(transport: Transport, server: ComputerUseServer) -> anyhow::Result<()> {
    match transport {
        Transport::Stdio => {
            // Pass the input through a pipe, to see when the client closes it:
            // rmcp then lets running calls go on for 5 seconds, which is long
            // for an agent that nobody is connected to any more.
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
        }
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
