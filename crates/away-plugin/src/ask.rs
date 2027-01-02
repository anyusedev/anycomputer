//! The question to the guard: one byte each way over a Unix socket.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

pub const QUESTION: u8 = b'?';
pub const YES: u8 = b'1';

/// Where the guard of a user listens. The installer makes the folder, which only
/// that user can write to, so nobody else can take the guard's place.
pub fn socket_path(uid: u32) -> PathBuf {
    PathBuf::from(format!("/Library/Application Support/anycomputer/away/{uid}/guard.sock"))
}

/// Whether the guard says yes within `limit`. `trusted` checks who is at the
/// other end, before it is asked anything.
///
/// All of it happens on another thread, as checking a signature can get stuck
/// in other parts of macOS, and a password would wait for it.
pub fn ask(path: &Path, limit: Duration, trusted: impl FnOnce(&UnixStream) -> bool + Send + 'static) -> bool {
    let (tell, told) = mpsc::channel();
    let path = path.to_owned();
    let asking = std::thread::Builder::new().spawn(move || {
        let _ = tell.send(answer(&path, limit, trusted).unwrap_or(false));
    });
    asking.is_ok() && told.recv_timeout(limit).unwrap_or(false)
}

fn answer(path: &Path, limit: Duration, trusted: impl FnOnce(&UnixStream) -> bool) -> std::io::Result<bool> {
    let mut guard = UnixStream::connect(path)?;
    guard.set_read_timeout(Some(limit))?;
    guard.set_write_timeout(Some(limit))?;
    if !trusted(&guard) {
        return Ok(false);
    }
    guard.write_all(&[QUESTION])?;
    let mut reply = [0];
    guard.read_exact(&mut reply)?;
    Ok(reply[0] == YES)
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::time::Instant;

    use super::*;

    const LIMIT: Duration = Duration::from_millis(300);

    /// Ask a guard that does this with the connection.
    fn ask_one(name: &str, trusted: fn(&UnixStream) -> bool, serve: fn(UnixStream)) -> bool {
        let path = std::env::temp_dir().join(format!("away-{}-{name}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || serve(listener.accept().unwrap().0));
        let started = Instant::now();
        let yes = ask(&path, LIMIT, trusted);
        assert!(started.elapsed() < LIMIT * 2, "{name} took {:?}", started.elapsed());
        std::fs::remove_file(&path).unwrap();
        yes
    }

    fn reply(mut guard: UnixStream, byte: u8) {
        let mut question = [0];
        if guard.read_exact(&mut question).is_ok() && question[0] == QUESTION {
            let _ = guard.write_all(&[byte]);
        }
    }

    #[test]
    fn only_a_clear_yes_counts() {
        assert!(ask_one("yes", |_| true, |g| reply(g, YES)));
        assert!(!ask_one("no", |_| true, |g| reply(g, b'0')));
        assert!(!ask_one("hangs-up", |_| true, drop));
        assert!(!ask_one("untrusted", |_| false, |g| reply(g, YES)));
        assert!(!ask(Path::new("/nonexistent/guard.sock"), LIMIT, |_| true));
    }

    /// The password would have to wait for it.
    #[test]
    fn never_waits_longer_than_the_limit() {
        fn stuck() -> bool {
            std::thread::sleep(LIMIT * 10);
            true
        }
        assert!(!ask_one(
            "silent",
            |_| true,
            |_guard| {
                stuck();
            }
        ));
        assert!(!ask_one("stuck-check", |_| stuck(), |g| reply(g, YES)));
    }

    #[test]
    fn the_path_fits_in_an_address() {
        assert!(socket_path(u32::MAX).as_os_str().len() < 104);
    }
}
