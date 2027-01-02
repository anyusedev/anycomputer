//! The tests, shared by macOS and Linux.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine;
use image::RgbaImage;
use serde_json::{Value, json};

use crate::probe::{Button, COLORS, Event, HEIGHT, Mods, Probe, Scroll, WIDTH};
use crate::support::{Client, Stop, ToolResult, post, wait_for};

type Test = fn(&Probe);

pub const ALL: &[(&str, Test)] = &[
    ("screenshot_shows_the_window", screenshot_shows_the_window),
    ("zoom_shows_the_region", zoom_shows_the_region),
    ("clicks_land_on_the_target", clicks_land_on_the_target),
    ("clicks_land_when_screenshots_are_scaled_down", clicks_land_when_screenshots_are_scaled_down),
    ("double_and_triple_clicks", double_and_triple_clicks),
    ("clicks_in_different_places_stay_single", clicks_in_different_places_stay_single),
    ("clicks_and_scrolls_hold_modifiers", clicks_and_scrolls_hold_modifiers),
    ("pointer_moves_and_reads_back", pointer_moves_and_reads_back),
    ("drags", drags),
    ("mouse_down_and_up", mouse_down_and_up),
    ("scrolls_in_every_direction", scrolls_in_every_direction),
    ("types_text", types_text),
    ("presses_keys", presses_keys),
    ("holds_a_key", holds_a_key),
    ("bad_input_is_an_error_and_does_nothing", bad_input_is_an_error_and_does_nothing),
    ("pauses_when_a_person_moves_the_pointer", pauses_when_a_person_moves_the_pointer),
    ("stopping_the_server_stops_the_agent", stopping_the_server_stops_the_agent),
    ("cancelling_a_call_stops_it", cancelling_a_call_stops_it),
    #[cfg(target_os = "linux")]
    ("leaves_the_keyboard_as_it_was", leaves_the_keyboard_as_it_was),
    #[cfg(target_os = "linux")]
    ("a_job_allows_only_its_apps", a_job_allows_only_its_apps),
    ("http_needs_the_token", http_needs_the_token),
    ("app_drives_the_desktop", app_drives_the_desktop),
];

/// How long input may take to arrive.
const ARRIVAL: Duration = Duration::from_secs(5);

const CTRL: Mods = Mods { ctrl: true, shift: false, alt: false, cmd: false };
const SHIFT: Mods = Mods { ctrl: false, shift: true, alt: false, cmd: false };
const ALT: Mods = Mods { ctrl: false, shift: false, alt: true, cmd: false };
const CMD: Mods = Mods { ctrl: false, shift: false, alt: false, cmd: true };
const NONE: Mods = Mods { ctrl: false, shift: false, alt: false, cmd: false };

/// An agent: a client, and the size of the screenshots it gets.
struct Agent<'a> {
    client: Client,
    probe: &'a Probe,
    shot: (i32, i32),
}

impl<'a> Agent<'a> {
    fn stdio(probe: &'a Probe, args: &[&str]) -> Self {
        Self::new(probe, Client::stdio(args))
    }

    fn new(probe: &'a Probe, mut client: Client) -> Self {
        let shot = decode(&client.call("computer_screenshot", json!({})));
        Self { client, probe, shot: (shot.width() as i32, shot.height() as i32) }
    }

    /// Screenshot coordinates of a point in the window.
    fn at(&self, (x, y): (i32, i32)) -> Value {
        let (ox, oy) = self.probe.origin;
        let scale = |v: i32, shot: i32, screen: i32| v * shot / screen;
        json!([scale(ox + x, self.shot.0, self.probe.screen.0), scale(oy + y, self.shot.1, self.probe.screen.1)])
    }

    /// How far off a position may be: rounding, and the size of a screenshot pixel.
    fn tolerance(&self) -> i32 {
        1 + (self.probe.screen.0 + self.shot.0 - 1) / self.shot.0
    }

    #[track_caller]
    fn assert_near(&self, actual: (i32, i32), expected: (i32, i32)) {
        let off = (actual.0 - expected.0).abs().max((actual.1 - expected.1).abs());
        assert!(off <= self.tolerance(), "expected {expected:?}, got {actual:?}");
    }

    #[track_caller]
    fn call(&mut self, tool: &str, arguments: Value) -> ToolResult {
        self.client.call(tool, arguments)
    }
}

fn decode(result: &ToolResult) -> RgbaImage {
    let png = base64::engine::general_purpose::STANDARD.decode(result.image()).unwrap();
    image::load_from_memory(&png).unwrap().into_rgba8()
}

