import { existsSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

import { rowHtml, rowText, screenAt, tourProblem, type Tour } from "./tour";

const at = (path: string) => fileURLToPath(new URL(path, import.meta.url));
const TOUR = at("../data/tour.json");
const STILL = at("../../../assets/dux-screenshot.svg");
const COMPONENT = at("../components/Tour.astro");

// What a row says, without the line and block characters the still draws as shapes
// or the blanks between its text runs.
const ink = (text: string) => text.replace(/[─│┌┐└┘├┤┬┴┼╭╮╰╯█▀▄▌▐▍▎▏\s]/g, "");

describe("the home page's tour", () => {
  it("is in the repository and can be played", () => {
    expect(existsSync(TOUR), "website/src/data/tour.json is missing; run tools/preview-env/tour/record.sh").toBe(true);
    const tour = JSON.parse(readFileSync(TOUR, "utf8")) as Tour;
    expect(tourProblem(tour)).toBeNull();
  });

  it("is the recording the page plays", () => {
    const component = readFileSync(COMPONENT, "utf8");
    // The still comes from the recording, and the figure the player reads its address
    // from names the same file, by the build's own URL for it and nothing else.
    expect(component).toContain('import tourData from "../data/tour.json";');
    expect(component).toContain('import tourUrl from "../data/tour.json?url";');
    expect([...component.matchAll(/\bdata-tour data-src=(\{[^}]*\}|"[^"]*")/g)].map((match) => match[1])).toEqual(["{tourUrl}"]);
    // The player fetches that address and no other.
    expect([...component.matchAll(/\bfetch\(([^)]*)\)/g)].map((match) => match[1])).toEqual(["root.dataset.src!, { signal }"]);
    expect(readFileSync(at("../pages/index.astro"), "utf8")).toContain("<Tour />");
  });

  it("has its still in README.md's picture, from the same run", () => {
    const tour = JSON.parse(readFileSync(TOUR, "utf8")) as Tour;
    const stillRows = screenAt(tour, tour.poster).map((runs) => ink(rowText(runs))).filter(Boolean);

    const svg = readFileSync(STILL, "utf8");
    const byRow = new Map<string, string[]>();
    for (const [, y, text] of svg.matchAll(/<text x="[\d.]+" y="([\d.]+)"[^>]*>([^<]*)<\/text>/g)) {
      const unescaped = text.replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&amp;/g, "&");
      byRow.set(y, [...(byRow.get(y) ?? []), unescaped]);
    }
    const svgRows = [...byRow.values()].map((texts) => ink(texts.join("")));

    expect(svgRows).toEqual(stillRows);
  });
});

describe("rowHtml", () => {
  it("places each run at its column and escapes its text", () => {
    expect(rowHtml([0, "a<b", 2, "&"])).toBe(
      '<span style="--c:0;--n:3">a&lt;b</span><span class="s2" style="--c:3;--n:1">&amp;</span>',
    );
  });

  it("puts the cursor past the end of a short row", () => {
    expect(rowHtml([0, "ab"], 5)).toBe('<span style="--c:0;--n:2">ab</span><span class="cur" style="--c:5;--n:1"> </span>');
  });

  it("splits a run around the cursor's cell", () => {
    expect(rowHtml([1, "abc"], 1)).toBe(
      '<span class="s1" style="--c:0;--n:1">a</span><span class="s1 cur" style="--c:1;--n:1">b</span><span class="s1" style="--c:2;--n:1">c</span>',
    );
  });

  it("draws a run of a block character as one blank span of its block", () => {
    expect(rowHtml([3, "a▀▀▄"])).toBe(
      '<span class="s3" style="--c:0;--n:1">a</span><span class="s3 bu" style="--c:1;--n:2">  </span><span class="s3 bd" style="--c:3;--n:1"> </span>',
    );
  });
});
