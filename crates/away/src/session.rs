//! One stretch of work behind the cover: when the Mac may be unlocked, when it
//! has to be locked, and when the cover may go.
//!
//! The cover only goes once the Mac is locked, or the person unlocked it. Every
//! way to end is final: nothing can make the session work again.

use std::time::Duration;

/// How long after a yes the unlock may still come.
const LATE_UNLOCK: Duration = Duration::from_secs(5);
/// The lock screen may be drawn a little after the Mac says that it is locked.
pub const LOCK_SCREEN_DRAWN: Duration = Duration::from_millis(750);
/// How often to ask for the lock while the Mac isn't locked.
const LOCK_AGAIN: Duration = Duration::from_millis(500);
/// The time that an unlock may take in all.
const UNLOCK_WITHIN: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The Mac isn't locked, and stays so behind the cover.
    Cover,
    /// The Mac is locked. It is unlocked for the work, through the plug-in.
    Unlock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Somebody used the keyboard, mouse or trackpad.
    Touched,
    /// The app asked for it, as the work is done.
    Stopped,
    /// The app is gone.
    AppGone,
    /// Until when the person allowed it.
    TimeUp,
    /// The agent did nothing for a while.
    Idle,
    /// A display was added, removed or changed, so it may not be covered.
    Displays,
    /// Another user's session is on the screen.
    OtherUser,
    /// The keyboard can't be watched: a password field hides it, or macOS
    /// turned that off or took the permission away.
    Blind,
    /// Locked by something else.
    Locked,
    /// The person unlocked it themself.
    Unlocked,
    /// It could not be unlocked.
    UnlockFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Wait,
    /// Lock the Mac now.
    Lock,
    /// Take the cover away and exit.
    Leave(End),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Waiting for the unlock. `yes` is when the plug-in got one.
    Unlocking {
        since: Duration,
        yes: Option<Duration>,
    },
    Working,
    Ending {
        why: End,
        since: Duration,
        yes: Option<Duration>,
        asked: Option<Duration>,
        locked: Option<Duration>,
    },
}

/// All times are from one clock, which has to go on while the Mac sleeps.
pub struct Session {
    state: State,
    until: Duration,
    idle: Duration,
    used: Duration,
}

