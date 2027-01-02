# Approval from a phone (prototype)

Not to ship. When a job's limits refuse an action, the person gets a
notification, sees exactly what the agent wants to do, and answers.

    cargo test -p anycomputer-approval
    cargo build -p anycomputer-approval --example demo
    xvfb-run -a -s "-screen 0 1280x800x24" node crates/approval/examples/try.mjs /tmp

Real: the requests, both signatures, the checks, the phone page, the encrypted
push message, and a real click on a real (virtual) desktop.
Stand-ins: the job limits, pairing, the relay, the phone (Chromium with a
software passkey) and the push service.

## How an answer is checked

The phone signs the hash of the whole request and the choice. The computer
checks that against its own copy. An "allow" needs two keys:

| Attack | Phone's own key | Passkey (Face ID) |
| --- | --- | --- |
| Agent uses the passkey that iCloud copied to the Mac | stops it | may not |
| Agent taps the page through iPhone Mirroring | may not | stops it |

The agent could still type the phone's passcode through iPhone Mirroring, if it
knows it and iOS offers it there (not tested). An app can require the phone's
own biometrics; a page can't.

## What a page can't do

- Whoever serves the page could change it to show one thing and sign another.
  The relay must not be able to do that, so it must not serve the page.
- Safari has no buttons on notifications, and needs the page on the Home Screen
  before it can notify at all.

## For the real thing

- Never show the pairing code while an agent can see the screen.
- Refused typing needs its full text in the request, not only its length.
- "Once" has to last longer than the agent takes to try again.
- Measure deadlines on two clocks: the agent can change the wall clock, and the
  other one may stand still during sleep.
- Use a reviewed WebAuthn library in place of `phone.rs`.
