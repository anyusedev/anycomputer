//! The entries of a record, and how a line of the log is made and checked.

use std::fmt;
use std::str::FromStr;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) type Hash = [u8; 32];

/// Signed in front of every entry, so that the signature fits nothing else.
const CONTEXT: &[u8] = b"anycomputer record v1\n";

/// What happened. Checking a record doesn't depend on these: a kind that the
/// reader doesn't know is checked like any other.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Event {
    /// Always the first entry, and only that.
    Created {
        /// What checks this entry. Its hash is the record's name.
        key: String,
        /// What pictures are encrypted to.
        viewing_key: String,
    },
    /// anycomputer started. `stopped` is missing before it if it didn't end well.
    Started {
        version: String,
    },
    Stopped,
    /// An agent asked for something. This is written first, and nothing happens
    /// if it can't be.
    Asked {
        action: String,
        detail: String,
        /// Where, in pixels of the picture.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<[i32; 2]>,
        /// The screen just before.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<Picture>,
        /// Why there is no picture where there should be one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        no_picture: Option<String>,
    },
    /// What became of it.
    Answered {
        /// The entry that asked.
        asked: u64,
        outcome: Outcome,
        /// What refused it: "paused", "takeover", "limits", "changed_screen"...
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        message: String,
        /// The image that the agent got.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        saw: Option<Picture>,
    },
    Paused {
        reason: String,
    },
    Resumed,
    PicturesDeleted {
        why: Why,
        pictures: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Done,
    /// Nothing was done.
    Refused,
    /// It may have been done in part.
    Failed,
    Cancelled,
}

/// Why pictures were deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    TooOld,
    AskedByPerson,
}

/// A reference to a picture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    /// The SHA-256 of the encrypted file, which is also its name.
    pub id: String,
    pub mime: String,
    pub width: u32,
    pub height: u32,
}

/// What every entry has.
#[derive(Serialize, Deserialize)]
pub(crate) struct Entry<E> {
    pub n: u64,
    pub at_ms: u64,
    /// The hash of the line before this one.
    pub prev: String,
    /// What checks the next entry.
    pub next_key: String,
    #[serde(flatten)]
    pub event: E,
}

/// Make a line of the log, without the line break.
pub(crate) fn sign(entry: &Entry<&Event>, key: &SigningKey) -> String {
    let body = serde_json::to_string(entry).expect("entries have string keys");
    let signature = key.sign(&[CONTEXT, body.as_bytes()].concat());
    format!("{} {body}", encode(&signature.to_bytes()))
}

/// The JSON in a line, without checking the signature.
pub(crate) fn body(line: &str) -> Option<&str> {
    Some(line.split_once(' ')?.1)
}

pub(crate) fn is_signed(line: &str, key: &VerifyingKey) -> bool {
    let Some((signature, body)) = line.split_once(' ') else { return false };
    let Some(signature) = decode::<64>(signature) else { return false };
    key.verify_strict(&[CONTEXT, body.as_bytes()].concat(), &Signature::from_bytes(&signature)).is_ok()
}

pub(crate) fn hash(bytes: impl AsRef<[u8]>) -> Hash {
    Sha256::digest(bytes).into()
}

pub(crate) fn encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn decode<const N: usize>(text: &str) -> Option<[u8; N]> {
    URL_SAFE_NO_PAD.decode(text).ok()?.try_into().ok()
}

/// Says what a record was at one moment. It fixes everything up to there, so
/// keep it where whoever might change the record can't. It isn't a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checkpoint {
    /// The hash of the record's first entry.
    pub record: [u8; 32],
    /// The last entry.
    pub n: u64,
    /// Its hash.
    pub hash: [u8; 32],
}

const CHECKPOINT: &str = "acr1";

impl fmt::Display for Checkpoint {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{CHECKPOINT}.{}.{}.{}", encode(&self.record), self.n, encode(&self.hash))
    }
}

impl FromStr for Checkpoint {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = || {
            let mut parts = text.trim().split('.');
            let (version, record, n, hash) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
            if version != CHECKPOINT || parts.next().is_some() {
                return None;
            }
            Some(Self { record: decode(record)?, n: n.parse().ok()?, hash: decode(hash)? })
        };
        parse().ok_or("this is not a checkpoint of a record")
    }
}
