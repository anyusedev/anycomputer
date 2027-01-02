// UI for the desktop app. Everything agent-supplied is rendered with
// textContent, never innerHTML.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
const MAX_LOG = 200;
let state = null;
let tab = "claude";
let tokenShown = false;

const mac = () => state.platform === "macos";
const menu = () => (mac() ? "menu bar" : "tray menu");
const hotkey = () => ({ macos: "⌘⇧Esc", windows: "Ctrl+Alt+Esc" })[state.platform] ?? "Ctrl+Shift+Esc";

/** One argument for the shells of macOS and Linux. */
const shellQuote = (text) => `'${text.replaceAll("'", "'\\''")}'`;

// Tools connect over HTTP wherever they can. Claude Code and Codex get the token
// from a command that first checks that it is this app that listens there, so the
// token isn't in their settings. Windows shells quote JSON in too many ways.
function tokenCommand() {
  const { command } = state;
  if (!command || state.platform === "windows") return null;
  return `${/^[\w/.-]+$/.test(command) ? command : shellQuote(command)} auth-headers`;
}

const json = (server) => JSON.stringify({ mcpServers: { computer: server } }, null, 2);

/** What to paste into an AI tool. The token is masked unless it is revealed. */
function snippet(kind, reveal = tokenShown) {
  const { url } = state;
  const token = reveal ? state.token : "<token>";
  const helper = tokenCommand();
  switch (kind) {
    case "claude":
      if (helper) {
        const server = JSON.stringify({ type: "http", url, headersHelper: helper });
        return `claude mcp add-json --scope user computer ${shellQuote(server)}`;
      }
      return `claude mcp add --scope user --transport http computer ${url} --header "Authorization: Bearer ${token}"`;
    case "codex":
      return (
        `[mcp_servers.computer]\nurl = "${url}"\n` +
        (helper
          ? `http_headers_helper = ${JSON.stringify(helper)}`
          : `http_headers = { Authorization = "Bearer ${token}" }`)
      );
    case "stdio":
      return json({ command: state.command, args: ["stdio"] });
    default:
      return json({ type: "http", url, headers: { Authorization: `Bearer ${token}` } });
  }
}

const HOW = {
  claude: () => `Run this once in ${mac() ? "Terminal" : "a terminal"}, then start Claude Code again.`,
  codex: () => "Add this to ~/.codex/config.toml, then restart Codex.",
  other: () => "Add this to the MCP settings of your tool, for example Cursor.",
};

function renderConnect() {
  document.querySelectorAll(".tabs button").forEach((b) => b.setAttribute("aria-selected", b.dataset.tab === tab));
  const desktop = tab === "desktop";
  $("desktop").hidden = !desktop;
  $("with-snippet").hidden = desktop;
  if (desktop) return;
  $("how").textContent = HOW[tab]();
  $("snippet").textContent = snippet(tab);
  $("reveal").hidden = !snippet(tab, true).includes(state.token);
  $("reveal").textContent = tokenShown ? "Hide token" : "Show token";
  $("stdio").hidden = tab !== "other" || !state.command;
  if (state.command) $("stdio-snippet").textContent = snippet("stdio");
}

/** What agents can do right now: a class for the header, a title and a text. */
function status() {
  const perms = state.permissions;
  const missing = perms ? [perms.screen_recording, perms.control === "on"].filter((on) => !on).length : 0;
  if (state.server_error) return ["error", "Agents can't connect", ""];
  if (state.paused_by_mouse) return ["paused", "Paused", "Agents can't see or control this computer."];
  if (state.paused) return ["paused", "Paused", `Agents can't see or control this computer. ${hotkey()} only pauses, so resume here.`];
  if (missing) return ["setup", "Almost ready", `Turn on the ${missing === 1 ? "permission" : "two permissions"} below.`];
  if (state.in_control)
    return ["in-control", "An agent is in control", state.hotkey_error ? "You can pause it at any time." : `Press ${hotkey()} to pause it.`];
  return ["ready", "Ready", "Agents can see this screen and use the mouse and keyboard."];
}

function renderStatus() {
  const [kind, title, text] = status();
  $("status").className = kind;
  $("status-title").textContent = title;
  $("status-text").textContent = text;
  $("toggle").textContent = state.paused ? "Resume" : "Pause";
  // The notice has its own button for that.
  $("toggle").hidden = state.paused_by_mouse;
  $("paused-by-mouse").hidden = !state.paused_by_mouse;
}

