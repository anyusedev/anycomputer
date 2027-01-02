//! The probe window on X11. It talks to the X server directly and bypasses the
//! window manager, so it behaves the same with and without one.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use x11rb::connection::Connection;
use x11rb::protocol::Event as XEvent;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use xkeysym::Keysym;

use super::{Button, COLORS, Event, HEIGHT, Mods, Scroll, WIDTH, place};

/// What toolkits use to tell a double-click from two clicks.
const MULTI_CLICK_MS: u32 = 400;
const MULTI_CLICK_DISTANCE: i32 = 5;

pub struct Probe {
    conn: Arc<RustConnection>,
    root: Window,
    window: Window,
    /// Top left of the window, in logical coordinates.
    pub origin: (i32, i32),
    /// Size of the screen, in logical coordinates.
    pub screen: (i32, i32),
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    events: Vec<Event>,
    text: String,
    last_press: Option<(ButtonPressEvent, u32)>,
}

/// Run the tests on this thread, with the window serviced by another.
pub fn run(tests: impl FnOnce(Probe) + Send + 'static) {
    tests(Probe::open());
}

impl Probe {
    fn open() -> Self {
        let (conn, screen) = x11rb::connect(None).expect("an X display");
        let screen = conn.setup().roots[screen].clone();
        let size = (i32::from(screen.width_in_pixels), i32::from(screen.height_in_pixels));
        let origin = place(size);
        let window = conn.generate_id().unwrap();
        let events = EventMask::EXPOSURE
            | EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::POINTER_MOTION
            | EventMask::KEY_PRESS
            | EventMask::KEY_RELEASE;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            screen.root,
            origin.0 as i16,
            origin.1 as i16,
            WIDTH as u16,
            HEIGHT as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().override_redirect(1).event_mask(events),
        )
        .unwrap();
        conn.map_window(window).unwrap();
        conn.sync().unwrap();

        let conn = Arc::new(conn);
        let state = Arc::new(Mutex::new(State::default()));
        let gc = conn.generate_id().unwrap();
        conn.create_gc(gc, window, &CreateGCAux::new()).unwrap();
        std::thread::spawn({
            let (conn, state) = (conn.clone(), state.clone());
            move || serve(&conn, window, gc, &state)
        });
        let probe = Self { conn, root: screen.root, window, origin, screen: size, state };
        probe.focus();
        probe
    }

    /// Put the window on top, give it keyboard focus, and forget earlier input.
    pub fn focus(&self) {
        let raise = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
        self.conn.configure_window(self.window, &raise).unwrap();
        self.conn.set_input_focus(InputFocus::POINTER_ROOT, self.window, x11rb::CURRENT_TIME).unwrap();
        self.conn.sync().unwrap();
        // Let input that is already on its way arrive first.
        std::thread::sleep(Duration::from_millis(50));
        *self.state.lock().unwrap() = State::default();
    }

    pub fn events(&self) -> Vec<Event> {
        self.state.lock().unwrap().events.clone()
    }

    /// The text that the typed keys add up to.
    pub fn text(&self) -> String {
        self.state.lock().unwrap().text.clone()
    }

    /// What every key types, by keycode.
    pub fn keymap(&self) -> Vec<u32> {
        Keymap::load(&self.conn).keysyms
    }

    /// Where the OS says the pointer is, in logical coordinates.
    pub fn pointer(&self) -> (i32, i32) {
        let at = self.conn.query_pointer(self.root).unwrap().reply().unwrap();
        (at.root_x.into(), at.root_y.into())
    }

    /// Move the pointer without the server's knowledge, as a person would.
    pub fn move_pointer(&self, (x, y): (i32, i32)) {
        self.conn.warp_pointer(x11rb::NONE, self.root, 0, 0, 0, 0, x as i16, y as i16).unwrap();
        self.conn.sync().unwrap();
    }
}

fn serve(conn: &RustConnection, window: Window, gc: Gcontext, state: &Mutex<State>) {
    let mut keymap = Keymap::load(conn);
    loop {
        let Ok(event) = conn.wait_for_event() else { return };
        match event {
            XEvent::Expose(_) => paint(conn, window, gc),
            XEvent::MappingNotify(_) => keymap = Keymap::load(conn),
            XEvent::ButtonPress(e) => state.lock().unwrap().button_press(e),
            XEvent::ButtonRelease(e) => {
                if let Some(button) = button(e.detail) {
                    let at = (e.event_x.into(), e.event_y.into());
                    state.lock().unwrap().events.push(Event::Release { button, at });
                }
            }
            XEvent::MotionNotify(e) => {
                let at = (e.event_x.into(), e.event_y.into());
                let dragging = e.state.contains(KeyButMask::BUTTON1);
                state.lock().unwrap().events.push(Event::Move { at, by: None, dragging });
            }
            XEvent::KeyPress(e) => {
                let (key, text) = keymap.look_up(&e);
                let mut state = state.lock().unwrap();
                let mods = mods(e.state);
                if !mods.ctrl && !mods.alt && !mods.cmd {
                    state.text.extend(text);
                    if key == "BackSpace" {
                        state.text.pop();
                    }
                }
                state.events.push(Event::KeyDown { key, mods });
            }
            XEvent::KeyRelease(e) => {
                let (key, _) = keymap.look_up(&e);
                state.lock().unwrap().events.push(Event::KeyUp { key });
            }
            _ => {}
        }
    }
}