/// Whether two colors are the same, give or take the display's color profile.
fn same_color(actual: image::Rgba<u8>, (r, g, b): (u8, u8, u8)) -> bool {
    let [ar, ag, ab, _] = actual.0;
    [(ar, r), (ag, g), (ab, b)].iter().all(|&(actual, expected)| actual.abs_diff(expected) < 128)
}

/// The center of each quarter of the window, with its color.
fn quarters() -> impl Iterator<Item = ((i32, i32), (u8, u8, u8))> {
    (0..).zip(COLORS).flat_map(|(row, colors)| {
        (0..)
            .zip(colors)
            .map(move |(column, color)| ((WIDTH / 4 + column * WIDTH / 2, HEIGHT / 4 + row * HEIGHT / 2), color))
    })
}

/// Wait until `pick` finds `expected` in what the window received.
#[track_caller]
fn expect<T: PartialEq + std::fmt::Debug>(probe: &Probe, pick: impl Fn(&[Event]) -> T, expected: T) {
    let found = wait_for(ARRIVAL, || (pick(&probe.events()) == expected).then_some(()));
    if found.is_none() {
        assert_eq!(pick(&probe.events()), expected);
    }
    // Nothing more may come after it, such as a second click.
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(pick(&probe.events()), expected, "more input came later");
}

#[track_caller]
fn expect_text(probe: &Probe, expected: &str) {
    wait_for(ARRIVAL, || (probe.text() == expected).then_some(()));
    assert_eq!(probe.text(), expected);
}

/// Each press as (button, clicks, modifiers), and each release as `None`.
fn buttons(events: &[Event]) -> Vec<Option<(Button, u32, Mods)>> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Press { button, clicks, mods, .. } => Some(Some((*button, *clicks, *mods))),
            Event::Release { .. } => Some(None),
            _ => None,
        })
        .collect()
}

fn press_positions(events: &[Event]) -> Vec<(i32, i32)> {
    events.iter().filter_map(|e| if let Event::Press { at, .. } = e { Some(*at) } else { None }).collect()
}

fn release_positions(events: &[Event]) -> Vec<(i32, i32)> {
    events.iter().filter_map(|e| if let Event::Release { at, .. } = e { Some(*at) } else { None }).collect()
}

/// The keys that were pressed, other than modifiers, with the modifiers held.
fn keys(events: &[Event]) -> Vec<(String, Mods)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::KeyDown { key, mods } if !is_modifier(key) => Some((key.clone(), *mods)),
            _ => None,
        })
        .collect()
}

fn is_modifier(key: &str) -> bool {
    matches!(key, "ctrl" | "shift" | "alt" | "cmd")
}

// ---- seeing ----------------------------------------------------------------

fn screenshot_shows_the_window(probe: &Probe) {
    let mut client = Client::stdio(&[]);
    // The window may take a moment to be drawn.
    let shown = wait_for(ARRIVAL, || {
        let result = client.call("computer_screenshot", json!({}));
        let shot = decode(&result);
        assert_eq!(result.text(), format!("Screenshot is {}x{} pixels.", shot.width(), shot.height()));
        assert!(shot.width() <= 1920 && shot.height() <= 1080, "{}x{}", shot.width(), shot.height());
        let scale = (shot.width() as f64 / probe.screen.0 as f64, shot.height() as f64 / probe.screen.1 as f64);
        assert!((scale.0 - scale.1).abs() < 0.01, "the screenshot is distorted: {scale:?}");
        quarters()
            .all(|((x, y), color)| {
                let x = ((probe.origin.0 + x) as f64 * scale.0) as u32;
                let y = ((probe.origin.1 + y) as f64 * scale.1) as u32;
                same_color(*shot.get_pixel(x, y), color)
            })
            .then_some(())
    });
    assert!(shown.is_some(), "the window's colors are not where it is in the screenshot");
}

fn zoom_shows_the_region(probe: &Probe) {
    // Small screenshots, so that zooming has detail to add.
    let mut agent = Agent::stdio(probe, &["--max-width", "800", "--max-height", "600"]);
    for ((x, y), color) in quarters() {
        // Stay clear of the edges, where neighboring colors mix.
        let (from, to) = (agent.at((x - WIDTH / 8, y - HEIGHT / 8)), agent.at((x + WIDTH / 8, y + HEIGHT / 8)));
        let region = json!([from[0], from[1], to[0], to[1]]);
        let zoomed = decode(&agent.call("computer_zoom", json!({"region": region})));
        assert!(zoomed.pixels().all(|p| same_color(*p, color)), "{region} should be all {color:?}");
        let pixels = to[0].as_i64().unwrap() - from[0].as_i64().unwrap();
        assert!(
            i64::from(zoomed.width()) >= pixels * i64::from(probe.screen.0) / i64::from(agent.shot.0),
            "{region} came out at {}x{}, below the screen's resolution",
            zoomed.width(),
            zoomed.height()
        );
    }
}

