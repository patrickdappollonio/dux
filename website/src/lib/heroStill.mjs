// What the hero's still on phones pictures, and the record that says which version of it the
// picture is. `scripts/shoot-hero-still.mjs` takes the picture and writes the record;
// `scripts/verify-figure.mjs` reads it at build and fails when an input has changed since.
// Plain `.mjs` because both are plain Node scripts.
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

/** The picture and its record, from the site's root. */
export const STILL_IMAGE = "src/assets/hero-still.webp";
export const STILL_RECORD = "src/assets/hero-still.json";

/** What the picture is made from, from the site's root, each file whole. */
export const STILL_FILES = [
  // The recording the terminal UI windows draw.
  "src/data/tour.json",
  "src/lib/tour.ts",
  "src/styles/tour-faces.css",
  // The web UI and the phone at each moment, as the build renders them from the app's components.
  "src/figure/moments.json",
  "src/figure/phone-moments.json",
  "src/figure/figure.css",
  // The command palette's screenshot.
  "public/screens/tui-palette-matches.png",
  // Where the windows float and what draws into them.
  "src/lib/heroLayout.ts",
  "src/lib/heroStage.ts",
  // How the picture is taken.
  "scripts/shoot-hero-still.mjs",
];

/** The rules of the hero's CSS that size and style its windows, and the frames' sizes: not its words. */
const WINDOW_SELECTOR = /hero-(stage|pane|world|shot|web|phone)|data-pane/;

export function windowStyles(heroSource) {
  const style = /<style>([\s\S]*?)<\/style>/.exec(heroSource)?.[1] ?? "";
  const rules = [...style.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .filter(([, selector]) => WINDOW_SELECTOR.test(selector))
    .map(([, selector, body]) => `${selector.trim()}{${body.trim()}}`);
  const frames = [...heroSource.matchAll(/const (?:WEB|PHONE)_FRAME = \{[^}]*\}/g)].map(([text]) => text);
  return [...rules, ...frames].join("\n").replace(/\s+/g, " ");
}

const hash = (bytes) => createHash("sha256").update(bytes).digest("hex").slice(0, 16);

/** The hash of each input, by name, as of the files under `root`. */
export function stillInputs(root) {
  const inputs = {};
  for (const file of STILL_FILES) inputs[file] = hash(readFileSync(resolve(root, file)));
  inputs["src/components/Hero.astro (the windows' styles)"] = hash(
    windowStyles(readFileSync(resolve(root, "src/components/Hero.astro"), "utf8")),
  );
  return inputs;
}

/** The record to write for the picture at `root`. */
export function stillRecord(root) {
  return { still: hash(readFileSync(resolve(root, STILL_IMAGE))), inputs: stillInputs(root) };
}

/**
 * Why the picture is not what the inputs now make, as one sentence; null when it is: the
 * inputs that changed since it was taken, or a picture that is not the one the record names.
 */
export function stillProblem(record, current, still) {
  const changed = Object.keys({ ...record?.inputs, ...current.inputs }).filter(
    (name) => record?.inputs?.[name] !== current.inputs[name],
  );
  if (changed.length > 0) {
    return `the hero's still (${STILL_IMAGE}) is older than what it pictures: ${changed.join(", ")} changed since it was taken.`;
  }
  if (record?.still !== still) {
    return `the hero's still (${STILL_IMAGE}) is not the picture that ${STILL_RECORD} records, so it was not taken by the script.`;
  }
  return null;
}

/** The hash of the picture at `root`. */
export function stillHash(root) {
  return hash(readFileSync(resolve(root, STILL_IMAGE)));
}

export const RETAKE =
  "Retake it: build the site, run `node scripts/shoot-hero-still.mjs` from the website folder, then build again.";
