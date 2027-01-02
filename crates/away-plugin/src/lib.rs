//! PROTOTYPE. Never install this on a Mac that somebody uses: any program of the
//! user can get a yes out of it. See crates/away/README.md.
//!
//! The plug-in that macOS asks whether the screen may be unlocked without a
//! password. It decides nothing itself: it asks the guard, and says no to
//! macOS unless the guard, signed by us and run by the person who is logged
//! in, says yes in time.
//!
//! It runs as root in a process of Apple's that the normal unlock waits for, so
//! it has to stay small, must not panic, and has to answer fast.

#[cfg(unix)]
mod ask;
#[cfg(target_os = "macos")]
mod mechanism;
#[cfg(target_os = "macos")]
pub mod trust;

#[cfg(unix)]
pub use ask::{QUESTION, YES, ask, socket_path};

/// The entry in the unlock rule, and the name of the right that it refers to.
pub const RIGHT: &str = "dev.anyuse.anycomputer.away";
/// The file name of the bundle, without `.bundle`.
pub const BUNDLE: &str = "AnycomputerAway";
/// The only mechanism that the bundle has.
pub const MECHANISM: &str = "unlock";
