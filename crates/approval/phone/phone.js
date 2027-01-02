// The phone's side of the prototype. It shows exactly the request it signs.

const main = document.getElementById("main");
const text = new TextEncoder();
const b64 = (bytes) => btoa(String.fromCharCode(...new Uint8Array(bytes))).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
const sha256 = (bytes) => crypto.subtle.digest("SHA-256", bytes);
const hex = (bytes) => [...new Uint8Array(bytes)].map((b) => b.toString(16).padStart(2, "0")).join("");

// Names and text may come from a web page or the agent. Show characters that
// could reorder or hide what follows, rather than obey them.
const visible = (s) => s.replace(/[\u0000-\u0009\u000b-\u001f\u007f-\u009f\u00ad\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]/g,
  (c) => `\u27e8U+${c.codePointAt(0).toString(16).toUpperCase().padStart(4, "0")}\u27e9`);

function el(tag, attributes = {}, ...children) {
  const node = Object.assign(document.createElement(tag), attributes);
  node.append(...children.filter((c) => c != null));
  return node;
}

// The phone's own key can't be exported, not even by this page.
function store(mode, use) {
  return new Promise((resolve, reject) => {
    const open = indexedDB.open("anycomputer", 1);
    open.onupgradeneeded = () => open.result.createObjectStore("phone");
    open.onerror = () => reject(open.error);
    open.onsuccess = () => {
      const request = use(open.result.transaction("phone", mode).objectStore("phone"));
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    };
  });
}

async function pair(code) {
  const device = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, false, ["sign"]);
  const credential = await navigator.credentials.create({
    publicKey: {
      challenge: crypto.getRandomValues(new Uint8Array(32)),
      rp: { name: "anycomputer" },
      user: { id: crypto.getRandomValues(new Uint8Array(16)), name: "anycomputer approvals", displayName: "anycomputer approvals" },
      pubKeyCredParams: [{ type: "public-key", alg: -7 }],
      authenticatorSelection: { authenticatorAttachment: "platform", userVerification: "required" },
    },
  });
  const reply = await fetch("/pair", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      code,
      device_key: b64(await crypto.subtle.exportKey("spki", device.publicKey)),
      passkey: b64(credential.response.getPublicKey()),
    }),
  });
  if (!reply.ok) throw new Error(await reply.text());
  const phone = { ...(await reply.json()), key: device.privateKey, passkey: credential.rawId };
  await store("readwrite", (s) => s.put(phone, "phone"));
  return phone;
}

async function answer(phone, request, id, choice) {
  const message = text.encode(`anycomputer approval 1\n${hex(await sha256(text.encode(request)))}\n${JSON.stringify(choice)}`);
  const body = { id, choice, passkey: null };
  if (choice !== "refuse") {
    const { response } = await navigator.credentials.get({
      publicKey: {
        challenge: await sha256(message),
        allowCredentials: [{ type: "public-key", id: phone.passkey }],
        userVerification: "required",
      },
    });
    body.passkey = { authenticator_data: b64(response.authenticatorData), client_data: b64(response.clientDataJSON), signature: b64(response.signature) };
  }
  body.device_signature = b64(await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, phone.key, message));
  const reply = await fetch("/answer", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
  if (!reply.ok) throw new Error(await reply.text());
}

function pairScreen(problem) {
  const code = el("input", { placeholder: "Pairing code", value: location.hash.slice(1), autocomplete: "off", ariaLabel: "Pairing code" });
  const button = el("button", { className: "main", textContent: "Pair this phone" });
  const error = el("p", { className: "error", role: "alert", textContent: problem ?? "" });
  button.onclick = async () => {
    button.disabled = true;
    try {
      const phone = await pair(code.value.trim());
      history.replaceState(null, "", "/");
      follow(phone);
    } catch (e) {
      error.textContent = `Not paired: ${e.message}`;
      button.disabled = false;
    }
  };
  main.replaceChildren(
    el("h1", { textContent: "Approve from this phone" }),
    el("p", { textContent: "When an agent on your computer needs more than you allowed, this phone asks you. Only this phone can say yes, and only after Face ID, your fingerprint or your passcode." }),
    code, button, error);
}

const clock = (ms) => new Date(ms).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });

function label(change, request) {
  if (change === "once") return "Allow once";
  if (change === "add_apps") return `Allow ${visible(request.outside[0].app)} until ${clock(request.job.ends_at_ms)}`;
  return `Give the job ${change.extend.minutes} more minutes`;
}

const title = (r) => `${visible(r.agent)} wants to ${visible(r.action.name)}${r.outside[0] ? ` in ${visible(r.outside[0].app)}` : ""}`;

