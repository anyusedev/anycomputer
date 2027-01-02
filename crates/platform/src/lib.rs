//! The platform layer: carries out the actions of the
//! [protocol](anycomputer_protocol) on each operating system. It knows nothing
//! about MCP.
//!
//! * [`LocalComputer`]: the machine this process runs on, as a
//!   [`Computer`](anycomputer_protocol::Computer).
//! * [`Controller`]: pause/resume, human-takeover detection, audit events.
//!
//! The safety checks are in this layer on purpose: they run on the computer
//! being controlled, whoever sends the actions and from wherever.
//!
//! Inside, `screen` and `input` hold what all systems share, and `os` what
//! differs between macOS, Windows and Linux.

mod apps;
mod audit;
mod controller;
mod elements;
mod error;
mod input;
mod keys;
mod local;
mod os;
mod screen;

pub use controller::{Controller, Event, Outcome, PauseReason};
pub(crate) use error::Error;
pub use local::{ActionGuard, LocalComputer};
pub use os::{Control, Permission, Permissions, ScreenOn, keep_screen_on, open_permission_settings, permissions};
pub use screen::{DisplaySelector, ScreenshotBounds};
