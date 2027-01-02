//! Prototype of a relay that can't read the traffic it carries, even when the
//! agent runs in the cloud and only speaks ordinary HTTPS. See README.md.

mod certificate;
mod computer;
mod hostile;
mod relay;
mod tunnel;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// The public server. It passes encrypted bytes on, and has no keys.
    Relay(relay::Options),
    /// The controlled computer's side. It holds the key, and ends the encryption.
    Computer(computer::Options),
    /// What the owner of a relay could do if they turned hostile. For tests.
    Hostile(hostile::Options),
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Relay(options) => relay::run(options).await,
        Command::Computer(options) => computer::run(options).await,
        Command::Hostile(options) => hostile::run(options).await,
    }
}
