import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

const CONVERT = fileURLToPath(new URL("../../../tools/preview-env/tour/convert.js", import.meta.url));

// The words the journey needs on its poster frame, so the converter accepts the frame.
const POSTER = "Needs you retry-budget login-redirect dark-mode";

let work: string;
beforeEach(() => void (work = mkdtempSync(join(tmpdir(), "dux-tour-convert-"))));
afterEach(() => rmSync(work, { recursive: true, force: true }));

function convert(rows: string[]) {
  const frames = join(work, "frames.json");
  const tour = join(work, "tour.json");
  const still = join(work, "still.svg");
  writeFileSync(frames, JSON.stringify({ columns: 50, rows: rows.length, poster: 0, frames: [{ t: 0, ansi: rows.join("\n"), cursor: null }] }));
  const result = spawnSync("node", [CONVERT, frames, tour, still], { encoding: "utf8" });
  return { ...result, tour, still };
}

describe("the recording's converter", () => {
  it("refuses a character two cells wide, and says which row", () => {
    const result = convert(["plain", POSTER, "a\u5b57b"]);
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("row 2 of frame 0");
    expect(result.stderr).toContain("two cells wide");
    expect(existsSync(result.tour)).toBe(false);
  });

  it("draws a cell that is both underlined and struck through as both in the still", () => {
    const result = convert(["\x1b[4;9mboth\x1b[0m \x1b[4mline\x1b[0m \x1b[9mstrike\x1b[0m", POSTER]);
    expect(result.status, result.stderr).toBe(0);
    const svg = readFileSync(result.still, "utf8");
    expect(svg).toMatch(/text-decoration="underline line-through"[^>]*>both</);
    expect(svg).toMatch(/text-decoration="underline"[^>]*>line</);
    expect(svg).toMatch(/text-decoration="line-through"[^>]*>strike</);
  });
});