// ---- mouse -----------------------------------------------------------------

fn clicks_land_on_the_target(probe: &Probe) {
    let mut agent = Agent::stdio(probe, &[]);
    for (tool, button, target) in [
        ("computer_left_click", Button::Left, (20, 30)),
        ("computer_right_click", Button::Right, (WIDTH - 20, 30)),
        ("computer_middle_click", Button::Middle, (WIDTH - 20, HEIGHT - 30)),
    ] {
        probe.focus();
        let coordinate = agent.at(target);
        agent.call(tool, json!({"coordinate": coordinate}));
        expect(probe, buttons, vec![Some((button, 1, NONE)), None]);
        agent.assert_near(press_positions(&probe.events())[0], target);
        agent.assert_near(release_positions(&probe.events())[0], target);
    }

    // Without a coordinate, where the pointer is.
    probe.focus();
    agent.call("computer_right_click", json!({}));
    expect(probe, buttons, vec![Some((Button::Right, 1, NONE)), None]);
    agent.assert_near(press_positions(&probe.events())[0], (WIDTH - 20, HEIGHT - 30));
}

fn clicks_land_when_screenshots_are_scaled_down(probe: &Probe) {
    let mut agent = Agent::stdio(probe, &["--max-width", "800", "--max-height", "600"]);
    assert!(agent.shot.0 <= 800 && agent.shot.1 <= 600, "{:?}", agent.shot);
    let target = (WIDTH - 30, HEIGHT - 20);
    let coordinate = agent.at(target);
    agent.call("computer_left_click", json!({"coordinate": coordinate}));
    expect(probe, buttons, vec![Some((Button::Left, 1, NONE)), None]);
    agent.assert_near(press_positions(&probe.events())[0], target);
}

fn double_and_triple_clicks(probe: &Probe) {
    let mut agent = Agent::stdio(probe, &[]);
    for (tool, count) in [("computer_double_click", 2), ("computer_triple_click", 3)] {
        probe.focus();
        let coordinate = agent.at((40 * count as i32, 40));
        agent.call(tool, json!({"coordinate": coordinate}));
        expect(probe, buttons, (1..=count).flat_map(|n| [Some((Button::Left, n, NONE)), None]).collect());
    }
}

fn clicks_in_different_places_stay_single(probe: &Probe) {
    let mut agent = Agent::stdio(probe, &[]);
    for x in [40, 100, 160] {
        let coordinate = agent.at((x, 40));
        agent.call("computer_left_click", json!({"coordinate": coordinate}));
    }
    expect(probe, buttons, [Some((Button::Left, 1, NONE)), None].repeat(3));
}

fn clicks_and_scrolls_hold_modifiers(probe: &Probe) {
    let mut agent = Agent::stdio(probe, &[]);
    let coordinate = agent.at((60, 60));
    let ctrl_shift = Mods { ctrl: true, ..SHIFT };
    for (text, mods) in [("shift", SHIFT), ("cmd", CMD), ("alt", ALT), ("ctrl+shift", ctrl_shift)] {
        probe.focus();
        agent.call("computer_left_click", json!({"coordinate": coordinate, "text": text}));
        expect(probe, press_mods, vec![mods]);
        // And lets go of them.
        agent.call("computer_key", json!({"text": "a"}));
        expect(probe, keys, vec![("a".into(), NONE)]);
    }

    probe.focus();
    agent.call("computer_scroll", json!({"scroll_direction": "down", "scroll_amount": 1, "text": "alt"}));
    let scroll_mods = |events: &[Event]| -> Vec<Mods> {
        events.iter().filter_map(|e| if let Event::Scroll { mods, .. } = e { Some(*mods) } else { None }).collect()
    };
    expect(probe, scroll_mods, vec![ALT]);
}

fn press_mods(events: &[Event]) -> Vec<Mods> {
    events.iter().filter_map(|e| if let Event::Press { mods, .. } = e { Some(*mods) } else { None }).collect()
}

