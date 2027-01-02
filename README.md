# anycomputer

A desktop app (Tauri) that exposes **this computer** as a computer-use target
over [MCP](https://modelcontextprotocol.io): agents can take screenshots and
use the mouse and keyboard. Targets **macOS**, **Windows** and **Linux (X11)**.

Any MCP client can drive it: Claude Code, Claude Desktop, Codex, Cursor, or
your own agent. They all go through the app:

- **Over HTTP**, they connect to the app themselves, with its token. Use this
  wherever the client supports it.
- **Over stdio**, for clients that need it, they start the `anycomputer` binary,
  which passes their calls on to the app. It starts the app if needed.

So its pause button, log and permissions cover every one of them. Where there is
no app, such as on a server, the binary can also control the computer
[by itself](#without-the-app).

## What agents can do

An agent sees the screen and uses the mouse and keyboard, much as a person would.
These are all the actions of the [protocol](#protocol), and they are the same on
every system:

| Action | What the computer does |
|---|---|
| `screenshot` | Captures the whole display, scaled down to fit 1920×1080 by default |
| `zoom` | Captures part of the display at full resolution, to read small text |
| `click` | Clicks the left, middle or right button, 1 to 3 times |
| `mouse_move` | Moves the pointer |
| `left_drag` | Presses the left button, moves in small steps, and releases it |
| `left_mouse_down`, `left_mouse_up` | Press or release the left button, for drags with more steps |
| `scroll` | Turns the wheel up, down, left or right by 1 to 50 clicks |
| `type_text` | Types text, line breaks and non-English characters included, where the keyboard focus is |
| `press_keys` | Presses keys and shortcuts, such as `ctrl+a Delete` |
| `hold_keys` | Holds a key or shortcut for up to 10 seconds |
| `get_cursor_position` | Says where the pointer is |
| `open_app` | Opens an installed app by its name or, on macOS, switches to it if it is running. Not on Windows yet |
| `find_elements` | Lists the buttons, fields and other elements of a window, as its app describes them. Only on macOS so far |
| `click_element` | Presses one of them, by name or id. Only on macOS so far |
| `list_windows` | Lists the open windows, front to back. Only on macOS so far |
| `in_window` | Does `screenshot`, `click`, `scroll`, `type_text` or `press_keys` in one window [in the background](#working-side-by-side). Only on macOS so far |
| `get_info` | Gives its version and the actions it knows. For programs, not agents, so it works while paused too |

Clicks and scrolls can hold modifier keys, such as Shift.

Where the systems differ:

| | macOS | Windows | Linux |
|---|---|---|---|
| Version | 15 or later | 10 version 2004 or later | X11. [On Wayland](#linux), input only reaches XWayland windows |
| Permissions | [Two to grant](#macos-permissions) | None | None on X11 |
| `cmd` key | Command | Windows key | Super |
| `Insert` key | Not available | Yes | Yes |
| Characters that `press_keys` takes | Those on the current keyboard layout | Those on the current keyboard layout | Any |
| Out of reach | | [Apps running as administrator, the lock screen and UAC prompts](#windows) | |

What to know on all of them:

- **The agent shares your pointer and keyboard**, unless it works in one window
  [in the background](#working-side-by-side), which needs a Mac.
- **It controls one display**, the main one. Without the app,
  [`--display`](#without-the-app) picks another.
- **Almost everything goes through the screen.** Agents can open an app by name,
  without files or arguments. There are no actions to read files or the clipboard.

## MCP tools

The app serves them over Streamable HTTP, at `http://127.0.0.1:8765/mcp`. Clients
that need stdio get the same ones from the
[`anycomputer` binary](#the-anycomputer-command). Inputs with a `?` are optional:

| Tool | Input | What it does |
|---|---|---|
| `computer_screenshot` | `window?` | Shows the whole display, or one window |
| `computer_zoom` | `region` | Shows part of it at full resolution |
| `computer_left_click`, `computer_right_click`, `computer_middle_click` | `coordinate?`, `text?`, `window?` | Clicks once. `text` is the modifiers to hold, such as `"shift"` |
| `computer_double_click`, `computer_triple_click` | `coordinate?`, `text?`, `window?` | The same, two or three times with the left button |
| `computer_mouse_move` | `coordinate` | Moves the pointer |
| `computer_left_click_drag` | `start_coordinate?`, `coordinate` | Drags to `coordinate` |
| `computer_left_mouse_down`, `computer_left_mouse_up` | `coordinate?` | Presses or releases the left button |
| `computer_scroll` | `coordinate?`, `scroll_direction`, `scroll_amount?`, `text?`, `window?` | Scrolls 1 to 50 wheel clicks (5 by default) `up`, `down`, `left` or `right`. `text` is the modifiers to hold |
| `computer_type` | `text`, `window?` | Types the text |
| `computer_key` | `text`, `window?` | Presses keys, in the style of xdotool: `"Return"`, `"ctrl+s"`, `"cmd+shift+t"`, `"ctrl+a Delete"` |
| `computer_hold_key` | `text`, `duration` | Holds keys for up to 10 seconds |
| `computer_wait` | `duration` | Waits for up to 30 seconds |
| `computer_cursor_position` | none | Says where the pointer is |
| `computer_open_app` | `name` | Opens an installed app, such as `"Calculator"`. Not on Windows yet |
| `computer_find` | `text?`, `window?` | Lists what is in a window: what fits `text`, which is part of a name or value, or a kind such as `"button"`. Only on macOS so far |
| `computer_click_on` | `name?`, `id?`, `window?` | Presses the element with this name, such as `"Save"`, or an id from `computer_find`. Only on macOS so far |
| `computer_list_windows` | none | Lists the open windows with their ids. Only on macOS so far |

- **Coordinates** are `[x, y]` in pixels of the latest screenshot, and `region` is
  `[x1, y1, x2, y2]`. They are never pixels of a zoomed image. The computer works
  out the real place, also on Retina displays and when the screenshot was scaled
  down. Without a coordinate, a tool acts where the pointer is.
- **With a `window`**, an id from `computer_list_windows`, a tool works in that
  window [in the background](#working-side-by-side). Coordinates are then pixels
  of the latest screenshot of that window.
- **Results**: `computer_screenshot` returns a picture and its size as text,
  `computer_zoom` a picture, and `computer_cursor_position` text such as
  `[640, 400]`. The others return `OK`. Pictures are PNGs, or JPEGs if that would
  be over 0.7 MB. Results of screenshots, text and keys also say which window is
  in front, if the system tells.
- **Several calls at once** work, such as a click, text and a screenshot. A
  screenshot or zoom soon after an action waits until the screen has reacted: at
  least 0.4 seconds, and then until nothing moves, at most 1.5.
- **Arguments that a tool doesn't have** are refused, so that a misspelled
  `coordinate` can't turn into a click wherever the pointer is.
- **Failures** are tool errors (`isError: true`) with a message that says what to
  do, such as to ask the person to resume control or to grant a permission.

This is what a client gets for one of them in `tools/list`. The others are in
[`server.rs`](crates/mcp/src/server.rs):

<!-- A test compares the table above and this definition with the code. -->
```json
{
  "name": "computer_left_click",
  "description": "Left-click at [x, y] (or at the pointer). Optional text holds modifier keys, e.g. \"shift\".",
  "inputSchema": {
    "$schema": "https://json-schema.org/draft/2020-12/schema",
    "additionalProperties": false,
    "type": "object",
    "properties": {
      "coordinate": {
        "description": "[x, y] in screenshot pixels. Omit to click where the pointer is.",
        "type": ["array", "null"],
        "items": { "type": "integer", "format": "int32" },
        "minItems": 2,
        "maxItems": 2
      },
      "text": {
        "description": "Modifier keys to hold during the click, e.g. \"shift\" or \"ctrl+shift\".",
        "type": ["string", "null"]
      },
      "window": {
        "description": "The id of a window from computer_list_windows, to work in that window in the background.\nCoordinates are then pixels of the latest screenshot of that window.",
        "type": ["integer", "null"],
        "format": "uint32",
        "minimum": 1
      }
    }
  }
}
```

Tools that work on every system start with `computer_`. Any that are only for one
system would start with its name, such as `macos_`, but there are none yet. The rest
of the name and the inputs follow Claude's own computer-use tool, so your agent can
[forward its calls](#using-with-claudes-built-in-computer-use-tool).

## Working side by side

On a Mac, an agent can work in one window while you use another, even if yours
covers it. Your pointer, the keyboard focus and the order of the windows stay as
they are, and moving the mouse doesn't pause the agent. Pausing it yourself does.

TODO limits

## Layout

| Path | What |
|---|---|
| `crates/protocol` | The protocol between the two layers below: a protobuf schema and the Rust types generated from it |
| `crates/platform` | Platform layer: screen capture, mouse and keyboard on each OS, plus the pause/takeover controller and audit events |
| `crates/mcp` | MCP layer: the tools, the HTTP transport, and the bridge from stdio to the app |
| `crates/cli` | [`anycomputer` binary](#the-anycomputer-command): the bridge, or a server without the app |
| `app/src-tauri` | Desktop app: tray menu, pause hotkey, HTTP server, window with connection details and a live activity log |
| `app/ui` | The app window (plain HTML/JS, no build step) |
| `mcpb` | The manifest of the [extension for Claude Desktop](#claude-desktop), which starts the CLI |

The safety checks below are in the platform layer, on the computer being
controlled, so a remote caller can't skip them. What differs between systems
is in `crates/platform/src/os`, one file per OS.

## Protocol

The MCP layer reaches the computer only through the protocol in
[`crates/protocol/proto`](crates/protocol/proto/anycomputer/v1): it sends a
`PerformRequest` (e.g. a click at a screenshot pixel) and gets a
`PerformResponse` with the result or an error. The protocol is the same
wherever the two layers run:

- **In one process**, as in the app and the CLI, the generated types are passed
  directly through the `Computer` trait.
- **On two machines**, the same messages travel encoded, as
  [`link.proto`](crates/protocol/proto/anycomputer/v1/link.proto) describes.
  Nothing uses this yet: it is for the relay in the [roadmap](#roadmap).

Version 1 is stable. [`computer.proto`](crates/protocol/proto/anycomputer/v1/computer.proto)
starts with the rules for changing it, and CI refuses changes that break
existing callers or computers.

## Safety model

- **You can see when an agent is in control**: a pink frame around the
  screen and an "Agent in control. ⌘⇧Esc to pause." label at the top appear
  on the first agent action. They hide after 20 idle seconds or when control
  is paused. Clicks pass through them, and they never take focus. The icon in
  the menu bar and the top of the app's window show the same, and whether agents
  are paused or a permission is missing.
- **Pause at any time**: tray menu, the window's Pause button, or the global
  hotkey **⌘⇧Esc** (macOS) / **Ctrl+Alt+Esc** (Windows) /
  **Ctrl+Shift+Esc** (Linux). The hotkey only pauses; resuming is a
  deliberate click.
- **Human takeover**: if the pointer moves between agent actions (you
  grabbed the mouse), control pauses and the app's window opens, where you can
  resume. You can turn this off there, but agents can't. In the first 3 seconds
  after you resume, moving the mouse doesn't pause again.
- **Agents wait while you type** (macOS): their next click or key press comes once
  you haven't typed for 2 seconds. After 30 seconds, it is refused instead.
- **The screen stays on while an agent works** (macOS), so that the Mac doesn't
  lock in the middle of a job. Once agents have done nothing for 5 minutes,
  control is paused or the app ends, your Mac's own settings decide again. You
  can still lock it yourself at any time.
- **Cancelling stops an action halfway**: when the MCP client cancels a call,
  it ends within about a second, and held keys and buttons are let go.
- **Agents can't operate the app itself**: clicks, drags and scrolls on its
  window are refused, and so is typing while it has focus. Otherwise an agent
  could click Resume or reveal the token. While paused, every action
  (including screenshots) is refused.
- **Loopback + token**: HTTP listens on `127.0.0.1` only, requires
  `Authorization: Bearer <token>`, and validates the `Host` header (against
  DNS rebinding). While the app isn't running, another user's program could
  listen on that port, and a client with the token in its settings would send it
  there. Claude Code and Codex can get it from `anycomputer auth-headers` instead,
  which checks first that it is the app, as the binary does over stdio. The app stores its
  token in its data directory, readable only by you (mode 0600; on Windows, your
  user profile's permissions).
- **Pausing survives restarts**: a paused app stays paused when you reopen it
  or when it updates itself, until you resume it.
- **Signed updates only**: see [Updates](#updates).
- **Audit log**: every action, refusal and pause shows in the window and in
  the logs.

Remote access (an agent in the cloud) should go through an authenticated
tunnel or relay in front of the loopback server. Never bind a public
interface.

## The `anycomputer` command

The app has the `anycomputer` binary in it, so the two are always the same
version. AI tools can start it from there:

| System | Where it is | To use it in a terminal |
|---|---|---|
| macOS | `/Applications/anycomputer.app/Contents/MacOS/anycomputer` | `sudo mkdir -p /usr/local/bin && sudo ln -s /Applications/anycomputer.app/Contents/MacOS/anycomputer /usr/local/bin/anycomputer` |
| Windows | `%LOCALAPPDATA%\anycomputer\anycomputer.exe`, unless you chose another folder | The installer adds the folder to your PATH. Open a new terminal |
| Linux, `.deb` | `/usr/bin/anycomputer` | Nothing to do |
| Linux, AppImage | In the AppImage, which passes arguments on to it: `/path/to/anycomputer.AppImage stdio` | `mkdir -p ~/.local/bin && ln -s /path/to/anycomputer.AppImage ~/.local/bin/anycomputer`. Without arguments, it starts the app |

## Updates

The app from a [release](https://github.com/anyusedev/anycomputer/releases)
updates itself. The builds in the next section can't.

- **App**: it looks for a new release when it starts and every 6 hours. It
  installs one, which restarts the app, once no agent has done anything for 10
  minutes. Turn that off with **Install updates automatically** in the tray
  menu. The same menu can check, or update right away. Updates to the `.deb`
  package wait for you, as they need your password, and so do updates to a Mac
  app that your account may not change.
- **The `anycomputer` command**: it is in the app, so it updates with it. Servers
  that are already running keep the old version until your MCP client starts
  them again.
- **Extension for Claude Desktop**: it runs what is in the app, so it is up to
  date when the app is.

The app only installs files that are signed with both of the project's
update keys, for the version that was announced. One key is Ed25519, and the
other SLH-DSA, which a quantum computer can't forge either. The most an agent can
do is click the tray menu, and so install that release earlier.

After an update, agents that were connected to the app over HTTP have to connect
again. Those that use the binary just go on.

## Download a build

Every push to `main` and every pull request runs the `presubmit` GitHub
Actions workflow. Its run page has four builds to download (and
`anycomputer-macos-tests` and `cli-windows`, which only the workflow uses):

- `anycomputer-macos`: a universal (Apple Silicon + Intel) `.dmg`, and the
  same app as a `.tar.gz`.
- `anycomputer-windows`: an x64 installer (`-setup.exe`).
- `anycomputer-linux`: `.deb` and AppImage.
- `anycomputer-mcpb`: the [extension for Claude Desktop](#claude-desktop).

The macOS app is ad-hoc signed, not notarized, so macOS blocks the
downloaded copy ("damaged" or "unidentified developer"). After copying the
app to Applications, clear the quarantine flag:

```bash
xattr -dr com.apple.quarantine "/Applications/anycomputer.app"
```

Then open it and grant the [two permissions](#macos-permissions) it needs.
Each new ad-hoc build counts as a new app to macOS, so after installing a
newer build, remove the old entries in those two settings and grant them
again.

The Windows builds are not signed, so SmartScreen warns when you run the
installer: choose **More info → Run anyway**.

## Build and run

Prerequisites: Rust (stable, 1.90+).

- **macOS**: Xcode Command Line Tools (`xcode-select --install`).
- **Windows**: Visual Studio Build Tools with the "Desktop development with
  C++" workload.
- **Linux (Debian/Ubuntu)**:
  ```bash
  sudo apt-get install -y libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libxcb1-dev libxrandr-dev libdbus-1-dev libpipewire-0.3-dev libgbm-dev libegl-dev
  ```
  The CLI alone needs only the X11/xcb, dbus, pipewire and gbm/egl ones.

Desktop app (dev build):

```bash
cargo run -p anycomputer-app
```

Bundled app (`.app`/`.dmg` on macOS, an installer on Windows,
`.deb`/AppImage on Linux):

```bash
scripts/build-app.sh
```

It builds the `anycomputer` binary first and puts it in. Plain `tauri build` leaves
it out. Arguments such as `--bundles deb` go to `tauri build`.

The binary that MCP clients start, which passes everything on to the app. It
starts the `anycomputer-app` next to it if none is running:

```bash
cargo run -p anycomputer-cli -- stdio
```

The icon files in `app/src-tauri/icons` are drawn from the two SVGs in its `src`
folder by `scripts/render-icons.mjs`, which needs [Playwright](https://playwright.dev).

### Without the app

The binary can also control the computer by itself. Then there is no frame
around the screen, pause button or log, and it needs the
[macOS permissions](#macos-permissions) itself. It never does that unless you ask
for it, with one of these:

```bash
anycomputer stdio --standalone
```

```bash
anycomputer http --port 8765
```

`http` prints a fresh token unless you pass `--token` or set
`ANYCOMPUTER_TOKEN`. Other flags for both: `--display <index>`, `--max-width`,
`--max-height`, `--no-takeover-detection`.

### macOS permissions

Needs macOS 15 or later, on Apple Silicon or Intel.

The app (or the terminal running the binary [without it](#without-the-app)) needs
two permissions in System Settings → Privacy & Security. The app's window shows
which are on, and has a button for each that opens the right page:

- **Screen & System Audio Recording**, to take screenshots.
- Permission to control the Mac, to use the mouse and keyboard. Its name
  depends on the macOS version:

  | macOS | Name |
  |---|---|
  | 15 and 26 | **Accessibility** |
  | 27.0 to 27.2 | **Device Control and Data Access** |
  | 27.3 and later | **System & App Protection Override** |

  From 27.3 on, "Accessibility" is a separate list for assistive apps only.
  There you have to add anycomputer with the **+** button. You can also limit
  the permission to certain apps; anycomputer hasn't been tested with such a
  limit, and its window says "Some apps" then.

Grants are tied to the code signature. Releases are signed with a Developer
ID, so they keep the grants when they update. Other builds have to be granted
again every time. System Settings then still shows anycomputer as on, for the old
build: remove it there with **−**, and add it again with **+**.

### Windows

Needs Windows 10 version 2004 or later; no permissions to grant. Windows
limits what any app can control:

- **Apps running as administrator** ignore input from normal apps, and
  Windows doesn't report it. anycomputer checks for this and returns an
  error instead of claiming the click worked.
- **The lock screen and administrator (UAC) prompts** can't be seen or
  controlled. Actions fail with an error until you unlock or answer the
  prompt.

Agents share your pointer and keyboard, as on the other platforms: there is
no background mode.

### Linux

Works on X11. On Wayland, screen capture goes through the desktop portal
(the system asks for consent), and input injection works only for XWayland
windows. Full Wayland input needs libei/RemoteDesktop portal support (see
the roadmap).

## Connect an agent

### Claude Desktop

1. Install the anycomputer app and open it once. On a Mac, keep it in the
   Applications folder and grant the [two permissions](#macos-permissions).
2. Download `anycomputer.mcpb` from the
   [latest release](https://github.com/anyusedev/anycomputer/releases/latest),
   and drag it onto **Settings → Extensions** in Claude Desktop.

The extension only connects Claude to the app. It runs the `anycomputer`
executable inside the installed app, so it never has to be updated itself. If
the app isn't installed, Claude says so as soon as it tries to use it. After
installing the app, restart Claude Desktop.

- **Approving actions with the mouse pauses control**, as the app takes that for
  you taking over. Its window then opens: choose **Resume, and don't pause when
  I move the mouse**.
- **Claude can click in Claude Desktop too**, including on its settings and
  approval buttons, as far as Claude Desktop lets it. Keep that in mind before
  you allow clicks without asking.

### Other agents

The app's window shows these filled in. They connect over HTTP, so the app has to
be open: on a Mac, tick **Open at login** in its window if you like.
`/path/to/anycomputer` is the [binary in the app](#the-anycomputer-command), which
hands the token only to Claude Code and Codex themselves, and only if it is really
the app that listens there.

**Claude Code**, on macOS and Linux:

```bash
claude mcp add-json --scope user computer '{"type":"http","url":"http://127.0.0.1:8765/mcp","headersHelper":"/path/to/anycomputer auth-headers"}'
```

On Windows:

```bash
claude mcp add --scope user --transport http computer http://127.0.0.1:8765/mcp --header "Authorization: Bearer <token>"
```

**Codex** (`~/.codex/config.toml`). If your version doesn't know
`http_headers_helper`, use `http_headers = { Authorization = "Bearer <token>" }`:

```toml
[mcp_servers.computer]
url = "http://127.0.0.1:8765/mcp"
http_headers_helper = "/path/to/anycomputer auth-headers"
```

**Others**, such as Cursor:

```json
{
  "mcpServers": {
    "computer": {
      "type": "http",
      "url": "http://127.0.0.1:8765/mcp",
      "headers": { "Authorization": "Bearer <token>" }
    }
  }
}
```

**Tools without HTTP** start the binary:

```json
{
  "mcpServers": {
    "computer": { "command": "/path/to/anycomputer", "args": ["stdio"] }
  }
}
```

It starts the app in the background when the agent uses the first tool. If you
quit the app after that, the agent can't bring it back: it is told to ask you.

## Using with Claude's built-in computer-use tool

If you run your own agent loop on the Claude API, you can declare the
built-in computer toolset (`{"type": "computer_toolset_20260801"}`) instead
of the MCP tools, and forward each call Claude makes to this server:

- the `tool_use` block's `name` is the action (`left_click`, `zoom`, ...) →
  call the MCP tool `computer_<action>` with the block's `input`;
- return one `tool_result` per `tool_use`, all in the next user message, each
  with `"toolset_name": "computer"`; only `screenshot` and `zoom` return
  images, the rest return `OK`;
- Claude may send several actions in one turn.

The tool names (after the prefix) and inputs here follow the action names of the earlier
`computer_20251124` tool. Check the toolset's member schemas in the
[computer use docs](https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool)
before relying on 1:1 forwarding.

## Testing

```bash
cargo test --workspace
```

Unit tests cover coordinate mapping (Retina, multi-monitor offsets, zoom
crops), key parsing, the controller, token handling, and the MCP tools
against a fake computer, called both directly and through encoded messages.
CI also checks the protocol with [buf](https://buf.build). To do the same:

```bash
npx @bufbuild/buf lint crates/protocol/proto
npx @bufbuild/buf breaking crates/protocol/proto --against '.git#ref=origin/main,subdir=crates/protocol/proto'
```

The end-to-end tests start the server and send it MCP tool calls the way an
agent does. They move the real pointer and type, so they only run when asked:

```bash
cargo test -p anycomputer-cli --test desktop -- --ignored           # macOS, Linux (X11)
cargo test -p anycomputer-cli --test windows_desktop -- --ignored   # Windows
```

- **macOS and Linux** share one set of tests. They check what reaches a window
  of their own: where clicks, drags and scrolls land, which text and keys
  arrive, and that screenshots show the window where it is. They also check
  that control pauses when you move the pointer, and that HTTP needs the token.
  Set `ANYCOMPUTER_APP` to the desktop app's executable to also test the app,
  including refusals on its own window, the pause hotkey, keeping the screen on
  (macOS), and the binary that starts it and passes calls on to it. On macOS, the
  terminal needs the [two permissions](#macos-permissions). On Linux you can
  run them without touching your desktop:
  `xvfb-run -s "-screen 0 2560x1440x24" cargo test ...`
- **Windows** drives a text box: click position, line breaks, non-ASCII text,
  chords, and shifted keys. With `ANYCOMPUTER_APP`, it also tests the binary that
  starts the app.

CI runs them on macOS 15 (Apple Silicon and Intel), 26 and 27, on Ubuntu under
Xvfb, and on Windows. Checked by hand only, on macOS 27: the on-screen
indicator, and the refusals without the two permissions. Not tested yet:
several monitors, and scaled displays on Windows.

`scripts/test-mcpb.mjs` unpacks the extension for Claude Desktop, starts its
server with the code that Claude Desktop uses for that, and takes a screenshot.
CI runs it on macOS and Windows, with and without the app installed.

`scripts/test-update.sh` builds an old and a new version and checks that the old
app, and the CLI in it, turn into the new ones, even while the CLI is running:
not while an agent is active, not with a changed file or only one valid
signature, not into an older version, and without forgetting that control was
paused. The script needs `minisign` 2. CI runs it on macOS, Ubuntu and Windows.

On macOS, the screen recording permission may only take effect after the app
restarts, and then its window offers that; the one to control the Mac takes
effect immediately.

## Release a version

1. Raise `version` in `Cargo.toml` and merge that.
2. Run the [release workflow](https://github.com/anyusedev/anycomputer/actions/workflows/release.yml)
   on `main`. Once it has built everything, approve the `sign` job. That signs
   and notarizes the Mac app and the CLI in it, puts the CLI into the extension
   for Claude Desktop, signs the other packages with the update keys, checks
   them, and drafts a release. Don't merge changes to `.github/workflows` before
   that is done: GitHub then refuses the draft, and the release needs a new run.
3. Try the draft's files, then publish it. Installed copies update to it from
   then on.

Don't mark a release as a pre-release: installed copies don't see those.

The keys are secrets of the GitHub environment `release`. It gives them out only
on `main`, and only after a person's approval:

| Name | What |
|---|---|
| `UPDATE_KEYS` | The update keys, see below |
| `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD` | A Developer ID Application certificate with its private key, as base64 of a `.p12` file. Only the account holder can create one |
| `APPLE_API_KEY`, `APPLE_API_ISSUER`, `APPLE_API_KEY_P8` | An App Store Connect team key with the Developer role, for notarization: its ID, its issuer, and the `.p8` file |

The Apple ones can be replaced, but if another Apple team ever signs the app,
every Mac has to grant the permissions again.

### The update keys

Every package that updates itself is signed with two keys, and installed copies
want both signatures: Ed25519, and SLH-DSA, which a quantum computer can't forge
either. The public halves are in `scripts/update-keys.pub` and go into every
build. The secret halves are one line of text. It is the password of the entry
"anycomputer update keys" in Apple's Passwords app, which syncs it to your
devices, and the secret `UPDATE_KEYS` of the GitHub environment `release`, which
never shows it again.

**Don't delete that entry.** Without the keys, installed copies can't be updated
any more. On any Mac with this repository and `minisign` 2, run one of these. They
ask you to copy the entry's password:

- `scripts/update-keys.sh check` to see whether it is complete and right.
- `scripts/update-keys.sh upload` to also give it to GitHub, such as after the
  secret was deleted.

### Change the update keys

Only needed if someone else may have them, or if an algorithm is broken. It takes
two releases, as installed copies only trust the keys that they have:

1. On a Mac, pause anycomputer and quit other agents, as they could read the
   clipboard. Run `scripts/update-keys.sh new`, and merge the
   `scripts/next-update-keys.pub*` that it makes. Then release a version. It is
   still signed with the current keys, but has the next ones. Right before you
   publish it, run `scripts/update-keys.sh check` with the new entry: copies that
   install this version can only be updated with those keys.
2. Before any other release, run `scripts/update-keys.sh switch <version>`. It
   checks the published release, and makes the next keys the current ones. Merge
   what it changes, and run `scripts/update-keys.sh upload` with the new entry.
   From then on, releases are signed with the new keys.

Keep the release of step 1 and its files on GitHub. Each pair of keys has its own
`latest-*.json`, and the one of older keys keeps pointing to that release. So a
copy that missed it installs it first, and then the latest one. Copies never go
back to a lower version.

## Roadmap

- A tray icon that changes when paused.
- Accessibility-tree tool (AX on macOS, UI Automation on Windows, AT-SPI on Linux) so agents can
  target elements by name instead of by pixel.
- App allow/deny lists, and blanking sensitive windows (e.g. password
  managers) in screenshots.
- Choosing the display in the app; a tool to list displays.
- Wayland input via libei.
- Remote access: a relay the app dials out to, with pairing and OAuth, built
  on the [protocol](#protocol).

## License

anycomputer is licensed under the GNU Affero General Public License v3.0
(`AGPL-3.0-only`). See [LICENSE](LICENSE). If you run a modified version
that users interact with over a network, the AGPL requires you to offer
them its source code.
