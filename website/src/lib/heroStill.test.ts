import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { afterEach, describe, expect, it } from "vitest";

import { PICTURE_SOURCES, RETAKE, SHOOT_SCRIPT, STILL_IMAGE, STILL_RECORD, stillHash, stillInputs, stillProblem, windowStyles } from "./heroStill";

const siteRoot = resolve(process.cwd());

// A copy of the site's sources and the other files the still is made from, which a test may
// change without touching the site's.
const copies: string[] = [];
function copyOfSite(): string {
  const root = mkdtempSync(join(tmpdir(), "hero-still-"));
  copies.push(root);
  cpSync(join(siteRoot, "src"), join(root, "src"), { recursive: true });
  for (const file of [...PICTURE_SOURCES, SHOOT_SCRIPT].filter((file) => !file.startsWith("src/"))) {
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

const problemAt = async (root: string) =>
  stillProblem(JSON.parse(readFileSync(join(root, STILL_RECORD), "utf8")), { inputs: await stillInputs(root) }, stillHash(root));

// Whether a still taken of the site's files as they are would be refused after the edits to the copy.
const problemAfter = async (root: string) => stillProblem({ still: "x", inputs: await stillInputs(siteRoot) }, { inputs: await stillInputs(root) }, "x");

describe("the hero's still on phones", () => {
  // The only guard on the still: a still that is older than what it pictures fails `npm test`,
  // never the build or the deploy, and the way out is the script that takes it.
  it("is as new as the recording, the layout and the code that draw it", async () => {
    expect(await problemAt(siteRoot), RETAKE).toBeNull();
  });

  it("is refused after the recording changes, naming it", async () => {
    const root = copyOfSite();
    writeFileSync(join(root, "src/data/tour.json"), `${readFileSync(join(root, "src/data/tour.json"), "utf8")} `);
    expect(await problemAfter(root)).toMatch(/older than what it pictures: src\/data\/tour\.json changed/);
  });


  it("is refused after a window's style changes, but not after the headline's", async () => {
    const root = copyOfSite();
    const hero = join(root, "src/components/Hero.astro");
    const source = readFileSync(hero, "utf8");
    writeFileSync(hero, source.replace("Your AI agents deserve a", "Your AI agents deserve another"));
    expect(await problemAfter(root)).toBeNull();
    writeFileSync(hero, source.replace("width: 158px;", "width: 170px;"));
    expect(await problemAfter(root)).toMatch(/Hero\.astro \(the windows' styles\)/);
  });

  it("is not refused after an edit to a comment or the layout of the code and styles it is made from", async () => {
    const root = copyOfSite();
    edit(root, "src/lib/heroStage.ts", (text) => `// A note.\n${text.replace("const SCOPE = ", "/**\n * The grids' class.\n */\n\n    const SCOPE = ")}`);
    edit(root, "src/lib/tour.ts", (text) => `${text}\n// A note at the end.\n`);
    edit(root, "scripts/shoot-hero-still.mjs", (text) => text.replace("const WIDTH = 1100;", "/* wide enough */\n  const WIDTH = 1100;"));
    edit(root, "src/figure/figure.css", (text) => `/* A note. */\n${text}`);
    edit(root, "src/components/Hero.astro", (text) => text.replace("  .hero-stage {", "  /* A note. */\n  .hero-stage   {"));
    expect(await problemAfter(root)).toBeNull();
  });

  it("is not refused after a timing that the resting picture does not show changes", async () => {
    const root = copyOfSite();
    edit(root, "src/lib/heroLayout.ts", (text) => text.replace("export const FAINT_DRAW_MS = 500;", "export const FAINT_DRAW_MS = 400;").replace("export const LEFT_STEP_SECONDS = 0.1;", "export const LEFT_STEP_SECONDS = 0.2;"));
    edit(root, "src/components/Hero.astro", (text) => text.replace("transition: opacity 400ms ease;", "transition: opacity 600ms ease;"));
    expect(await problemAfter(root)).toBeNull();
  });

  it("is not refused after a window on the left moves, which the still leaves out", async () => {
    const root = copyOfSite();
    edit(root, "src/lib/heroLayout.ts", (text) => text.replace(/agents: \{ side: "left", x: -90, y: [\d.]+,/, 'agents: { side: "left", x: -90, y: 0.3,'));
    expect(await problemAfter(root)).toBeNull();
  });

  it("is refused after a window's resting place changes, naming the layout", async () => {
    const root = copyOfSite();
    edit(root, "src/lib/heroLayout.ts", (text) => text.replace('web: { side: "right", x: 0.4,', 'web: { side: "right", x: 0.42,'));
    expect(await problemAfter(root)).toMatch(/heroLayout\.ts/);
  });

  it("is refused after a window gains an animation", async () => {
    const root = copyOfSite();
    edit(root, "src/components/Hero.astro", (text) =>
      text
        .replace("<style>", "<style>\n  @keyframes hero-spin {\n    to {\n      transform: rotate(40deg);\n    }\n  }\n")
        .replace("will-change: transform, opacity;", "will-change: transform, opacity;\n    animation: hero-spin 1s forwards;"),
    );
    expect(await problemAfter(root)).toMatch(/Hero\.astro \(the windows' styles\)/);
  });

  it("is refused after a window's animation changes how it ends", async () => {
    const root = copyOfSite();
    const spin = (turn: string) => (text: string) =>
      text
        .replace("<style>", `<style>\n  @keyframes hero-spin {\n    to {\n      transform: rotate(${turn});\n    }\n  }\n`)
        .replace("will-change: transform, opacity;", "will-change: transform, opacity;\n    animation: hero-spin 1s forwards;");
    const hero = join(root, "src/components/Hero.astro");
    const source = readFileSync(hero, "utf8");
    writeFileSync(hero, spin("40deg")(source));
    const before = await stillInputs(root);
    writeFileSync(hero, spin("60deg")(source));
    expect(stillProblem({ still: "x", inputs: before }, { inputs: await stillInputs(root) }, "x")).toMatch(/Hero\.astro \(the windows' styles\)/);
  });

  it("still reads the layout after it gains an import of the site's own code", async () => {
    const root = copyOfSite();
    edit(root, "src/lib/heroLayout.ts", (text) => text.replace("export type PaneKey", 'import { fromQuery } from "./heroPlayback";\nexport const QUERY = fromQuery;\n\nexport type PaneKey'));
    expect(await problemAfter(root)).toBeNull();
  });

  it("is refused after a style rule of a window moves into a media query", async () => {
    const root = copyOfSite();
    const rule = /  \.hero-stage :global\(\[data-pane="palette"\]\) \{[^}]*\}/;
    edit(root, "src/components/Hero.astro", (text) => text.replace(rule, (found) => `  @media (min-width: 1024px) {\n${found}\n  }`));
    expect(await problemAfter(root)).toMatch(/Hero\.astro \(the windows' styles\)/);
  });

  it("is refused after text in the code that looks like a comment changes", async () => {
    const root = copyOfSite();
    edit(root, "scripts/shoot-hero-still.mjs", (text) => text.replace('"http://x"', '"http://y"'));
    expect(await problemAfter(root)).toMatch(/shoot-hero-still\.mjs/);
  });

  it("is refused when the picture is not the one the record names", async () => {
    const root = copyOfSite();
    writeFileSync(join(root, STILL_IMAGE), "not the picture");
    expect(await problemAt(root)).toMatch(/not the picture that .* records/);
  });

  it("is refused with no record, which names every input", async () => {
    expect(stillProblem(null, { inputs: await stillInputs(siteRoot) }, "x")).toMatch(/older than what it pictures/);
  });

  it("styles its windows by the rules of the hero that size them, and not by its words", () => {
    const styles = windowStyles(readFileSync(join(siteRoot, "src/components/Hero.astro"), "utf8"));
    expect(styles).toContain("width: 158px");
    expect(styles).not.toContain("hero-headline");
  });
});
