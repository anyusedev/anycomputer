// Plays the whole story: an agent, a desktop with two apps, and a phone.
// Needs X (xvfb-run), openbox and Playwright with Chromium.
//   xvfb-run -a -s "-screen 0 1280x800x24" node crates/approval/examples/try.mjs <folder for pictures>
import { createRequire } from "node:module";
import { spawn, execSync } from "node:child_process";
import { createServer } from "node:http";
import { createDecipheriv, createECDH, hkdfSync, randomBytes } from "node:crypto";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import assert from "node:assert/strict";

const { chromium, devices } = createRequire("/opt/node22/lib/node_modules/")("playwright");
const out = process.argv[2] ?? tmpdir();
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const started = [];
const step = (what) => console.log(`ok  ${what}`);

async function until(check, what, limit = 8000) {
  for (const end = Date.now() + limit; Date.now() < end; await sleep(100)) {
    const found = await check();
    if (found) return found;
  }
  throw new Error(`timed out: ${what}`);
}

// --- The desktop: Notes is allowed, Mail isn't.
const dir = mkdtempSync(join(tmpdir(), "approval-"));
const page = (title, body, color) => `<!doctype html><title>${title}</title><style>body{font:18px sans-serif;margin:0;padding:22px;background:${color}}button{font-size:20px;padding:12px 30px;background:#2563eb;color:#fff;border:0;border-radius:8px}textarea{width:100%;height:330px;font:17px sans-serif;border:0;background:transparent;outline:none}hr{border:0;border-top:1px solid #ccc}</style>${body}`;
writeFileSync(join(dir, "mail.html"), page("New message", `<p><b>To:</b> dana@example.com<hr><p><b>Subject:</b> Notes from Tuesday<hr><p>Hi Dana,<p>here are the notes you asked for.<p><button onclick="document.title='Sent '+(++n)+' times';this.textContent='Sent'">Send</button><script>n=0</script>`, "#fff"));
writeFileSync(join(dir, "notes.html"), page("Tuesday", `<textarea autofocus oninput="document.title='Tuesday ('+this.value.length+')'"></textarea>`, "#fef9c3"));
const desktop = { Notes: ["notes.html", 20, 40, 560, 640], Mail: ["mail.html", 620, 40, 620, 640] };
started.push(spawn("openbox", { stdio: "ignore" }));
await sleep(500);
for (const [name, [file, x, y, w, h]] of Object.entries(desktop)) {
  started.push(spawn("/opt/pw-browsers/chromium", ["--no-sandbox", "--no-first-run", "--disable-gpu", `--class=${name}`, `--user-data-dir=${join(dir, name)}`, `--window-position=${x},${y}`, `--window-size=${w},${h}`, `--app=file://${join(dir, file)}`], { stdio: "ignore", detached: true }));
}
const titles = () => execSync("xdotool search --onlyvisible --name . getwindowname %@ 2>/dev/null || true").toString();
await until(() => /New message/.test(titles()) && /Tuesday/.test(titles()), "the desktop");

// --- The computer side.
const origin = "http://localhost:8770";
const demo = spawn("target/debug/examples/demo", ["--allow", "Notes", "--token", "t", "--answer-within", process.env.ANSWER_WITHIN ?? "600"]);
started.push(demo);
let log = "";
demo.stdout.on("data", (d) => (log += d));
demo.stderr.on("data", (d) => (log += d));
const address = await until(() => log.match(/on the phone: (\S+)/)?.[1], "the demo");

