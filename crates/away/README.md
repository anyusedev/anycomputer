# Working while nobody is at the Mac (prototype)

**Never install or run this on a Mac that somebody uses.** None of it has run on
a Mac yet. A mistake could lock a person out, let somebody in, or damage their
saved passwords. The app doesn't use it, and it isn't in any package.

It has two modes, which share the cover and the guard:

- **Cover**: the person leaves the Mac unlocked. The guard covers every display
  while the agent works, and then locks the Mac.
- **Unlock**: the Mac is locked. An Apple authorization plug-in lets the guard
  unlock it without a password, behind the same cover.

| Part | What it does |
| --- | --- |
| `crates/away/src/session.rs` | The rules: when to unlock, when to lock, when the cover may go |
| `crates/away/src/rule.rs` | Adds and removes our entry in macOS's unlock rule |
| `crates/away/src/mac/` | The guard: cover, input, locking, and the try at the lock screen |
| `crates/away-plugin/` | The plug-in. It runs as root inside a process of Apple's |
| `scripts/away/` | Build, install, remove, and a test of the last two |

## What it holds to

- The plug-in answers within a second, even if something that it asks is stuck.
  The normal password waits for it.
- It says yes only if a process that runs as the logged-in user, and is signed by
  our team as the guard, says yes. The guard says yes once, and only while it
  covers the screens.
- It says no on every version of macOS that isn't in `TESTED`, which is empty.
- Our entry is only in the rule for unlocking, never in the one for logging in.
  So after a restart, login doesn't depend on it.
- Whatever ends the work, the cover stays until the Mac is locked. The exception
  is a person who unlocked the Mac themself.
- Input that doesn't come from the agent's process ends the work, and is dropped
  while the Mac is unlocked. It is never dropped while the Mac is locked, as it
  may be the password.
- No password is stored. The text that the guard enters at the lock screen isn't
  one.

## Known gaps

- Only the agent's process is told apart, not the job or its agent. The app has to
  check those, which needs the job limits and a key for each agent.
- After a touch, only this guard stops. The app has to remember not to start
  another one until the person has unlocked the Mac.
- If the worker is killed, the desktop shows until its parent has locked the Mac.
  If both are killed, the app has to do it.
- macOS hides typing from the guard while a password field has the focus. The
  guard ends the work then, which it checks about 20 times a second, so a few keys
  could get through. It also means that an agent can't use password fields.
- If locking fails, the cover stays and the guard keeps trying.
- On a laptop where Touch ID can unlock, the lock screen hides the password field,
  so the guard gives up.
- macOS can count a refused try as a wrong password. The guard tries only once
  each time it runs.
- The cover isn't in screenshots that the app takes now. ScreenCaptureKit would
  show it.

The names of the lock screen's parts, and the way to keep browsers drawing behind
the cover, were learned from [HyperNeo](https://github.com/lsm/hyperneo), which
is licensed under Apache-2.0. No code was copied.
