//! How actions appear in the audit log.

use anycomputer_protocol::v1::perform_request::Action;
use anycomputer_protocol::v1::{Button, Point, Region};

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
        Action::PressKeys(press) => press.keys.clone(),
        Action::HoldKeys(hold) => format!("{} for {}s", hold.keys, hold.seconds),
    }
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
    use anycomputer_protocol::v1::{Click, LeftDrag, Scroll, ScrollDirection, TypeText};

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
}
