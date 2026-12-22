import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { afterEach, describe, expect, it } from "vitest";

// @ts-expect-error - plain .mjs helper, shared with the plain-Node build scripts
import { STILL_FILES, STILL_IMAGE, STILL_RECORD, stillHash, stillInputs, stillProblem, windowStyles } from "./heroStill.mjs";

const siteRoot = resolve(process.cwd());

// A copy of the files the still is made from, which a test may change without touching the site's.
const copies: string[] = [];
function copyOfSite(): string {
  const root = mkdtempSync(join(tmpdir(), "hero-still-"));
  copies.push(root);
  for (const file of [...STILL_FILES, "src/components/Hero.astro", STILL_IMAGE, STILL_RECORD]) {
    mkdirSync(dirname(join(root, file)), { recursive: true });
    cpSync(join(siteRoot, file), join(root, file));
  }
  return root;
}
afterEach(() => {
  for (const root of copies.splice(0)) rmSync(root, { recursive: true, force: true });
});

const problemAt = (root: string) =>
  stillProblem(JSON.parse(readFileSync(join(root, STILL_RECORD), "utf8")), { inputs: stillInputs(root) }, stillHash(root));

describe("the hero's still on phones", () => {
  // The guard the build runs: a still that is older than what it pictures fails `npm test`
  // as well as `npm run build`, and the way out is the script that takes it.
  it("is as new as the recording, the web UI's pages, the layout and the code that draw it", () => {
    expect(problemAt(siteRoot)).toBeNull();
  });

  it("is refused after the recording changes, naming it", () => {
    const root = copyOfSite();
    writeFileSync(join(root, "src/data/tour.json"), `${readFileSync(join(root, "src/data/tour.json"), "utf8")} `);
    expect(problemAt(root)).toMatch(/older than what it pictures: src\/data\/tour\.json changed/);
  });

  it("is refused after the web UI's page for a moment changes", () => {
    const root = copyOfSite();
    writeFileSync(join(root, "src/figure/phone-moments.json"), '{"base":"x"}');
    expect(problemAt(root)).toMatch(/phone-moments\.json/);
  });

  it("is refused after a window's style changes, but not after the headline's", () => {
    const root = copyOfSite();
    const hero = join(root, "src/components/Hero.astro");
    const source = readFileSync(hero, "utf8");
    writeFileSync(hero, source.replace("Your AI agents deserve a", "Your AI agents deserve another"));
    expect(problemAt(root)).toBeNull();
    writeFileSync(hero, source.replace("width: 158px;", "width: 170px;"));
    expect(problemAt(root)).toMatch(/Hero\.astro \(the windows' styles\)/);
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
