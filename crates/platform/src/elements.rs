//! The elements of a window, such as its buttons, by their names.

use std::collections::VecDeque;
use std::sync::Mutex;

use anycomputer_protocol::v1::{self, Point};

use crate::Error;
use crate::os::{Current, Os};
use crate::screen::ScreenMap;

/// How many to tell the agent about at once.
const MAX_LISTED: usize = 120;
/// How many to remember, so that one call doesn't end the ids of the one before.
const MAX_REMEMBERED: usize = 1000;
/// How many to name in an error.
const MAX_CHOICES: usize = 20;

/// Kinds that only show something. A name means something else first if both fit.
const PASSIVE: &[&str] = &["text", "image", "row"];

/// A rectangle in global logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Frame {
    pub fn middle(&self) -> (i32, i32) {
        ((self.x + self.width / 2.0).floor() as i32, (self.y + self.height / 2.0).floor() as i32)
    }

    fn holds(&self, (x, y): (i32, i32)) -> bool {
        let (x, y) = (f64::from(x), f64::from(y));
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
}

/// An element, and what the system needs to find it again.
#[derive(Debug, Clone)]
pub struct Found<H> {
    pub kind: &'static str,
    pub name: String,
    pub value: String,
    pub frame: Option<Frame>,
    pub disabled: bool,
    pub handle: H,
}

/// What is in a window, or in the menus of its app.
pub struct Contents<H> {
    pub window: v1::Window,
    /// The part of the screen where elements can be in view.
    pub frame: Option<Frame>,
    pub elements: Vec<Found<H>>,
    /// There was too much to look at all of it.
    pub cut_short: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Part {
    Window,
    Menus,
}

/// How an element was pressed.
#[derive(Debug, PartialEq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum Pressed {
    /// Its app did it. The pointer hasn't moved.
    ByApp,
    /// The app can't do that, so it takes a click here, in logical coordinates.
    NeedsClick((i32, i32)),
}

type Handle = <Current as Os>::Element;

/// Finds elements, and remembers them, for clicks by id.
#[derive(Default)]
pub struct Elements {
    latest: Mutex<Latest<Handle>>,
}

struct Latest<H> {
    /// The id of the last element in `found`. Ids are never used again, so that
    /// an old one can't mean another element.
    last_id: u32,
    found: VecDeque<Found<H>>,
}

impl<H> Default for Latest<H> {
    fn default() -> Self {
        Self { last_id: 0, found: VecDeque::new() }
    }
}

impl<H: Clone> Latest<H> {
    /// Returns the id of the first.
    fn keep(&mut self, found: &[Found<H>]) -> u32 {
        let first = self.last_id + 1;
        self.last_id += found.len() as u32;
        self.found.extend(found.iter().cloned());
        self.found.drain(..self.found.len().saturating_sub(MAX_REMEMBERED));
        first
    }

    fn get(&self, id: u32) -> Option<Found<H>> {
        let from_end = self.last_id.checked_sub(id)? as usize;
        Some(self.found[self.found.len().checked_sub(from_end + 1)?].clone())
    }
}

impl Elements {
    /// Blocks while the app answers.
    pub fn find(&self, window: u32, text: &str, map: &ScreenMap) -> Result<v1::Elements, Error> {
        let mut contents = Current::elements(window, Part::Window)?;
        let in_view = |contents: &Contents<Handle>, e: &Found<Handle>| visible_at(e, contents.frame).is_some();
        let text = simple(text);
        let mut found: Vec<_>;
        if text.is_empty() {
            let all = std::mem::take(&mut contents.elements);
            found = all.into_iter().filter(|e| in_view(&contents, e)).collect();
        } else {
            found = std::mem::take(&mut contents.elements);
            found.retain(|e| fits(e, &text));
            if found.is_empty() {
                let menus = Current::elements(window, Part::Menus)?;
                contents.cut_short |= menus.cut_short;
                found = menus.elements;
                found.retain(|e| fits(e, &text));
            }
        }
        let more = contents.cut_short || found.len() > MAX_LISTED;
        found.truncate(MAX_LISTED);
        let elements = self.remember(&found, contents.frame, map);
        Ok(v1::Elements { window: Some(contents.window), elements, more })
    }

