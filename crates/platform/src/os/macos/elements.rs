//! What apps tell assistive software about their windows (`AXUIElement`).
//! It needs the same permission as the mouse and keyboard.
//!
//! Every question is a message to the app, which answers on its main thread.
//! So there are limits on how long to wait, and on how much to ask.

use std::collections::HashSet;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use objc2_application_services::{AXCopyMultipleAttributeOptions, AXError, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFNumber, CFRetained, CFString, CFType, CGPoint, CGSize, ConcreteType, Type,
};

use super::window_list::{self, Window};
use crate::Error;
use crate::elements::{Contents, Found, Frame, Part, Pressed};
use crate::os::OpenWindow;

/// How long an app may take to answer one question.
const ANSWER: f32 = 1.0;
/// How long to look at one window.
const LOOK: Duration = Duration::from_secs(4);
const MAX_ELEMENTS: usize = 4000;
const MAX_DEPTH: usize = 60;
/// How long an app may take to describe a web page after it was asked to start.
const WAKE: Duration = Duration::from_secs(3);

/// An element, for later use. Apps answer for it, or say that it is gone.
#[derive(Clone)]
pub struct Handle {
    pub(super) element: CFRetained<AXUIElement>,
    pub(super) pid: i32,
    /// Its own name when it was found, if it has one.
    name: String,
}

// SAFETY: an immutable reference to an element of another process, and the
// functions that take it only send messages to that process.
unsafe impl Send for Handle {}
// SAFETY: as above.
unsafe impl Sync for Handle {}

impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Handle(pid {})", self.pid)
    }
}

pub(super) fn elements(id: u32, part: Part) -> Result<Contents<Handle>, Error> {
    let mut windows = window_list::windows();
    let found = if id == 0 { windows.next() } else { windows.find(|window| window.id == id) };
    let window = found.ok_or_else(|| {
        let missing = if id == 0 { "there is no window in front".into() } else { format!("there is no window {id}") };
        Error::InvalidArgument(format!("{missing}; take a screenshot to see what is there"))
    })?;
    refuse_own(window.pid)?;
    let app = application(window.pid);
    wake(&app, window.pid);

    let frame = window.frame.filter(|_| part == Part::Window);
    let root = match part {
        Part::Window => ax_window(&app, &window, id == 0).ok_or_else(|| {
            Error::InvalidArgument(format!("{:?} doesn't describe this window; take a screenshot instead", window.app))
        })?,
        Part::Menus => match get::<AXUIElement>(&app, "AXMenuBar") {
            Some(menus) => menus,
            None => return Ok(Contents { window: window.into(), frame, elements: vec![], cut_short: false }),
        },
    };
    let mut walk = Walk { pid: window.pid, start: Instant::now(), seen: 0, cut_short: false, elements: vec![] };
    walk.visit(&root, 0, None);
    Ok(Contents { window: window.into(), frame, elements: walk.elements, cut_short: walk.cut_short })
}

/// Agents may not use this app's own window, or read its token there.
fn refuse_own(pid: i32) -> Result<(), Error> {
    if u32::try_from(pid) == Ok(std::process::id()) {
        return Err(Error::Refused("agents can't use the anycomputer window; switch to another app".into()));
    }
    Ok(())
}

fn application(pid: i32) -> CFRetained<AXUIElement> {
    // SAFETY: no preconditions; for an unknown process, later questions fail.
    // Set for the system-wide element, the time limit is that of all others.
    unsafe {
        AXUIElement::new_system_wide().set_messaging_timeout(ANSWER);
        AXUIElement::new_application(pid)
    }
}

/// The element of a window. The two systems don't share ids, so compare places.
fn ax_window(app: &AXUIElement, window: &Window, in_front: bool) -> Option<CFRetained<AXUIElement>> {
    let windows = list(get::<CFArray>(app, "AXWindows"));
    let same_place = |element: &CFRetained<AXUIElement>| {
        let (Some(a), Some(b)) = (frame(element), window.frame) else { return false };
        [(a.x, b.x), (a.y, b.y), (a.width, b.width), (a.height, b.height)].iter().all(|(a, b)| (a - b).abs() <= 2.0)
    };
    let mut same: Vec<_> = windows.into_iter().filter(same_place).collect();
    let titled = same.iter().position(|e| text(e, "AXTitle") == window.title).unwrap_or(0);
    if !same.is_empty() {
        return Some(same.swap_remove(titled));
    }
    // A sheet is a window of its own only for the window server.
    if in_front { get(app, "AXFocusedWindow").or_else(|| get(app, "AXMainWindow")) } else { None }
}

