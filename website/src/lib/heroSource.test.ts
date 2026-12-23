import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import { STAGE_MIN_WIDTH } from "./heroLayout";

// Hero.astro states the stage's width in places that cannot import it (CSS media queries)
// and keeps what a phone is sent small; both are read from its source.
const hero = readFileSync(new URL("../components/Hero.astro", import.meta.url), "utf8");
const style = /<style>([\s\S]*?)<\/style>/.exec(hero)![1];
const script = /<script>([\s\S]*?)<\/script>/.exec(hero)![1];

describe("the hero's width", () => {
  it("is the one the layout names, in every media query of its CSS", () => {
    const mins = [...style.matchAll(/\(min-width:\s*([\d.]+)px\)/g)].map((m) => Number(m[1]));
    const maxes = [...style.matchAll(/\(max-width:\s*([\d.]+)px\)/g)].map((m) => Number(m[1]));
    expect(mins.length).toBeGreaterThan(0);
    expect(maxes.length).toBeGreaterThan(0);
    for (const width of mins) expect(width).toBe(STAGE_MIN_WIDTH);
    for (const width of maxes) expect(width).toBe(STAGE_MIN_WIDTH - 0.02);
  });

  it("reaches the script from the layout, which a phone is not sent", () => {
    expect(hero).toContain("data-stage-min-width={STAGE_MIN_WIDTH}");
    expect(script).not.toMatch(/heroLayout/);
  });
});

describe("what a phone is sent of the hero's windows", () => {
  it("is the loader alone: every other module of them is imported only when the width is there", () => {
    const staticImports = [...script.matchAll(/^\s*import\s[^(]*?from\s+["']([^"']+)["']/gm)].map((m) => m[1]);
    expect(staticImports).toEqual(["../lib/heroLoader"]);
    expect(script).toMatch(/import\("\.\.\/lib\/heroStage"\)/);
    expect(script).toMatch(/import\("\.\.\/lib\/heroDots"\)/);
  });

  it("is a loader that imports nothing at run time", () => {
    const loader = readFileSync(new URL("./heroLoader.ts", import.meta.url), "utf8");
    expect(loader).not.toMatch(/^\s*import\s(?!type\b)/m);
  });
});

describe("the faint still a phone shows", () => {
  it("is given as a plain jpeg wherever the picture shows", () => {
    expect(style).toMatch(/\.hero-still\s*\{[^}]*background-image:\s*var\(--still-jpeg\)/);
  });

  // A declaration that holds a var() is accepted when read and judged when used, and one
  // a browser cannot use gives no picture, with no earlier declaration to fall back to.
  // Only a condition without a var() keeps such a browser out of the image-set(), and with
  // it, on the browsers the site targets (the floor named in astro.config.mjs), every browser
  // shows the still: those that read image-set() with type() pick a format, the rest the jpeg.
  it("is offered in the formats a browser picks from only where the browser reads image-set() with type()", () => {
    const uses = [...style.matchAll(/image-set\(\s*var\(/g)].map((m) => m.index!);
    expect(uses).toHaveLength(1);
    const guard = style.lastIndexOf("@supports", uses[0]);
    expect(guard).toBeGreaterThan(-1);
    const condition = /@supports\s*\(([^{]*)\)\s*\{/.exec(style.slice(guard))![1];
    expect(condition).toMatch(/image-set\(url\(/);
    expect(condition).toMatch(/type\(/);
    expect(condition).not.toMatch(/var\(/);
    // The guard still holds the declaration: no block closes between it and the use.
    const between = style.slice(guard, uses[0]);
    expect((between.match(/\{/g) ?? []).length).toBeGreaterThan((between.match(/\}/g) ?? []).length);
  });
});
