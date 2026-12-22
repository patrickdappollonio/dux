#!/usr/bin/env node
// Post-build guard for the home page's tour, run from `npm run build` because the
// deploy workflow does not run `npm test`: the page carries the tour, the file it
// fetches was emitted and is the recording in src/data, and the page's script
// fetches the address the figure names.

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

// The player reads the address from the figure; a script that fetched some other
// address would play another file whatever the figure names.
const scripts = [...home.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/g)].map(([, attributes, body]) => {
  const external = /\bsrc="([^"]+)"/.exec(attributes)?.[1];
  return external && existsSync(join(distDir, external)) ? readFileSync(join(distDir, external), "utf8") : body;
});
const FETCHES_THE_FIGURE = /\bfetch\(\s*[\w$.]+\.dataset\.src\s*[,)]/;
if (!scripts.some((script) => FETCHES_THE_FIGURE.test(script))) {
  fail("no script on the home page fetches the figure's data-src, so the player would not play the recording the figure names.");
}

console.log(`verify-tour: the home page plays ${src}, the recording in src/data/tour.json.`);
