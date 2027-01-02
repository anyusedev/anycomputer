//! Everything of the guard that needs a Mac.

mod cover;
mod input;
mod lock;
mod lock_screen;

use std::io::{BufRead, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use anycomputer_away::session::{End, Mode, Session, Step};
use anycomputer_away_plugin::{QUESTION, YES, socket_path, trust};
use anyhow::{Context, Result, ensure};
use objc2::MainThreadMarker;

use crate::Run;
use cover::Cover;
use input::Tap;

/// Long enough for macOS to settle after an unlock.
const SETTLE: Duration = Duration::from_secs(1);

enum News {
    Used,
    End(End),
    /// The plug-in asks; the answer goes back.
    Asked(Sender<bool>),
}

/// A clock that goes on while the Mac sleeps.
fn now() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `time` is valid for writing.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// Run the worker, and lock the Mac if it ends in any other way than it should.
pub fn supervise(run: &Run) -> Result<i32> {
    // SAFETY: no preconditions.
    ensure!(trust::is_app(unsafe { libc::getppid() }), "only the anycomputer app may start this");
    ensure!(lock::can_lock(), "this Mac can't be locked from here");
    let mut command = Command::new(std::env::current_exe()?);
    command.args(["run", "--worker", "--lasts", &run.lasts.to_string(), "--idle", &run.idle.to_string()]);
    command.args(["--agent", &run.agent.to_string()]);
    if run.unlock {
        command.arg("--unlock");
    }
    let mut worker = command.stdin(Stdio::piped()).spawn()?;
    let mut to_worker = worker.stdin.take().context("no input for the worker")?;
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
    let status = worker.wait()?;
    if status.success() {
        return Ok(0);
    }
    println!("the worker ended with {status}");
    // It said what was wrong before it covered or unlocked anything.
    if status.code() == Some(REFUSED) {
        return Ok(REFUSED);
    }
    while !lock::is_locked() {
        lock::lock();
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(1)
}

const REFUSED: i32 = 2;

pub fn work(run: &Run) -> Result<i32> {
    match prepare(run) {
        Ok((session, cover, tap, news)) => Ok(attend(session, cover, tap, &news, run)),
        Err(e) => {
            println!("refused: {e:#}");
            Ok(REFUSED)
        }
    }
}

/// Everything that can go wrong, before the Mac is unlocked. The cover is last.
fn prepare(run: &Run) -> Result<(Session, Cover, Tap, Receiver<News>)> {
    // SAFETY: no preconditions.
    let parent = std::fs::canonicalize(lock::path_of(unsafe { libc::getppid() })?)?;
    ensure!(parent == std::fs::canonicalize(std::env::current_exe()?)?, "the guard starts its worker itself");
    ensure!(lock::can_lock(), "this Mac can't be locked from here");
    ensure!(lock::on_console(), "another user's session is on the screen");
    let (tell, news) = mpsc::channel();
    let mode = if run.unlock { Mode::Unlock } else { Mode::Cover };
    if mode == Mode::Unlock {
        listen(tell.clone()).context("can't listen for the plug-in")?;
    }
    read_app(tell.clone());
    let tap = Tap::start(run.agent, move |why| drop(tell.send(News::End(why))))?;
    let main = MainThreadMarker::new().context("not on the main thread")?;
    let cover = Cover::show(main)?;
    let session =
        Session::new(mode, now(), lock::is_locked(), Duration::from_secs(run.lasts), Duration::from_secs(run.idle))
            .map_err(anyhow::Error::msg)?;
    Ok((session, cover, tap, news))
}

/// Keep to the session's rules until it may end.
fn attend(mut session: Session, cover: Cover, tap: Tap, news: &Receiver<News>, run: &Run) -> i32 {
    println!("covered");
    // Until the end, so that the cover stays visible and macOS doesn't lock.
    let awake = Command::new("/usr/bin/caffeinate").args(["-d", "-u", "-w", &std::process::id().to_string()]).spawn();
    if awake.is_err() {
        session.end(now(), End::Blind);
    }
    let mut tried = !run.unlock;
    let mut working_since = None;
    loop {
        for item in news.try_iter() {
            match item {
                News::Used => session.used(now()),
                News::End(why) => session.end(now(), why),
                News::Asked(answer) => {
                    let yes = session.ask(now());
                    println!("the plug-in asked: {}", if yes { "yes" } else { "no" });
                    let _ = answer.send(yes);
                }
            }
        }
        let locked = lock::is_locked();
        tap.keep_input(session.keeps_input(locked));
        if session.is_working() {
            let since = *working_since.get_or_insert_with(now);
            if !tap.works() || (now() > since + SETTLE && input::keyboard_is_hidden()) {
                session.end(now(), End::Blind);
            }
            if !cover.fits() {
                session.end(now(), End::Displays);
            }
            if !lock::on_console() {
                session.end(now(), End::OtherUser);
            }
        }
        match session.step(now(), locked) {
            Step::Wait => {}
            Step::Lock => lock::lock(),
            Step::Leave(why) => {
                println!("left: {why:?}");
                return 0;
            }
        }
        // Only once: macOS counts a refused try as a wrong password.
        if !tried {
            match lock_screen::submit() {
                Ok(submitted) => tried = submitted,
                Err(e) => {
                    println!("the lock screen: {e:#}");
                    session.end(now(), End::UnlockFailed);
                    tried = true;
                }
            }
        }
        cover.wait(Duration::from_millis(50));
    }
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