/// Chrome, and apps built on it, describe web pages only when asked to.
fn wake(app: &AXUIElement, pid: i32) {
    static AWAKE: Mutex<Option<HashSet<i32>>> = Mutex::new(None);
    if !AWAKE.lock().unwrap().get_or_insert_default().insert(pid) || !is_chromium(pid) {
        return;
    }
    // Electron's own switch, and then that of Chrome.
    if !set_true(app, "AXManualAccessibility") {
        set_true(app, "AXEnhancedUserInterface");
    }
    let start = Instant::now();
    while start.elapsed() < WAKE {
        std::thread::sleep(Duration::from_millis(200));
        let window = get::<AXUIElement>(app, "AXFocusedWindow");
        if window.is_some_and(|window| has_page(&window, 0)) {
            return;
        }
    }
}

/// Whether there is a web page with something in it.
fn has_page(element: &AXUIElement, depth: usize) -> bool {
    let children = list(get::<CFArray>(element, "AXChildren"));
    if text(element, "AXRole") == "AXWebArea" {
        return !children.is_empty();
    }
    depth < 25 && children.iter().any(|child| has_page(child, depth + 1))
}

/// Whether the app has Chrome's processes for web pages in it.
fn is_chromium(pid: i32) -> bool {
    let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is as long as it says.
    let length = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    let Ok(length) = usize::try_from(length) else { return false };
    let path = PathBuf::from(String::from_utf8_lossy(&path[..length]).into_owned());
    let Some(contents) = path.parent().and_then(Path::parent) else { return false };
    let entries = |folder: PathBuf| {
        std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path()).collect::<Vec<_>>()
    };
    let renderer = |path: &PathBuf| path.to_string_lossy().ends_with("(Renderer).app");
    let frameworks = entries(contents.join("Frameworks"));
    frameworks.iter().any(|path| renderer(path) || entries(path.join("Helpers")).iter().any(renderer))
}

struct Walk {
    pid: i32,
    start: Instant,
    seen: usize,
    cut_short: bool,
    elements: Vec<Found<Handle>>,
}

impl Walk {
    /// Add the element and what is in it. Inside something that can be used,
    /// such as a button, texts only add to `label`.
    fn visit(&mut self, element: &CFRetained<AXUIElement>, depth: usize, label: Option<&mut Vec<String>>) {
        self.seen += 1;
        if depth > MAX_DEPTH || self.seen > MAX_ELEMENTS || self.start.elapsed() > LOOK {
            self.cut_short = true;
            return;
        }
        let Some(about) = About::ask(element) else { return };
        let Some(kind) = about.kind() else {
            return self.visit_all(&about.children, depth, label);
        };
        let passive = matches!(kind, "text" | "image");
        if let Some(label) = label
            && passive
        {
            label.extend(Some(about.name).filter(|name| !name.is_empty()));
            return;
        }
        if passive && about.name.is_empty() {
            return self.visit_all(&about.children, depth, None);
        }
        let place = self.elements.len();
        let handle = Handle { element: element.clone(), pid: self.pid, name: about.name.clone() };
        self.elements.push(Found {
            kind,
            name: about.name,
            value: about.value,
            frame: about.frame,
            disabled: about.disabled,
            handle,
        });
        let mut texts = vec![];
        self.visit_all(&about.children, depth, (!passive).then_some(&mut texts));
        let found = &mut self.elements[place];
        if found.name.is_empty() {
            found.name = texts.join(" ");
        }
        if found.name.is_empty() && kind != "row" {
            let label = get::<AXUIElement>(element, "AXTitleUIElement");
            found.name = label.and_then(|label| About::ask(&label)).map(|label| label.name).unwrap_or_default();
        }
        if found.name.is_empty() && kind == "row" {
            self.elements.remove(place);
        }
    }

