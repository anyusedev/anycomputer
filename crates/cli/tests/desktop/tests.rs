//! The tests, shared by macOS and Linux.

use std::collections::HashMap;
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
    ("opens_an_app_by_name", opens_an_app_by_name),
    ("bad_input_is_an_error_and_does_nothing", bad_input_is_an_error_and_does_nothing),
    ("pauses_when_a_person_moves_the_pointer", pauses_when_a_person_moves_the_pointer),
    ("stopping_the_server_stops_the_agent", stopping_the_server_stops_the_agent),
    ("cancelling_a_call_stops_it", cancelling_a_call_stops_it),
    #[cfg(target_os = "linux")]
    ("leaves_the_keyboard_as_it_was", leaves_the_keyboard_as_it_was),
    ("http_needs_the_token", http_needs_the_token),
    ("app_drives_the_desktop", app_drives_the_desktop),
    ("stdio_goes_through_the_app", stdio_goes_through_the_app),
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
    let data = base64::engine::general_purpose::STANDARD.decode(result.image()).unwrap();
    image::load_from_memory(&data).unwrap().into_rgba8()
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

    // Some things go by the direction, such as a hidden Dock.
    let told: Vec<_> = directions_of(&probe.events(), false).collect();
    assert!(told.ends_with(&[(1, 1), (-1, -1)]) || !cfg!(target_os = "macos"), "{told:?}");
}

/// Which way the system said that the pointer moved, if it did.
fn directions_of(events: &[Event], drag: bool) -> impl Iterator<Item = (i32, i32)> {
    events.iter().filter_map(move |event| match event {
        Event::Move { by: Some((x, y)), dragging, .. } if *dragging == drag => Some((x.signum(), y.signum())),
        _ => None,
    })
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
    let told: Vec<_> = directions_of(&events, true).collect();
    assert!(told.iter().all(|way| *way == (1, 1)), "the drag went right and down, but these say {told:?}");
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
    // Actions wait while a person types, which this was not.
    let started = Instant::now();
    agent.call("computer_key", json!({"text": "shift"}));
    assert!(started.elapsed() < Duration::from_millis(1500), "it took its own keys for a person's");
    expect_text(probe, "one\ntwo\nthree");
}

/// The results also say which window is in front.
#[cfg(target_os = "linux")]
fn opens_an_app_by_name(probe: &Probe) {
    let data = std::env::temp_dir().join(format!("anycomputer-apps-{}", std::process::id()));
    std::fs::create_dir_all(data.join("applications")).unwrap();
    let exec = format!("\"{}\" {} Probeapp %U", std::env::current_exe().unwrap().display(), crate::probe::APP_FLAG);
    let entry = format!("[Desktop Entry]\nType=Application\nName=My Probeapp\nExec={exec}\n");
    std::fs::write(data.join("applications/probe.desktop"), entry).unwrap();

    let env = [("XDG_DATA_HOME", data.to_str().unwrap())];
    let mut agent = Agent::new(probe, Client::stdio_with(&[], &env));
    let front = r#"In front: "Probeapp", window "Hello \"you\""."#;
    assert_eq!(agent.call("computer_open_app", json!({"name": "probeapp"})).text(), format!("OK. {front}"));
    assert_eq!(agent.call("computer_key", json!({"text": "a"})).text(), format!("OK. {front}"));
    unknown_apps_are_explained(&mut agent, "My Probeapp");
    std::fs::remove_dir_all(data).unwrap();
}