fn pointer_moves_and_reads_back(probe: &Probe) {
    let mut agent = Agent::stdio(probe, &[]);
    for target in [(10, 10), (WIDTH - 10, HEIGHT - 10), (WIDTH / 2, 20)] {
        let coordinate = agent.at(target);
        agent.call("computer_mouse_move", json!({"coordinate": coordinate}));
        let expected = (probe.origin.0 + target.0, probe.origin.1 + target.1);
        agent.assert_near(probe.pointer(), expected);

        let position = agent.call("computer_cursor_position", json!({})).text();
        let position: Vec<i64> = serde_json::from_str(&position).unwrap();
        for (actual, sent) in position.iter().zip(coordinate.as_array().unwrap()) {
            assert!((actual - sent.as_i64().unwrap()).abs() <= 1, "moved to {coordinate}, read back {position:?}");
        }
    }
    let moved = |events: &[Event]| events.iter().any(|e| matches!(e, Event::Move { dragging: false, .. }));
    expect(probe, moved, true);
    expect(probe, buttons, vec![]);
}

fn drags(probe: &Probe) {
    let mut agent = Agent::stdio(probe, &[]);
    let (from, to) = ((20, 20), (WIDTH - 20, HEIGHT - 20));
    let (start, end) = (agent.at(from), agent.at(to));
    agent.call("computer_left_click_drag", json!({"start_coordinate": start, "coordinate": end}));
    expect(probe, buttons, vec![Some((Button::Left, 1, NONE)), None]);
    let events = probe.events();
    agent.assert_near(press_positions(&events)[0], from);
    agent.assert_near(release_positions(&events)[0], to);
    assert!(drag_moves(&events) >= 3, "many apps ignore a drag that jumps");
}

/// How many times the pointer moved with the left button down.
fn drag_moves(events: &[Event]) -> usize {
    events.iter().filter(|e| matches!(e, Event::Move { dragging: true, .. })).count()
}

fn mouse_down_and_up(probe: &Probe) {
    let mut agent = Agent::stdio(probe, &[]);
    let (from, to) = ((30, 30), (WIDTH - 30, HEIGHT - 30));
    let (start, end) = (agent.at(from), agent.at(to));
    agent.call("computer_left_mouse_down", json!({"coordinate": start}));
    expect(probe, buttons, vec![Some((Button::Left, 1, NONE))]);
    agent.call("computer_mouse_move", json!({"coordinate": end}));
    expect(probe, |events| drag_moves(events) > 0, true);
    agent.call("computer_left_mouse_up", json!({}));
    expect(probe, buttons, vec![Some((Button::Left, 1, NONE)), None]);
    agent.assert_near(press_positions(&probe.events())[0], from);
    agent.assert_near(release_positions(&probe.events())[0], to);
}

fn scrolls_in_every_direction(probe: &Probe) {
    let mut agent = Agent::stdio(probe, &[]);
    let coordinate = agent.at((WIDTH / 2, HEIGHT / 2));
    for (name, direction, amount) in
        [("up", Scroll::Up, 3), ("down", Scroll::Down, 5), ("left", Scroll::Left, 2), ("right", Scroll::Right, 4)]
    {
        probe.focus();
        let arguments = json!({"coordinate": coordinate, "scroll_direction": name, "scroll_amount": amount});
        agent.call("computer_scroll", arguments);
        // The OS may report it in one event or several.
        let scrolled = |events: &[Event]| {
            let mut total = Vec::<(Scroll, u32)>::new();
            for e in events {
                let Event::Scroll { direction, amount, .. } = e else { continue };
                match total.last_mut() {
                    Some((last, sum)) if last == direction => *sum += amount,
                    _ => total.push((*direction, *amount)),
                }
            }
            total
        };
        expect(probe, scrolled, vec![(direction, amount)]);
    }
}

// ---- keyboard --------------------------------------------------------------

fn types_text(probe: &Probe) {
    let mut agent = Agent::stdio(probe, &[]);
    let long = "The quick brown fox jumps over the lazy dog. 0123456789 ".repeat(5);
    for text in [
        "Hello, World!",
        r##"!"#$%&'()*+,-./:;<=>?@[\]^_`{|}~"##,
        "one\ntwo\n\nthree\tfour",
        "\nstarts and ends with a line break\n",
        "a line that is longer than one chunk of text\nand a second one",
        "café ñandú Straße €5 привет 你好",
        &long,
    ] {
        probe.focus();
        agent.call("computer_type", json!({"text": text}));
        expect_text(probe, text);
    }

    // Every kind of line break is one.
    probe.focus();
    agent.call("computer_type", json!({"text": "one\r\ntwo\rthree"}));
    expect_text(probe, "one\ntwo\nthree");
}

