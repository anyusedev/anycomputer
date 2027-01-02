//! A record of what agents did on this computer, with pictures, that shows if
//! anyone changed it.
//!
//! # What is in it
//!
//! A record is a folder:
//!
//! * `log`: one entry on each line, in the order things happened.
//! * `pictures/`: what the screen showed, one encrypted file each.
//! * `key`: the key for the next entry, and a copy of the last one.
//!
//! Every entry names the hash of the one before it, and is signed with a key
//! that is used once: the entry before it vouches for that key, and the key is
//! erased as soon as the entry is written. So whoever breaks in later finds no
//! key that fits an older entry. Checking needs no secret.
//!
//! # What it shows, and to whom
//!
//! Someone who knows a [`Checkpoint`] (one short line of text, kept on another
//! device) can tell if anything up to that entry was changed, added, taken out
//! or put in another order, whoever did it, this computer's owner and
//! administrator included.
//!
//! Without any checkpoint, a record can only be checked against itself. That
//! finds a clumsy change, but not a record that was made up from scratch.
//!
//! It can't show:
//!
//! * What a program does that has taken over the user's account, from then on:
//!   it can use the current key, as this process can. Entries after the last
//!   checkpoint are only as good as this computer was.
//! * Anything that didn't go through anycomputer, such as commands that an
//!   agent runs in a shell of its own.
//! * The right time, if someone sets the clock. A device that receives
//!   checkpoints can note when they came.
//!
//! # Pictures
//!
//! They are encrypted to a key that this process doesn't have, so neither it nor
//! an agent can look at them again. Deleting one leaves its hash in the log,
//! which says nothing about what it showed, and adds an entry that says so. A
//! picture that is missing without such an entry was taken away.

mod entry;
mod picture;
mod store;
mod verify;

pub use entry::{Checkpoint, Event, Outcome, Picture, Why};
pub use picture::{ViewingKey, ViewingPublicKey};
pub use store::{Error, Record};
pub use verify::{Problem, Report, verify};

#[cfg(test)]
mod tests;
