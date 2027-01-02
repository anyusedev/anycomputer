#!/usr/bin/env node
// Draws the app's icon files from the two drawings in app/src-tauri/icons/src.
//
//   node scripts/render-icons.mjs
//
// Needs Playwright with its Chromium. Nothing else does: the icon files are
// committed, so run this only after changing a drawing.
//
// The icon is ∀ ("for any"), the mark of anybrowser too, on a computer screen.
// Flat colours only: pink #ff8fb3 and ink #10281f.
//
// icon-small.svg is for 32 pixels and below. Its edges sit on whole pixels at
// 16, where the large drawing would blur. `tauri icon` can't do that: it scales
// every size from one picture.
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const { chromium } = createRequire(import.meta.url)("playwright");
const icons = join(dirname(fileURLToPath(import.meta.url)), "../app/src-tauri/icons");
const large = readFileSync(join(icons, "src/icon.svg"), "utf8");
const small = readFileSync(join(icons, "src/icon-small.svg"), "utf8");

const browser = await chromium.launch();
const page = await browser.newPage();

// The plate's width and its shadow, for a picture `size` pixels wide.
const FULL = () => ({ plate: 1, shadow: false });
const PADDED = (size) => ({ plate: size > 32 ? 120 / 128 : 1, shadow: false });
// Mac icons leave a margin for the shadow: 824 of 1024 pixels. At 16 and 32 a
// whole-pixel margin keeps the drawing sharp.
const MAC = (size) => ({ plate: size > 32 ? 824 / 1024 : 14 / 16, shadow: size > 32 });

async function render(size, style) {
  const { plate, shadow } = style(size);
  const svg = (size > 32 ? large : small).replace("<svg ", '<svg width="100%" height="100%" ');
  const side = size * plate;
  const margin = (size - side) / 2;
  const filter = shadow
    ? `filter:drop-shadow(0 ${size * 0.01}px ${size * 0.01}px rgb(0 0 0 / .3));`
    : "";
  await page.setViewportSize({ width: size, height: size });
  await page.setContent(
    `<body style="margin:0;background:transparent"><div style="position:absolute;left:${margin}px;top:${margin}px;width:${side}px;height:${side}px;${filter}">${svg}</div>`,
  );
  return page.screenshot({ omitBackground: true });
}

/** The red, green, blue and alpha bytes of a PNG, each on its own. */
async function channels(png) {
  const rgba = await page.evaluate(async (url) => {
    const image = await createImageBitmap(await (await fetch(url)).blob());
    const context = new OffscreenCanvas(image.width, image.height).getContext("2d");
    context.drawImage(image, 0, 0);
    return [...context.getImageData(0, 0, image.width, image.height).data];
  }, `data:image/png;base64,${png.toString("base64")}`);
  return [0, 1, 2, 3].map((c) => Buffer.from(rgba.filter((_, i) => i % 4 === c)));
}

function ico(images) {
  const header = Buffer.alloc(6 + 16 * images.length);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(images.length, 4);
  let offset = header.length;
  images.forEach(({ size, png }, i) => {
    const at = 6 + 16 * i;
    header[at] = header[at + 1] = size % 256; // 0 means 256
    header.writeUInt16LE(1, at + 4);
    header.writeUInt16LE(32, at + 6);
    header.writeUInt32LE(png.length, at + 8);
    header.writeUInt32LE(offset, at + 12);
    offset += png.length;
  });
  return Buffer.concat([header, ...images.map(({ png }) => png)]);
}

function icnsEntry(type, data) {
  const header = Buffer.alloc(8);
  header.write(type, 0, "latin1");
  header.writeUInt32BE(8 + data.length, 4);
  return Buffer.concat([header, data]);
}

// The run-length coding of the old icns types, without using any runs: each
// block is its length minus one, then up to 128 bytes as they are.
function literal(bytes) {
  const blocks = [];
  for (let i = 0; i < bytes.length; i += 128) {
    const block = bytes.subarray(i, i + 128);
    blocks.push(Buffer.from([block.length - 1]), block);
  }
  return Buffer.concat(blocks);
}

const save = (name, data) => writeFileSync(join(icons, name), data);

for (const [name, size] of [
  ["32x32.png", 32],
  ["64x64.png", 64],
  ["128x128.png", 128],
  ["128x128@2x.png", 256],
  ["icon.png", 512],
]) {
  save(name, await render(size, PADDED));
}

// The Mac's menu bar: black on nothing, as macOS colours it. 18 points high, at 2x.
// Its frame is two points wide, and sits on whole pixels.
const line = (d) => `<path d="${d}" fill="none" stroke="#000" stroke-linecap="round" stroke-linejoin="round"/>`;
const outline =
  '<rect x="2" y="2" width="18" height="11.5" rx="2.5" fill="none" stroke="#000" stroke-width="2"/>' + line("M8 17H14");
const any = `<g stroke-width="1.7">${line("M7.2 4.7L11 11.2L14.8 4.7")}</g><g stroke-width="1">${line("M8.6 6.6H13.4")}</g>`;
for (const [name, drawing] of [
  ["ready", outline + any],
  ["paused", outline + line("M9 6V9.5M13 6V9.5")],
  ["problem", outline + line("M11 5V7.7M11 10.4V10.5")],
  // A full screen with the mark cut out.
  [
    "in-control",
    `<mask id="mark"><rect width="22" height="18" fill="#fff"/>${any}</mask>` +
      `<rect x="1" y="1" width="20" height="13.5" rx="3.5" mask="url(#mark)"/>${line("M8 17H14")}`,
  ],
]) {
  await page.setViewportSize({ width: 44, height: 36 });
  await page.setContent(
    `<body style="margin:0;background:transparent"><svg xmlns="http://www.w3.org/2000/svg" width="44" height="36" viewBox="0 0 22 18" stroke-width="2" style="display:block">${drawing}</svg>`,
  );
  save(`menu-bar-${name}.png`, await page.screenshot({ omitBackground: true }));
}

const windows = [];
// The first is the one Tauri uses for the window and the tray on Windows.
for (const size of [32, 16, 24, 48, 64, 256]) windows.push({ size, png: await render(size, FULL) });
save("icon.ico", ico(windows));

const mac = [];
// macOS doesn't take a PNG at 16 and 32 pixels: colours and mask are separate.
for (const [size, colours, mask] of [[16, "is32", "s8mk"], [32, "il32", "l8mk"]]) {
  const [red, green, blue, alpha] = await channels(await render(size, MAC));
  mac.push(icnsEntry(colours, Buffer.concat([red, green, blue].map(literal))), icnsEntry(mask, alpha));
}
for (const [type, size] of [
  ["ic11", 32], // 16 at 2x
  ["ic12", 64], // 32 at 2x
  ["ic07", 128],
  ["ic13", 256], // 128 at 2x
  ["ic08", 256],
  ["ic14", 512], // 256 at 2x
  ["ic09", 512],
  ["ic10", 1024], // 512 at 2x
]) {
  mac.push(icnsEntry(type, await render(size, MAC)));
}
save("icon.icns", icnsEntry("icns", Buffer.concat(mac)));

await browser.close();