/** The text for the footer, and for its button if there is something to do. */
function updateText(update) {
  switch (update.kind) {
    case "checking":
      return ["Checking for updates…"];
    case "up_to_date":
      return ["Up to date.", "Check again"];
    case "available":
      if (update.failed) return [`Version ${update.version} couldn't be installed.`, "Try again"];
      return [
        update.automatic
          ? `Version ${update.version} will install itself when agents have been idle for 10 minutes.`
          : `Version ${update.version} is available.`,
        "Update and restart now",
      ];
    case "installing":
      return [`Installing version ${update.version}…`];
    case "failed":
      if (/error sending request|deadline has elapsed/.test(update.message))
        return ["Couldn't look for updates. Are you online?", "Try again"];
      return [`Couldn't update: ${update.message}.`, "Try again"];
    default:
      return ["This build doesn't update itself."];
  }
}

function renderUpdate() {
  const [text, action] = updateText(state.update);
  $("version").textContent = `anycomputer ${state.version}.`;
  $("update").textContent = text;
  $("update-now").hidden = !action;
  $("update-now").textContent = action ?? "";
}

function renderProblems() {
  const problems = [];
  // The numbers are for macOS, Linux and Windows.
  const portTaken = /os error (48|98|10048)\b/.test(state.server_error);
  if (portTaken)
    problems.push(
      `Another program is using port ${new URL(state.url).port}, maybe the anycomputer of another user of this computer. ` +
        "Quit that program, then restart anycomputer.",
    );
  else if (state.server_error) problems.push(`anycomputer stopped listening for agents: ${state.server_error}`);
  if (state.hotkey_error)
    problems.push(`${hotkey()} doesn't pause agents, as another app uses it. Pause them here or in the ${menu()}.`);
  $("error").hidden = problems.length === 0;
  $("error-text").textContent = problems.join("\n");
  // Run from the disk image, or from a place where macOS hides new downloads,
  // the app loses its permissions, and AI tools don't find it again.
  $("misplaced").hidden = !(mac() && /^\/Volumes\/|\/AppTranslocation\//.test(state.command ?? ""));
}

function render() {
  renderStatus();
  renderUpdate();
  renderProblems();
  renderConnect();
  renderPermissions();
  $("pause-on-move").checked = state.pause_on_mouse_move;
  // Missing on systems where the app can't do that yet.
  $("login-setting").hidden = !state.open_at_login;
  $("open-at-login").checked = state.open_at_login === "on";
  $("hotkey").textContent = hotkey();
  $("still-running").textContent = `Closing this window doesn't stop anycomputer. To stop it, choose Quit in the ${menu()}.`;
}

function permissionState(id, kind, text) {
  $(id).className = `perm-state ${kind}`;
  $(id).textContent = text;
}

function renderPermissions() {
  const perms = state.permissions;
  $("permissions").hidden = !perms;
  if (!perms) return;
  const restart = perms.restart_needed;

  if (perms.screen_recording) permissionState("perm-screen", "on", "On");
  else if (restart) permissionState("perm-screen", "partly", "Restart");
  else permissionState("perm-screen", "off", "Off");
  $("open-screen").hidden = perms.screen_recording || restart;
  $("restart").hidden = !restart;

  const control = { on: ["on", "On"], some_apps: ["partly", "Some apps"], off: ["off", "Off"] }[perms.control];
  permissionState("perm-control", ...control);
  $("perm-control-name").textContent = perms.control_pane;
  $("open-control").hidden = perms.control === "on";

  // Each step names its list, as people mix them up. An entry from a build with
  // another signature looks on there, but macOS still refuses this one.
  const again = "Already on there? Remove it with − and add it again with +.";
  const screenList = "In the Screen & System Audio Recording list";
  const controlList = `In the ${perms.control_pane} list`;
  let help = "";
  if (restart) help = "Allowed. It works once anycomputer restarts.";
  else if (!perms.screen_recording) help = `${screenList}, turn on anycomputer. ${again}`;
  $("perm-screen-help").textContent = help;

  help = "";
  if (perms.control === "some_apps")
    help = `anycomputer may not work if it can control only some apps. ${controlList}, turn on Control Your Entire Mac and All Apps for it.`;
  else if (perms.control === "off" && perms.control_by_hand)
    help = `${controlList}, add anycomputer with + and choose Override System Protections. ${again}`;
  else if (perms.control === "off") help = `${controlList}, turn on anycomputer. ${again}`;
  $("perm-control-help").textContent = help;
}

const time = (ms) => new Date(ms).toLocaleTimeString([], { hour: "numeric", minute: "2-digit", second: "2-digit" });

// What an action is called when it was done, and after "Couldn't".
const ACTIONS = {
  screenshot: ["Took a screenshot", "take a screenshot"],
  zoom: ["Zoomed in", "zoom in"],
  left_click: ["Clicked", "click"],
  double_click: ["Double-clicked", "double-click"],
  triple_click: ["Triple-clicked", "triple-click"],
  right_click: ["Right-clicked", "right-click"],
  middle_click: ["Middle-clicked", "middle-click"],
  mouse_move: ["Moved the mouse", "move the mouse"],
  left_click_drag: ["Dragged", "drag"],
  left_mouse_down: ["Pressed the mouse button", "press the mouse button"],
  left_mouse_up: ["Let go of the mouse button", "let go of the mouse button"],
  scroll: ["Scrolled", "scroll"],
  type: ["Typed", "type"],
  key: ["Pressed", "press"],
  hold_key: ["Held", "hold"],
  open_app: ["Opened", "open"],
  cursor_position: ["Looked where the mouse is", "look where the mouse is"],
};

function cell(cls, text) {
  const span = document.createElement("span");
  span.className = cls;
  span.textContent = text;
  return span;
}

function addEvent(ev) {
  const li = document.createElement("li");
  const what = document.createElement("div");
  li.append(cell("time", time(ev.at_ms)), what);
  if (ev.kind === "action") {
    const outcome = typeof ev.outcome === "string" ? ev.outcome : Object.keys(ev.outcome)[0];
    const [done, doing] = ACTIONS[ev.action] ?? [ev.action, ev.action];
    li.className = outcome;
    what.append(cell("what", outcome === "ok" ? done : `Couldn't ${doing}`), " ", cell("detail", ev.detail));
    if (outcome !== "ok") what.append(document.createElement("br"), cell("detail", Object.values(ev.outcome)[0]));
  } else {
    li.className = "notice";
    what.textContent =
      ev.kind === "resumed" ? "Resumed" : ev.reason === "takeover" ? "Paused, as you moved the mouse" : "Paused";
  }
  const log = $("log");
  log.prepend(li);
  while (log.children.length > MAX_LOG) log.lastElementChild.remove();
  $("log-empty").hidden = true;
}

async function refresh() {
  state = await invoke("get_state");
  render();
}

async function copy(text, button) {
  await navigator.clipboard.writeText(text);
  const old = button.dataset.label ?? button.textContent;
  button.dataset.label = old;
  button.textContent = "Copied";
  setTimeout(() => (button.textContent = old), 1200);
}

/** Run a command, and say below the button if it fails. */
async function attempt(errorId, command, args) {
  const error = $(errorId);
  error.textContent = "";
  await invoke(command, args).catch((e) => (error.textContent = e));
  error.hidden = !error.textContent;
}

async function changeSetting(command, on) {
  await attempt("settings-error", command, { on });
  await refresh();
}
const setPauseOnMove = (on) => changeSetting("set_pause_on_mouse_move", on);

const onClick = (id, action) => $(id).addEventListener("click", action);
onClick("toggle", () => invoke("set_paused", { paused: !state.paused }));
onClick("resume", () => invoke("set_paused", { paused: false }));
onClick("resume-and-ignore-mouse", () => setPauseOnMove(false));
$("pause-on-move").addEventListener("change", (e) => setPauseOnMove(e.target.checked));
$("open-at-login").addEventListener("change", (e) => changeSetting("set_open_at_login", e.target.checked));
onClick("reveal", () => {
  tokenShown = !tokenShown;
  renderConnect();
});
onClick("copy-snippet", (e) => copy(snippet(tab, true), e.target));
onClick("copy-stdio", (e) => copy(snippet("stdio"), e.target));
onClick("download-extension", () => attempt("download-error", "download_extension"));
onClick("update-now", () => invoke("update_now"));
onClick("open-screen", () => attempt("perm-error", "open_permission_settings", { permission: "screen_recording" }));
onClick("open-control", () => attempt("perm-error", "open_permission_settings", { permission: "control" }));
onClick("restart", () => attempt("perm-error", "restart"));
onClick("error-restart", () => invoke("restart").catch((e) => ($("error-text").textContent = e)));

const tabs = [...document.querySelectorAll(".tabs button")];
tabs.forEach((button, i) => {
  const choose = (chosen) => {
    tab = chosen.dataset.tab;
    renderConnect();
    chosen.focus();
  };
  button.addEventListener("click", () => choose(button));
  button.addEventListener("keydown", (e) => {
    const step = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
    if (step) choose(tabs[(i + step + tabs.length) % tabs.length]);
  });
});

listen("activity", ({ payload }) => {
  addEvent(payload);
  if (!state || payload.kind === "action") return;
  state.paused = payload.kind === "paused";
  state.paused_by_mouse = payload.reason === "takeover";
  // The window opens then, maybe while the person is typing elsewhere: a
  // space must not press what had the focus here before.
  if (state.paused_by_mouse) document.activeElement?.blur();
  renderStatus();
});
/** Keep one part of the state up to date. */
const follow = (event, key, show) =>
  listen(event, ({ payload }) => {
    if (!state) return;
    state[key] = payload;
    show();
  });
follow("in-control", "in_control", renderStatus);
follow("update", "update", renderUpdate);
follow("permissions", "permissions", () => {
  renderPermissions();
  renderStatus();
});
listen("server-error", refresh);
window.addEventListener("focus", refresh);

refresh().then(() => state.recent.forEach(addEvent));
