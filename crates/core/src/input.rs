//! Mouse and keyboard injection.
//!
//! `enigo` handles are not `Send` on every platform, so one dedicated OS
//! thread owns the handle and runs jobs sent to it. All coordinates here are
//! global logical coordinates (see `screen.rs`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(not(windows))]
use enigo::Coordinate;
use enigo::{Axis, Button, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use tokio::sync::oneshot;

use crate::Error;
use crate::keys::Chord;

type Job = Box<dyn FnOnce(&mut Enigo, &Stop) -> Result<(), Error> + Send>;
type JobSender = mpsc::Sender<(Job, oneshot::Sender<Result<(), Error>>)>;

/// Handle to the input thread. The thread is started on first use, and
/// again after a failed start, so the server can come up (and take
/// screenshots) before macOS Accessibility is granted, and starts working
/// as soon as it is, without a restart.
#[derive(Default)]
pub struct Input {
    state: Mutex<Starter>,
    stop: Arc<Stop>,
}

/// Set when the server is stopping. Actions that take a while check it as they
/// go, so that stopping the server also stops the agent's input.
#[derive(Default)]
struct Stop(AtomicBool);

impl Stop {
    fn check(&self) -> Result<(), Error> {
        if self.0.load(Ordering::SeqCst) {
            return Err(Error::Input("the server is stopping".into()));
        }
        Ok(())
    }

    /// Sleep, but wake up and fail if the server stops.
    fn sleep(&self, duration: Duration) -> Result<(), Error> {
        const POLL: Duration = Duration::from_millis(20);
        let start = Instant::now();
        loop {
            self.check()?;
            let left = duration.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Ok(());
            }
            thread::sleep(left.min(POLL));
        }
    }
}

#[derive(Default)]
struct Starter {
    tx: Option<JobSender>,
    thread: Option<thread::JoinHandle<()>>,
    /// The macOS permission prompt is shown on the first attempt only.
    prompted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

impl Input {
    /// The input thread's sender, starting the thread if needed. Fails if the
    /// OS refuses an input connection (no X display, or on macOS while
    /// Accessibility permission is not granted).
    fn sender(&self) -> Result<JobSender, Error> {
        let mut state = self.state.lock().unwrap();
        self.stop.check()?;
        if let Some(tx) = &state.tx {
            return Ok(tx.clone());
        }
        let prompt = !std::mem::replace(&mut state.prompted, true);
        // After the first attempt, don't spawn a thread that is bound to fail
        // (and log an error) on every action until Accessibility is granted.
        #[cfg(target_os = "macos")]
        if !prompt && !crate::macos::accessibility_granted() {
            return Err(start_error(enigo::NewConError::NoPermission));
        }
        let (tx, rx) = mpsc::channel::<(Job, oneshot::Sender<Result<(), Error>>)>();
        let (ready_tx, ready_rx) = mpsc::channel();
        let stop = self.stop.clone();
        let thread = thread::Builder::new()
            .name("input".into())
            .spawn(move || {
                let settings = Settings { open_prompt_to_get_permissions: prompt, ..Settings::default() };
                let mut enigo = match Enigo::new(&settings) {
                    Ok(e) => {
                        let _ = ready_tx.send(Ok(()));
                        e
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(start_error(e)));
                        return;
                    }
                };
                for (job, reply) in rx {
                    let _ = reply.send(stop.check().and_then(|()| job(&mut enigo, &stop)));
                }
            })
            .map_err(|e| Error::Input(e.to_string()))?;
        ready_rx.recv().map_err(|_| Error::Input("input thread died".into()))??;
        state.tx = Some(tx.clone());
        state.thread = Some(thread);
        Ok(tx)
    }

    /// Cut the current action short, refuse any others, and close the
    /// connection to the OS. Keys that are held are let go. On X11,
    /// enigo borrows unused keys for characters that the layout has no key for,
    /// and only gives them back here. If processes exit without this, the X
    /// server runs out of them, and then refuses new input connections.
    pub fn close(&self) {
        self.stop.0.store(true, Ordering::SeqCst);
        let mut state = self.state.lock().unwrap();
        state.tx = None;
        if let Some(thread) = state.thread.take() {
            let _ = thread.join();
        }
    }

