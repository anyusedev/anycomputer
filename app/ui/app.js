// UI for the desktop app. Everything agent-supplied is rendered with
// textContent, never innerHTML.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
const MAX_LOG = 200;
let state = null;
let tab = "claude";
let tokenShown = false;

// Snippets show a masked token unless revealed; Copy always copies the real one.
function snippet(kind, reveal = tokenShown) {
  const url = state.url;
  // Each agent has a key of its own, so that a job can be for one of them.
  const token = reveal ? state.tokens[kind] : "<token>";
  switch (kind) {
    case "claude":
      return `claude mcp add --transport http computer ${url} \\\n  --header "Authorization: Bearer ${token}"`;
    case "codex":
      return (
        `# ~/.codex/config.toml\n[mcp_servers.computer]\nurl = "${url}"\n` +
        `bearer_token_env_var = "ANYCOMPUTER_TOKEN"\n\n` +
        `# then, in the shell that runs codex:\nexport ANYCOMPUTER_TOKEN=${token}`
      );
    default:
      return JSON.stringify(
        { mcpServers: { computer: { type: "http", url, headers: { Authorization: `Bearer ${token}` } } } },
        null,
        2,
      );
  }
}

function renderStatus() {
  const paused = state.paused;
  $("status").textContent = paused ? "Paused" : "Active";
  $("status").classList.toggle("paused", paused);
  $("toggle").textContent = paused ? "Resume" : "Pause";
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
  renderJob();
  renderUpdate();
  $("url").textContent = state.url;
  $("token").textContent = tokenShown ? state.tokens[tab] : "••••••••••••••••";
  $("reveal").textContent = tokenShown ? "Hide" : "Show";
  const hotkey = { macos: "⌘⇧Esc", windows: "Ctrl+Alt+Esc" }[state.platform] ?? "Ctrl+Shift+Esc";
  $("hotkey").textContent = hotkey;
  $("snippet").textContent = snippet(tab);

  const err = $("error");
  const problems = [];
  if (state.server_error) problems.push(`Server not running: ${state.server_error}`);
  if (state.hotkey_error)
    problems.push(`${hotkey} won't pause agent control (${state.hotkey_error}). Use the tray menu or the Pause button.`);
  err.hidden = problems.length === 0;
  err.textContent = problems.join(" ");

  const perms = state.permissions;
  $("permissions").hidden = !perms || (perms.accessibility && perms.screen_recording);
  if (perms) {
    $("perm-screen").classList.toggle("ok", perms.screen_recording);
    $("perm-ax").classList.toggle("ok", perms.accessibility);
    $("perm-ax-name").textContent = perms.control_pane;
  }
}

// ---- job limits ----

let refusal = null;
let replacing = false; // choosing a new job while there is one

