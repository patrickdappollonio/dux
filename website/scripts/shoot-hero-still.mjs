#!/usr/bin/env node
// Takes the hero's still, the faint picture of its windows that phones show behind the
// words: the windows at rest, as a computer shows them under reduced motion, cut from the
// built home page. It needs a headless Chromium, so a person or an agent runs it when the
// site's tests say the still is stale (`src/lib/heroStill.test.ts`).
//
//   npm run build                          the site, which the picture is cut from
//   node scripts/shoot-hero-still.mjs      rewrites src/assets/hero-still.webp and its record
//   npm run build                          again, to put the new picture on the page
//
// `--dist <folder>` takes the picture from another build of the site. Chromium is the one
// in CHROME, else a cached Playwright build, else one on the PATH; puppeteer-core comes from
// tools/preview-env, whose `npm install` fetches it.
import { spawnSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { homedir } from "node:os";
import { extname, join, normalize, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import sharp from "sharp";
import { createServer as createViteServer } from "vite";

const root = fileURLToPath(new URL("..", import.meta.url));
const dist = resolve(root, process.argv[2] === "--dist" ? process.argv[3] : "dist");

/** The page the picture is cut from: a computer's width, at twice the pixels, windows at rest. */
const VIEWPORT = { width: 1440, height: 900, deviceScaleFactor: 2 };
/** The picture's width: a phone shows it no wider than about 600 pixels at up to 3 pixels to one. */
const WIDTH = 1100;

function fail(message) {
  console.error(`shoot-hero-still: ${message}`);
  process.exit(1);
}

if (!existsSync(join(dist, "index.html"))) fail(`${dist} holds no build of the site. Run \`npm run build\` first.`);

// Read as the site's tests read it, so the layout resolves its imports as the site does.
const vite = await createViteServer({
  root,
  configFile: resolve(root, "vitest.config.ts"),
  logLevel: "error",
  appType: "custom",
  server: { middlewareMode: true, hmr: false },
});
let stillModule;
let inputs;
try {
  stillModule = await vite.ssrLoadModule(resolve(root, "src/lib/heroStill.ts"));
  inputs = await stillModule.stillInputs(root);
} catch (error) {
  fail(`could not read what the hero's still is made from: ${error.message}`);
} finally {
  await vite.close();
}
const { PICTURE_SOURCES, STILL_IMAGE, STILL_RECORD, stillRecord } = stillModule;

// The record names the inputs as they are now, so the build the picture is cut from must be
// newer than every file it draws the windows from.
const builtAt = statSync(join(dist, "index.html")).mtimeMs;
const newer = PICTURE_SOURCES.filter((file) => statSync(resolve(root, file)).mtimeMs > builtAt);
if (newer.length > 0) fail(`the build in ${dist} is older than ${newer.join(", ")}, which the hero's still is made from. Run \`npm run build\` first.`);

// The web UI's pages are not inputs, but a picture of an older build of them would be older
// than the site it is put on.
for (const [name, source] of [
  ["moments", "src/figure/moments.json"],
  ["phone-moments", "src/figure/phone-moments.json"],
]) {
  const emitted = readdirSync(join(dist, "_astro")).filter((file) => file.startsWith(`${name}.`) && file.endsWith(".json"));
  const current = readFileSync(resolve(root, source), "utf8").trim();
  if (!emitted.some((file) => readFileSync(join(dist, "_astro", file), "utf8").trim() === current)) {
    fail(`the build in ${dist} does not hold the current ${source}. Run \`npm run build\` first.`);
  }
}

function findChromium() {
  if (process.env.CHROME) return process.env.CHROME;
  const cache = join(homedir(), ".cache", "ms-playwright");
  if (existsSync(cache)) {
    for (const dir of readdirSync(cache).filter((d) => d.startsWith("chromium-")).sort().reverse()) {
      const binary = join(cache, dir, "chrome-linux64", "chrome");
      if (existsSync(binary)) return binary;
    }
  }
  for (const name of ["chromium", "chromium-browser", "google-chrome", "google-chrome-stable", "brave-origin"]) {
    const found = spawnSync("which", [name], { encoding: "utf8" });
    if (found.status === 0) return found.stdout.trim();
  }
  return fail("no Chromium found; set CHROME=<path to chrome>.");
}

const puppeteerPath = resolve(root, "../tools/preview-env/node_modules/puppeteer-core");
if (!existsSync(puppeteerPath)) fail("puppeteer-core is missing; run `npm install` in tools/preview-env.");
const puppeteer = createRequire(import.meta.url)(puppeteerPath);

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".json": "application/json", ".woff2": "font/woff2", ".png": "image/png", ".webp": "image/webp", ".avif": "image/avif", ".jpeg": "image/jpeg", ".svg": "image/svg+xml" };

// A server of the build on a port of its own, on the loopback only, so no other server is needed.
const server = createServer((request, response) => {
  let path = normalize(decodeURIComponent(new URL(request.url, "http://x").pathname)).replace(/^(\.\.[/\\])+/, "");
  let file = join(dist, path);
  if (existsSync(file) && !extname(file)) file = join(file, "index.html");
  if (!file.startsWith(dist) || !existsSync(file)) {
    response.writeHead(404).end();
    return;
  }
  response.writeHead(200, { "content-type": TYPES[extname(file)] ?? "application/octet-stream" });
  response.end(readFileSync(file));
});
await new Promise((done) => server.listen(0, "127.0.0.1", done));
const url = `http://127.0.0.1:${server.address().port}/`;

let browser;
try {
  browser = await puppeteer.launch({
    executablePath: findChromium(),
    headless: "new",
    args: ["--no-sandbox", "--disable-dev-shm-usage", "--force-color-profile=srgb", "--hide-scrollbars"],
  });
  const page = await browser.newPage();
  await page.setViewport(VIEWPORT);
  await page.emulateMediaFeatures([{ name: "prefers-reduced-motion", value: "reduce" }]);
  await page.goto(url, { waitUntil: "load", timeout: 30_000 });

  // Every window has to be there: one that was left out would make a still without it.
  await page
    .waitForFunction(
      () => {
        const stage = document.querySelector(".hero-stage");
        const panes = [...document.querySelectorAll(".hero-stage [data-pane]")];
        const expected = document.querySelector("template[data-hero-panes]").content.querySelectorAll("[data-pane]").length;
        return stage?.classList.contains("is-live") && panes.length === expected && panes.every((p) => !p.hidden && Number(p.style.opacity) > 0);
      },
      { timeout: 30_000 },
    )
    .catch(() => fail("the hero's windows did not all appear on the page, so there is nothing to take the picture of."));
  await page.evaluate(() => document.fonts.ready);
  // The stage fades in over 400 ms, and the pages in the windows draw after their load.
  await new Promise((done) => setTimeout(done, 1500));

  // Only the windows beside the words: no words, no scrim, no dots, none of the faint windows
  // under the words, no fade at the bottom (the page's own mask does that).
  await page.addStyleTag({
    content: ".hero-copy,.hero-scrim,.hero-dots,header,[data-side=left]{display:none!important}.hero-stage{-webkit-mask-image:none!important;mask-image:none!important;transition:none!important}",
  });
  const box = await page.evaluate(() => {
    const stage = document.querySelector(".hero-stage").getBoundingClientRect();
    const left = parseFloat(document.querySelector("[data-world]").style.getPropertyValue("--area-left")) || 0;
    return { x: stage.x + Math.max(0, left - 24), y: stage.y, width: stage.width - Math.max(0, left - 24), height: stage.height };
  });
  const png = await page.screenshot({ clip: box, type: "png" });
  const still = await sharp(png).resize({ width: WIDTH, withoutEnlargement: true }).webp({ quality: 82 }).toBuffer();
  writeFileSync(resolve(root, STILL_IMAGE), still);
  writeFileSync(resolve(root, STILL_RECORD), `${JSON.stringify(stillRecord(root, inputs), null, 2)}\n`);
  const meta = await sharp(still).metadata();
  console.log(`shoot-hero-still: wrote ${STILL_IMAGE} (${meta.width}x${meta.height}, ${still.length} bytes) and ${STILL_RECORD}.`);
} finally {
  await browser?.close();
  server.close();
}
