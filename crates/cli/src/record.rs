//! A prototype: keep a record of what agents do, and check it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anycomputer_record::{Checkpoint, Record, ViewingKey, Why, verify};
use anyhow::bail;

#[derive(clap::Subcommand)]
pub enum Action {
    /// Start a record. Keep the viewing key somewhere else, such as on a phone.
    New {
        dir: PathBuf,
        /// Where to save the key that opens the pictures.
        #[arg(long)]
        viewing_key: PathBuf,
    },
    /// Say whether anyone changed it.
    Check {
        dir: PathBuf,
        /// What an earlier check printed, kept on another device.
        #[arg(long)]
        checkpoint: Vec<Checkpoint>,
    },
    /// Delete the pictures, but not what happened.
    DeletePictures {
        dir: PathBuf,
        /// Only those that are at least this old.
        #[arg(long, default_value_t = 0)]
        days: u64,
    },
}

pub fn run(action: Action) -> anyhow::Result<()> {
    match action {
        Action::New { dir, viewing_key } => {
            if viewing_key.exists() {
                bail!("{} exists already", viewing_key.display());
            }
            let key = ViewingKey::generate();
            let record = Record::create(&dir, &key.public())?;
            std::fs::write(&viewing_key, key.to_text())?;
            println!("{}", record.checkpoint());
        }
        Action::Check { dir, checkpoint } => check(&dir, &checkpoint)?,
        Action::DeletePictures { dir, days } => {
            let age = Duration::from_secs(days * 24 * 60 * 60);
            println!("Deleted {} pictures.", Record::open(&dir)?.delete_pictures(age, Why::AskedByPerson)?);
        }
    }
    Ok(())
}

fn check(dir: &Path, checkpoints: &[Checkpoint]) -> anyhow::Result<()> {
    let report = verify(dir, checkpoints)?;
    println!(
        "{} entries, {} pictures, {} pictures deleted.",
        report.entries.len(),
        report.pictures_kept,
        report.pictures_deleted
    );
    for n in &report.clock_set_back {
        println!("The clock was set back before entry {n}.");
    }
    match report.confirmed {
        Some(n) => println!("Nothing up to entry {n} was changed."),
        None if checkpoints.is_empty() => println!("Without a checkpoint, this can't tell if it is the real record."),
        None => {}
    }
    for problem in &report.problems {
        println!("{problem}");
    }
    if !report.problems.is_empty() {
        bail!("the record was changed");
    }
    if let Some(checkpoint) = report.checkpoint {
        println!("{checkpoint}");
    }
    Ok(())
}
