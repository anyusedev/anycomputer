//! How actions appear in the audit log.

use anycomputer_protocol::v1::perform_request::Action;
use anycomputer_protocol::v1::{Button, Point, Region};
use enigo::Key;

use crate::keys;

/// The name of an action, after Claude's computer-use tool.
pub fn name(action: &Action) -> &'static str {
    match action {
        Action::Screenshot(_) => "screenshot",
        Action::Zoom(_) => "zoom",
        Action::Click(click) => match (click.count, click.button()) {
            (2, _) => "double_click",
            (3, _) => "triple_click",
            (_, Button::Left) => "left_click",
            (_, Button::Middle) => "middle_click",
            (_, Button::Right) => "right_click",
            (_, Button::Unspecified) => "click",
        },
        Action::MouseMove(_) => "mouse_move",
        Action::LeftDrag(_) => "left_click_drag",
        Action::LeftMouseDown(_) => "left_mouse_down",
        Action::LeftMouseUp(_) => "left_mouse_up",
        Action::Scroll(_) => "scroll",
        Action::TypeText(_) => "type",
        Action::PressKeys(_) => "key",
        Action::HoldKeys(_) => "hold_key",
        Action::GetCursorPosition(_) => "cursor_position",
        Action::GetInfo(_) => "info",
    }
}

/// What a person wants to know about an action. Typed text is left out, as it
/// may be private.
pub fn detail(action: &Action) -> String {
    match action {
        Action::Screenshot(_) | Action::GetCursorPosition(_) | Action::GetInfo(_) => String::new(),
        Action::Zoom(zoom) => match zoom.region {
            Some(Region { left, top, right, bottom }) => format!("{:?}", [left, top, right, bottom]),
            None => String::new(),
        },
        Action::Click(click) => with_modifiers(place(click.at), &click.modifiers),
        Action::MouseMove(mouse_move) => place(mouse_move.to),
        Action::LeftDrag(drag) => format!("{} to {}", place(drag.from), place(drag.to)),
        Action::LeftMouseDown(down) => place(down.at),
        Action::LeftMouseUp(up) => place(up.at),
        Action::Scroll(scroll) => {
            let direction = format!("{:?}", scroll.direction()).to_lowercase();
            with_modifiers(format!("{direction} x{} {}", scroll.amount, place(scroll.at)), &scroll.modifiers)
        }
        Action::TypeText(typing) => format!("{} chars", typing.text.chars().count()),
        Action::PressKeys(press) => private_keys(&press.keys),
        Action::HoldKeys(hold) => format!("{} for {}s", private_keys(&hold.keys), hold.seconds),
    }
}

/// Where an action happens, if it says so.
pub fn target(action: &Action) -> Option<Point> {
    match action {
        Action::Click(click) => click.at,
        Action::MouseMove(mouse_move) => mouse_move.to,
        Action::LeftDrag(drag) => drag.to,
        Action::LeftMouseDown(down) => down.at,
        Action::LeftMouseUp(up) => up.at,
        Action::Scroll(scroll) => scroll.at,
        _ => None,
    }
}

/// Whether an action clicks or types, so that it may change something.
pub fn uses_input(action: &Action) -> bool {
    match action {
        Action::Click(_)
        | Action::LeftDrag(_)
        | Action::LeftMouseDown(_)
        | Action::LeftMouseUp(_)
        | Action::TypeText(_)
        | Action::PressKeys(_)
        | Action::HoldKeys(_) => true,
        Action::Screenshot(_)
        | Action::Zoom(_)
        | Action::MouseMove(_)
        | Action::Scroll(_)
        | Action::GetCursorPosition(_)
        | Action::GetInfo(_) => false,
    }
}

/// Keys, without the ones that write something: an agent can also type a
/// password key by key. Shortcuts such as "ctrl+s" stay.
fn private_keys(sequence: &str) -> String {
    let mut shown: Vec<String> = vec![];
    let mut hidden = 0;
    for chord in sequence.split_whitespace() {
        let writes = match keys::parse_chord(chord) {
            Ok(chord) => {
                let shortcut = chord.keys.iter().any(|k| matches!(k, Key::Control | Key::Alt | Key::Meta));
                !shortcut && chord.keys.iter().any(|k| matches!(k, Key::Unicode(_) | Key::Space))
            }
            // Not a key. It may be text that was meant for another tool.
            Err(_) => true,
        };
        if writes {
            hidden += 1;
        } else {
            shown.push(chord.into());
        }
    }
    match hidden {
        0 => {}
        1 => shown.push("1 other key".into()),
        n => shown.push(format!("{n} other keys")),
    }
    shown.join(" ")
}

fn place(at: Option<Point>) -> String {
    match at {
        Some(Point { x, y }) => format!("({x}, {y})"),
        None => "at pointer".to_string(),
    }
}

fn with_modifiers(detail: String, modifiers: &str) -> String {
    match modifiers.trim() {
        "" => detail,
        m => format!("{detail} holding {m}"),
    }
}

#[cfg(test)]
mod tests {
    use anycomputer_protocol::v1::{Click, LeftDrag, PressKeys, Scroll, ScrollDirection, TypeText};

    use super::*;

    fn click(button: Button, count: u32) -> Action {
        let at = Some(Point { x: 3, y: 4 });
        Action::Click(Click { button: button.into(), count, at, modifiers: "shift".into() })
    }

    #[test]
    fn describes_actions() {
        let describe = |a: Action| (name(&a), detail(&a));
        assert_eq!(describe(click(Button::Right, 1)), ("right_click", "(3, 4) holding shift".into()));
        assert_eq!(describe(click(Button::Left, 2)).0, "double_click");
        let scroll = Scroll { direction: ScrollDirection::Up.into(), amount: 3, ..Default::default() };
        assert_eq!(describe(Action::Scroll(scroll)), ("scroll", "up x3 at pointer".into()));
        let drag = LeftDrag { from: None, to: Some(Point { x: 1, y: 2 }) };
        assert_eq!(describe(Action::LeftDrag(drag)).1, "at pointer to (1, 2)");
        // The text itself stays out of the log.
        assert_eq!(describe(Action::TypeText(TypeText { text: "pässword".into() })), ("type", "8 chars".into()));
        let press = |keys: &str| detail(&Action::PressKeys(PressKeys { keys: keys.into() }));
        assert_eq!(press("ctrl+s Return shift+Tab"), "ctrl+s Return shift+Tab");
        assert_eq!(press("s 3 shift+c space Return"), "Return 4 other keys");
        assert_eq!(press("hunter2"), "1 other key");
    }
}
