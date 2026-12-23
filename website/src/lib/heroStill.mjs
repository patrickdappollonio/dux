// What the hero's still on phones pictures, and the record that says which version of it the
// picture is. `scripts/shoot-hero-still.mjs` takes the picture and writes the record;
// `scripts/verify-figure.mjs` reads it at build and fails when an input has changed since.
// Plain `.mjs` because both are plain Node scripts.
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

/** The picture and its record, from the site's root. */
export const STILL_IMAGE = "src/assets/hero-still.webp";
export const STILL_RECORD = "src/assets/hero-still.json";

/** What a build of the site says it was made from, in its folder, for the script that takes the picture. */
export const BUILD_STAMP = "hero-still-inputs.json";

const SITE_ROOT = fileURLToPath(new URL("../..", import.meta.url));

// Not the web UI's pages: the build renders them from the app (`crates/dux-web/web/`), whose
// changes must not fail the site's deploy over a faint picture, so the still may show an older web UI.
/** What the picture is made from, from the site's root, each read for what can change the picture. */
const PICTURE_FILES = [
  // The recording the terminal UI windows draw.
  "src/data/tour.json",
  "src/lib/tour.ts",
  "src/styles/tour-faces.css",
  // The web UI's pages' own stylesheet.
  "src/figure/figure.css",
  // The command palette's screenshot.
  "public/screens/tui-palette-matches.png",
  // What draws into the windows.
  "src/lib/heroStage.ts",
];
const SHOOT_SCRIPT = "scripts/shoot-hero-still.mjs";
const LAYOUT = "src/lib/heroLayout.ts";
const HERO = "src/components/Hero.astro";

/** Every file the inputs are read from, from the site's root. */
export const STILL_SOURCES = [...PICTURE_FILES, SHOOT_SCRIPT, LAYOUT, HERO];

const WORD = /[\w$]/;
const KEYWORDS_BEFORE_REGEX = /\b(?:return|typeof|instanceof|in|of|new|delete|void|throw|case|do|else|yield|await)$/;

/** Where the string, template or regular expression literal that starts at `start` ends. */
function literalEnd(source, start) {
  const open = source[start];
  let at = start + 1;
  let inClass = false;
  while (at < source.length) {
    const c = source[at];
    if (c === "\\") at += 2;
    else if (open === "`" && c === "$" && source[at + 1] === "{") {
      let depth = 1;
      at += 2;
      while (at < source.length && depth > 0) {
        if (source[at] === '"' || source[at] === "'" || source[at] === "`") at = literalEnd(source, at);
        else {
          if (source[at] === "{") depth += 1;
          else if (source[at] === "}") depth -= 1;
          at += 1;
        }
      }
    } else if (open === "/" && (c === "[" || c === "]")) {
      inClass = c === "[";
      at += 1;
    } else if (c === open && !inClass) {
      at += 1;
      if (open === "/") while (at < source.length && /[a-z]/.test(source[at])) at += 1;
      return at;
    } else if (c === "\n" && open !== "`") return at;
    else at += 1;
  }
  return at;
}

/** The code of a script, without its comments and with only the spaces that separate words. */
export function codeText(source) {
  let out = "";
  let gap = false;
  const keep = (text) => {
    const last = out.at(-1);
    if (gap && last && ((WORD.test(last) && WORD.test(text[0])) || (last === text[0] && "+-".includes(last)))) out += " ";
    gap = false;
    out += text;
  };
  let at = 0;
  while (at < source.length) {
    const c = source[at];
    const next = source[at + 1];
    if (/\s/.test(c)) {
      gap = true;
      at += 1;
    } else if (c === "/" && next === "/") {
      const end = source.indexOf("\n", at);
      at = end < 0 ? source.length : end;
      gap = true;
    } else if (c === "/" && next === "*") {
      const end = source.indexOf("*/", at + 2);
      at = end < 0 ? source.length : end + 2;
      gap = true;
    } else if (c === '"' || c === "'" || c === "`" || (c === "/" && (out === "" || /[(,=:[!&|?{};+\-*%<>~^]$/.test(out) || KEYWORDS_BEFORE_REGEX.test(out)))) {
      const end = literalEnd(source, at);
      keep(source.slice(at, end));
      at = end;
    } else {
      keep(c);
      at += 1;
    }
  }
  return out;
}

/** A stylesheet without its comments, with its spaces collapsed and none around braces and semicolons. */
export function cssText(source) {
  let out = "";
  let at = 0;
  while (at < source.length) {
    const c = source[at];
    if (c === "/" && source[at + 1] === "*") {
      const end = source.indexOf("*/", at + 2);
      at = end < 0 ? source.length : end + 2;
      out += " ";
    } else if (c === '"' || c === "'") {
      const end = literalEnd(source, at);
      out += source.slice(at, end);
      at = end;
    } else {
      out += c;
      at += 1;
    }
  }
  return out
    .replace(/\s+/g, " ")
    .replace(/\s*([{};])\s*/g, "$1")
    .replace(/;}/g, "}")
    .trim();
}

/**
 * The rules of the hero's CSS that place and style its windows, inside their at-rules, and the
 * frames' sizes: not its words, nor how long anything takes, which the resting picture does not show.
 */
const WINDOW_SELECTOR = /hero-(fold|column|stage|pane|world|shot|web|phone)|data-pane/;
const TIMING = /^(?:transition|animation)(?:-[\w-]+)?:/;

export function windowStyles(heroSource) {
  const style = /<style>([\s\S]*?)<\/style>/.exec(heroSource)?.[1] ?? "";
  const rules = [];
  const context = [];
  let text = "";
  for (const c of cssText(style)) {
    if (c === "{") {
      context.push(text.trim());
      text = "";
    } else if (c === "}") {
      const selector = context.pop() ?? "";
      const body = text
        .split(";")
        .filter((declaration) => declaration && !TIMING.test(declaration))
        .join(";");
      if (body && WINDOW_SELECTOR.test(selector)) rules.push(`${[...context, selector].join(" ")}{${body}}`);
      text = "";
    } else text += c;
  }
  const frames = [...heroSource.matchAll(/const (?:WEB|PHONE)_FRAME = \{[^}]*\}/g)].map(([found]) => found.replace(/\s+/g, " "));
  return [...rules, ...frames].join("\n");
}