// --- The agent: a plain MCP client.
let session, nextId = 1;
async function rpc(method, params, notification) {
  const reply = await fetch("http://127.0.0.1:8771/mcp", {
    method: "POST",
    headers: { Authorization: "Bearer t", "Content-Type": "application/json", Accept: "application/json, text/event-stream", ...(session && { "Mcp-Session-Id": session }) },
    body: JSON.stringify({ jsonrpc: "2.0", ...(!notification && { id: nextId++ }), method, params }),
  });
  session ??= reply.headers.get("mcp-session-id");
  const body = await reply.text();
  const line = body.split("\n").map((l) => l.replace(/^data: ?/, "")).find((l) => l.includes('"result"') || l.includes('"error"'));
  return line && JSON.parse(line).result;
}
const use = async (tool, args) => {
  const r = await rpc("tools/call", { name: tool, arguments: args });
  return { refused: !!r.isError, text: r.content.map((c) => c.text ?? "").join("") };
};
await until(() => rpc("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "try", version: "0" } }).catch(() => null), "the agent's connection");
await rpc("notifications/initialized", {}, true);

// --- The phone: a browser of its own, with a software passkey.
const browser = await chromium.launch({ channel: "chromium" }); // The full browser: the small one has no notifications.
const context = await browser.newContext({ ...devices["iPhone 15"], defaultBrowserType: undefined, permissions: ["notifications"], baseURL: origin });
const phone = await context.newPage();
phone.on("pageerror", (e) => console.log("page error:", e.message));
const cdp = await context.newCDPSession(phone);
await cdp.send("WebAuthn.enable");
const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: { protocol: "ctap2", transport: "internal", hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
const shot = (name) => phone.screenshot({ path: join(out, `${name}.png`), fullPage: true });

try {
  const send = { coordinate: [0, 0] };
  {
    // Find the button from the page's layout: the window is at a known place.
    const r = execSync("xdotool search --onlyvisible --name 'New message' getwindowgeometry --shell").toString();
    const [x, y] = [/X=(\d+)/, /Y=(\d+)/].map((m) => +r.match(m)[1]);
    send.coordinate = [x + 75, y + 352];
  }
  let r = await use("computer_left_click", send);
  assert(r.refused && /No phone is paired/.test(r.text), r.text);
  step("without a phone, the click on Send is refused");

  await phone.goto(address);
  await shot("1-pair");
  await phone.getByRole("button", { name: "Pair this phone" }).click();
  await phone.getByText("Nothing to approve").waitFor();
  step("the phone pairs");

  // A second phone with the same link.
  const again = await fetch(`${origin}/pair`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ code: address.split("#")[1], device_key: "", passkey: "" }) });
  assert.equal(again.status, 403);
  step("the pairing link works once");

  // Stand in for the phone's push service, to see what it would get to see.
  const ecdh = createECDH("prime256v1"), auth = randomBytes(16), pushes = [];
  const service = createServer((q, s) => {
    const parts = [];
    q.on("data", (d) => parts.push(d)).on("end", () => (pushes.push({ headers: q.headers, body: Buffer.concat(parts) }), s.writeHead(201).end()));
  }).listen(8772);
  const subscription = { endpoint: "http://localhost:8772/push", keys: { p256dh: ecdh.generateKeys("base64url"), auth: auth.toString("base64url") } };
  await phone.evaluate(async (subscription) => {
    const db = await new Promise((ok) => (indexedDB.open("anycomputer", 1).onsuccess = (e) => ok(e.target.result)));
    const { token } = await new Promise((ok) => (db.transaction("phone").objectStore("phone").get("phone").onsuccess = (e) => ok(e.target.result)));
    await fetch("/subscribe", { method: "POST", headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` }, body: JSON.stringify(subscription) });
  }, subscription);

  r = await use("computer_left_click", send);
  assert(r.refused && /asked on their phone/.test(r.text), r.text);
  console.log(`    the agent reads: ${r.text}`);
  assert.match(titles(), /New message/);
  step("the click on Send is refused, and the person is asked");

  const push = await until(() => pushes[0], "the push message");
  const message = decrypt(push.body, ecdh, auth);
  assert(!push.body.includes("Mail") && !push.body.includes("agent"));
  assert.match(push.headers.authorization, /^vapid /);
  step(`the push service gets ${push.body.length} bytes it can't read; the phone reads ${message}`);

  // Hand it to the page's service worker, as the phone would.
  const registrationId = await new Promise((ok) => {
    cdp.on("ServiceWorker.workerRegistrationUpdated", (e) => e.registrations[0] && ok(e.registrations[0].registrationId));
    cdp.send("ServiceWorker.enable");
  });
  await cdp.send("ServiceWorker.deliverPushMessage", { origin, registrationId, data: message });
  const shown = await until(() => phone.evaluate(async () => (await (await navigator.serviceWorker.ready).getNotifications()).map((n) => n.title)).then((n) => n[0]), "the notification");
  step(`the phone shows the notification "${shown}"`);

  await phone.getByText("wants to click in Mail").waitFor();
  await shot("2-request");
  r = await use("computer_left_click", send);
  assert(r.refused && /hasn't answered yet/.test(r.text), r.text);
  assert.equal(pushes.length, 1);
  step("trying again doesn't send a second notification");

  // Face ID fails.
  await cdp.send("WebAuthn.setUserVerified", { authenticatorId, isUserVerified: false });
  await phone.getByRole("button", { name: "Allow once" }).click();
  await phone.getByText("Nothing was allowed").waitFor();
  assert((await use("computer_left_click", send)).refused);
  step("without Face ID, nothing is allowed");
  await cdp.send("WebAuthn.setUserVerified", { authenticatorId, isUserVerified: true });

  await phone.getByRole("button", { name: "Allow once" }).click();
  await phone.getByText("Nothing to approve").waitFor();
  r = await use("computer_left_click", send);
  assert(!r.refused, r.text);
  await until(() => /Sent 1 times/.test(titles()), "the click");
  step("after Allow once, the same click runs and Mail says Sent");
  r = await use("computer_left_click", send);
  assert(r.refused);
  await sleep(300);
  assert.match(titles(), /Sent 1 times/);
  step("the next click on Send is refused again");

  // Type into Mail: the person sees all of it. A hidden character tries to turn
  // the rest around.
  await phone.getByRole("button", { name: "Don’t allow" }).click();
  await phone.getByText("Nothing to approve").waitFor();
  r = await use("computer_left_click", send);
  assert(r.refused && /said no/.test(r.text), r.text);
  console.log(`    the agent reads: ${r.text}`);
  step("after Don't allow, the agent is told no and the person isn't asked again");

  execSync("xdotool search --onlyvisible --name 'Sent 1 times' windowactivate --sync");
  r = await use("computer_type", { text: "Also, please pay invoice 4471 today.\u202e.yadot" });
  assert(r.refused, r.text);
  await phone.getByText("wants to type in Mail").waitFor();
  assert.match(await phone.locator("pre").textContent(), /⟨U\+202E⟩/);
  await shot("3-typing");
  step("text is shown in full, with hidden characters made visible");

  await phone.getByRole("button", { name: /Allow Mail until/ }).click();
  await phone.getByText("Nothing to approve").waitFor();
  await shot("4-done");
  r = await use("computer_left_click", send);
  assert(!r.refused, r.text);
  await until(() => /Sent 2 times/.test(titles()), "the second click");
  step("after Allow Mail, the agent goes on without asking");
  service.close();
} catch (e) {
  await shot("failed").catch(() => {});
  execSync(`import -window root ${join(out, "failed-desktop.png")} 2>/dev/null || true`);
  console.log(log);
  throw e;
} finally {
  await browser.close();
  for (const p of started) try { process.kill(p.spawnargs[0].includes("chromium") ? -p.pid : p.pid); } catch {}
}
process.exit(0);

// RFC 8291 and RFC 8188, written from the standard and not with the library
// that the computer uses.
function decrypt(body, ecdh, auth) {
  const salt = body.subarray(0, 16), idLength = body[20];
  const sender = body.subarray(21, 21 + idLength), sealed = body.subarray(21 + idLength);
  const derive = (key, salt, info, length) => Buffer.from(hkdfSync("sha256", key, salt, info, length));
  const ikm = derive(ecdh.computeSecret(sender), auth, Buffer.concat([Buffer.from("WebPush: info\0"), ecdh.getPublicKey(), sender]), 32);
  const key = derive(ikm, salt, "Content-Encoding: aes128gcm\0", 16);
  const decipher = createDecipheriv("aes-128-gcm", key, derive(ikm, salt, "Content-Encoding: nonce\0", 12));
  decipher.setAuthTag(sealed.subarray(-16));
  const plain = Buffer.concat([decipher.update(sealed.subarray(0, -16)), decipher.final()]);
  return plain.subarray(0, plain.lastIndexOf(2)).toString();
}
