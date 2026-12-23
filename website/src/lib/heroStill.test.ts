import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { afterEach, describe, expect, it } from "vitest";

// @ts-expect-error - plain .mjs helper, shared with the plain-Node build scripts
import { buildInputs, buildProblem, STILL_IMAGE, STILL_RECORD, STILL_SOURCES, stillHash, stillInputs, stillProblem, windowStyles } from "./heroStill.mjs";

const siteRoot = resolve(process.cwd());

// A copy of the files the still is made from, which a test may change without touching the site's.
const copies: string[] = [];
function copyOfSite(): string {
  const root = mkdtempSync(join(tmpdir(), "hero-still-"));
  copies.push(root);
  for (const file of [...STILL_SOURCES, STILL_IMAGE, STILL_RECORD]) {
    mkdirSync(dirname(join(root, file)), { recursive: true });
    cpSync(join(siteRoot, file), join(root, file));
  }
  return root;
}
afterEach(() => {
  for (const root of copies.splice(0)) rmSync(root, { recursive: true, force: true });
});

const edit = (root: string, file: string, change: (text: string) => string) => {
  const before = readFileSync(join(root, file), "utf8");
  const after = change(before);
  expect(after, file).not.toBe(before);
  writeFileSync(join(root, file), after);
};

const problemAt = (root: string) =>
  stillProblem(JSON.parse(readFileSync(join(root, STILL_RECORD), "utf8")), { inputs: stillInputs(root) }, stillHash(root));

// Whether a still taken of the site's files as they are would be refused after the edits to the copy.
const problemAfter = (root: string) => stillProblem({ still: "x", inputs: stillInputs(siteRoot) }, { inputs: stillInputs(root) }, "x");

describe("the hero's still on phones", () => {
  // The guard the build runs: a still that is older than what it pictures fails `npm test`
  // as well as `npm run build`, and the way out is the script that takes it.
  it("is as new as the recording, the layout and the code that draw it", () => {
    expect(problemAt(siteRoot)).toBeNull();
  });

  it("is refused after the recording changes, naming it", () => {
    const root = copyOfSite();
    writeFileSync(join(root, "src/data/tour.json"), `${readFileSync(join(root, "src/data/tour.json"), "utf8")} `);
    expect(problemAfter(root)).toMatch(/older than what it pictures: src\/data\/tour\.json changed/);
  });


  it("is refused after a window's style changes, but not after the headline's", () => {
    const root = copyOfSite();
    const hero = join(root, "src/components/Hero.astro");
    const source = readFileSync(hero, "utf8");
    writeFileSync(hero, source.replace("Your AI agents deserve a", "Your AI agents deserve another"));
    expect(problemAfter(root)).toBeNull();
    writeFileSync(hero, source.replace("width: 158px;", "width: 170px;"));
    expect(problemAfter(root)).toMatch(/Hero\.astro \(the windows' styles\)/);
  });

  it("is not refused after an edit to a comment or the layout of the code and styles it is made from", () => {
    const root = copyOfSite();
    edit(root, "src/lib/heroStage.ts", (text) => `// A note.\n${text.replace("const SCOPE = ", "/* the grids' class */ const   SCOPE =\n  ")}`);
    edit(root, "src/lib/tour.ts", (text) => `${text}\n// A note at the end.\n`);
    edit(root, "scripts/shoot-hero-still.mjs", (text) => text.replace("const WIDTH = 1100;", "const WIDTH = 1100; // wide enough"));
    edit(root, "src/figure/figure.css", (text) => `/* A note. */\n${text}`);
    edit(root, "src/components/Hero.astro", (text) => text.replace("  .hero-stage {", "  /* A note. */\n  .hero-stage   {"));
    expect(problemAfter(root)).toBeNull();
  });

  it("is not refused after a timing that the resting picture does not show changes", () => {
    const root = copyOfSite();
    edit(root, "src/lib/heroLayout.ts", (text) => text.replace("export const FAINT_DRAW_MS = 500;", "export const FAINT_DRAW_MS = 400;").replace("export const LEFT_STEP_SECONDS = 0.1;", "export const LEFT_STEP_SECONDS = 0.2;"));
    edit(root, "src/components/Hero.astro", (text) => text.replace("transition: opacity 400ms ease;", "transition: opacity 600ms ease;"));
    expect(problemAfter(root)).toBeNull();
  });

  it("is not refused after a window on the left moves, which the still leaves out", () => {
    const root = copyOfSite();
    edit(root, "src/lib/heroLayout.ts", (text) => text.replace(/agents: \{ side: "left", x: -90, y: [\d.]+,/, 'agents: { side: "left", x: -90, y: 0.3,'));
    expect(problemAfter(root)).toBeNull();
  });

  it("is refused after a window's resting place changes, naming the layout", () => {
    const root = copyOfSite();
    edit(root, "src/lib/heroLayout.ts", (text) => text.replace('web: { side: "right", x: 0.4,', 'web: { side: "right", x: 0.42,'));
    expect(problemAfter(root)).toMatch(/heroLayout\.ts/);
  });

  it("is refused after a style rule of a window moves into a media query", () => {
    const root = copyOfSite();
    const rule = /  \.hero-stage :global\(\[data-pane="palette"\]\) \{[^}]*\}/;
    edit(root, "src/components/Hero.astro", (text) => text.replace(rule, (found) => `  @media (min-width: 1024px) {\n${found}\n  }`));
    expect(problemAfter(root)).toMatch(/Hero\.astro \(the windows' styles\)/);
  });

  it("is refused after text in the code that looks like a comment changes", () => {
    const root = copyOfSite();
    edit(root, "scripts/shoot-hero-still.mjs", (text) => text.replace('"http://x"', '"http://y"'));
    expect(problemAfter(root)).toMatch(/shoot-hero-still\.mjs/);
  });

  it("is refused when the picture is not the one the record names", () => {
    const root = copyOfSite();
    writeFileSync(join(root, STILL_IMAGE), "not the picture");
    expect(problemAt(root)).toMatch(/not the picture that .* records/);
  });

  it("is refused with no record, which names every input", () => {
    expect(stillProblem(null, { inputs: stillInputs(siteRoot) }, "x")).toMatch(/older than what it pictures/);
  });

  it("styles its windows by the rules of the hero that size them, and not by its words", () => {
    const styles = windowStyles(readFileSync(join(siteRoot, "src/components/Hero.astro"), "utf8"));
    expect(styles).toContain("width: 158px");
    expect(styles).not.toContain("hero-headline");
  });
});

describe("the build the hero's still is taken from", () => {
  it("is refused when what the still is made from changed since it was built, naming what", () => {
    const root = copyOfSite();
    const built = buildInputs(root);
    expect(buildProblem(built, buildInputs(root))).toBeNull();
    edit(root, "src/lib/heroStage.ts", (text) => text.replace('"margin:12px 16px"', '"margin:12px 18px"'));
    expect(buildProblem(built, buildInputs(root))).toMatch(/src\/lib\/heroStage\.ts/);
  });

  it("is refused when it says nothing of what it was made from", () => {
    expect(buildProblem(null, buildInputs(siteRoot))).toMatch(/older build|does not say/);
  });
});