    async fn run(
        &self,
        job: impl FnOnce(&mut Enigo, &Stop) -> Result<(), Error> + Send + 'static,
    ) -> Result<(), Error> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.sender()?.send((Box::new(job), reply_tx)).map_err(|_| Error::Input("input thread stopped".into()))?;
        reply_rx.await.map_err(|_| Error::Input("input thread stopped".into()))?
    }

    pub async fn location(&self) -> Result<(i32, i32), Error> {
        let (tx, rx) = oneshot::channel();
        self.run(move |e, _| {
            let _ = tx.send(e.location().map_err(input_err)?);
            Ok(())
        })
        .await?;
        rx.await.map_err(|_| Error::Input("no location".into()))
    }

    pub async fn move_to(&self, x: i32, y: i32) -> Result<(), Error> {
        self.run(move |e, _| move_settled(e, x, y)).await
    }

    /// Click `count` times at the current position, with `modifiers` held.
    pub async fn click(&self, button: Button, count: u32, modifiers: Vec<Key>) -> Result<(), Error> {
        self.run(move |e, _| {
            restart_click_count(e)?;
            with_held(e, &modifiers, |e| {
                for i in 0..count {
                    if i > 0 {
                        thread::sleep(Duration::from_millis(40));
                    }
                    e.button(button, Direction::Click).map_err(input_err)?;
                }
                Ok(())
            })
        })
        .await
    }

    pub async fn button(&self, button: Button, direction: Direction) -> Result<(), Error> {
        self.run(move |e, _| {
            if direction != Direction::Release {
                restart_click_count(e)?;
            }
            e.button(button, direction).map_err(input_err)
        })
        .await
    }

    /// Press at `from`, glide to `to` in small steps (many apps ignore a
    /// single jump), release.
    pub async fn drag(&self, from: (i32, i32), to: (i32, i32)) -> Result<(), Error> {
        self.run(move |e, stop| {
            restart_click_count(e)?;
            move_settled(e, from.0, from.1)?;
            e.button(Button::Left, Direction::Press).map_err(input_err)?;
            let result = (|| {
                const STEPS: i32 = 12;
                for i in 1..=STEPS {
                    stop.sleep(Duration::from_millis(12))?;
                    let x = from.0 + (to.0 - from.0) * i / STEPS;
                    let y = from.1 + (to.1 - from.1) * i / STEPS;
                    move_pointer(e, x, y)?;
                }
                settle(e, to.0, to.1)
            })();
            // Always release, even if a move failed.
            let release = e.button(Button::Left, Direction::Release).map_err(input_err);
            result.and(release)
        })
        .await
    }

    pub async fn scroll(&self, direction: ScrollDirection, amount: u32, modifiers: Vec<Key>) -> Result<(), Error> {
        let amount = amount as i32;
        let (len, axis) = match direction {
            ScrollDirection::Up => (-amount, Axis::Vertical),
            ScrollDirection::Down => (amount, Axis::Vertical),
            ScrollDirection::Left => (-amount, Axis::Horizontal),
            ScrollDirection::Right => (amount, Axis::Horizontal),
        };
        self.run(move |e, _| with_held(e, &modifiers, |e| e.scroll(len, axis).map_err(input_err))).await
    }

    pub async fn type_text(&self, text: String) -> Result<(), Error> {
        self.run(move |e, stop| {
            let text = text.replace("\r\n", "\n").replace('\r', "\n");
            let chars: Vec<char> = text.chars().collect();
            for chunk in chars.chunks(TYPE_AT_ONCE) {
                type_chunk(e, chunk, stop)?;
            }
            Ok(())
        })
        .await
    }

    pub async fn press_chords(&self, chords: Vec<Chord>) -> Result<(), Error> {
        self.run(move |e, stop| {
            for chord in chords {
                // Pressing all keys in order and releasing in reverse is
                // clicking the last one with the others held.
                with_held(e, &chord.keys, |_| Ok(()))?;
                pace(2 * chord.keys.len() as u32, stop)?;
                stop.sleep(Duration::from_millis(15))?;
            }
            Ok(())
        })
        .await
    }

    pub async fn hold_chord(&self, chord: Chord, duration: Duration) -> Result<(), Error> {
        self.run(move |e, stop| with_held(e, &chord.keys, |_| stop.sleep(duration))).await
    }
}

/// On macOS, replace character keys with the raw keycode that types them on
/// the current layout (plus Shift if needed). enigo's own lookup must run on
/// the main thread and aborts the process from ours; see `macos.rs`.
#[cfg(target_os = "macos")]
fn resolve(keys: &[Key]) -> Result<Vec<Key>, Error> {
    let mut out = Vec::with_capacity(keys.len() + 1);
    for k in keys {
        match k {
            Key::Unicode(c) => {
                let (code, shift) = crate::macos::keycode_for_char(*c)?;
                if shift && !out.contains(&Key::Shift) {
                    out.push(Key::Shift);
                }
                out.push(Key::Other(code as u32));
            }
            other => out.push(*other),
        }
    }
    Ok(out)
}