    fn remember(&self, found: &[Found<Handle>], frame: Option<Frame>, map: &ScreenMap) -> Vec<v1::Element> {
        let first = self.latest.lock().unwrap().keep(found);
        (first..).zip(found).map(|(id, e)| describe(id, e, frame, map)).collect()
    }

    /// The element with that id or, without an id, the only one of that name.
    /// Blocks while the app answers.
    pub fn pick(&self, element: &v1::click_element::Element, window: u32, map: &ScreenMap) -> Result<Target, Error> {
        let name = match element {
            v1::click_element::Element::Id(id) => {
                let found = self.latest.lock().unwrap().get(*id);
                let found = found.ok_or_else(|| {
                    Error::InvalidArgument(format!("there is no element {id} any more; find the elements again"))
                })?;
                let described = describe(*id, &found, None, map);
                return Ok(Target { handle: found.handle, element: described });
            }
            v1::click_element::Element::Name(name) => name,
        };
        let wanted = simple(name);
        if wanted.is_empty() {
            return Err(Error::InvalidArgument("the name of the element is missing".into()));
        }
        let contents = Current::elements(window, Part::Window)?;
        let (mut named, mut close) = by_name(contents.elements, &wanted);
        let mut cut_short = contents.cut_short;
        if named.is_empty() {
            let menus = Current::elements(window, Part::Menus)?;
            cut_short |= menus.cut_short;
            let (in_menus, close_in_menus) = by_name(menus.elements, &wanted);
            named = in_menus;
            close.extend(close_in_menus);
        }
        if named.len() == 1 {
            let described = self.remember(&named, contents.frame, map).remove(0);
            return Ok(Target { handle: named.remove(0).handle, element: described });
        }
        let none = named.is_empty();
        let mut choices = if none { close } else { named };
        choices.truncate(MAX_CHOICES);
        let choices: Vec<_> = self.remember(&choices, contents.frame, map).iter().map(|e| e.to_string()).collect();
        Err(Error::InvalidArgument(match (none, choices.is_empty()) {
            (false, _) => {
                format!("more than one element is called {name:?}, so click one by its id:\n{}", choices.join("\n"))
            }
            (true, false) => format!("no element is called {name:?}; close to it are:\n{}", choices.join("\n")),
            (true, true) if cut_short => {
                format!("found no element called {name:?}, but the window has too many to look at all")
            }
            (true, true) => {
                format!("no element is called {name:?}; the app may not describe what it shows, so take a screenshot")
            }
        }))
    }
}

pub struct Target {
    pub handle: Handle,
    pub element: v1::Element,
}

fn describe<H>(id: u32, e: &Found<H>, frame: Option<Frame>, map: &ScreenMap) -> v1::Element {
    let at = visible_at(e, frame).and_then(|(x, y)| map.locate(x, y)).map(|(x, y)| Point { x, y });
    v1::Element {
        id,
        kind: e.kind.into(),
        name: crate::local::one_line(&e.name),
        value: crate::local::one_line(&e.value),
        at,
        disabled: e.disabled,
    }
}

/// The middle of the element, unless it is scrolled out of the window.
fn visible_at<H>(e: &Found<H>, window: Option<Frame>) -> Option<(i32, i32)> {
    let frame = e.frame.filter(|f| f.width >= 1.0 && f.height >= 1.0)?;
    Some(frame.middle()).filter(|middle| window.is_none_or(|window| window.holds(*middle)))
}

fn fits<H>(e: &Found<H>, text: &str) -> bool {
    e.kind == text || simple(&e.name).contains(text) || simple(&e.value).contains(text)
}

/// Elements of exactly that name, and those that have it in their name. Something
/// to press goes before something that only shows the name, such as its label.
fn by_name<H: Clone>(elements: Vec<Found<H>>, wanted: &str) -> (Vec<Found<H>>, Vec<Found<H>>) {
    let (named, others): (Vec<_>, Vec<_>) = elements.into_iter().partition(|e| simple(&e.name) == wanted);
    let active: Vec<_> = named.iter().filter(|e| !PASSIVE.contains(&e.kind)).cloned().collect();
    let close = others.into_iter().filter(|e| simple(&e.name).contains(wanted)).collect();
    (if active.is_empty() { named } else { active }, close)
}

