//! Checking a record. This needs no secret, and trusts only the checkpoints.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io;
use std::path::Path;

use ed25519_dalek::VerifyingKey;
use serde_json::Value;

use crate::entry::{self, Checkpoint, Entry, Hash};
use crate::store::{deleted_by, log_path, picture_path, pictures_in};

/// Something that doesn't happen unless someone changed the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Nothing from this entry on can be relied on.
    Broken {
        n: u64,
    },
    /// It isn't the record that the checkpoint is of.
    OtherRecord,
    /// Entries up to the one of the checkpoint were replaced.
    Rewritten {
        n: u64,
    },
    /// The record ends before the entry of the checkpoint.
    EndMissing {
        last: u64,
        seen: u64,
    },
    PictureMissing {
        n: u64,
    },
    PictureChanged {
        n: u64,
    },
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Broken { n } => {
                write!(f, "Entry {n} was changed, or something before it was taken out. Don't rely on it or any later.")
            }
            Self::OtherRecord => write!(f, "This is a different record from the one that the checkpoint is of."),
            Self::Rewritten { n } => write!(f, "Entry {n} or one before it is not what it was at the checkpoint."),
            Self::EndMissing { last, seen } => {
                write!(f, "The end is missing: the record stops at entry {last}, but it once had entry {seen}.")
            }
            Self::PictureMissing { n } => write!(f, "The picture of entry {n} is gone, and no entry says why."),
            Self::PictureChanged { n } => write!(f, "The picture of entry {n} was replaced or damaged."),
        }
    }
}

/// What a check found.
#[derive(Debug)]
pub struct Report {
    pub problems: Vec<Problem>,
    /// The entries that hold together, as JSON.
    pub entries: Vec<Value>,
    /// The last of them that a checkpoint confirms.
    pub confirmed: Option<u64>,
    pub checkpoint: Option<Checkpoint>,
    pub pictures_kept: usize,
    pub pictures_deleted: usize,
    /// Entries whose time is before that of the one in front of them: someone
    /// set the clock back. Not a sign of tampering by itself.
    pub clock_set_back: Vec<u64>,
}

/// Check the record in `dir` against the checkpoints that the caller has from
/// elsewhere. Without any, this can't tell a record that was made up.
pub fn verify(dir: &Path, checkpoints: &[Checkpoint]) -> io::Result<Report> {
    let log = std::fs::read(log_path(dir))?;
    let mut problems = vec![];
    let mut hashes: Vec<Hash> = vec![];
    let mut entries: Vec<Value> = vec![];
    let mut clock_set_back = vec![];
    let mut key = None;
    let mut before = 0;

    for (n, line) in (0..).zip(log.split_inclusive(|b| *b == b'\n')) {
        let prev = hashes.last().map_or(String::new(), |hash| entry::encode(hash));
        let Some((entry, line)) = check(line, n, &prev, key.as_ref()) else {
            problems.push(Problem::Broken { n });
            break;
        };
        key = entry::decode(&entry.next_key).and_then(|k| VerifyingKey::from_bytes(&k).ok());
        hashes.push(entry::hash(line));
        if entry.at_ms < before {
            clock_set_back.push(n);
        }
        before = entry.at_ms;
        entries.push(serde_json::to_value(&entry).expect("it was JSON"));
    }
    if log.is_empty() {
        problems.push(Problem::Broken { n: 0 });
    }

    let mut confirmed = None;
    for checkpoint in checkpoints {
        match (hashes.first(), hashes.get(checkpoint.n as usize)) {
            (Some(first), _) if *first != checkpoint.record => problems.push(Problem::OtherRecord),
            (_, Some(hash)) if *hash == checkpoint.hash => confirmed = confirmed.max(Some(checkpoint.n)),
            (_, Some(_)) => problems.push(Problem::Rewritten { n: checkpoint.n }),
            // Where it is broken says more.
            (_, None) if matches!(problems[..], [Problem::Broken { .. }, ..]) => {}
            (_, None) => problems.push(Problem::EndMissing { last: hashes.len() as u64 - 1, seen: checkpoint.n }),
        }
    }

    let deleted: HashSet<_> = entries.iter().flat_map(deleted_by).collect();
    let mut named = HashMap::new();
    for entry in &entries {
        for id in pictures_in(entry) {
            named.entry(id).or_insert(entry["n"].as_u64().unwrap_or(0));
        }
    }
    let mut pictures_kept = 0;
    for (id, n) in &named {
        match std::fs::read(picture_path(dir, id)) {
            Ok(data) if entry::encode(&entry::hash(&data)) == *id => pictures_kept += 1,
            _ if deleted.contains(id) => {}
            Ok(_) => problems.push(Problem::PictureChanged { n: *n }),
            Err(_) => problems.push(Problem::PictureMissing { n: *n }),
        }
    }
    let checkpoint = hashes.first().zip(hashes.last()).map(|(first, last)| Checkpoint {
        record: *first,
        n: hashes.len() as u64 - 1,
        hash: *last,
    });
    let pictures_deleted = named.keys().filter(|id| deleted.contains(*id)).count();
    Ok(Report { problems, entries, confirmed, checkpoint, pictures_kept, pictures_deleted, clock_set_back })
}

/// Returns an entry and its line without the line break, if it is whole and
/// fits here.
fn check<'a>(line: &'a [u8], n: u64, prev: &str, key: Option<&VerifyingKey>) -> Option<(Entry<Value>, &'a str)> {
    let line = str::from_utf8(line.strip_suffix(b"\n")?).ok()?;
    let entry: Entry<Value> = serde_json::from_str(entry::body(line)?).ok()?;
    let own_key = match n {
        0 => VerifyingKey::from_bytes(&entry::decode(entry.event["key"].as_str()?)?).ok(),
        _ => None,
    };
    let fits = entry.n == n && entry.prev == prev && entry::is_signed(line, own_key.as_ref().or(key)?);
    fits.then_some((entry, line))
}