fn presses_keys(probe: &Probe) {
    let mut agent = Agent::stdio(probe, &[]);
    let ctrl_shift = Mods { ctrl: true, ..SHIFT };
    let cases: &[(&str, &[(&str, Mods)])] = &[
        ("Return", &[("Return", NONE)]),
        ("Tab Escape", &[("Tab", NONE), ("Escape", NONE)]),
        ("BackSpace Delete", &[("BackSpace", NONE), ("Delete", NONE)]),
        ("Up Down Left Right", &[("Up", NONE), ("Down", NONE), ("Left", NONE), ("Right", NONE)]),
        ("Home End Page_Up Page_Down", &[("Home", NONE), ("End", NONE), ("Page_Up", NONE), ("Page_Down", NONE)]),
        ("F1 F12", &[("F1", NONE), ("F12", NONE)]),
        ("space", &[(" ", NONE)]),
        ("ctrl+s", &[("s", CTRL)]),
        ("cmd+c", &[("c", CMD)]),
        ("ctrl+shift+t", &[("t", ctrl_shift)]),
        ("shift+Left", &[("Left", SHIFT)]),
        ("ctrl+a Delete", &[("a", CTRL), ("Delete", NONE)]),
    ];
    for (text, expected) in cases {
        probe.focus();
        agent.call("computer_key", json!({"text": text}));
        let expected = expected.iter().map(|(key, mods)| (key.to_string(), *mods)).collect();
        expect(probe, keys, expected);
    }

    // Characters come out as typed, and keys are let go in between.
    probe.focus();
    agent.call("computer_key", json!({"text": "a B plus x BackSpace 1 shift+c"}));
    expect_text(probe, "aB+1C");
}

fn holds_a_key(probe: &Probe) {
    let mut agent = Agent::stdio(probe, &[]);
    let start = Instant::now();
    agent.call("computer_hold_key", json!({"text": "shift", "duration": 0.5}));
    assert!(start.elapsed() >= Duration::from_millis(500), "returned after {:?}", start.elapsed());
    expect(probe, shift_changes, vec![true, false]);
}

/// Each time Shift went down (true) or up (false).
fn shift_changes(events: &[Event]) -> Vec<bool> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::KeyDown { key, .. } if key == "shift" => Some(true),
            Event::KeyUp { key } if key == "shift" => Some(false),
            _ => None,
        })
        .collect()
}

// ---- safety ----------------------------------------------------------------

fn bad_input_is_an_error_and_does_nothing(probe: &Probe) {
    let mut agent = Agent::stdio(probe, &[]);
    let coordinate = agent.at((60, 60));
    agent.call("computer_mouse_move", json!({"coordinate": coordinate}));
    let before = probe.pointer();
    probe.focus();
    let (width, height) = agent.shot;
    for (tool, arguments) in [
        ("computer_left_click", json!({"coordinate": [width, height]})),
        ("computer_left_click", json!({"coordinate": [-1, 5]})),
        ("computer_left_click", json!({"text": "hyper"})),
        ("computer_zoom", json!({"region": [10, 10, 5, 20]})),
        ("computer_key", json!({"text": "ctrl+nosuchkey"})),
        ("computer_hold_key", json!({"text": "shift", "duration": 11})),
        ("computer_scroll", json!({"scroll_direction": "down", "scroll_amount": 51})),
    ] {
        let error = agent.client.call_err(tool, arguments.clone());
        assert!(!error.is_empty(), "{tool} {arguments} gives no reason");
    }
    expect(probe, buttons, vec![]);
    expect(probe, keys, vec![]);
    assert_eq!(probe.pointer(), before);
    // And the server still works.
    agent.call("computer_left_click", json!({}));
    expect(probe, buttons, vec![Some((Button::Left, 1, NONE)), None]);
}