function renderJob() {
  const job = state.job;
  const form = !job || replacing;
  $("job-form").hidden = !form;
  $("job-current").hidden = form;
  if (form) return;
  $("job-title").textContent = job.name;
  $("job-who").textContent = job.agent ? job.agent.name : "Any agent";
  $("job-where").textContent = job.apps.map((app) => app.name).join(", ");
  const minutes = Math.max(0, Math.ceil((job.ends_at_ms - Date.now()) / 60000));
  const end = new Date(job.ends_at_ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  $("job-when").textContent = job.over
    ? `${job.over === "time" ? "Time is up." : "You ended it."} Agents can't do anything until you start a new job or remove the limits.`
    : `Until ${end} (${minutes} min left)`;
  $("job-end").hidden = !!job.over;
  $("job-new").hidden = !job.over;
  renderRefusal();
}

function renderRefusal() {
  const box = $("job-refusal");
  box.hidden = !refusal || refusal.job.id !== state.job?.id || refusal.can_ask.length === 0;
  if (box.hidden) return;
  const apps = refusal.outside.map((target) => target.app.name).join(" and ");
  const what = `${refusal.action.replaceAll("_", " ")} ${refusal.detail}`.trim();
  const text = document.createElement("p");
  const reason = { app: `in ${apps}`, system_shortcut: "with keys that the system handles", ended: "after the end" };
  text.textContent = `Refused: ${refusal.agent?.name ?? "An agent"} tried “${what}” ${reason[refusal.breach] ?? ""}.`;
  const choices = {
    once: ["Allow once", "once"],
    app: [`Add ${apps} to the job`, "add_apps"],
    extend: ["Give it 15 more minutes", { extend: { minutes: 15 } }],
  };
  const buttons = refusal.can_ask.map((ask) => {
    const [label, change] = choices[ask];
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = label;
    button.addEventListener("click", async () => {
      await invoke("approve", { refusal: refusal.id, change });
      refusal = null;
      renderRefusal();
    });
    return button;
  });
  box.replaceChildren(text, ...buttons);
}

async function listApps() {
  const box = $("job-apps");
  const chosen = new Set([...box.querySelectorAll("input:checked")].map((input) => input.value));
  try {
    const apps = await invoke("open_apps");
    box.replaceChildren(
      ...apps.map((app) => {
        const label = document.createElement("label");
        const input = document.createElement("input");
        input.type = "checkbox";
        input.value = app.id;
        input.checked = chosen.has(app.id);
        input.app = app;
        label.append(input, app.name);
        label.title = app.id;
        return label;
      }),
    );
    if (!apps.length) box.textContent = "No app has a window open. Open the ones for this job, then refresh.";
  } catch (e) {
    box.textContent = String(e);
  }
  warnAboutApps();
}

function chosenApps() {
  return [...document.querySelectorAll("#job-apps input:checked")].map((input) => input.app);
}

function warnAboutApps() {
  const names = chosenApps()
    .filter((app) => app.can_do_anything)
    .map((app) => app.name);
  $("job-warning").hidden = names.length === 0;
  $("job-warning").textContent = `An agent can use ${names.join(" and ")} to do anything on this computer, so the limits mean little.`;
}

$("job-apps").addEventListener("change", warnAboutApps);
$("job-refresh").addEventListener("click", listApps);
$("job-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const agent = state.agents.find((a) => a.id === $("job-agent").value) ?? null;
  const apps = chosenApps().map(({ id, name }) => ({ id, name }));
  const job = { name: $("job-name").value, agent, apps, minutes: Number($("job-minutes").value) };
  const error = $("job-error");
  try {
    await invoke("start_job", { job });
    error.hidden = true;
    replacing = false;
    await refresh();
  } catch (problem) {
    error.hidden = false;
    error.textContent = `Could not start: ${problem}.`;
  }
});
$("job-end").addEventListener("click", () => invoke("end_job"));
$("job-remove").addEventListener("click", () => invoke("remove_limits"));
$("job-new").addEventListener("click", () => {
  replacing = true;
  renderJob();
  listApps();
});
setInterval(() => state && renderJob(), 10000);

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
$("reveal").addEventListener("click", () => {
  tokenShown = !tokenShown;
  render();
});
$("copy-token").addEventListener("click", (e) => copy(state.tokens[tab], e.target));
$("copy-snippet").addEventListener("click", (e) => copy(snippet(tab, true), e.target));
$("req-screen").addEventListener("click", async () => {
  await invoke("request_screen_recording");
  await refresh();
});
document.querySelectorAll(".tabs button").forEach((b) =>
  b.addEventListener("click", () => {
    tab = b.dataset.tab;
    document.querySelectorAll(".tabs button").forEach((x) => x.classList.toggle("active", x === b));
    render();
  }),
);

listen("activity", ({ payload }) => {
  if (payload.kind === "job") {
    if (state) {
      state.job = payload.job;
      renderJob();
    }
    return;
  }
  if (payload.kind === "refused") {
    refusal = payload;
    if (state) renderJob();
    return;
  }
  if (payload.kind === "paused") state.paused = true;
  if (payload.kind === "resumed") state.paused = false;
  renderStatus();
  addEvent(payload);
});
listen("update", ({ payload }) => {
  if (!state) return;
  state.update = payload;
  renderUpdate();
});
listen("server-error", refresh);
window.addEventListener("focus", refresh);

refresh().then(() => {
  const agents = state.agents.map((agent) => new Option(agent.name, agent.id));
  $("job-agent").replaceChildren(new Option("Any agent", ""), ...agents);
  state.recent.filter((ev) => ev.kind !== "job" && ev.kind !== "refused").forEach(addEvent);
  listApps();
});
