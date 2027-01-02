//! The two processes of the guard, and what they say to each other.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycomputer_away::session::{End, LOCK_SCREEN_DRAWN, Mode, Session, Step};
use anycomputer_away_plugin::{QUESTION, YES};
use anyhow::{Context, Result, ensure};

use crate::Run;
use crate::os::cover::Cover;
use crate::os::input::{self, Tap};
use crate::os::{is_app, lock, lock_screen, socket_path};

/// Long enough for macOS to settle after an unlock.
const SETTLE: Duration = Duration::from_secs(1);
/// How often the worker shows that it isn't stuck, and for how long its parent
/// does without. It starts with more, as it has to open its windows first.
const BEAT: Duration = Duration::from_millis(500);
const STUCK: Duration = Duration::from_secs(3);
const START: Duration = Duration::from_secs(10);
/// How long after the allowed time the worker may still be locking the Mac.
const OVERTIME: Duration = Duration::from_secs(10);
/// The line for a sign of life. The parent doesn't pass the worker's on, but gives
/// its own, so that the app can lock the Mac if both are stuck.
const ALIVE: &str = ".";

enum News {
    Used,
    End(End),
    /// The plug-in asks; the answer goes back.
    Asked(Sender<bool>),
}

/// For the log. Unlike `println!`, it doesn't panic if nobody reads it any more,
/// which would end the process before it has locked the Mac.
fn say(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

/// A clock that goes on while the Mac sleeps.
fn now() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `time` is valid for writing.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// Lock the Mac, and don't come back before it is locked.
fn lock_for_sure() {
    while !lock::is_locked() {
        lock::lock();
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Run the worker, and lock the Mac if it gets stuck, or ends in any other way
/// than it should.
pub fn supervise(run: &Run) -> Result<i32> {
    ensure!(lock::can_lock(), "this computer can't be locked from here");
    let refused = match start_worker(run) {
        Ok((worker, seen, log)) => match watch(worker, &seen, &log, now() + Duration::from_secs(run.lasts)) {
            Some(code) => return Ok(code),
            None => "see above".into(),
        },
        Err(e) => format!("{e:#}"),
    };
    // The person may have left already, as they think that the Mac is covered.
    if !run.unlock {
        lock_for_sure();
    }
    say(&format!("not started: {refused}"));
    Ok(REFUSED)
}

/// When the worker last showed that it isn't stuck.
type Seen = Arc<Mutex<Duration>>;

fn start_worker(run: &Run) -> Result<(Child, Seen, SyncSender<String>)> {
    // SAFETY: no preconditions.
    ensure!(is_app(unsafe { libc::getppid() }), "only the anycomputer app may start this");
    let mut command = Command::new(std::env::current_exe()?);
    command.args(["run", "--worker", "--lasts", &run.lasts.to_string(), "--idle", &run.idle.to_string()]);
    command.args(["--agent", &run.agent.to_string()]);
    if run.unlock {
        command.arg("--unlock");
    }
    let mut worker = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let mut to_worker = worker.stdin.take().context("no input for the worker")?;
    let from_worker = worker.stdout.take().context("no output of the worker")?;
    // Ends with the app's input, which closes the worker's too.
    std::thread::spawn(move || {
        let mut buf = [0; 256];
        let mut from_app = std::io::stdin().lock();
        while let Ok(len @ 1..) = from_app.read(&mut buf) {
            if to_worker.write_all(&buf[..len]).is_err() {
                break;
            }
        }
    });
    // Two threads, so that an app that doesn't read the log can't hide the signs
    // of life. What doesn't fit is lost.
    let (pass_on, lines) = mpsc::sync_channel::<String>(100);
    std::thread::spawn(move || lines.iter().for_each(|line| say(&line)));
    let seen = Arc::new(Mutex::new(now() + START));
    let sees = seen.clone();
    let log = pass_on.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(from_worker).lines().map_while(Result::ok) {
            *sees.lock().unwrap() = now();
            if line != ALIVE {
                let _ = pass_on.try_send(line);
            }
        }
    });
    Ok((worker, seen, log))
}

/// Until the worker is gone and the Mac is safe. `None` if the worker refused,
/// before it covered or unlocked anything.
fn watch(mut worker: Child, seen: &Seen, log: &SyncSender<String>, until: Duration) -> Option<i32> {
    let mut next_beat = now();
    let why = loop {
        match worker.try_wait() {
            Ok(Some(status)) if status.success() => return Some(0),
            Ok(Some(status)) if status.code() == Some(REFUSED) => return None,
            Ok(Some(status)) => break format!("the worker ended with {status}"),
            Ok(None) => {}
            Err(e) => break format!("can't watch the worker: {e}"),
        }
        let seen = *seen.lock().unwrap();
        if now() > seen + STUCK {
            break "the worker is stuck".into();
        }
        if now() > until + OVERTIME && !lock::is_locked() {
            break "the worker went on after the allowed time".into();
        }
        if now() >= next_beat {
            let _ = log.try_send(ALIVE.into());
            next_beat = now() + BEAT;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    lock_for_sure();
    std::thread::sleep(LOCK_SCREEN_DRAWN);
    lock_for_sure();
    // Only now, as its cover goes with it. A stuck worker may also keep the
    // person's password from the lock screen.
    let _ = worker.kill();
    let _ = worker.wait();
    // In case it was unlocked through the plug-in since.
    lock_for_sure();
    say(&why);
    Some(1)
}

const REFUSED: i32 = 2;

pub fn work(run: &Run) -> Result<i32> {
    // If its parent is stuck, the worker must not wait for it to read.
    // SAFETY: a valid file descriptor.
    unsafe {
        let output = std::io::stdout().as_raw_fd();
        let flags = libc::fcntl(output, libc::F_GETFL);
        libc::fcntl(output, libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    let (tell, news) = mpsc::channel();
    match prepare(run, &tell) {
        Ok((session, cover, tap)) => Ok(attend(session, cover, tap, tell, &news, run)),
        Err(e) => {
            say(&format!("refused: {e:#}"));
            Ok(REFUSED)
        }
    }
}

/// Everything that can go wrong, before the Mac is unlocked. The cover is last.
fn prepare(run: &Run, tell: &Sender<News>) -> Result<(Session, Cover, Tap)> {
    // SAFETY: no preconditions.
    let parent = std::fs::canonicalize(lock::path_of(unsafe { libc::getppid() })?)?;
    ensure!(parent == std::fs::canonicalize(std::env::current_exe()?)?, "the guard starts its worker itself");
    ensure!(lock::can_lock(), "this computer can't be locked from here");
    ensure!(lock::on_console(), "another user's session is on the screen");
    let mode = if run.unlock { Mode::Unlock } else { Mode::Cover };
    if mode == Mode::Unlock {
        listen(tell.clone()).context("can't listen for the plug-in")?;
    }
    read_app(tell.clone());
    let touched = tell.clone();
    let tap = Tap::start(run.agent, move |why| drop(touched.send(News::End(why))))?;
    let cover = Cover::show()?;
    let session =
        Session::new(mode, now(), lock::is_locked(), Duration::from_secs(run.lasts), Duration::from_secs(run.idle))
            .map_err(anyhow::Error::msg)?;
    Ok((session, cover, tap))
}

/// Keep to the session's rules until it may end.
fn attend(
    mut session: Session,
    mut cover: Cover,
    tap: Tap,
    tell: Sender<News>,
    news: &Receiver<News>,
    run: &Run,
) -> i32 {
    say("covered");
    // Until the end, so that the cover stays visible and macOS doesn't lock.
    if cfg!(target_os = "macos") {
        let pid = std::process::id().to_string();
        if Command::new("/usr/bin/caffeinate").args(["-d", "-u", "-w", &pid]).spawn().is_err() {
            session.end(now(), End::Blind);
        }
    }
    let may_try = Arc::new(AtomicBool::new(run.unlock));
    if run.unlock {
        try_lock_screen(may_try.clone(), tell);
    }
    let mut working_since = None;
    let (mut next_beat, mut next_refit) = (now(), now());
    loop {
        if now() >= next_beat {
            say(ALIVE);
            next_beat = now() + BEAT;
        }
        for item in news.try_iter() {
            match item {
                News::Used => session.used(now()),
                News::End(why) => session.end(now(), why),
                News::Asked(answer) => {
                    let yes = session.ask(now());
                    let _ = answer.send(yes);
                    say(&format!("the plug-in asked: {}", if yes { "yes" } else { "no" }));
                }
            }
        }
        let locked = lock::is_locked();
        tap.keep_input(session.keeps_input(locked));
        // Also while ending: a new display would show the desktop until then.
        if !cover.fits() {
            session.end(now(), End::Displays);
            if now() >= next_refit {
                cover.refit();
                next_refit = now() + Duration::from_millis(200);
            }
        }
        if session.is_working() {
            let since = *working_since.get_or_insert_with(now);
            if !tap.works() || (now() > since + SETTLE && input::keyboard_is_hidden()) {
                session.end(now(), End::Blind);
            }
            if !lock::on_console() {
                session.end(now(), End::OtherUser);
            }
        }
        may_try.store(session.is_unlocking(), Ordering::SeqCst);
        match session.step(now(), locked) {
            Step::Wait => {}
            Step::Lock => {
                let status = lock::lock();
                say(&format!("locking: {status}"));
            }
            Step::Leave(why) => {
                say(&format!("left: {why:?}"));
                return 0;
            }
        }
        cover.wait(Duration::from_millis(50));
    }
}

/// Try an unlock at the lock screen, just once, as macOS counts a refused try as
/// a wrong password. On a thread of its own: the lock screen can take long to
/// answer, and the session has to go on.
fn try_lock_screen(may_try: Arc<AtomicBool>, tell: Sender<News>) {
    std::thread::spawn(move || {
        while may_try.load(Ordering::SeqCst) {
            match lock_screen::submit(|| may_try.load(Ordering::SeqCst)) {
                Ok(true) => return,
                Ok(false) => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => {
                    say(&format!("the lock screen: {e:#}"));
                    let _ = tell.send(News::End(End::UnlockFailed));
                    return;
                }
            }
        }
    });
}

fn read_app(tell: Sender<News>) {
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let item = match line.as_deref() {
                Ok("stop") => News::End(End::Stopped),
                Ok(_) => News::Used,
                Err(_) => break,
            };
            if tell.send(item).is_err() {
                return;
            }
        }
        let _ = tell.send(News::End(End::AppGone));
    });
}

/// Answer the plug-in, which runs as root, and nobody else.
fn listen(tell: Sender<News>) -> Result<()> {
    // SAFETY: no preconditions.
    let path = socket_path(unsafe { libc::getuid() });
    if let Err(e) = std::fs::remove_file(&path) {
        ensure!(e.kind() == std::io::ErrorKind::NotFound, "{}: {e}", path.display());
    }
    let listener = UnixListener::bind(&path).with_context(|| path.display().to_string())?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    let busy = Arc::new(AtomicBool::new(false));
    std::thread::spawn(move || {
        for mut plugin in listener.incoming().flatten() {
            if !input::is_root(&plugin) || busy.swap(true, Ordering::SeqCst) {
                continue;
            }
            let (tell, busy) = (tell.clone(), busy.clone());
            std::thread::spawn(move || {
                let mut question = [0];
                let _ = plugin.set_read_timeout(Some(SETTLE));
                if plugin.read_exact(&mut question).is_ok() && question[0] == QUESTION {
                    let (answer, answered) = mpsc::channel();
                    let _ = tell.send(News::Asked(answer));
                    let yes = answered.recv_timeout(SETTLE).unwrap_or(false);
                    let _ = plugin.write_all(&[if yes { YES } else { b'0' }]);
                }
                busy.store(false, Ordering::SeqCst);
            });
        }
    });
    Ok(())
}