    fn visit_all(&mut self, children: &[CFRetained<AXUIElement>], depth: usize, mut label: Option<&mut Vec<String>>) {
        for child in children {
            self.visit(child, depth + 1, label.as_deref_mut());
        }
    }
}

/// What an element says about itself.
struct About {
    role: String,
    subrole: String,
    name: String,
    value: String,
    frame: Option<Frame>,
    disabled: bool,
    children: Vec<CFRetained<AXUIElement>>,
}

const ATTRIBUTES: [&str; 11] = [
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXPlaceholderValue",
    "AXValue",
    "AXPosition",
    "AXSize",
    "AXEnabled",
    "AXChildren",
    "AXVisibleRows",
];

impl About {
    /// Nothing if the element is gone, or its app doesn't answer.
    fn ask(element: &AXUIElement) -> Option<Self> {
        let names = ATTRIBUTES.map(CFString::from_static_str);
        let names = CFArray::from_retained_objects(&names);
        let mut values: *const CFArray = ptr::null();
        // SAFETY: the names are strings, and `values` is valid for writes.
        let result = unsafe {
            element.copy_multiple_attribute_values(
                names.as_ref(),
                AXCopyMultipleAttributeOptions::empty(),
                NonNull::from(&mut values),
            )
        };
        // SAFETY: on success, we own the array, which holds objects.
        let values = unsafe { CFRetained::from_raw(NonNull::new(values.cast_mut())?.cast::<CFArray<CFType>>()) };
        if result != AXError::Success {
            return None;
        }
        // Attributes that the element doesn't have are errors, of another type.
        let value = |i: usize| values.get(i);
        let string = |i: usize| value(i).and_then(|v| v.downcast::<CFString>().ok()).map(|s| s.to_string());
        let string = |i: usize| string(i).filter(|s| !s.trim().is_empty());
        let array = |i: usize| list(value(i).and_then(|v| v.downcast::<CFArray>().ok()));

        let (role, subrole) = (string(0).unwrap_or_default(), string(1).unwrap_or_default());
        let mut name = string(2).or_else(|| string(3)).or_else(|| string(4)).unwrap_or_default();
        let mut shown = match value(5) {
            _ if subrole == "AXSecureTextField" => String::new(),
            Some(v) => as_text(&v, &role),
            None => String::new(),
        };
        if role == "AXStaticText" && !shown.is_empty() {
            name = std::mem::take(&mut shown);
        }
        if name.is_empty() {
            name = match subrole.as_str() {
                "AXCloseButton" => "close window",
                "AXMinimizeButton" => "minimize window",
                "AXZoomButton" | "AXFullScreenButton" => "zoom window",
                _ => "",
            }
            .into();
        }
        let enabled = value(8).and_then(|v| v.downcast::<CFBoolean>().ok()).map(|b| b.as_bool());
        // All rows of a long list would take too long.
        let rows = array(10);
        Some(Self {
            frame: make_frame(value(6), value(7)),
            disabled: enabled == Some(false),
            children: if rows.is_empty() { array(9) } else { rows },
            role,
            subrole,
            name,
            value: shown,
        })
    }

    /// What to call it, if it is something to tell agents about.
    fn kind(&self) -> Option<&'static str> {
        Some(match (self.role.as_str(), self.subrole.as_str()) {
            (_, "AXTabButton") => "tab",
            (_, "AXSwitch" | "AXToggle") => "switch",
            (_, "AXSecureTextField") => "password field",
            ("AXButton", _) => "button",
            ("AXLink", _) => "link",
            ("AXCheckBox", _) => "checkbox",
            ("AXRadioButton", _) => "radio button",
            ("AXPopUpButton" | "AXMenuButton", _) => "menu button",
            ("AXMenuItem", _) => "menu item",
            ("AXMenuBarItem", _) => "menu",
            ("AXTextField" | "AXTextArea" | "AXSearchField", _) => "text field",
            ("AXComboBox", _) => "combo box",
            ("AXSlider", _) => "slider",
            ("AXIncrementor", _) => "stepper",
            ("AXDisclosureTriangle", _) => "disclosure triangle",
            ("AXColorWell", _) => "color well",
            ("AXRow", _) => "row",
            ("AXStaticText", _) => "text",
            ("AXImage", _) => "image",
            _ => return None,
        })
    }
}

