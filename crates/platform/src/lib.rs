//! The platform layer: carries out the actions of the
//! [protocol](anycomputer_protocol) on each operating system. It knows nothing
//! about MCP.
//!
//! * [`LocalComputer`]: the machine this process runs on, as a
//!   [`Computer`](anycomputer_protocol::Computer).
//! * [`Controller`]: pause/resume, human-takeover detection, audit events.
//! * [`Limits`]: which agent may act for a job, in which apps, and until when.
//!
//! The safety checks are in this layer on purpose: they run on the computer
//! being controlled, whoever sends the actions and from wherever.
//!
//! Inside, `screen` and `input` hold what all systems share, and `os` what
//! differs between macOS, Windows and Linux.

mod audit;
mod controller;
mod error;
mod input;
mod keys;
mod limits;
mod local;
mod os;
mod screen;
mod windows;

pub use controller::{Controller, Event, Outcome, PauseReason};
pub(crate) use error::Error;
pub use limits::{Agent, App, Ask, Breach, Change, Job, Limits, NewJob, OnRefusal, Over, Refusal, Target};
pub use local::{ActionGuard, AgentComputer, LocalComputer};
pub use os::{Permissions, permissions, request_screen_recording};
pub use screen::{DisplaySelector, ScreenshotBounds};
pub use windows::{OpenApp, open_apps};
