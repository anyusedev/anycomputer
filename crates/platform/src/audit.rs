//! How actions appear in the audit log.

use anycomputer_protocol::v1::perform_request::Action;
use anycomputer_protocol::v1::{Button, InWindow, Point, Region, click_element};
use enigo::Key;

use crate::{Error, keys};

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
        Action::OpenApp(_) => "open_app",
        Action::ListWindows(_) => "list_windows",
        Action::InWindow(InWindow { action, .. }) => match action {
            Some(action) => name(&action.clone().into()),
            None => "unknown",
        },
        Action::FindElements(_) => "find",
        Action::ClickElement(_) => "click_on",
    }
}

/// What a person wants to know about an action. What it types is left out, as
/// it may be private.
pub fn detail(action: &Action) -> String {
    match action {
        Action::Screenshot(_) | Action::GetCursorPosition(_) | Action::GetInfo(_) | Action::ListWindows(_) => {
            String::new()
        }
        // Without the text, which may be private.
        Action::FindElements(_) => String::new(),
        Action::ClickElement(click) => match &click.element {
            Some(click_element::Element::Name(name)) => name.chars().take(100).collect(),
            Some(click_element::Element::Id(id)) => format!("element {id}"),
            None => String::new(),
        },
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
        Action::OpenApp(open) => open.name.chars().take(100).collect(),
        Action::InWindow(InWindow { window, action }) => {
            let detail = action.as_ref().map(|action| detail(&action.clone().into())).unwrap_or_default();
            format!("{detail} in window {window}, in the background").trim_start().into()
        }
        Action::HoldKeys(hold) => format!("{} for {}s", private_keys(&hold.keys), hold.seconds),
    }
}

/// Why an action failed or was blocked, for a person: agents are told what to ask
/// them for instead. Only the agent is told which key was wrong, as that may be
/// text that it meant to type.
pub fn failure(error: &Error) -> String {
    match error {
        Error::InvalidArgument(_) => "something in the action is missing or wrong".into(),
        Error::Paused => "agents were paused".into(),
        Error::Takeover => "you had moved the mouse".into(),
        Error::Refused(why) => why.clone(),
        error => error.to_string(),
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
                // On a Mac, Option with a letter types another character.
                let alt_types = cfg!(target_os = "macos");
                let shortcut =
                    chord.keys.iter().any(|k| matches!(k, Key::Control | Key::Meta) || (*k == Key::Alt && !alt_types));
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
    let hidden = match hidden {
        0 => return shown.join(" "),
        1 => "1 other key".to_string(),
        n => format!("{n} other keys"),
    };
    if shown.is_empty() { hidden } else { format!("{} and {hidden}", shown.join(" ")) }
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
    use anycomputer_protocol::v1::{Click, HoldKeys, LeftDrag, PressKeys, Scroll, ScrollDirection, TypeText};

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
    }

    /// Keys can spell a password too.
    #[test]
    fn hides_keys_that_write() {
        let press = |keys: &str| detail(&Action::PressKeys(PressKeys { keys: keys.into() }));
        assert_eq!(press("ctrl+s Return shift+Tab alt+F4"), "ctrl+s Return shift+Tab alt+F4");
        assert_eq!(press("s 3 shift+c space plus Return"), "Return and 5 other keys");
        assert_eq!(press("x"), "1 other key");
        assert_eq!(press("alt+s"), if cfg!(target_os = "macos") { "1 other key" } else { "alt+s" });
        assert_eq!(press("hunter2 ctrl+hunter2"), "2 other keys", "not keys, but maybe text");
        let hold = HoldKeys { keys: "q".into(), seconds: 0.5 };
        assert_eq!(detail(&Action::HoldKeys(hold)), "1 other key for 0.5s");

        let error = keys::parse_sequence("hunter2").unwrap_err();
        assert!(error.to_string().contains("hunter2"), "the agent is told");
        assert!(!failure(&error).contains("hunter2"));
        assert_eq!(failure(&Error::Refused("why".into())), "why");
    }

    #[test]
    fn does_not_tell_a_person_to_ask_the_user() {
        for error in [Error::Paused, Error::Takeover] {
            assert!(error.to_string().contains("ask them"));
            assert!(!failure(&error).contains("ask"), "{}", failure(&error));
        }
    }
}