fn pauses_when_a_person_moves_the_pointer(probe: &Probe) {
    let take_over = |agent: &mut Agent| {
        let coordinate = agent.at((60, 60));
        agent.call("computer_mouse_move", json!({"coordinate": coordinate}));
        probe.focus();
        let moved_to = (probe.origin.0 + 150, probe.origin.1 + 90);
        probe.move_pointer(moved_to);
        wait_for(ARRIVAL, || (probe.pointer() == moved_to).then_some(())).expect("the pointer to move");
    };

    // The extension for Claude Desktop sets this variable, to either value.
    let with_variable =
        |value| Agent::new(probe, Client::stdio_with(&[], &[("ANYCOMPUTER_NO_TAKEOVER_DETECTION", value)]));

    // One server at a time: on macOS, the first screenshot of another one takes 30 seconds.
    let mut agent = with_variable("false");
    take_over(&mut agent);
    agent.client.call_err("computer_left_click", json!({}));
    drop(agent);

    let mut agent = Agent::stdio(probe, &[]);
    take_over(&mut agent);
    agent.client.call_err("computer_left_click", json!({}));
    // It stays paused, for every kind of action.
    agent.client.call_err("computer_type", json!({"text": "hi"}));
    agent.client.call_err("computer_screenshot", json!({}));
    expect(probe, buttons, vec![]);
    expect(probe, keys, vec![]);
    drop(agent);

    // Unless that is turned off.
    let by_argument = || Agent::stdio(probe, &["--no-takeover-detection"]);
    let by_variable = || with_variable("true");
    for start in [&by_argument as &dyn Fn() -> _, &by_variable] {
        let mut agent = start();
        take_over(&mut agent);
        agent.call("computer_left_click", json!({}));
        expect(probe, buttons, vec![Some((Button::Left, 1, NONE)), None]);
    }
}

fn stopping_the_server_stops_the_agent(probe: &Probe) {
    // Well under what MCP clients wait before they kill a server.
    const LIMIT: Duration = Duration::from_secs(3);

    for how in [Stop::CloseInput, Stop::Terminate] {
        #[cfg(target_os = "linux")]
        let keymap = probe.keymap();

        // In the middle of a text that takes much longer to type.
        probe.focus();
        let mut client = Client::stdio(&[]);
        let text = "Stop Me ".repeat(5000);
        client.start_call("computer_type", json!({"text": text}));
        wait_for(ARRIVAL, || (!probe.text().is_empty()).then_some(())).expect("typing to start");
        let start = Instant::now();
        client.stop(how);
        assert!(start.elapsed() < LIMIT, "{how:?}: still typing after {:?}", start.elapsed());
        std::thread::sleep(Duration::from_millis(200));
        let typed = probe.text();
        assert!(typed.len() < text.len() && text.starts_with(&typed), "{how:?}: typed {} characters", typed.len());
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(probe.text().len(), typed.len(), "{how:?}: text still arrives");
        #[cfg(target_os = "linux")]
        assert!(probe.keymap() == keymap, "{how:?}: the keyboard layout is still changed");

        // While it holds a key, which must be let go.
        probe.focus();
        let mut client = Client::stdio(&[]);
        client.start_call("computer_hold_key", json!({"text": "shift", "duration": 10}));
        expect(probe, shift_changes, vec![true]);
        let start = Instant::now();
        client.stop(how);
        assert!(start.elapsed() < LIMIT, "{how:?}: still holding after {:?}", start.elapsed());
        expect(probe, shift_changes, vec![true, false]);
    }
}

fn cancelling_a_call_stops_it(probe: &Probe) {
    let mut agent = Agent::stdio(probe, &[]);
    let (from, to) = (agent.at((60, 60)), agent.at((20, 90)));
    agent.call("computer_mouse_move", json!({"coordinate": from}));

    // In the middle of a text that takes much longer to type.
    probe.focus();
    let text = "Stop Me ".repeat(5000);
    agent.client.start_call("computer_type", json!({"text": text}));
    wait_for(ARRIVAL, || (!probe.text().is_empty()).then_some(())).expect("typing to start");
    agent.client.cancel_call();
    // Time for the few words that it types at once.
    std::thread::sleep(Duration::from_millis(1500));
    let typed = probe.text();
    assert!(typed.len() < text.len() && text.starts_with(&typed), "typed {} characters", typed.len());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(probe.text().len(), typed.len(), "text still arrives");

    // While it holds a key, which must be let go.
    probe.focus();
    agent.client.start_call("computer_hold_key", json!({"text": "shift", "duration": 10}));
    expect(probe, shift_changes, vec![true]);
    agent.client.cancel_call();
    expect(probe, shift_changes, vec![true, false]);

    // While it drags: the button must be let go, and where that leaves the
    // pointer doesn't count as a person moving it.
    probe.focus();
    agent.client.start_call("computer_left_click_drag", json!({"start_coordinate": from, "coordinate": to}));
    wait_for(ARRIVAL, || (!press_positions(&probe.events()).is_empty()).then_some(())).expect("the drag to start");
    agent.client.cancel_call();
    wait_for(ARRIVAL, || (!release_positions(&probe.events()).is_empty()).then_some(()))
        .expect("the button to be let go");

    // The server still works.
    probe.focus();
    agent.call("computer_left_click", json!({}));
    expect(probe, buttons, vec![Some((Button::Left, 1, NONE)), None]);

    // But a person who moves the pointer while it holds a key still takes over.
    agent.client.start_call("computer_hold_key", json!({"text": "shift", "duration": 10}));
    expect(probe, shift_changes, vec![true]);
    let moved_to = (probe.origin.0 + 150, probe.origin.1 + 90);
    probe.move_pointer(moved_to);
    wait_for(ARRIVAL, || (probe.pointer() == moved_to).then_some(())).expect("the pointer to move");
    agent.client.cancel_call();
    agent.client.call_err("computer_left_click", json!({}));
}

