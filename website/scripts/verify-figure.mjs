#!/usr/bin/env node
// Post-build guard for the web-UI figure, run from `npm run build` because the
// deploy workflow does not run `npm test`. It asserts what `astro build` will not:
// the page exists and carries the recording's workspace, the app's stylesheet, no
// script at all, and the homepage's demo embeds it once, opening on the terminal UI. It also
// checks the hero's two pages and that the hero's still on phones is as new as what it pictures.

import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { momentsProblems, pageProblems } from "../src/lib/figure-checks.mjs";
import { RETAKE, stillHash, stillInputs, stillProblem, STILL_RECORD } from "../src/lib/heroStill.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const distDir = resolve(here, "..", "dist");
const figurePage = join(distDir, "figure", "web-ui", "index.html");
const homePage = join(distDir, "index.html");

function fail(message) {
  console.error(`verify-figure: ${message}`);
  process.exit(1);
}

if (!existsSync(figurePage)) {
  fail(
    "dist/figure/web-ui/index.html is missing. The homepage embeds it, so the " +
      "web-UI section would render an empty frame.",
  );
}

const figure = readFileSync(figurePage, "utf8");

// Workspace content, each piece owned by a different real component; if the seed
// stops reaching the tree these vanish while the wrapper markup stays.
const EXPECTED = [
  ["the focused agent (sidebar + header)", "login-redirect"],
  ["a sibling agent (sidebar flat list)", "cache-warmup"],
  ["a project name (sidebar)", "demo-api"],
  ["a second project (sidebar)", "demo-web"],
  ["a changed file (changes pane)", "tests/redirect.rs"],
  ["the recording's output (terminal)", "One lookup per login now"],
];

for (const [what, needle] of EXPECTED) {
  if (!figure.includes(needle)) {
    fail(
      `the figure page is missing ${what}: expected to find ${JSON.stringify(needle)}. ` +
        "The components rendered but the seeded workspace did not reach them.",
    );
  }
}

// The app's own stylesheet. Without it the real markup renders as unstyled
// nested divs, which looks broken rather than absent and would be easy to miss.
if (!/<link[^>]+rel="stylesheet"/.test(figure)) {
  fail(
    "the figure page links no stylesheet. It renders the app's components, so " +
      "without the app's CSS it is a pile of unstyled divs.",
  );
}

// Zero client JavaScript, the hard constraint. Astro only emits a <script> for a
// hydrated island, so any script tag here means a `client:*` directive.
if (/<script/i.test(figure)) {
  fail(
    "the figure page ships a <script>. The figure must render at build time " +
      "with no hydration; check for a `client:*` directive on <WebUIFigure />.",
  );
}

// And the homepage has to embed it once, as the demo's web UI choice, and not let a
// browser with scripts fetch it before the choice: the only `src` is the one in the
// `<noscript>` copy, and the iframe the script fills in carries `data-src`.
if (!existsSync(homePage)) fail("dist/index.html is missing.");
const home = readFileSync(homePage, "utf8");
const embeds = home.split(/\b(?:data-)?src="\/figure\/web-ui"/).length - 1;
if (embeds !== 2) {
  fail(
    `the homepage embeds /figure/web-ui ${embeds} times. It belongs in the demo section ` +
      "only, once for scripts to fill in and once in a `<noscript>`, so the page never " +
      "shows the web UI twice or not at all.",
  );
}
const demo = /<section\b(?:(?!<\/section>)[\s\S])*?\bid="demo"[\s\S]*?<\/section>/.exec(home)?.[0];
if (!demo) fail('the homepage has no section with id="demo".');
if (!demo.includes('data-src="/figure/web-ui"') || !/<noscript>\s*<iframe\b[^>]*\ssrc="\/figure\/web-ui"/.test(demo)) {
  fail("the web UI figure is not in the demo section, where its choice is, once for scripts and once in a `<noscript>`.");
}
if (/\ssrc="\/figure\/web-ui"/.test(demo.replace(/<noscript>[\s\S]*?<\/noscript>/g, ""))) {
  fail("the demo's web UI iframe has an address outside the `<noscript>`, so a browser would fetch it before the web UI is chosen.");
}
const radio = (value) => new RegExp(`<input\\b[^>]*\\bname="dux-surface"[^>]*\\bvalue="${value}"[^>]*>`).exec(demo)?.[0];
const tui = radio("tui");
const web = radio("web");
if (!tui || !web) fail("the demo section lacks the Terminal UI and Web UI choices.");
if (!/\bchecked\b/.test(tui) || /\bchecked\b/.test(web)) {
  fail("the demo section does not open on the Terminal UI, so the recording would start hidden.");
}
if (home.includes("/dux-screenshot.svg")) {
  fail("the homepage shows the terminal UI's still as well as the recording; the demo shows it once.");
}

// The hero's two pages: empty roots, the app's stylesheet and no script, filled in by the
// hero with the moments the home page names, which must be present and not collapsed.
const heroPages = [
  ["the hero's web UI page", "web-ui-moments", "data-moments-src", ["login-redirect", "cache-warmup", "demo-api", "demo-web"]],
  ["the hero's phone page", "phone-moments", "data-phone-moments-src", ["retry-budget", "demo-api"]],
];
for (const [label, name, attribute, needles] of heroPages) {
  const page = join(distDir, "figure", name, "index.html");
  if (!existsSync(page)) fail(`dist/figure/${name}/index.html is missing, so ${label} would be an empty frame.`);
  const problems = pageProblems(readFileSync(page, "utf8"), label);
  const src = new RegExp(`\\b${attribute}="([^"]+)"`).exec(home)?.[1];
  const emitted = src && join(distDir, src);
  if (!emitted || !existsSync(emitted)) {
    problems.push(`the home page names no moments for ${label} that the build emitted (${attribute}=${JSON.stringify(src)}).`);
  } else {
    problems.push(...momentsProblems(JSON.parse(readFileSync(emitted, "utf8")), `${label}'s moments`, needles));
  }
  if (problems.length > 0) fail(problems.join(" "));
}

// The hero's still on phones is a picture of the windows above, taken by a script, so it
// is out of date when anything it pictures has changed since.
const siteRoot = resolve(here, "..");
if (!existsSync(join(siteRoot, STILL_RECORD))) fail(`${STILL_RECORD} is missing, so nothing says what the hero's still pictures. ${RETAKE}`);
const stillRecorded = JSON.parse(readFileSync(join(siteRoot, STILL_RECORD), "utf8"));
const stillOff = stillProblem(stillRecorded, { inputs: stillInputs(siteRoot) }, stillHash(siteRoot));
if (stillOff) fail(`${stillOff} ${RETAKE}`);

console.log("verify-figure: the web-UI figure is present, populated, script-free and in the demo, fetched only once the web UI is chosen; the hero's two pages are present, script-free and not collapsed, and its still is as new as what it pictures.");
