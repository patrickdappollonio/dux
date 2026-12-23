// What the hero's still on phones pictures, and the record of what it was taken from, which
// `scripts/shoot-hero-still.mjs` writes with the picture.
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

/** The picture and its record, from the site's root. */
export const STILL_IMAGE = "src/assets/hero-still.webp";
export const STILL_RECORD = "src/assets/hero-still.json";

// Not the web UI's pages: the build renders them from the app (`crates/dux-web/web/`), whose
// changes must not fail the site's tests over a faint picture, so the still may show an older web UI.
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
const LAYOUT = "src/lib/heroLayout.ts";
const HERO = "src/components/Hero.astro";

/** Every file the site's build draws the windows from, from the site's root. */
export const PICTURE_SOURCES = [...PICTURE_FILES, LAYOUT, HERO];

/** The script that takes the picture, from the site's root. */
export const SHOOT_SCRIPT = "scripts/shoot-hero-still.mjs";

/** A line that holds nothing but a comment, or the start, middle or end of one. */
const COMMENT_LINE = /^(?:\/\/.*|(?:\/\*|\*(?!\/))(?:(?!\*\/).)*(?:\*\/)?|\*\/)$/;

/** A script's lines, trimmed, without the blank ones and those that hold only a comment. */
function codeText(source: string): string {
  return source
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line && !COMMENT_LINE.test(line))
    .join("\n");
}

/** A stylesheet without its comments, its spaces collapsed and none around braces and semicolons. */
function cssText(source: string): string {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\s+/g, " ")
    .replace(/\s*([{};])\s*/g, "$1")
    .replace(/;}/g, "}")
    .trim();
}

const WINDOW_SELECTOR = /hero-(fold|column|stage|pane|world|shot|web|phone)|data-pane/;
const TRANSITION = /^transition(?:-[\w-]+)?:/;

/**
 * The hero's CSS that styles its windows, its animations and its frames' sizes: not its words,
 * nor its transitions, which a still does not show.
 */
export function windowStyles(heroSource: string): string {
  const style = /<style>([\s\S]*?)<\/style>/.exec(heroSource)?.[1] ?? "";
  const rules: string[] = [];
  const context: string[] = [];
  let text = "";
  for (const c of cssText(style)) {
    if (c === "{") {
      context.push(text.trim());
      text = "";
    } else if (c === "}") {
      const selector = context.pop() ?? "";
      const body = text
        .split(";")
        .filter((declaration) => declaration && !TRANSITION.test(declaration))
        .join(";");
      const animation = context.some((at) => at.startsWith("@keyframes"));
      if (body && (animation || WINDOW_SELECTOR.test(selector))) rules.push(`${[...context, selector].join(" ")}{${body}}`);
      text = "";
    } else text += c;
  }
  const frames = [...heroSource.matchAll(/const (?:WEB|PHONE)_FRAME = \{[^}]*\}/g)].map(([found]) => found.replace(/\s+/g, " "));
  return [...rules, ...frames].join("\n");
}

// The shooting script's window, 1440 by 900, less the site's header, with the text column where
// the page puts it.
const SHOT_STAGE = { width: 1440, height: 900 - 56, textRight: 672 };

// Which side each window floats on, and where those on the right, the ones the picture shows,
// rest on that stage.
async function restingWindows(root: string): Promise<string> {
  const { PANE_ORDER, PLACEMENTS, area, paneFrame }: typeof import("./heroLayout") = await import(
    /* @vite-ignore */ pathToFileURL(resolve(root, LAYOUT)).href
  );
  const windows = Object.fromEntries(
    PANE_ORDER.map((key) => {
      const { side } = PLACEMENTS[key];
      return [key, side === "right" ? { side, ...paneFrame(key, SHOT_STAGE, 0, true) } : { side }];
    }),
  );
  return JSON.stringify({ area: area(SHOT_STAGE), windows });
}

const hash = (bytes: string | Buffer) => createHash("sha256").update(bytes).digest("hex").slice(0, 16);

function fileInput(root: string, file: string): string {
  if (/\.(?:ts|mjs)$/.test(file)) return hash(codeText(readFileSync(resolve(root, file), "utf8")));
  if (file.endsWith(".css")) return hash(cssText(readFileSync(resolve(root, file), "utf8")));
  return hash(readFileSync(resolve(root, file)));
}

export type Inputs = Record<string, string>;

/** The hash of each input of the picture, by name, as of the files under `root`. */
export async function stillInputs(root: string): Promise<Inputs> {
  const inputs: Inputs = {};
  for (const file of PICTURE_FILES) inputs[file] = fileInput(root, file);
  inputs[`${LAYOUT} (the windows at rest)`] = hash(await restingWindows(root));
  inputs[`${HERO} (the windows' styles)`] = hash(windowStyles(readFileSync(resolve(root, HERO), "utf8")));
  inputs[SHOOT_SCRIPT] = fileInput(root, SHOOT_SCRIPT);
  return inputs;
}

/** The hash of the picture at `root`. */
export function stillHash(root: string): string {
  return hash(readFileSync(resolve(root, STILL_IMAGE)));
}

export interface StillRecord {
  still: string;
  inputs: Inputs;
}

/** The record to write for the picture at `root`, taken from what `inputs` names. */
export function stillRecord(root: string, inputs: Inputs): StillRecord {
  return { still: stillHash(root), inputs };
}

/** Why the picture is not what the inputs now make, as one sentence; null when it is. */
export function stillProblem(record: StillRecord | null, current: { inputs: Inputs }, still: string): string | null {
  const names = Object.keys({ ...record?.inputs, ...current.inputs });
  const changed = names.filter((name) => record?.inputs[name] !== current.inputs[name]);
  if (changed.length > 0) {
    return `the hero's still (${STILL_IMAGE}) is older than what it pictures: ${changed.join(", ")} changed since it was taken.`;
  }
  if (record?.still !== still) {
    return `the hero's still (${STILL_IMAGE}) is not the picture that ${STILL_RECORD} records, so it was not taken by the script.`;
  }
  return null;
}

export const RETAKE =
  "Retake it: build the site, run `node scripts/shoot-hero-still.mjs` from the website folder, then build again.";
