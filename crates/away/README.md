# Working while nobody is at the Mac (prototype)

**Never install or run this on a Mac that somebody uses.** None of it has run on
a Mac yet. A mistake could lock a person out, let somebody in, or damage their
saved passwords. The app doesn't use it, and it isn't in any package.

It has two modes, which share the cover and the guard:

- **Cover**: the person leaves the Mac unlocked. The guard covers every display
  while the agent works, and then locks the Mac.
- **Unlock**: the Mac is locked. An Apple authorization plug-in lets the guard
  unlock it without a password, behind the same cover. **Not secure, see below.**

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
- It says no on every version of macOS that isn't in `TESTED`, which is empty.
- Our entry is only in the rule for unlocking, never in the one for logging in.
  So after a restart, login doesn't depend on it.
- Whatever ends the work, the cover stays until the Mac is locked. The exception
  is a person who unlocked the Mac themself.
- The guard's parent process locks the Mac if the guard ends in any other way, gives
  no sign of life for 3 seconds, or goes on after the allowed time. In cover mode,
  a guard that can't start locks the Mac too.
- Input that doesn't come from the agent's process ends the work, and is dropped
  while the Mac is unlocked. It is never dropped while the Mac is locked, as it
  may be the password.
- No password is stored. The text that the guard enters at the lock screen isn't
  one.

`crates/away/tests/guard.rs` runs the real processes on a pretended Mac, and kills,
stops and cuts them off.

## Why the plug-in must not be used

A security review on 2027-01-02 found these. The first two are in the design, and
need a service that runs as root and a permission that only root can write.

- **Any program of the same user can pose as the guard.** The plug-in checks the
  process at the other end of the socket. A program can open the socket, leave it
  to a child, and turn itself into the genuine guard with `exec`. The plug-in then
  takes the child's yes, and anyone at the lock screen could get in.
- **Nothing that the plug-in trusts knows that a person allowed the job.** The
  guard believes its arguments, and checks its parent by pid, which `exec` also
  gets past.
- An unlock that macOS finishes more than about 6 seconds after the work ended is
  left open.
- `plugin.sh` runs the guard as root before any check, and never checks its
  signature.
- The guard doesn't check that the plug-in is installed and answers on this macOS
  before it tries the lock screen, so each run can cost a wrong password.
- macOS gets the made-up text as if it were the password, which may damage saved
  passwords.

## Known gaps

- Only the agent's process is told apart, not the job or its agent. The app has to
  check those, which needs the job limits and a key for each agent.
- After a touch, only this guard stops. The app has to remember not to start
  another one until the person has unlocked the Mac.
- If the worker is killed, the desktop shows until its parent has locked the Mac.
  If both are killed or stopped, the app has to do it, and it doesn't yet. For that,
  the parent writes a line with a dot twice a second while all is well.
- What doesn't come in as keys or clicks isn't stopped: Siri, a screen share or
  AirPlay that was on already (they don't show the cover), and new USB devices.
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