function requestCard(phone, raw, pictures) {
  const r = JSON.parse(raw);
  const buttons = [];
  const error = el("p", { className: "error", role: "alert" });
  const choose = (choice) => async () => {
    buttons.forEach((b) => (b.disabled = true));
    error.textContent = "";
    try {
      await answer(phone, raw, r.id, choice);
    } catch (e) {
      error.textContent = e.name === "NotAllowedError" ? "Not sent. Nothing was allowed." : e.message;
      buttons.forEach((b) => (b.disabled = false));
    }
  };
  r.can_ask.forEach((change, i) => buttons.push(
    el("button", { className: i ? "" : "main", textContent: label(change, r), onclick: choose({ allow: change }) })));
  buttons.push(el("button", { className: "no", textContent: "Don’t allow", onclick: choose("refuse") }));

  const details = el("dl");
  const row = (name, value) => details.append(el("dt", { textContent: name }), el("dd", { textContent: visible(value) }));
  for (const t of r.outside) row("Window", t.window || t.app);
  row("Job", r.job.name);
  row("Computer", r.computer);
  row("Answer by", clock(r.answer_by_ms));

  return el("section", { className: "card" },
    el("h1", { textContent: title(r) }),
    el("p", { className: "muted", textContent: visible(r.breach) }),
    r.picture && pictures.get(r.id),
    r.action.text != null ? el("div", {}, el("span", { className: "muted", textContent: "It would type exactly this:" }), el("pre", { textContent: visible(r.action.text) })) : null,
    details, ...buttons, error);
}

// Only shows a picture that is the one in the signed request.
async function loadPicture(phone, r) {
  const reply = await fetch(`/picture/${r.id}`, { headers: { Authorization: `Bearer ${phone.token}` } });
  const bytes = await reply.arrayBuffer();
  if (hex(await sha256(bytes)) !== r.picture.sha256) return el("p", { className: "error", textContent: "The picture was changed on the way. Don’t allow this." });
  const img = el("img", { alt: "The screen around the target", src: URL.createObjectURL(new Blob([bytes], { type: "image/png" })) });
  await img.decode();
  const figure = el("figure", {}, img);
  if (r.picture.mark) {
    const mark = el("div", { className: "mark" });
    mark.style.left = `${(100 * r.picture.mark[0]) / img.naturalWidth}%`;
    mark.style.top = `${(100 * r.picture.mark[1]) / img.naturalHeight}%`;
    figure.append(mark);
  }
  return figure;
}

const ENDED = { allowed: "Allowed", refused: "Not allowed", no_answer: "No answer" };

async function notifications(phone) {
  if (!("serviceWorker" in navigator)) return null;
  const registration = await navigator.serviceWorker.register("/sw.js");
  if (!("PushManager" in window)) return el("p", { className: "muted", textContent: "To get notifications on an iPhone, add this page to the Home Screen and open it from there." });
  if (await registration.pushManager.getSubscription()) return null;
  const button = el("button", { textContent: "Turn on notifications" });
  button.onclick = async () => {
    try {
      const subscription = await registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: phone.push_key });
      await fetch("/subscribe", { method: "POST", headers: { "Content-Type": "application/json", Authorization: `Bearer ${phone.token}` }, body: JSON.stringify(subscription) });
      button.remove();
    } catch (e) {
      button.textContent = `No notifications: ${e.message}`;
    }
  };
  return button;
}

async function follow(phone) {
  const pictures = new Map();
  const bell = await notifications(phone).catch(() => null);
  let version = 0;
  for (;;) {
    // A page nobody looks at must not count as somebody being there.
    while (document.hidden) await new Promise((r) => document.addEventListener("visibilitychange", r, { once: true }));
    try {
      const reply = await fetch(`/requests?version=${version}`, { headers: { Authorization: `Bearer ${phone.token}` } });
      if (reply.status === 401) return pairScreen("This phone is no longer paired.");
      const { version: now, requests } = await reply.json();
      const open = requests.filter((r) => r.state === "open");
      for (const { request } of open) {
        const r = JSON.parse(request);
        if (r.picture && !pictures.has(r.id)) pictures.set(r.id, await loadPicture(phone, r));
      }
      const key = JSON.stringify(requests.map((r) => r.state));
      if (key !== follow.shown) {
        follow.shown = key;
        const ended = requests.filter((r) => r.state !== "open");
        main.replaceChildren(
          ...(open.length ? open.map((r) => requestCard(phone, r.request, pictures)) : [
            el("h1", { textContent: "Nothing to approve" }),
            el("p", { className: "muted", textContent: "Agents are working inside the limits you set." })]),
          ...(ended.length ? [el("h2", { textContent: "Earlier" }), el("ul", {}, ...ended.map((e) => el("li", {}, el("span", { textContent: title(JSON.parse(e.request)) }), el("span", { textContent: ENDED[e.state] }))))] : []),
          ...(bell ? [bell] : []));
      }
      version = now;
    } catch {
      await new Promise((r) => setTimeout(r, 2000));
    }
  }
}

const phone = await store("readonly", (s) => s.get("phone"));
if (phone && !location.hash) follow(phone);
else pairScreen();