fn paint(conn: &RustConnection, window: Window, gc: Gcontext) {
    let (width, height) = (WIDTH as u16 / 2, HEIGHT as u16 / 2);
    for (row, colors) in (0..).zip(COLORS) {
        for (column, (r, g, b)) in (0..).zip(colors) {
            let pixel = u32::from_be_bytes([0, r, g, b]);
            conn.change_gc(gc, &ChangeGCAux::new().foreground(pixel)).unwrap();
            let quarter = Rectangle { x: column * width as i16, y: row * height as i16, width, height };
            conn.poly_fill_rectangle(window, gc, &[quarter]).unwrap();
        }
    }
    conn.flush().unwrap();
}

impl State {
    fn button_press(&mut self, e: ButtonPressEvent) {
        let mods = mods(e.state);
        // X11 reports each click of the wheel as a press of button 4 to 7.
        let direction = match e.detail {
            4 => Scroll::Up,
            5 => Scroll::Down,
            6 => Scroll::Left,
            7 => Scroll::Right,
            detail => {
                let Some(button) = button(detail) else { return };
                let clicks = match self.last_press {
                    Some((last, clicks))
                        if last.detail == e.detail
                            && e.time - last.time < MULTI_CLICK_MS
                            && i32::from(e.event_x - last.event_x).abs() <= MULTI_CLICK_DISTANCE
                            && i32::from(e.event_y - last.event_y).abs() <= MULTI_CLICK_DISTANCE =>
                    {
                        clicks + 1
                    }
                    _ => 1,
                };
                self.last_press = Some((e, clicks));
                self.events.push(Event::Press { button, at: (e.event_x.into(), e.event_y.into()), clicks, mods });
                return;
            }
        };
        self.events.push(Event::Scroll { direction, amount: 1, mods });
    }
}

fn button(detail: u8) -> Option<Button> {
    match detail {
        1 => Some(Button::Left),
        2 => Some(Button::Middle),
        3 => Some(Button::Right),
        _ => None,
    }
}

fn mods(state: KeyButMask) -> Mods {
    Mods {
        ctrl: state.contains(KeyButMask::CONTROL),
        shift: state.contains(KeyButMask::SHIFT),
        alt: state.contains(KeyButMask::MOD1),
        cmd: state.contains(KeyButMask::MOD4),
    }
}

struct Keymap {
    first: u8,
    per_keycode: usize,
    keysyms: Vec<u32>,
}

impl Keymap {
    fn load(conn: &RustConnection) -> Self {
        let (first, last) = (conn.setup().min_keycode, conn.setup().max_keycode);
        let map = conn.get_keyboard_mapping(first, last - first + 1).unwrap().reply().unwrap();
        Self { first, per_keycode: map.keysyms_per_keycode.into(), keysyms: map.keysyms }
    }

    /// The name of the key, and the text it types.
    fn look_up(&self, e: &KeyPressEvent) -> (String, Option<char>) {
        let level = usize::from(e.state.contains(KeyButMask::SHIFT));
        let keysyms = &self.keysyms[usize::from(e.detail - self.first) * self.per_keycode..][..self.per_keycode];
        // Keys that Shift doesn't change have nothing at its level.
        let keysym = if keysyms[level] == 0 { keysyms[0] } else { keysyms[level] };
        let (name, text) = match keysym {
            0xff08 => ("BackSpace", None),
            0xff09 => ("Tab", Some('\t')),
            0xff0d => ("Return", Some('\n')),
            0xff1b => ("Escape", None),
            0xff50 => ("Home", None),
            0xff51 => ("Left", None),
            0xff52 => ("Up", None),
            0xff53 => ("Right", None),
            0xff54 => ("Down", None),
            0xff55 => ("Page_Up", None),
            0xff56 => ("Page_Down", None),
            0xff57 => ("End", None),
            0xffbe => ("F1", None),
            0xffc9 => ("F12", None),
            0xffff => ("Delete", None),
            0xffe1 | 0xffe2 => ("shift", None),
            0xffe3 | 0xffe4 => ("ctrl", None),
            0xffe9 | 0xffea => ("alt", None),
            0xffeb | 0xffec => ("cmd", None),
            _ => {
                let Some(c) = Keysym::new(keysym).key_char() else {
                    return (format!("keysym {keysym:#x}"), None);
                };
                return (c.to_lowercase().collect(), Some(c));
            }
        };
        (name.into(), text)
    }
}

/// Makes the test program an app instead, for the tests to open.
pub const APP_FLAG: &str = "--app";

/// An app with one empty window, for a few seconds.
pub fn run_app(name: &str) {
    let (conn, screen) = x11rb::connect(None).unwrap();
    let screen = &conn.setup().roots[screen];
    let window = conn.generate_id().unwrap();
    let (class, root, aux) = (WindowClass::INPUT_OUTPUT, screen.root, CreateWindowAux::new());
    conn.create_window(x11rb::COPY_DEPTH_FROM_PARENT, window, root, 0, 0, 200, 100, 0, class, 0, &aux).unwrap();
    let class = format!("{name}\0{name}\0");
    conn.change_property8(PropMode::REPLACE, window, AtomEnum::WM_CLASS, AtomEnum::STRING, class.as_bytes()).unwrap();
    conn.change_property8(PropMode::REPLACE, window, AtomEnum::WM_NAME, AtomEnum::STRING, b"Hello \"you\"").unwrap();
    conn.map_window(window).unwrap();
    conn.sync().unwrap();
    std::thread::sleep(Duration::from_secs(5));
}