/// On Windows, replace character keys with the keys that type them on the
/// current layout; see `windows.rs`.
#[cfg(windows)]
fn resolve(keys: &[Key]) -> Result<Vec<Key>, Error> {
    let mut out = Vec::with_capacity(keys.len() + 1);
    for k in keys {
        let expanded = match k {
            Key::Unicode(c) => crate::windows::keys_for_char(*c)?,
            other => vec![*other],
        };
        for key in expanded {
            if !out.contains(&key) {
                out.push(key);
            }
        }
    }
    Ok(out)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn resolve(keys: &[Key]) -> Result<Vec<Key>, Error> {
    Ok(keys.to_vec())
}

/// How many characters to type before a pause, so that long texts don't overrun
/// the event queue. On macOS, as many as enigo puts in one event.
const TYPE_AT_ONCE: usize = if cfg!(target_os = "macos") { 20 } else { 50 };
const TYPE_PAUSE: Duration = Duration::from_millis(10);

/// Wait as long as enigo wants between events. On macOS, it adds 20 ms to a
/// total for each one, and sleeps for what is left of that when it is dropped:
/// after a long text, that would hold up the next click, or quitting.
fn pace(events: u32, stop: &Stop) -> Result<(), Error> {
    let per_event = if cfg!(target_os = "macos") { Duration::from_millis(20) } else { Duration::ZERO };
    stop.sleep(per_event * events)
}

/// Press Return and Tab ourselves: for line breaks, enigo's `text` presses the
/// Linefeed key on X11 (which most apps ignore), adds an invisible character
/// on macOS, and types them twice on Windows.
fn type_chunk(e: &mut Enigo, chunk: &[char], stop: &Stop) -> Result<(), Error> {
    for part in chunk.split_inclusive(|c| matches!(c, '\n' | '\t')) {
        let (key, text) = match part.split_last() {
            Some(('\n', text)) => (Some(Key::Return), text),
            Some(('\t', text)) => (Some(Key::Tab), text),
            _ => (None, part),
        };
        if !text.is_empty() {
            e.text(&text.iter().collect::<String>()).map_err(input_err)?;
            pace(1, stop)?;
        }
        if let Some(key) = key {
            e.key(key, Direction::Click).map_err(input_err)?;
            pace(2, stop)?;
        }
    }
    stop.sleep(TYPE_PAUSE)
}

#[cfg(not(windows))]
fn move_pointer(e: &mut Enigo, x: i32, y: i32) -> Result<(), Error> {
    e.move_mouse(x, y, Coordinate::Abs).map_err(input_err)
}

#[cfg(windows)]
fn move_pointer(_: &mut Enigo, x: i32, y: i32) -> Result<(), Error> {
    crate::windows::move_pointer(x, y)
}

/// Move the pointer and wait until the OS reports it there. On macOS the
/// move is applied asynchronously, and enigo posts button events at the
/// *reported* position: without this, a click right after a move lands where
/// the pointer used to be (and warps it back there).
fn move_settled(e: &mut Enigo, x: i32, y: i32) -> Result<(), Error> {
    move_pointer(e, x, y)?;
    settle(e, x, y)
}

fn settle(e: &mut Enigo, x: i32, y: i32) -> Result<(), Error> {
    const POLL: Duration = Duration::from_millis(2);
    const LIMIT: Duration = Duration::from_millis(250);
    let start = Instant::now();
    loop {
        let (px, py) = e.location().map_err(input_err)?;
        if (px - x).abs() <= 1 && (py - y).abs() <= 1 {
            return Ok(());
        }
        if start.elapsed() >= LIMIT {
            return Err(Error::Input(format!("the pointer did not reach ({x}, {y}); it is at ({px}, {py})")));
        }
        thread::sleep(POLL);
    }
}

/// On macOS, each press says whether it is a click, a double-click and so on.
/// enigo counts any press soon after the last one, even in another place or from
/// another action, so two quick clicks on two buttons arrive as a double-click
/// on the second. Only a new handle starts from one again.
#[cfg(target_os = "macos")]
fn restart_click_count(e: &mut Enigo) -> Result<(), Error> {
    let settings = Settings { open_prompt_to_get_permissions: false, ..Settings::default() };
    *e = Enigo::new(&settings).map_err(start_error)?;
    Ok(())
}

/// Elsewhere, apps do the counting, by time and place.
#[cfg(not(target_os = "macos"))]
fn restart_click_count(_: &mut Enigo) -> Result<(), Error> {
    Ok(())
}

/// Press `keys` in order, run `f`, then release them in reverse order. Keys
/// are released even when `f` fails so nothing is left stuck down. Every key
/// press goes through here, so character keys are resolved here.
fn with_held(e: &mut Enigo, keys: &[Key], f: impl FnOnce(&mut Enigo) -> Result<(), Error>) -> Result<(), Error> {
    let keys = resolve(keys)?;
    let mut pressed = Vec::with_capacity(keys.len());
    let mut result = Ok(());
    for k in &keys {
        match e.key(*k, Direction::Press) {
            Ok(()) => pressed.push(*k),
            Err(err) => {
                result = Err(input_err(err));
                break;
            }
        }
    }
    if result.is_ok() {
        result = f(e);
    }
    for k in pressed.iter().rev() {
        let _ = e.key(*k, Direction::Release);
    }
    result
}

fn start_error(e: enigo::NewConError) -> Error {
    #[cfg(target_os = "macos")]
    if matches!(e, enigo::NewConError::NoPermission) {
        let pane = crate::macos::control_pane();
        return Error::Input(crate::macos::missing_permission(pane, pane, "retry"));
    }
    Error::Input(format!("cannot open input connection: {e}"))
}

fn input_err(e: enigo::InputError) -> Error {
    Error::Input(e.to_string())
}
