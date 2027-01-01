//! The platform layer: what a computer lets an agent do, and how each
//! operating system does it. It knows nothing about MCP or any other protocol.
//!
//! * [`Computer`]: the capability API that the layer above calls, with plain
//!   data going in ([`Action`]) and out ([`Output`]).
//! * [`LocalComputer`]: that API for the machine this process runs on.
//! * [`Controller`]: pause/resume, human-takeover detection, audit events.
//!
//! Everything but the API needs the `local` feature (on by default), which
//! brings in the system libraries for capture and input.
//!
//! The safety checks are in this layer on purpose: they run on the computer
//! being controlled, whoever sends the actions and from wherever.
//!
//! Inside, `screen` and `input` hold what all systems share, and `os` what
//! differs between macOS, Windows and Linux.

mod computer;
#[cfg(feature = "local")]
mod controller;
#[cfg(feature = "local")]
mod input;
#[cfg(feature = "local")]
mod keys;
#[cfg(feature = "local")]
mod local;
#[cfg(feature = "local")]
mod os;
#[cfg(feature = "local")]
mod screen;

pub use computer::{Action, Button, Computer, Error, Image, Output, Point, ScrollDirection};
#[cfg(feature = "local")]
pub use controller::{Controller, Event, Outcome, PauseReason};
#[cfg(feature = "local")]
pub use local::{ActionGuard, LocalComputer};
#[cfg(feature = "local")]
pub use os::{Permissions, permissions, request_screen_recording};
#[cfg(feature = "local")]
pub use screen::{DisplaySelector, ScreenshotBounds};
