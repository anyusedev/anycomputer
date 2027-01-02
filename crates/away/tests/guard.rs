//! Runs the guard's real processes on a pretended Mac (src/pretend.rs), and ends
//! them in every way that could leave it open.
#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const COVERED: &str = "covered 1";
const SAFE: &str = "cover gone, locked";
const OPEN: &str = "COVER GONE, NOT LOCKED";

struct Mac {
    folder: PathBuf,
    guard: Child,
}

impl Mac {
    /// A Mac that isn't locked, and a guard that should cover it for a minute.
    fn new(name: &str, files: &[&str]) -> Self {
        let folder = std::env::temp_dir().join(format!("away-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("displays"), "1").unwrap();
        for file in files {
            std::fs::write(folder.join(file), "").unwrap();
        }
        let guard = Command::new(env!("CARGO_BIN_EXE_anycomputer-guard"))
            .args(["run", "--lasts", "60", "--agent", &std::process::id().to_string()])
            .env("AWAY_PRETEND", &folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self { folder, guard }
    }

    fn covered(name: &str, files: &[&str]) -> Self {
        let mac = Self::new(name, files);
        mac.wait_for(COVERED);
        mac
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.folder.join("log")).unwrap_or_default()
    }

    fn wait(&self, what: &str, done: impl Fn() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(15), "no {what}:\n{}", self.log());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_for(&self, line: &str) {
        self.wait(line, || self.log().lines().any(|l| l == line));
    }

    fn is_locked(&self) -> bool {
        self.folder.join("locked").exists()
    }

    fn wait_for_lock(&self) {
        self.wait("lock", || self.is_locked());
    }

    fn let_lock(&self) {
        std::fs::write(self.folder.join("lock-works"), "").unwrap();
    }

    fn worker(&self) -> i32 {
        let pid = self.guard.id();
        let children = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap();
        children.split_whitespace().next().unwrap().parse().unwrap()
    }

    fn signal(pid: i32, signal: i32) {
        // SAFETY: a process of this test.
        assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
    }

    fn end(mut self) -> (i32, String) {
        let code = self.guard.wait().unwrap().code().unwrap_or(-1);
        let log = self.log();
        assert!(!log.contains(OPEN), "{log}");
        assert!(self.is_locked(), "{log}");
        std::fs::remove_dir_all(&self.folder).unwrap();
        (code, log)
    }
}

/// A test that fails must not leave its guard behind, trying to lock forever.
impl Drop for Mac {
    fn drop(&mut self) {
        let _ = std::fs::write(self.folder.join("lock-works"), "");
    }
}

#[test]
fn locks_when_the_work_is_done() {
    use std::io::Write;
    let mut mac = Mac::covered("done", &["lock-works"]);
    assert!(!mac.is_locked());
    mac.guard.stdin.as_mut().unwrap().write_all(b"used\nstop\n").unwrap();
    let (code, log) = mac.end();
    assert!(code == 0 && log.ends_with(&format!("{SAFE}\n")), "{log}");
}

/// Nobody reads the output any more, and the first tries to lock fail.
#[test]
fn locks_after_the_app_is_gone() {
    let mut mac = Mac::covered("app-gone", &[]);
    drop((mac.guard.stdin.take(), mac.guard.stdout.take()));
    mac.wait_for("locking failed");
    std::thread::sleep(Duration::from_secs(1));
    assert!(mac.guard.try_wait().unwrap().is_none(), "it gave up");
    mac.let_lock();
    assert_eq!(mac.end().0, 0);
}

/// As above, but it is the parent that has to lock.
#[test]
fn locks_after_the_app_and_the_worker_are_gone() {
    let mut mac = Mac::covered("both-gone", &[]);
    drop(mac.guard.stdout.take());
    Mac::signal(mac.worker(), libc::SIGKILL);
    mac.wait_for("locking failed");
    drop(mac.guard.stdin.take());
    std::thread::sleep(Duration::from_secs(1));
    mac.let_lock();
    assert_eq!(mac.end().0, 1);
}

#[test]
fn locks_when_the_worker_is_stuck() {
    let mac = Mac::covered("stuck", &["lock-works"]);
    Mac::signal(mac.worker(), libc::SIGSTOP);
    mac.wait_for_lock();
    assert_eq!(mac.end().0, 1);
}

#[test]
fn locks_when_the_parent_is_killed() {
    let mac = Mac::covered("parent", &["lock-works"]);
    Mac::signal(mac.guard.id() as i32, libc::SIGKILL);
    mac.wait_for(SAFE);
    mac.end();
}

/// The parent doesn't take a working worker for a stuck one.
#[test]
fn goes_on_while_all_is_well() {
    let mut mac = Mac::covered("well", &["lock-works"]);
    std::thread::sleep(Duration::from_secs(5));
    assert!(!mac.is_locked(), "{}", mac.log());
    drop(mac.guard.stdin.take());
    let mut output = String::new();
    std::io::Read::read_to_string(mac.guard.stdout.as_mut().unwrap(), &mut output).unwrap();
    let beats = output.lines().filter(|&line| line == ".").count();
    assert!((8..=16).contains(&beats), "the app has to see that it isn't stuck: {output}");
    assert_eq!(mac.end().0, 0);
}

#[test]
fn covers_a_new_display_until_it_is_locked() {
    let mac = Mac::covered("display", &[]);
    std::fs::write(mac.folder.join("displays"), "2").unwrap();
    mac.wait_for("covered 2");
    mac.wait_for("locking failed");
    std::fs::write(mac.folder.join("displays"), "3").unwrap();
    mac.wait_for("covered 3");
    mac.let_lock();
    assert_eq!(mac.end().0, 0);
}

/// The person may have left, and think that it is covered.
#[test]
fn locks_when_it_cannot_start() {
    let mac = Mac::new("refused", &["lock-works", "no-permission"]);
    let (code, log) = mac.end();
    assert!(code == 2 && !log.contains(COVERED), "{log}");
}
