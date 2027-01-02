//! PROTOTYPE. Never run this on a Mac that somebody uses.
//!
//! The guard. The app starts it for one stretch of work of one job. It covers
//! every display, keeps the input of anyone at the Mac from the desktop, and
//! locks the Mac as soon as the work ends or somebody touches it.
//!
//! It is two processes. The one that the app starts only waits for the other,
//! and locks the Mac if that one gets stuck, or is gone without having done so.
//!
//! Its input: a line for each thing that the agent does, and `stop`. The end of
//! the input means that the app is gone. Its output is for the log.

#![warn(clippy::print_stdout)]

#[cfg(unix)]
mod guard;
#[cfg(target_os = "macos")]
#[path = "mac/mod.rs"]
mod os;
#[cfg(all(unix, not(target_os = "macos")))]
#[path = "pretend.rs"]
mod os;

use std::io::Write;
use std::path::PathBuf;

use anycomputer_away::rule;
use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use plist::Value;

#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Cover the screens while an agent works, and lock the Mac afterwards
    Run(Run),
    /// Edit a copy of the unlock rule. Changes nothing on this Mac
    Rule {
        edit: Edit,
        /// What `security authorizationdb read system.login.screensaver` gave
        file: PathBuf,
        /// For `same`: the other rule
        other: Option<PathBuf>,
    },
}

#[derive(clap::Args, Clone)]
struct Run {
    /// The Mac is locked: unlock it for the work, through the plug-in
    #[arg(long)]
    unlock: bool,
    /// How many seconds from now the person allowed
    #[arg(long)]
    lasts: u64,
    /// Stop after this many seconds in which the agent did nothing
    #[arg(long, default_value_t = 120)]
    idle: u64,
    /// The process that types and clicks for the agent
    #[arg(long)]
    agent: i32,
    /// For the guard itself: be the process that does the work
    #[arg(long, hide = true)]
    worker: bool,
}

#[derive(clap::ValueEnum, Clone)]
enum Edit {
    /// Print it with our entry
    Add,
    /// Print it without our entry
    Remove,
    /// Print what our entry stands for
    Right,
    /// Succeed if it has our entry
    Has,
    /// Succeed if the two do the same
    Same,
}

fn main() -> Result<()> {
    match Args::parse().command {
        #[cfg(unix)]
        Command::Run(run) => std::process::exit(if run.worker { guard::work(&run)? } else { guard::supervise(&run)? }),
        #[cfg(not(unix))]
        Command::Run(Run { .. }) => anyhow::bail!("this only works on a Mac"),
        Command::Rule { edit, file, other } => {
            let read =
                |path: &PathBuf| Value::from_file(path).with_context(|| format!("can't read {}", path.display()));
            let current = read(&file)?;
            let result = match edit {
                Edit::Add => rule::add(&current)?,
                Edit::Remove => rule::remove(&current)?,
                Edit::Right => rule::our_right(),
                Edit::Has => {
                    ensure!(rule::has_ours(&current), "it doesn't have our entry");
                    return Ok(());
                }
                Edit::Same => {
                    let other = read(&other.context("name the other rule too")?)?;
                    ensure!(rule::same(&current, &other), "the two rules differ");
                    return Ok(());
                }
            };
            let mut out = Vec::new();
            result.to_writer_xml(&mut out)?;
            Ok(std::io::stdout().write_all(&out)?)
        }
    }
}