#[cfg(target_os = "macos")]
fn opens_an_app_by_name(probe: &Probe) {
    let mut agent = Agent::stdio(probe, &[]);
    for action in ["opens", "switches to"] {
        probe.focus();
        let opened = agent.call("computer_open_app", json!({"name": "calculator"}));
        assert!(opened.text().starts_with(r#"OK. In front: "Calculator""#), "{action}: {}", opened.text());
    }
    Command::new("killall").arg("Calculator").status().unwrap();
    unknown_apps_are_explained(&mut agent, "Calculator");
}

fn unknown_apps_are_explained(agent: &mut Agent, installed: &str) {
    let unknown = agent.client.call_err("computer_open_app", json!({"name": "No Such App"}));
    assert!(unknown.contains("No Such App") && unknown.contains(installed), "{unknown}");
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
    let mut agent = Agent::stdio(probe, &["--no-takeover-detection"]);
    take_over(&mut agent);
    agent.call("computer_left_click", json!({}));
    expect(probe, buttons, vec![Some((Button::Left, 1, NONE)), None]);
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

/// The left, right, top and bottom of the app's yellow notice. Other things on the
/// screen can be just as yellow, such as an icon or the wallpaper, but only the
/// notice has many wide rows that start and end at the same place.
fn yellow_notice(screen: &RgbaImage) -> Option<(u32, u32, u32, u32)> {
    // #fef3c7, which a Mac's screenshot has in the colours of its display.
    let yellow = |x, y| {
        let [r, g, b, _] = screen.get_pixel(x, y).0;
        r > 225 && g > 210 && (25..100).contains(&(i32::from(r) - i32::from(b)))
    };
    let mut rows = HashMap::<(u32, u32), Vec<u32>>::new();
    for y in 0..screen.height() {
        let mut start = None;
        for x in 0..=screen.width() {
            if x < screen.width() && yellow(x, y) {
                start.get_or_insert(x);
            } else if let Some(left) = start.take()
                && x - left > 300
            {
                rows.entry((left, x - 1)).or_default().push(y);
            }
        }
    }
    let ((left, right), rows) = rows.into_iter().max_by_key(|(_, rows)| rows.len())?;
    (rows.len() >= 10).then(|| (left, right, rows[0], rows[rows.len() - 1]))
}

/// Click the second button in the app's yellow notice, like a person: through a
/// server that doesn't belong to the app.
fn resume_and_ignore_the_mouse(shot: (i32, i32)) {
    let mut person = Client::stdio(&["--no-takeover-detection"]);
    // On macOS, the server's own screenshot would take 30 seconds while the app runs.
    let mut screen = || {
        if !cfg!(target_os = "macos") {
            return decode(&person.call("computer_screenshot", json!({})));
        }
        let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("screen.png");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        assert!(Command::new("screencapture").arg("-x").arg(&file).status().unwrap().success());
        image::open(file).unwrap().into_rgba8()
    };
    // A debug build takes up to 2 seconds for each look at the screen.
    let (x, y) = wait_for(Duration::from_secs(30), || {
        let screen = screen();
        let (left, right, top, bottom) = yellow_notice(&screen)?;
        // Where the button is in the notice, as a part of the whole screen.
        let x = (left + (right - left) / 2) as f64 / screen.width() as f64;
        let y = (top as f64 + (bottom - top) as f64 * 0.66) / screen.height() as f64;
        Some((x, y))
    })
    .expect("the app's window to say that the mouse paused control");
    let coordinate = [(x * shot.0 as f64) as i32, (y * shot.1 as f64) as i32];
    person.call("computer_left_click", json!({"coordinate": coordinate}));
}

/// Where the app serves MCP.
const APP_PORT: u16 = 8765;

fn app_answers() -> bool {
    post(APP_PORT, None, None, "{}").is_ok()
}

/// What the app keeps in its data folder. Tests start it without any settings,
/// such as that control is paused. This puts back what was there.
struct AppData {
    folder: PathBuf,
    settings: PathBuf,
    before: Option<Vec<u8>>,
}

impl AppData {
    fn new() -> Self {
        assert!(!app_answers(), "port {APP_PORT} is taken; is the app already running?");
        // On Linux, keep the app's data apart from the user's.
        let folder = if cfg!(target_os = "macos") {
            PathBuf::from(std::env::var_os("HOME").unwrap()).join("Library/Application Support")
        } else {
            PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("app-data")
        };
        let settings = folder.join("dev.anyuse.anycomputer/settings.json");
        let before = std::fs::read(&settings).ok();
        let _ = std::fs::remove_file(&settings);
        Self { folder, settings, before }
    }
}

impl Drop for AppData {
    fn drop(&mut self) {
        let _ = match &self.before {
            Some(before) => std::fs::write(&self.settings, before),
            None => std::fs::remove_file(&self.settings),
        };
    }
}

/// Check whether the app keeps the screen on, which it only does on macOS.
#[track_caller]
fn expect_screen_kept_on(expected: bool) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let kept_on = || {
        let out = Command::new("pmset").args(["-g", "assertions"]).output().unwrap();
        let out = String::from_utf8_lossy(&out.stdout).into_owned();
        out.lines().any(|line| line.contains("(anycomputer-app)") && line.contains("PreventUserIdleDisplaySleep"))
    };
    let found = wait_for(ARRIVAL, || (kept_on() == expected).then_some(()));
    assert!(found.is_some(), "the app keeps the screen on: {}, expected: {expected}", !expected);
}

fn app_drives_the_desktop(probe: &Probe) {
    let Some(app) = std::env::var_os("ANYCOMPUTER_APP") else {
        println!("skipped: set ANYCOMPUTER_APP to the app's executable to test it");
        return;
    };
    #[cfg(target_os = "linux")]
    let keymap = probe.keymap();

    let data = AppData::new();
    std::fs::create_dir_all(data.settings.parent().unwrap()).unwrap();
    let auth_headers = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_anycomputer"));
        command.arg("auth-headers").env("XDG_DATA_HOME", &data.folder).output().unwrap()
    };
    let output = auth_headers();
    assert!(!output.status.success() && output.stdout.is_empty(), "{output:?}");
    assert!(!app_answers(), "asking for the headers started the app");
    let start = |settings: &str| {
        std::fs::write(&data.settings, settings).unwrap();
        let server = Command::new(&app).env("XDG_DATA_HOME", &data.folder).stdin(Stdio::null()).spawn().unwrap();
        wait_for(Duration::from_secs(30), || app_answers().then_some(())).expect("the app to start its server");
        // What tools that connect over HTTP run to get the token.
        let output = auth_headers();
        assert!(output.status.success(), "{output:?}");
        let headers: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let token = headers["Authorization"].as_str().unwrap().strip_prefix("Bearer ").unwrap();
        Agent::new(probe, Client::http(APP_PORT, token, server))
    };
    // Moving the mouse doesn't pause it, as someone may have set in the window.
    let mut agent = start(r#"{"pause_on_mouse_move": false}"#);
    click_and_type(&mut agent);
    expect_screen_kept_on(true);
    let moved_to = (probe.origin.0 + 150, probe.origin.1 + 90);
    probe.move_pointer(moved_to);
    wait_for(ARRIVAL, || (probe.pointer() == moved_to).then_some(())).expect("the pointer to move");
    agent.call("computer_left_click", json!({}));

    // It keeps agents off its own window, wherever that opened. Scrolling is
    // harmless everywhere else.
    let (width, height) = agent.shot;
    let mut refused = |tool: &str, at: (i32, i32)| {
        let mut arguments = json!({"coordinate": [at.0, at.1]});
        if tool == "computer_scroll" {
            arguments["scroll_direction"] = json!("down");
            arguments["scroll_amount"] = json!(1);
        }
        let result = agent.client.try_call(tool, arguments);
        result.is_error() && result.text().contains("anycomputer window")
    };
    let on_app_window = (1..8)
        .flat_map(|x| (1..6).map(move |y| (width * x / 8, height * y / 6)))
        .find(|at| refused("computer_scroll", *at))
        .expect("a point on the screen that is refused as the app's own window");

    // Where another window covers it, a click goes to that one. But the first of
    // two clicks could close it.
    #[cfg(target_os = "macos")]
    {
        let (screen, shot) = (probe.screen, (width, height));
        let point = (on_app_window.0 * screen.0 / shot.0, on_app_window.1 * screen.1 / shot.1);
        let covering = probe.cover(point);
        assert!(!refused("computer_left_click", on_app_window), "a click on the window in front was refused");
        assert!(refused("computer_double_click", on_app_window), "a double-click could reach the app's window");
        drop(covering);
        assert!(refused("computer_left_click", on_app_window), "a click on the app's window went through");
    }
    #[cfg(not(target_os = "macos"))]
    let _ = on_app_window;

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
    expect_screen_kept_on(false);

    // It cleans up when it is asked to stop.
    agent.client.stop(Stop::Terminate);
    let saved = std::fs::read_to_string(&data.settings).unwrap();

    // Without that setting, moving the mouse does pause it.
    let mut agent = start("{}");
    click_and_type(&mut agent);
    probe.move_pointer(moved_to);
    wait_for(ARRIVAL, || (probe.pointer() == moved_to).then_some(())).expect("the pointer to move");
    let reason = agent.client.call_err("computer_screenshot", json!({}));
    assert!(reason.contains("moved the mouse"), "{reason}");

    // Its window opens then. The person chooses not to pause for that again,
    // and what had the keyboard before gets it back.
    resume_and_ignore_the_mouse(agent.shot);
    wait_for(ARRIVAL, || (!agent.client.try_call("computer_cursor_position", json!({})).is_error()).then_some(()))
        .expect("the button to resume control");
    std::thread::sleep(Duration::from_secs(1)); // for the window to close
    // Window managers on Linux don't know the probe's window, so can't go back to it.
    #[cfg(target_os = "linux")]
    probe.focus();
    agent.call("computer_type", json!({"text": "back"}));
    wait_for(ARRIVAL, || probe.text().ends_with("back").then_some(()))
        .expect("the text to arrive in the window before");
    // The screen may turn off again even if the app crashes.
    expect_screen_kept_on(true);
    if cfg!(target_os = "macos") {
        assert!(Command::new("pkill").args(["-KILL", "-x", "anycomputer-app"]).status().unwrap().success());
    }
    agent.client.stop(Stop::Terminate);
    expect_screen_kept_on(false);

    assert!(saved.contains(r#""paused": true"#), "the app forgot that control was paused: {saved}");
    #[cfg(target_os = "linux")]
    assert!(probe.keymap() == keymap, "the app left the keyboard layout changed");
}

fn stdio_goes_through_the_app(probe: &Probe) {
    /// Stops the app, which outlives the clients that started it.
    struct StopApp;
    impl Drop for StopApp {
        fn drop(&mut self) {
            let _ = Command::new("pkill").args(["-x", "anycomputer-app"]).status();
            assert!(
                wait_for(Duration::from_secs(10), || (!app_answers()).then_some(())).is_some()
                    || std::thread::panicking(),
                "the app did not stop"
            );
        }
    }

    if std::env::var_os("ANYCOMPUTER_APP").is_none() {
        println!("skipped: set ANYCOMPUTER_APP to the app's executable to test it");
        return;
    }
    let data = AppData::new();
    probe.focus();
    let (mut first, mut second) = (Client::through_app(&data.folder), Client::through_app(&data.folder));
    std::thread::sleep(Duration::from_millis(500));
    assert!(!app_answers(), "it started the app before a tool was called");

    // Both start it at once, and it doesn't take the focus.
    let stop_app = StopApp;
    first.start_call("computer_cursor_position", json!({}));
    second.call("computer_cursor_position", json!({}));
    first.call("computer_type", json!({"text": "Through the app"}));
    expect_text(probe, "Through the app");
    let running = Command::new("pgrep").args(["-x", "anycomputer-app"]).output().unwrap().stdout;
    assert_eq!(String::from_utf8(running).unwrap().lines().count(), 1, "the app runs more than once");

    // The first screenshot of a server on macOS takes long while another one
    // takes them too, so there has to be only one.
    let mut agents = [first, second].map(|client| {
        let start = Instant::now();
        let agent = Agent::new(probe, client);
        println!("the first screenshot through the app took {:?}", start.elapsed());
        assert!(start.elapsed() < Duration::from_secs(10));
        agent
    });
    let start = Instant::now();
    Agent::stdio(probe, &[]);
    println!("the first screenshot of another server next to the app took {:?}", start.elapsed());

    // Cancelling a call, or ending the client, stops what the app does.
    let text = "Stop Me ".repeat(5000);
    for how in [None, Some(Stop::CloseInput), Some(Stop::Terminate)] {
        probe.focus();
        let mut client = Client::through_app(&data.folder);
        client.start_call("computer_type", json!({"text": text}));
        wait_for(ARRIVAL, || (!probe.text().is_empty()).then_some(())).expect("typing to start");
        match how {
            None => client.cancel_call(),
            Some(how) => client.stop(how),
        }
        std::thread::sleep(Duration::from_millis(1500));
        let typed = probe.text();
        assert!(typed.len() < text.len() && text.starts_with(&typed), "{how:?}: typed {} characters", typed.len());
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(probe.text().len(), typed.len(), "{how:?}: text still arrives");
    }

    // If the person quits the app, the agent can't bring it back.
    drop(stop_app);
    let refused = agents[0].client.call_err("computer_screenshot", json!({}));
    assert!(refused.contains("not running any more"), "{refused}");
    assert!(!app_answers(), "it started the app again");
}
