//! The capability API: everything an agent can ask of a computer.
//!
//! Actions, outputs and errors are plain data with no handles or callbacks in
//! them, so that a [`Computer`] can also be one at the other end of a
//! connection. Names follow the actions of Claude's computer-use tool.

/// A pixel `[x, y]` of the latest screenshot.
pub type Point = [i32; 2];

/// A computer that an agent can see and control.
#[async_trait::async_trait]
pub trait Computer: Send + Sync {
    async fn perform(&self, action: Action) -> Result<Output, Error>;
}

/// One thing to do. All coordinates are pixels of the latest screenshot; where
/// one is optional, leaving it out means "where the pointer is".
///
/// Keys and modifiers are xdotool-style strings, e.g. "ctrl+s".
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Screenshot,
    /// View `[x1, y1, x2, y2]` at full resolution.
    Zoom {
        region: [i32; 4],
    },
    Click {
        button: Button,
        /// 1 to 3.
        count: u32,
        at: Option<Point>,
        modifiers: Option<String>,
    },
    MouseMove {
        to: Point,
    },
    Drag {
        from: Option<Point>,
        to: Point,
    },
    /// Press the left button and keep it down.
    MouseDown {
        at: Option<Point>,
    },
    /// Release the left button.
    MouseUp {
        at: Option<Point>,
    },
    Scroll {
        direction: ScrollDirection,
        /// Wheel clicks, 1 to 50.
        amount: u32,
        at: Option<Point>,
        modifiers: Option<String>,
    },
    Type {
        text: String,
    },
    /// Press one or more chords, separated by spaces.
    Key {
        keys: String,
    },
    HoldKey {
        keys: String,
        /// At most 10.
        seconds: f64,
    },
    CursorPosition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

/// What an action returns.
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    Done,
    Image(Image),
    /// The pointer, or `None` if it is on a display we don't control.
    Position(Option<Point>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Why an action failed, worded for the model to act on.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("control of this computer is paused by the user; ask them to resume it, then take a new screenshot")]
    Paused,
    #[error("the user moved the mouse, so agent control was paused; ask them to resume it, then take a new screenshot")]
    Takeover,
    #[error("coordinate ({x}, {y}) is outside the screenshot ({width}x{height})")]
    OutOfBounds { x: i32, y: i32, width: u32, height: u32 },
    #[error("{0}")]
    InvalidArgument(String),
    #[error("refused: {0}")]
    Refused(String),
    #[error("screen capture failed: {0}")]
    Capture(String),
    #[error("input failed: {0}")]
    Input(String),
}

impl Error {
    pub(crate) fn capture(e: impl std::fmt::Display) -> Self {
        Error::Capture(e.to_string())
    }
}

const MAX_CLICKS: u32 = 3;
const MAX_SCROLL: u32 = 50;
const MAX_HOLD_SECS: f64 = 10.0;

impl Action {
    /// Name for the audit log.
    pub fn name(&self) -> &'static str {
        match self {
            Action::Screenshot => "screenshot",
            Action::Zoom { .. } => "zoom",
            Action::Click { count: 2, .. } => "double_click",
            Action::Click { count: 3, .. } => "triple_click",
            Action::Click { button: Button::Left, .. } => "left_click",
            Action::Click { button: Button::Middle, .. } => "middle_click",
            Action::Click { button: Button::Right, .. } => "right_click",
            Action::MouseMove { .. } => "mouse_move",
            Action::Drag { .. } => "left_click_drag",
            Action::MouseDown { .. } => "left_mouse_down",
            Action::MouseUp { .. } => "left_mouse_up",
            Action::Scroll { .. } => "scroll",
            Action::Type { .. } => "type",
            Action::Key { .. } => "key",
            Action::HoldKey { .. } => "hold_key",
            Action::CursorPosition => "cursor_position",
        }
    }

    /// Human-readable detail for the audit log. Typed text is left out, as it
    /// may be private.
    pub fn detail(&self) -> String {
        match self {
            Action::Screenshot | Action::CursorPosition => String::new(),
            Action::Zoom { region } => format!("{region:?}"),
            Action::Click { at, modifiers, .. } => with_modifiers(place(*at), modifiers),
            Action::MouseMove { to } => place(Some(*to)),
            Action::Drag { from, to } => format!("{} to {}", place(*from), place(Some(*to))),
            Action::MouseDown { at } | Action::MouseUp { at } => place(*at),
            Action::Scroll { direction, amount, at, modifiers } => {
                let direction = format!("{direction:?}").to_lowercase();
                with_modifiers(format!("{direction} x{amount} {}", place(*at)), modifiers)
            }
            Action::Type { text } => format!("{} chars", text.chars().count()),
            Action::Key { keys } => keys.clone(),
            Action::HoldKey { keys, seconds } => format!("{keys} for {seconds}s"),
        }
    }

    /// Check the limits given on each action.
    pub(crate) fn check_limits(&self) -> Result<(), Error> {
        let problem = match self {
            Action::Click { count, .. } if !(1..=MAX_CLICKS).contains(count) => {
                format!("the click count must be 1-{MAX_CLICKS}")
            }
            Action::Scroll { amount, .. } if !(1..=MAX_SCROLL).contains(amount) => {
                format!("scroll_amount must be 1-{MAX_SCROLL}")
            }
            Action::HoldKey { seconds, .. } if !(0.0..=MAX_HOLD_SECS).contains(seconds) => {
                format!("duration must be 0-{MAX_HOLD_SECS} seconds")
            }
            _ => return Ok(()),
        };
        Err(Error::InvalidArgument(problem))
    }
}

fn place(at: Option<Point>) -> String {
    match at {
        Some([x, y]) => format!("({x}, {y})"),
        None => "at pointer".to_string(),
    }
}

fn with_modifiers(detail: String, modifiers: &Option<String>) -> String {
    match modifiers.as_deref().map(str::trim) {
        None | Some("") => detail,
        Some(m) => format!("{detail} holding {m}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(button: Button, count: u32) -> Action {
        Action::Click { button, count, at: Some([3, 4]), modifiers: Some("shift".into()) }
    }

    fn scroll(amount: u32) -> Action {
        Action::Scroll { direction: ScrollDirection::Up, amount, at: None, modifiers: None }
    }

    #[test]
    fn describes_actions_for_the_log() {
        let describe = |a: Action| (a.name(), a.detail());
        assert_eq!(describe(click(Button::Right, 1)), ("right_click", "(3, 4) holding shift".into()));
        assert_eq!(describe(click(Button::Left, 2)).0, "double_click");
        assert_eq!(describe(scroll(3)), ("scroll", "up x3 at pointer".into()));
        assert_eq!(describe(Action::Drag { from: None, to: [1, 2] }).1, "at pointer to (1, 2)");
        // The text itself stays out of the log.
        assert_eq!(describe(Action::Type { text: "pässword".into() }), ("type", "8 chars".into()));
    }

    #[test]
    fn checks_limits() {
        let hold = |seconds| Action::HoldKey { keys: "shift".into(), seconds };
        for ok in [click(Button::Left, 3), scroll(1), scroll(50), hold(0.0), hold(10.0)] {
            assert_eq!(ok.check_limits(), Ok(()), "{ok:?}");
        }
        for bad in [click(Button::Left, 0), click(Button::Left, 4), scroll(0), scroll(51), hold(-1.0), hold(f64::NAN)] {
            assert!(matches!(bad.check_limits(), Err(Error::InvalidArgument(_))), "{bad:?}");
        }
    }
}