impl Session {
    /// The screens have to be covered by now. `locked` is whether the Mac is.
    pub fn new(mode: Mode, now: Duration, locked: bool, lasts: Duration, idle: Duration) -> Result<Self, &'static str> {
        let state = match (mode, locked) {
            (Mode::Cover, false) => State::Working,
            (Mode::Unlock, true) => State::Unlocking { since: now, yes: None },
            (Mode::Cover, true) => return Err("the Mac is locked"),
            (Mode::Unlock, false) => return Err("the Mac is not locked"),
        };
        Ok(Self { state, until: now.saturating_add(lasts), idle, used: now })
    }

    /// The plug-in asks whether the Mac may be unlocked. Yes, but only once.
    pub fn ask(&mut self, now: Duration) -> bool {
        match &mut self.state {
            State::Unlocking { yes: yes @ None, since } if now < self.until && now < *since + UNLOCK_WITHIN => {
                *yes = Some(now);
                true
            }
            _ => false,
        }
    }

    /// The agent did something.
    pub fn used(&mut self, now: Duration) {
        self.used = now;
    }

    pub fn end(&mut self, now: Duration, why: End) {
        let yes = match self.state {
            State::Unlocking { yes, .. } => yes,
            State::Working => None,
            State::Ending { .. } => return,
        };
        self.state = State::Ending { why, since: now, yes, asked: None, locked: None };
    }

    pub fn is_working(&self) -> bool {
        self.state == State::Working
    }

    /// Whether the Mac is still to be unlocked for the work.
    pub fn is_unlocking(&self) -> bool {
        matches!(self.state, State::Unlocking { .. })
    }

    /// Whether to keep what a person types and clicks from the desktop. Never
    /// while the Mac is locked: they may be typing their password.
    pub fn keeps_input(&self, locked: bool) -> bool {
        !locked
    }

    /// What to do now. Call it many times a second.
    pub fn step(&mut self, now: Duration, locked: bool) -> Step {
        match self.state {
            State::Unlocking { yes: None, .. } if !locked => return Step::Leave(End::Unlocked),
            State::Unlocking { .. } if !locked => {
                self.state = State::Working;
                self.used = now;
            }
            State::Unlocking { since, .. } if now >= since + UNLOCK_WITHIN => self.end(now, End::UnlockFailed),
            State::Working if locked => self.end(now, End::Locked),
            _ => {}
        }
        if now >= self.until {
            self.end(now, End::TimeUp);
        } else if self.is_working() && now >= self.used + self.idle {
            self.end(now, End::Idle);
        }

        let State::Ending { why, since, yes, asked, locked: locked_since } = &mut self.state else {
            return Step::Wait;
        };
        if !locked {
            *yes = None;
            *locked_since = None;
            if asked.is_some_and(|asked| now < asked + LOCK_AGAIN) {
                return Step::Wait;
            }
            *asked = Some(now);
            return Step::Lock;
        }
        // It got a yes, so it may be unlocked any moment.
        if yes.is_some() {
            if now < *since + LATE_UNLOCK {
                return Step::Wait;
            }
            *yes = None;
            return Step::Lock;
        }
        let locked_since = *locked_since.get_or_insert(now);
        if now < locked_since + LOCK_SCREEN_DRAWN { Step::Wait } else { Step::Leave(*why) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);
    const IDLE: Duration = Duration::from_secs(120);

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn start(mode: Mode) -> Session {
        Session::new(mode, ms(0), mode == Mode::Unlock, HOUR, IDLE).unwrap()
    }

    /// A Mac that locks a little after it is asked to.
    fn run_until_left(session: &mut Session, mut now: Duration, mut locked: bool) -> (End, Duration) {
        let mut lock_at = None;
        for _ in 0..10_000 {
            match session.step(now, locked) {
                Step::Wait => {}
                Step::Lock => lock_at = lock_at.or(Some(now + ms(200))),
                Step::Leave(why) => {
                    assert!(locked, "the cover went from an unlocked Mac");
                    return (why, now);
                }
            }
            now += ms(50);
            locked |= lock_at.is_some_and(|at| now >= at);
        }
        panic!("it never left");
    }

    #[test]
    fn unlocks_once_works_and_locks() {
        let mut s = start(Mode::Unlock);
        assert_eq!(s.step(ms(50), true), Step::Wait);
        assert!(s.ask(ms(100)));
        assert!(!s.ask(ms(110)), "a second yes");
        assert_eq!(s.step(ms(400), false), Step::Wait);
        assert!(s.is_working() && !s.ask(ms(500)));
        s.end(ms(1000), End::Stopped);
        assert_eq!(run_until_left(&mut s, ms(1000), false).0, End::Stopped);
        assert!(!s.ask(ms(9000)));
    }

    #[test]
    fn every_end_locks_before_the_cover_goes() {
        use End::*;
        for why in [Touched, Stopped, AppGone, Displays, OtherUser, Blind] {
            for mode in [Mode::Cover, Mode::Unlock] {
                let mut s = start(mode);
                if mode == Mode::Unlock {
                    assert!(s.ask(ms(10)));
                }
                s.step(ms(20), false);
                s.end(ms(30), why);
                assert!(s.keeps_input(false));
                assert_eq!(s.step(ms(30), false), Step::Lock);
                assert_eq!(run_until_left(&mut s, ms(80), false).0, why);
            }
        }
    }

    #[test]
    fn a_touch_while_unlocking_ends_it() {
        let mut s = start(Mode::Unlock);
        s.end(ms(10), End::Touched);
        assert!(!s.ask(ms(20)));
        assert!(!s.keeps_input(true), "the person may be typing the password");
    }

    /// The plug-in got its yes, then somebody touched the Mac, then it unlocked.
    #[test]
    fn locks_after_a_late_unlock() {
        let mut s = start(Mode::Unlock);
        assert!(s.ask(ms(10)));
        s.end(ms(20), End::Touched);
        assert_eq!(s.step(ms(2000), true), Step::Wait, "it left too early");
        assert_eq!(s.step(ms(2500), false), Step::Lock);
        assert_eq!(run_until_left(&mut s, ms(2550), false).0, End::Touched);

        // It never unlocks: lock anyway, and leave.
        let mut s = start(Mode::Unlock);
        assert!(s.ask(ms(10)));
        s.end(ms(20), End::AppGone);
        let (why, left) = run_until_left(&mut s, ms(20), true);
        assert!(why == End::AppGone && left >= LATE_UNLOCK && left < LATE_UNLOCK + ms(2000), "{left:?}");
    }

    #[test]
    fn leaves_a_person_alone_who_unlocks_by_hand() {
        let mut s = start(Mode::Unlock);
        assert_eq!(s.step(ms(500), false), Step::Leave(End::Unlocked));
    }

    #[test]
    fn keeps_asking_for_the_lock_and_stays_until_then() {
        let mut s = start(Mode::Cover);
        s.end(ms(0), End::Touched);
        let steps: Vec<_> = (0..1200).map(|i| s.step(ms(i * 50), false)).collect();
        assert!(!steps.iter().any(|step| matches!(step, Step::Leave(_))));
        assert_eq!(steps.iter().filter(|&&step| step == Step::Lock).count(), 120);
        // A flicker of the lock isn't enough.
        assert_eq!(s.step(ms(60_000), true), Step::Wait);
        assert_eq!(s.step(ms(60_500), false), Step::Lock);
        assert_eq!(s.step(ms(60_550), true), Step::Wait);
        assert_eq!(s.step(ms(61_250), true), Step::Wait);
        assert_eq!(s.step(ms(61_300), true), Step::Leave(End::Touched));
    }

    #[test]
    fn ends_by_itself() {
        let mut s = start(Mode::Cover);
        s.used(ms(60_000));
        assert_eq!(s.step(ms(179_999), false), Step::Wait);
        assert_eq!(s.step(ms(180_000), false), Step::Lock);
        assert_eq!(run_until_left(&mut s, ms(180_050), false).0, End::Idle);

        // Work goes on, but the time that the person allowed is over.
        let mut s = start(Mode::Cover);
        s.used(HOUR);
        assert_eq!(s.step(HOUR, false), Step::Lock);
        assert_eq!(run_until_left(&mut s, HOUR, false).0, End::TimeUp);

        let mut s = start(Mode::Unlock);
        assert_eq!(s.step(UNLOCK_WITHIN, true), Step::Wait);
        assert_eq!(run_until_left(&mut s, UNLOCK_WITHIN, true).0, End::UnlockFailed);

        let mut s = start(Mode::Cover);
        assert_eq!(s.step(ms(50), true), Step::Wait);
        assert_eq!(run_until_left(&mut s, ms(100), true).0, End::Locked);
    }

    #[test]
    fn no_yes_after_the_allowed_time() {
        let mut s = Session::new(Mode::Unlock, ms(0), true, ms(100), IDLE).unwrap();
        assert!(!s.ask(ms(100)));
    }

    #[test]
    fn needs_the_right_start() {
        assert!(Session::new(Mode::Cover, ms(0), true, HOUR, IDLE).is_err());
        assert!(Session::new(Mode::Unlock, ms(0), false, HOUR, IDLE).is_err());
    }
}