fn as_text(value: &CFType, role: &str) -> String {
    if let Some(text) = value.downcast_ref::<CFString>() {
        return text.to_string();
    }
    let number = match value.downcast_ref::<CFBoolean>() {
        Some(value) => Some(f64::from(value.as_bool())),
        None => value.downcast_ref::<CFNumber>().and_then(|n| n.as_f64()),
    };
    match (role, number) {
        (_, None) => String::new(),
        ("AXCheckBox" | "AXRadioButton" | "AXDisclosureTriangle", Some(n)) => if n == 0.0 {
            "off"
        } else if n == 1.0 {
            "on"
        } else {
            "mixed"
        }
        .into(),
        (_, Some(n)) => n.to_string(),
    }
}

/// Press an element without the pointer, if its app lets us.
pub(super) fn press(handle: &Handle) -> Result<Pressed, Error> {
    refuse_own(handle.pid)?;
    let element = &handle.element;
    let changed = || Error::InvalidArgument("this element is gone or has changed; find the elements again".into());
    let about = About::ask(element).ok_or_else(changed)?;
    // Lists use the same element again for another row, for example.
    if !handle.name.is_empty() && about.name != handle.name && about.role != "AXStaticText" {
        return Err(changed());
    }
    if about.disabled {
        return Err(Error::InvalidArgument(format!("{:?} is disabled at the moment", about.name)));
    }
    let actions = actions(element);
    if actions.iter().any(|action| action == "AXPress") {
        match perform(element, "AXPress") {
            // Without an answer, the app has probably opened a dialog, and only
            // answers once that is closed.
            AXError::Success | AXError::CannotComplete => return Ok(Pressed::ByApp),
            AXError::InvalidUIElement => return Err(changed()),
            e => tracing::info!("can't press an element ({}), so click it", e.0),
        }
    }
    if matches!(about.kind(), Some("text field" | "password field" | "combo box")) && set_true(element, "AXFocused") {
        return Ok(Pressed::ByApp);
    }
    if actions.iter().any(|action| action == "AXScrollToVisible") {
        perform(element, "AXScrollToVisible");
    }
    let middle = frame(element).ok_or_else(changed)?.middle();
    if on_top(middle) != Some(handle.pid) {
        return Err(Error::InvalidArgument(
            "this element can only be clicked with the pointer, and something covers it; bring its window to the front \
             first"
                .into(),
        ));
    }
    Ok(Pressed::NeedsClick(middle))
}

/// Press what is at this point of a window, even if the window is covered. Returns
/// whether there was something to press, and its app did.
pub(super) fn press_at(window: &OpenWindow, (x, y): (i32, i32)) -> bool {
    /// A button's text or picture is an element of its own.
    const INSIDE: usize = 4;
    let app = application(window.pid);
    wake(&app, window.pid);
    let mut element: *const AXUIElement = ptr::null();
    // SAFETY: `element` is valid for writes, and on success we own it.
    let found = unsafe {
        app.copy_element_at_position(x as f32, y as f32, NonNull::from(&mut element));
        NonNull::new(element.cast_mut()).map(|element| CFRetained::from_raw(element))
    };
    let Some(mut element) = found else { return false };
    // Another window of the same app may cover this one.
    let place = get::<AXUIElement>(&element, "AXWindow").and_then(|window| frame(&window));
    let corner = place.map(|frame| (frame.x.round() as i32, frame.y.round() as i32));
    let size = place.map(|frame| (frame.width.round() as u32, frame.height.round() as u32));
    if (corner, size) != (Some(window.origin), Some(window.size)) {
        return false;
    }
    for _ in 0..INSIDE {
        if actions(&element).iter().any(|action| action == "AXPress") {
            // Without an answer, the app has probably opened a dialog.
            return matches!(perform(&element, "AXPress"), AXError::Success | AXError::CannotComplete);
        }
        // These take a click themselves, to put the cursor in them for example.
        let inert = matches!(text(&element, "AXRole").as_str(), "AXStaticText" | "AXImage" | "AXGroup");
        match get::<AXUIElement>(&element, "AXParent") {
            Some(parent) if inert => element = parent,
            _ => return false,
        }
    }
    false
}

