// Check the extension for Claude Desktop on this system: unpack it and start
// the server with the code that Claude Desktop uses for that, then ask it for
// its tools and a screenshot.
//
//   npm install --prefix <folder> @anthropic-ai/mcpb@2.1.2
//   node scripts/test-mcpb.mjs <folder> <.mcpb file>
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve, sep } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const [tools, file] = process.argv.slice(2);
const mcpb = await import(pathToFileURL(createRequire(join(resolve(tools), "_")).resolve("@anthropic-ai/mcpb")));

// With a space in it, like the folder that Claude Desktop uses.
const folder = mkdtempSync(join(tmpdir(), "Claude Extensions "));
assert(await mcpb.unpackExtension({ mcpbPath: file, outputDir: folder, silent: true }), "can't unpack it");
assert(mcpb.validateManifest(folder), "the manifest is not valid");
const manifest = JSON.parse(readFileSync(join(folder, "manifest.json"), "utf8"));
assert(manifest.compatibility.platforms.includes(process.platform), `it isn't for ${process.platform}`);

const config = (userConfig) =>
  mcpb.getMcpConfigForManifest({ manifest, extensionPath: folder, systemDirs: {}, userConfig, pathSeparator: sep });
assert.equal((await config({ ignore_takeover: false })).env.ANYCOMPUTER_NO_TAKEOVER_DETECTION, "false");
const { command, args, env } = await config({});
assert.equal(env.ANYCOMPUTER_NO_TAKEOVER_DETECTION, "true");

const server = spawn(command, args, { env: { ...process.env, ...env }, stdio: ["pipe", "pipe", "inherit"] });
server.on("error", (error) => assert.fail(`can't start it: ${error.message}`));
server.on("exit", (code) => assert.fail(`the server stopped: ${code}`));
setTimeout(() => assert.fail("no answer within a minute"), 60_000).unref();

const answers = new Map();
createInterface({ input: server.stdout }).on("line", (line) => {
  const { id, result, error } = JSON.parse(line);
  answers.get(id)?.(result ?? assert.fail(JSON.stringify(error)));
});
const send = (message) => server.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
let id = 0;
const request = (method, params) => {
  send({ id: ++id, method, params });
  return new Promise((answer) => answers.set(id, answer));
};

const clientInfo = { name: "test", version: "0" };
const { serverInfo } = await request("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo });
assert.deepEqual([serverInfo.name, serverInfo.version], [manifest.name, manifest.version]);
send({ method: "notifications/initialized" });

const names = (list) => list.map((tool) => tool.name).sort();
assert.deepEqual(names(manifest.tools), names((await request("tools/list", {})).tools), "mcpb/manifest.json lists other tools");

const shot = await request("tools/call", { name: "computer_screenshot", arguments: {} });
assert(!shot.isError && shot.content[0].type === "image", shot.content[0].text);
console.log(`${manifest.name} ${manifest.version} works on ${process.platform}. ${shot.content[1].text}`);
server.removeAllListeners("exit");
server.stdin.end();