/// On X11, typing a character that no key types means changing the keyboard
/// layout. If those changes outlive the server, later ones run out of keys.
#[cfg(target_os = "linux")]
fn leaves_the_keyboard_as_it_was(probe: &Probe) {
    let before = probe.keymap();
    for stop in [Stop::CloseInput, Stop::Terminate] {
        probe.focus();
        let mut client = Client::stdio(&[]);
        client.call("computer_type", json!({"text": "ÀÉÎ 你好"}));
        expect_text(probe, "ÀÉÎ 你好");
        client.stop(stop);
        assert!(probe.keymap() == before, "the server changed the keyboard layout and left it that way");
    }
}

// ---- job limits -------------------------------------------------------------

/// The window belongs to this process, so that is the app to allow or not.
#[cfg(target_os = "linux")]
fn a_job_allows_only_its_apps(probe: &Probe) {
    let this = std::env::current_exe().unwrap();
    let (x, y) = (WIDTH / 4, HEIGHT / 4);
    let inside = |agent: &Agent| {
        let ((left, top), (width, height)) = (probe.origin, probe.screen);
        let (w, h) = agent.shot;
        ((left + x) * w / width, (top + y) * h / height)
    };

    let mut agent = Agent::stdio(probe, &["--only-app", this.to_str().unwrap(), "--minutes", "5"]);
    let at = agent.at((x, y));
    agent.call("computer_left_click", json!({"coordinate": at}));
    agent.call("computer_type", json!({"text": "allowed"}));
    expect_text(probe, "allowed");
    let (px, py) = inside(&agent);
    let image = decode(&agent.call("computer_screenshot", json!({})));
    assert!(same_color(*image.get_pixel(px as u32, py as u32), COLORS[0][0]), "the app is visible");
    let shown = image.pixels().filter(|p| p.0[..3] != [0, 0, 0]).count() as f64 / image.pixels().len() as f64;
    let expected = f64::from(WIDTH * HEIGHT) / f64::from(probe.screen.0 * probe.screen.1);
    assert!((shown / expected - 1.0).abs() < 0.05, "only the app is visible: {shown}, not {expected}");

    // Next to the window, and keys that no app gets.
    let before = probe.events();
    for (tool, arguments) in [
        ("computer_left_click", json!({"coordinate": [5, 5]})),
        ("computer_mouse_move", json!({"coordinate": [5, 5]})),
        ("computer_left_click_drag", json!({"start_coordinate": at, "coordinate": [5, 5]})),
        ("computer_key", json!({"text": "super"})),
        ("computer_hold_key", json!({"text": "alt+Tab", "duration": 0.1})),
    ] {
        let error = agent.client.call_err(tool, arguments);
        assert!(error.contains("limited") && error.contains("job"), "{tool}: {error}");
    }
    assert_eq!(probe.events(), before);
    drop(agent);

    probe.focus();
    let mut agent = Agent::stdio(probe, &["--only-app", "/usr/bin/another-app", "--minutes", "5"]);
    let at = agent.at((x, y));
    for (tool, arguments) in [
        ("computer_left_click", json!({"coordinate": at})),
        ("computer_scroll", json!({"coordinate": at, "scroll_direction": "down", "scroll_amount": 1})),
        ("computer_type", json!({"text": "refused"})),
        ("computer_key", json!({"text": "ctrl+a"})),
    ] {
        let error = agent.client.call_err(tool, arguments);
        assert!(error.contains("\"another-app\""), "{tool}: {error}");
    }
    assert_eq!(probe.events(), []);
    for (tool, arguments) in [
        ("computer_screenshot", json!({})),
        ("computer_zoom", json!({"region": [at[0], at[1], at[0].as_i64().unwrap() + 9, at[1].as_i64().unwrap() + 9]})),
    ] {
        let image = decode(&agent.call(tool, arguments));
        assert!(image.pixels().all(|p| p.0 == [0, 0, 0, 255]), "{tool} shows another app");
    }
}