/**
 * The stage the picture is taken on: the shooting script's window, 1440 by 900, less the
 * site's header, with the text column where the page puts it at that width.
 */
const SHOT_STAGE = { width: 1440, height: 900 - 56, textRight: 672 };

/**
 * Which side each window floats on, and where those on the right, the ones the picture shows,
 * rest on that stage: not how the windows fly, bob or how often they move.
 */
export function restingWindows(root) {
  const { PANE_ORDER, PLACEMENTS, area, paneFrame } = createRequire(import.meta.url)(resolve(root, LAYOUT));
  const windows = Object.fromEntries(
    PANE_ORDER.map((key) => {
      const { side } = PLACEMENTS[key];
      return [key, side === "right" ? { side, ...paneFrame(key, SHOT_STAGE, 0, true) } : { side }];
    }),
  );
  return JSON.stringify({ area: area(SHOT_STAGE), windows });
}

const hash = (bytes) => createHash("sha256").update(bytes).digest("hex").slice(0, 16);

function fileInput(root, file) {
  if (/\.(?:ts|mjs)$/.test(file)) return hash(codeText(readFileSync(resolve(root, file), "utf8")));
  if (file.endsWith(".css")) return hash(cssText(readFileSync(resolve(root, file), "utf8")));
  return hash(readFileSync(resolve(root, file)));
}

/** The hash of each input a build of the site is made from, by name, as of the files under `root`. */
export function buildInputs(root) {
  const inputs = {};
  for (const file of PICTURE_FILES) inputs[file] = fileInput(root, file);
  inputs[`${LAYOUT} (the windows at rest)`] = hash(restingWindows(root));
  inputs[`${HERO} (the windows' styles)`] = hash(windowStyles(readFileSync(resolve(root, HERO), "utf8")));
  return inputs;
}

/** The hash of each input of the picture, by name: the build's, and how the picture is taken. */
export function stillInputs(root) {
  return { ...buildInputs(root), [SHOOT_SCRIPT]: fileInput(root, SHOOT_SCRIPT) };
}

/** The record to write for the picture at `root`, taken from what `inputs` names. */
export function stillRecord(root, inputs) {
  return { still: hash(readFileSync(resolve(root, STILL_IMAGE))), inputs };
}

const changedNames = (was, now) => Object.keys({ ...was, ...now }).filter((name) => was?.[name] !== now[name]);

/**
 * Why the picture is not what the inputs now make, as one sentence; null when it is: the
 * inputs that changed since it was taken, or a picture that is not the one the record names.
 */
export function stillProblem(record, current, still) {
  const changed = changedNames(record?.inputs, current.inputs);
  if (changed.length > 0) {
    return `the hero's still (${STILL_IMAGE}) is older than what it pictures: ${changed.join(", ")} changed since it was taken.`;
  }
  if (record?.still !== still) {
    return `the hero's still (${STILL_IMAGE}) is not the picture that ${STILL_RECORD} records, so it was not taken by the script.`;
  }
  return null;
}

/**
 * Why a build, whose stamp is `stamp`, does not show what the files now make, as one
 * sentence; null when it does.
 */
export function buildProblem(stamp, current) {
  if (!stamp) return `the build does not say what it was made from, so it is an older build or not this site's.`;
  const changed = changedNames(stamp, current);
  if (changed.length === 0) return null;
  return `the build is older than the files the hero's still is made from: ${changed.join(", ")} changed since it was built.`;
}

/**
 * The Astro integration that stamps each build with the inputs it was made from, read as
 * the build starts.
 */
export function stampHeroStill() {
  let inputs = null;
  return {
    name: "hero-still-stamp",
    hooks: {
      "astro:build:start": () => {
        inputs = buildInputs(SITE_ROOT);
      },
      "astro:build:done": ({ dir }) => {
        writeFileSync(new URL(BUILD_STAMP, dir), `${JSON.stringify(inputs, null, 2)}\n`);
      },
    },
  };
}

/** The hash of the picture at `root`. */
export function stillHash(root) {
  return hash(readFileSync(resolve(root, STILL_IMAGE)));
}

export const RETAKE =
  "Retake it: build the site, run `node scripts/shoot-hero-still.mjs` from the website folder, then build again.";
