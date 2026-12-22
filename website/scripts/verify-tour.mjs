#!/usr/bin/env node
// Post-build guard for the home page's tour, run from `npm run build` because the
// deploy workflow does not run `npm test`: the page carries the tour, the file it
// fetches was emitted and is the recording in src/data, and the still is there.

import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const distDir = resolve(here, "..", "dist");
const recording = resolve(here, "..", "src", "data", "tour.json");

function fail(message) {
  console.error(`verify-tour: ${message}`);
  process.exit(1);
}

const home = readFileSync(join(distDir, "index.html"), "utf8");
const src = /<figure[^>]*\bdata-tour\b[^>]*\bdata-src="([^"]+)"/.exec(home)?.[1];
if (!src) fail("the home page has no tour (a figure with data-tour and data-src).");
if (/^(https?:)?\/\//.test(src)) fail(`the tour is fetched from another site (${src}); it must be served by this one.`);

const emitted = join(distDir, src);
if (!existsSync(emitted)) fail(`the page fetches ${src}, which the build did not emit.`);
if (readFileSync(emitted, "utf8").trim() !== readFileSync(recording, "utf8").trim()) {
  fail(`${src} is not src/data/tour.json, so the page would play some other recording.`);
}
if (!existsSync(join(distDir, "dux-screenshot.svg"))) fail("dux-screenshot.svg, the tour's still, is missing.");

console.log(`verify-tour: the home page plays ${src}, the recording in src/data/tour.json.`);
