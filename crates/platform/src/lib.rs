//! The platform layer: what a computer lets an agent do, and how each
//! operating system does it. It knows nothing about MCP or any other protocol.
//!
//! * [`Computer`]: the capability API that the layer above calls, with plain
//!   data going in ([`Action`]) and out ([`Output`]).
//! * [`LocalComputer`]: that API for the machine this process runs on.
//! * [`Controller`]: pause/resume, human-takeover detection, audit events.
//!
//! The safety checks are in this layer on purpose: they run on the computer
//! being controlled, whoever sends the actions and from wherever.
//!
//! Inside, `screen` and `input` hold what all systems share, and `os` what
//! differs between macOS, Windows and Linux.

mod computer;
mod controller;
mod input;
mod keys;
mod local;
mod os;
mod screen;

pub use computer::{Action, Button, Computer, Error, Image, Output, Point, ScrollDirection};
pub use controller::{Controller, Event, Outcome, PauseReason};
pub use local::{ActionGuard, LocalComputer};
pub use os::{Permissions, permissions, request_screen_recording};
pub use screen::{DisplaySelector, ScreenshotBounds};