/// The process whose element is on top there.
fn on_top((x, y): (i32, i32)) -> Option<i32> {
    let mut element: *const AXUIElement = ptr::null();
    let mut pid = 0;
    // SAFETY: both are valid for writes, and on success we own the element.
    unsafe {
        let all = AXUIElement::new_system_wide();
        all.copy_element_at_position(x as f32, y as f32, NonNull::from(&mut element));
        let element = CFRetained::from_raw(NonNull::new(element.cast_mut())?);
        (element.pid(NonNull::from(&mut pid)) == AXError::Success).then_some(pid)
    }
}

fn actions(element: &AXUIElement) -> Vec<String> {
    let mut names: *const CFArray = ptr::null();
    // SAFETY: `names` is valid for writes, and on success we own the array, which
    // holds strings.
    let names = unsafe {
        element.copy_action_names(NonNull::from(&mut names));
        NonNull::new(names.cast_mut()).map(|names| CFRetained::from_raw(names.cast::<CFArray<CFString>>()))
    };
    names.map(|names| names.iter().map(|name| name.to_string()).collect()).unwrap_or_default()
}

fn perform(element: &AXUIElement, action: &str) -> AXError {
    // SAFETY: no preconditions.
    unsafe { element.perform_action(&CFString::from_str(action)) }
}

fn set_true(element: &AXUIElement, attribute: &str) -> bool {
    // SAFETY: the value is a boolean, as these attributes are.
    unsafe {
        element.set_attribute_value(&CFString::from_str(attribute), CFBoolean::new(true).as_ref()) == AXError::Success
    }
}

fn get<T: ConcreteType>(element: &AXUIElement, attribute: &str) -> Option<CFRetained<T>> {
    let mut value: *const CFType = ptr::null();
    // SAFETY: `value` is valid for writes, and on success we own the object.
    let value = unsafe {
        element.copy_attribute_value(&CFString::from_str(attribute), NonNull::from(&mut value));
        CFRetained::from_raw(NonNull::new(value.cast_mut())?)
    };
    value.downcast::<T>().ok()
}

fn text(element: &AXUIElement, attribute: &str) -> String {
    get::<CFString>(element, attribute).map(|s| s.to_string()).unwrap_or_default()
}

/// The elements in an array.
fn list(array: Option<CFRetained<CFArray>>) -> Vec<CFRetained<AXUIElement>> {
    let Some(array) = array else { return vec![] };
    (0..array.count())
        .filter_map(|i| {
            // SAFETY: `i` is within the array, which holds objects.
            let object = unsafe { (array.value_at_index(i) as *const CFType).as_ref() }?;
            object.downcast_ref::<AXUIElement>().map(|element| element.retain())
        })
        .collect()
}

fn frame(element: &AXUIElement) -> Option<Frame> {
    make_frame(get::<AXValue>(element, "AXPosition").map(Into::into), get::<AXValue>(element, "AXSize").map(Into::into))
}

fn make_frame(position: Option<CFRetained<CFType>>, size: Option<CFRetained<CFType>>) -> Option<Frame> {
    let (mut point, mut area) = (CGPoint::default(), CGSize::default());
    read(position?, AXValueType::CGPoint, &mut point)?;
    read(size?, AXValueType::CGSize, &mut area)?;
    Some(Frame { x: point.x, y: point.y, width: area.width, height: area.height })
}

/// `T` has to be the type that `kind` stands for.
fn read<T>(value: CFRetained<CFType>, kind: AXValueType, out: &mut T) -> Option<()> {
    let value = value.downcast::<AXValue>().ok()?;
    // SAFETY: `out` is valid for writes of that type; otherwise nothing is written.
    unsafe { value.value(kind, NonNull::from(out).cast::<c_void>()) }.then_some(())
}
