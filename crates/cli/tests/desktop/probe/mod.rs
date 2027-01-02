//! The probe: a window owned by the end-to-end tests that records the input
//! the OS delivers to it, and shows known colors for screenshots. There is one
//! implementation per OS, with the same interface, so the tests are shared.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{APP_FLAG, Probe, run, run_app};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{Probe, run};

/// Size of the probe window, in the logical coordinates of the screen.
pub const WIDTH: i32 = 200;
pub const HEIGHT: i32 = 160;

/// Where to put the window in an area of this size: in the bottom right, where
/// a wrong scale factor misses by the most, and clear of windows that open in
/// the middle, such as the app's.
fn place((width, height): (i32, i32)) -> (i32, i32) {
    const MARGIN: i32 = 8;
    (width - WIDTH - MARGIN, height - HEIGHT - MARGIN)
}

/// What the window shows: one color per quarter (red, green / blue, white).
pub const COLORS: [[(u8, u8, u8); 2]; 2] = [[(255, 0, 0), (0, 255, 0)], [(0, 0, 255), (255, 255, 255)]];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scroll {
    Up,
    Down,
    Left,
    Right,
}

/// The modifier keys that were down during an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// Command on macOS, Super on Linux.
    pub cmd: bool,
}

/// Input as the window received it. Positions are relative to its top left.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// `clicks` is 2 for the second press of a double-click, and so on.
    Press {
        button: Button,
        at: (i32, i32),
        clicks: u32,
        mods: Mods,
    },
    Release {
        button: Button,
        at: (i32, i32),
    },
    /// The pointer moved; `dragging` if the left button was down.
    /// `by` is how far to the right and down, where the system says that itself.
    Move {
        at: (i32, i32),
        by: Option<(i32, i32)>,
        dragging: bool,
    },
    Scroll {
        direction: Scroll,
        amount: u32,
        mods: Mods,
    },
    /// `key` is a lowercase character, or an X11-style name such as "Return".
    KeyDown {
        key: String,
        mods: Mods,
    },
    KeyUp {
        key: String,
    },
}
