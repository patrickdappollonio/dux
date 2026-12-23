import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

// @ts-expect-error - plain .mjs helper, shared with the plain-Node build scripts
import { MIN_FIGURE_BYTES, momentsProblems, pageProblems } from "./figure-checks.mjs";

const committed = (name: string) => JSON.parse(readFileSync(new URL(`../figure/${name}.json`, import.meta.url), "utf8"));

const page = '<html><head><link rel="stylesheet" href="/a.css"></head><body><div id="root"></div></body></html>';

describe("the checks on the hero's two pages", () => {
  it("accept the pages as the build writes them", () => {
    expect(pageProblems(page, "p")).toEqual([]);
  });

  it.each([
    ["a script", page.replace("</body>", "<script>1</script></body>"), /<script>/],
    ["no stylesheet", page.replace(/<link[^>]*>/, ""), /stylesheet/],
    ["no root", page.replace('<div id="root"></div>', ""), /root/],
  ])("refuse a page with %s", (_, html, said) => {
    expect(pageProblems(html, "the page").join(" ")).toMatch(said);
  });
});

describe("the checks on the moments the hero fills its pages with", () => {
  it.each(["moments", "phone-moments"])("accept the committed %s, which are not collapsed at any moment", (name) => {
    expect(momentsProblems(committed(name), name)).toEqual([]);
  });

  it("hold the floor the demo's figure is held to", () => {
    expect(MIN_FIGURE_BYTES).toBe(20_000);
    expect(momentsProblems({ base: "x".repeat(5_000), moments: [{ at: 0, edits: [] }] }, "m")).toHaveLength(1);
  });

  it("refuse a collapsed page, naming the moment", () => {
    const moments = { base: "x".repeat(MIN_FIGURE_BYTES), moments: [{ at: 0, edits: [] }, { at: 1, edits: [[0, 100, ""]] }] };
    const problems = momentsProblems(moments, "the page's moments");
    expect(problems).toHaveLength(1);
    expect(problems[0]).toMatch(/moment 2/);
  });

  it("refuse moments that lack the workspace", () => {
    const moments = { base: "x".repeat(MIN_FIGURE_BYTES), moments: [{ at: 0, edits: [] }] };
    expect(momentsProblems(moments, "m", ["login-redirect"]).join(" ")).toMatch(/login-redirect/);
  });
});
