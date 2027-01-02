//! Everything of the guard that needs a Mac.

pub mod cover;
pub mod input;
pub mod lock;
pub mod lock_screen;

pub use anycomputer_away_plugin::{socket_path, trust::is_app};
