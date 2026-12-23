import { describe, expect, it } from "vitest";

import { applyEdits, editsFrom, momentAt } from "./webMoments";

const ROW = (name: string, status: string) =>
  `<li class="row"><span class="name">${name}</span><span class="status">${status}</span></li>`;

describe("web UI moments", () => {
  const base = `<ul>${ROW("dark-mode", "Working")}${ROW("login-redirect", "Working")}</ul><aside></aside>`;

  it.each([
    ["a changed status", `<ul>${ROW("dark-mode", "Working")}${ROW("login-redirect", "Needs you")}</ul><aside></aside>`],
    ["a row added and one taken away", `<ul>${ROW("login-redirect", "Idle")}${ROW("cache-warmup", "Idle")}</ul><aside></aside>`],
    ["a list of files appearing", `<ul>${ROW("dark-mode", "Working")}${ROW("login-redirect", "Working")}</ul><aside><p>src/client.rs</p></aside>`],
    ["nothing changed", base],
    ["everything changed", "<main>elsewhere</main>"],
  ])("turns the first moment into another with %s", (_, target) => {
    expect(applyEdits(base, editsFrom(base, target))).toBe(target);
  });

  it("carries only what changed", () => {
    const target = base.replace("login-redirect</span><span class=\"status\">Working", "login-redirect</span><span class=\"status\">Idle");
    const edits = editsFrom(base, target);
    expect(edits).toEqual([[base.indexOf("Working", base.indexOf("login-redirect")), base.indexOf("Working", base.indexOf("login-redirect")) + 7, "Idle"]]);
  });

  it("picks the moment that holds a time", () => {
    const moments = [0, 4000, 9000].map((at) => ({ at, edits: [] }));
    expect([0, 3999, 4000, 8000, 9000, 25000].map((ms) => momentAt(moments, ms))).toEqual([0, 0, 1, 1, 2, 2]);
  });
});
