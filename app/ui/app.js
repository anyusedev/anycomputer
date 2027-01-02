// UI for the desktop app. Everything agent-supplied is rendered with
// textContent, never innerHTML.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
const MAX_LOG = 200;
let state = null;
let tab = "claude";
let tokenShown = false;

// Where the app comes with the binary that MCP clients can start, the snippets
// use that, which needs no token. Snippets that have the token show a masked one
// unless revealed; Copy always copies the real one.
function snippet(kind, reveal = tokenShown) {
  const { command, url } = state;
  const token = reveal ? state.token : "<token>";
  const json = (server) => JSON.stringify({ mcpServers: { computer: server } }, null, 2);
  switch (kind) {
    case "claude":
      if (command) return `claude mcp add computer -- "${command}" stdio`;
      return `claude mcp add --transport http computer ${url} \\\n  --header "Authorization: Bearer ${token}"`;
    case "codex":
      if (command)
        return `# ~/.codex/config.toml\n[mcp_servers.computer]\ncommand = ${JSON.stringify(command)}\nargs = ["stdio"]`;
      return (
        `# ~/.codex/config.toml\n[mcp_servers.computer]\nurl = "${url}"\n` +
        `bearer_token_env_var = "ANYCOMPUTER_TOKEN"\n\n` +
        `# then, in the shell that runs codex:\nexport ANYCOMPUTER_TOKEN=${token}`
      );
    case "json":
      if (command) return json({ command, args: ["stdio"] });
      return snippet("http", reveal);
    default:
      return json({ type: "http", url, headers: { Authorization: `Bearer ${token}` } });
  }
}

function renderStatus() {
  const paused = state.paused;
  $("status").textContent = paused ? "Paused" : "Active";
  $("status").classList.toggle("paused", paused);
  $("toggle").textContent = paused ? "Resume" : "Pause";
  $("paused-by-mouse").hidden = !state.paused_by_mouse;
}

function updateText(update) {
  switch (update.kind) {
    case "checking":
      return "Checking for updates…";
    case "up_to_date":
      return "Up to date.";
    case "available":
      if (update.failed) return `Could not install version ${update.version}: choose Update in the tray menu to try again.`;
      return update.automatic
        ? `Version ${update.version} will be installed when no agent has been active for 10 minutes.`
        : `Version ${update.version} is available: choose Update in the tray menu.`;
    case "installing":
      return `Installing version ${update.version}…`;
    case "failed":
      return `Could not update: ${update.message}`;
    default:
      return "This build doesn't update itself.";
  }
}

function renderUpdate() {
  $("version").textContent = `anycomputer ${state.version}.`;
  $("update").textContent = updateText(state.update);
}

function render() {
  renderStatus();
  renderUpdate();
  $("pause-on-move").checked = state.pause_on_mouse_move;
  $("url").textContent = state.url;
  $("token").textContent = tokenShown ? state.token : "••••••••••••••••";
  $("reveal").textContent = tokenShown ? "Hide" : "Show";
  const hotkey = { macos: "⌘⇧Esc", windows: "Ctrl+Alt+Esc" }[state.platform] ?? "Ctrl+Shift+Esc";
  $("hotkey").textContent = hotkey;
  $("snippet").textContent = snippet(tab);
  $("tab-http").hidden = !state.command;

  const err = $("error");
  const problems = [];
  if (state.server_error) problems.push(`Server not running: ${state.server_error}`);
  if (state.hotkey_error)
    problems.push(`${hotkey} won't pause agent control (${state.hotkey_error}). Use the tray menu or the Pause button.`);
  err.hidden = problems.length === 0;
  err.textContent = problems.join(" ");

  renderPermissions();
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

function time(ms) {
  return new Date(ms).toLocaleTimeString([], { hour12: false });
}

function cell(cls, text) {
  const span = document.createElement("span");
  span.className = cls;
  span.textContent = text;
  return span;
}

function addEvent(ev) {
  const li = document.createElement("li");
  if (ev.kind === "action") {
    const outcome = typeof ev.outcome === "string" ? ev.outcome : Object.keys(ev.outcome)[0];
    li.className = outcome;
    li.append(cell("time", time(ev.at_ms)), cell("tool", ev.action));
    let detail = ev.detail;
    if (outcome !== "ok") detail = `${detail ? detail + " — " : ""}${Object.values(ev.outcome)[0]}`;
    li.append(cell("detail", detail));
  } else {
    li.className = `notice ${ev.kind}`;
    const text =
      ev.kind === "paused"
        ? ev.reason === "takeover"
          ? "Paused: you moved the mouse"
          : "Paused"
        : "Resumed";
    li.append(cell("time", time(ev.at_ms)), cell("detail", text));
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
  const old = button.textContent;
  button.textContent = "Copied";
  setTimeout(() => (button.textContent = old), 1200);
}

$("toggle").addEventListener("click", async () => {
  await invoke("set_paused", { paused: !state.paused });
});
async function setPauseOnMove(on) {
  const error = $("pause-on-move-error");
  error.textContent = "";
  await invoke("set_pause_on_mouse_move", { on }).catch((e) => (error.textContent = e));
  error.hidden = !error.textContent;
  await refresh();
}
$("pause-on-move").addEventListener("change", (e) => setPauseOnMove(e.target.checked));
$("resume").addEventListener("click", () => invoke("set_paused", { paused: false }));
$("resume-and-ignore-mouse").addEventListener("click", () => setPauseOnMove(false));
$("reveal").addEventListener("click", () => {
  tokenShown = !tokenShown;
  render();
});
$("copy-token").addEventListener("click", (e) => copy(state.token, e.target));
$("copy-snippet").addEventListener("click", (e) => copy(snippet(tab, true), e.target));
async function permissionAction(command, args) {
  const error = $("perm-error");
  error.textContent = "";
  await invoke(command, args).catch((e) => (error.textContent = e));
  error.hidden = !error.textContent;
}
$("open-screen").addEventListener("click", () =>
  permissionAction("open_permission_settings", { permission: "screen_recording" }),
);
$("open-control").addEventListener("click", () =>
  permissionAction("open_permission_settings", { permission: "control" }),
);
$("restart").addEventListener("click", () => permissionAction("restart"));
document.querySelectorAll(".tabs button").forEach((b) =>
  b.addEventListener("click", () => {
    tab = b.dataset.tab;
    document.querySelectorAll(".tabs button").forEach((x) => x.classList.toggle("active", x === b));
    render();
  }),
);

listen("activity", ({ payload }) => {
  if (payload.kind !== "action") {
    state.paused = payload.kind === "paused";
    state.paused_by_mouse = payload.reason === "takeover";
    // The window opens then, maybe while the person is typing elsewhere: a
    // space must not press what had the focus here before.
    if (state.paused_by_mouse) document.activeElement?.blur();
  }
  renderStatus();
  addEvent(payload);
});
listen("update", ({ payload }) => {
  if (!state) return;
  state.update = payload;
  renderUpdate();
});
listen("permissions", ({ payload }) => {
  if (!state) return;
  state.permissions = payload;
  renderPermissions();
});
listen("server-error", refresh);
window.addEventListener("focus", refresh);

refresh().then(() => state.recent.forEach(addEvent));