/// A name without what people leave out when they say it.
fn simple(name: &str) -> String {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let short = name.trim_end_matches(['…', '.', ':']);
    if short.is_empty() { name } else { short.trim_end().into() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::ScreenshotBounds;

    fn element(kind: &'static str, name: &str) -> Found<()> {
        let frame = Some(Frame { x: 10.0, y: 20.0, width: 30.0, height: 10.0 });
        Found { kind, name: name.into(), value: String::new(), frame, disabled: false, handle: () }
    }

    fn names(elements: &[Found<()>]) -> Vec<(&str, &str)> {
        elements.iter().map(|e| (e.kind, e.name.as_str())).collect()
    }

    #[test]
    fn picks_by_the_whole_name() {
        let window = || {
            vec![
                element("text", "Save"),
                element("button", "Save"),
                element("button", "Save All"),
                element("button", "+"),
            ]
        };
        let (named, close) = by_name(window(), &simple("save"));
        assert_eq!(names(&named), [("button", "Save")]);
        assert_eq!(names(&close), [("button", "Save All")]);
        // Never something that only has the name in it: "Delete" isn't "Delete All".
        let (named, close) = by_name(window(), &simple("all"));
        assert!(named.is_empty());
        assert_eq!(names(&close), [("button", "Save All")]);
        assert_eq!(names(&by_name(window(), &simple("+")).0), [("button", "+")]);
        assert_eq!(names(&by_name(vec![element("menu item", "Save As…")], &simple("Save as")).0).len(), 1);
        // A label alone can be clicked too.
        assert_eq!(names(&by_name(vec![element("text", "Save")], "save").0), [("text", "Save")]);
    }

    #[test]
    fn remembers_elements_by_ids_that_are_never_used_again() {
        let mut latest = Latest::default();
        assert!(latest.get(0).is_none() && latest.get(1).is_none());
        assert_eq!(latest.keep(&[element("button", "a"), element("button", "b")]), 1);
        assert_eq!(latest.keep(&[]), 3);
        assert_eq!(latest.keep(&[element("button", "c")]), 3);
        let name = |latest: &Latest<()>, id| latest.get(id).map(|e| e.name);
        for (id, known) in [(0, None), (1, Some("a")), (2, Some("b")), (3, Some("c")), (4, None)] {
            assert_eq!(name(&latest, id).as_deref(), known);
        }
        latest.keep(&vec![element("row", "x"); MAX_REMEMBERED - 1]);
        assert_eq!(name(&latest, 2), None);
        assert_eq!(name(&latest, 3).as_deref(), Some("c"));
    }

    #[test]
    fn simplifies_names() {
        for (name, short) in
            [(" Save\n As… ", "save as"), ("Open...", "open"), ("…", "…"), (".", "."), ("Name:", "name")]
        {
            assert_eq!(simple(name), short);
        }
    }

    #[test]
    fn finds_by_name_value_and_kind() {
        let field = Found { value: "Hello".into(), ..element("text field", "Greeting") };
        assert!(fits(&field, "greet") && fits(&field, "hell") && fits(&field, "text field"));
        assert!(!fits(&field, "text") && !fits(&field, "bye"));
    }

    #[test]
    fn describes_elements() {
        let map = ScreenMap::new((0, 0), (100, 100), (100, 100), ScreenshotBounds::default());
        let window = |width| Some(Frame { x: 0.0, y: 0.0, width, height: 100.0 });
        let field = Found { value: "a \"b\"\n".into(), disabled: true, ..element("text field", "Name") };
        let seen = describe(7, &field, window(100.0), &map);
        assert_eq!(seen.to_string(), r#"7 text field "Name" = "a \"b\"" at [25, 25] (disabled)"#);
        // Scrolled out of the window.
        assert_eq!(describe(7, &field, window(20.0), &map).at, None);
    }
}
