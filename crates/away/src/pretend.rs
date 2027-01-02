//! A pretended Mac for the tests, which run the real processes of the guard on
//! Linux. It is a folder, named in AWAY_PRETEND: the file `locked` is there while
//! the Mac is locked, locking only works while `lock-works` is, `displays` holds
//! how many there are, and `log` lists what happened.

use std::path::PathBuf;

fn file(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("AWAY_PRETEND").unwrap_or_default()).join(name)
}

fn log(text: &str) {
    use std::io::Write;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(file("log"));
    let _ = log.and_then(|mut log| log.write_all(format!("{text}\n").as_bytes()));
}

pub fn is_app(_pid: i32) -> bool {
    true
}

pub fn socket_path(_uid: u32) -> PathBuf {
    file("guard.sock")
}

pub mod lock {
    use std::path::PathBuf;

    use super::{file, log};

    /// Everywhere but in the tests, this is why nothing runs.
    pub fn can_lock() -> bool {
        std::env::var_os("AWAY_PRETEND").is_some()
    }

    pub fn lock() -> i32 {
        if !file("lock-works").exists() {
            log("locking failed");
            return 1;
        }
        let _ = std::fs::write(file("locked"), "");
        log("locked");
        0
    }

    pub fn is_locked() -> bool {
        file("locked").exists()
    }

    pub fn on_console() -> bool {
        true
    }

    pub fn path_of(pid: i32) -> anyhow::Result<PathBuf> {
        Ok(std::fs::read_link(format!("/proc/{pid}/exe"))?)
    }
}

pub mod cover {
    use std::time::Duration;

    use super::{file, log};

    pub struct Cover(String);

    fn displays() -> String {
        std::fs::read_to_string(file("displays")).unwrap_or_default()
    }

    impl Cover {
        pub fn show() -> anyhow::Result<Self> {
            let mut cover = Self(String::new());
            cover.refit();
            Ok(cover)
        }

        pub fn fits(&self) -> bool {
            self.0 == displays()
        }

        pub fn refit(&mut self) {
            self.0 = displays();
            log(&format!("covered {}", self.0));
        }

        pub fn wait(&self, time: Duration) {
            std::thread::sleep(time);
        }
    }

    impl Drop for Cover {
        fn drop(&mut self) {
            log(if super::lock::is_locked() { "cover gone, locked" } else { "COVER GONE, NOT LOCKED" });
        }
    }
}

pub mod input {
    use std::os::unix::net::UnixStream;

    use anycomputer_away::session::End;

    pub struct Tap;

    impl Tap {
        pub fn start(_agent: i32, _end: impl Fn(End) + Send + 'static) -> anyhow::Result<Self> {
            anyhow::ensure!(!super::file("no-permission").exists(), "no permission");
            Ok(Self)
        }

        pub fn keep_input(&self, _keep: bool) {}

        pub fn works(&self) -> bool {
            true
        }
    }

    pub fn keyboard_is_hidden() -> bool {
        false
    }

    pub fn is_root(_: &UnixStream) -> bool {
        true
    }
}

pub mod lock_screen {
    pub fn submit(go: impl Fn() -> bool) -> anyhow::Result<bool> {
        if go() {
            super::log("tried the lock screen");
        }
        Ok(true)
    }
}