// ---- HTTP and the app ------------------------------------------------------

fn http_needs_the_token(probe: &Probe) {
    const TOKEN: &str = "a-token-for-this-test";
    // Ask the OS for a free port.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let server = Command::new(env!("CARGO_BIN_EXE_anycomputer"))
        .args(["http", "--port", &port.to_string()])
        .env("ANYCOMPUTER_TOKEN", TOKEN)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let refused = wait_for(ARRIVAL, || post(port, None, None, "{}").ok()).expect("the server to start");
    assert_eq!(refused.status, 401);
    assert_eq!(post(port, Some("wrong"), None, "{}").unwrap().status, 401);

    let mut agent = Agent::new(probe, Client::http(port, TOKEN, server));
    click_and_type(&mut agent);
}

fn click_and_type(agent: &mut Agent) {
    let probe = agent.probe;
    probe.focus();
    let target = (70, 50);
    let coordinate = agent.at(target);
    agent.call("computer_left_click", json!({"coordinate": coordinate}));
    expect(probe, buttons, vec![Some((Button::Left, 1, NONE)), None]);
    agent.assert_near(press_positions(&probe.events())[0], target);
    agent.call("computer_type", json!({"text": "Over HTTP"}));
    expect_text(probe, "Over HTTP");
}

fn app_drives_the_desktop(probe: &Probe) {
    const PORT: u16 = 8765;
    let Some(app) = std::env::var_os("ANYCOMPUTER_APP") else {
        println!("skipped: set ANYCOMPUTER_APP to the app's executable to test it");
        return;
    };
    assert!(post(PORT, None, None, "{}").is_err(), "port {PORT} is taken; is the app already running?");
    #[cfg(target_os = "linux")]
    let keymap = probe.keymap();

    // On Linux, keep the app's data apart from the user's.
    let data = if cfg!(target_os = "macos") {
        PathBuf::from(std::env::var_os("HOME").unwrap()).join("Library/Application Support")
    } else {
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("app-data")
    };
    // This test ends with control paused, which the app remembers. Start
    // without that, and put back what was there.
    let settings = data.join("dev.anyuse.anycomputer/settings.json");
    let settings_before = std::fs::read(&settings).ok();
    let _ = std::fs::remove_file(&settings);
    let server = Command::new(app).env("XDG_DATA_HOME", &data).stdin(Stdio::null()).spawn().unwrap();
    wait_for(Duration::from_secs(30), || post(PORT, None, None, "{}").ok()).expect("the app to start its server");
    let token = std::fs::read_to_string(data.join("dev.anyuse.anycomputer/token")).unwrap();

    let mut agent = Agent::new(probe, Client::http(PORT, token.trim(), server));
    click_and_type(&mut agent);

    // It keeps agents off its own window, wherever that opened. Scrolling is
    // harmless everywhere else.
    let (width, height) = agent.shot;
    let on_app_window = (1..8).flat_map(|x| (1..6).map(move |y| json!([width * x / 8, height * y / 6]))).any(|at| {
        let scroll = json!({"coordinate": at, "scroll_direction": "down", "scroll_amount": 1});
        let result = agent.client.try_call("computer_scroll", scroll);
        result.is_error() && result.text().contains("anycomputer window")
    });
    assert!(on_app_window, "no point on the screen was refused as the app's own window");

    // The pause hotkey works from any app, and agents can't undo it.
    probe.focus();
    let hotkey = if cfg!(target_os = "macos") { "cmd+shift+Escape" } else { "ctrl+shift+Escape" };
    agent.call("computer_key", json!({"text": hotkey}));
    let paused = wait_for(ARRIVAL, || {
        let result = agent.client.try_call("computer_cursor_position", json!({}));
        result.is_error().then(|| result.text())
    });
    let reason = paused.expect("the hotkey to pause control");
    assert!(reason.contains("paused"), "{reason}");
    agent.client.call_err("computer_screenshot", json!({}));

    // It cleans up when it is asked to stop.
    agent.client.stop(Stop::Terminate);
    let saved = std::fs::read_to_string(&settings).unwrap();
    match settings_before {
        Some(before) => std::fs::write(&settings, before).unwrap(),
        None => std::fs::remove_file(&settings).unwrap(),
    }
    assert!(saved.contains(r#""paused": true"#), "the app forgot that control was paused: {saved}");
    #[cfg(target_os = "linux")]
    assert!(probe.keymap() == keymap, "the app left the keyboard layout changed");
}
