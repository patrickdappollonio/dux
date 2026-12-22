import { describe, expect, it } from "vitest";

import { area, paneFrame, PANE_ORDER, PLACEMENTS, UNDER_TEXT, type PaneKey, type Stage } from "./heroLayout";

const left = (transform: string) => Number(/translate3d\(([-\d.]+)px/.exec(transform)![1]);

// The text column ends at 37rem past the page's gutter, which is 32 px until the page
// reaches its 84rem width and centres.
const stageAt = (width: number, height = 900): Stage => ({
  width,
  height,
  textRight: Math.max(32, (width - 1344) / 2 + 32) + 592,
});

const onSide = (side: "right" | "left") => PANE_ORDER.filter((key: PaneKey) => PLACEMENTS[key].side === side);

describe("the hero's windows", () => {
  it.each([1024, 1280, 1440, 1920, 2560])("on the right start no further under the text than the allowance at %i wide", (width) => {
    const stage = stageAt(width);
    for (const key of onSide("right")) {
      for (const seconds of [0, 0.5, 3, 40]) {
        expect(left(paneFrame(key, stage, seconds, false).transform)).toBeGreaterThanOrEqual(stage.textRight - UNDER_TEXT);
      }
    }
  });

  // The set is scaled about the area's left edge, so where a window starts on the screen is
  // its translation scaled about that edge.
  it.each([1024, 1280, 1440, 1920, 2560])("on the left start past the screen's left edge at %i wide", (width) => {
    const stage = stageAt(width);
    const { left: origin, scale } = area(stage);
    expect(onSide("left").length).toBeGreaterThan(0);
    for (const key of onSide("left")) {
      for (const seconds of [0, 0.5, 3, 40]) {
        const start = origin + (left(paneFrame(key, stage, seconds, false).transform) - origin) * scale;
        expect(start).toBeLessThan(0);
        expect(start).toBeCloseTo(PLACEMENTS[key].x, 0);
      }
    }
  });

  it("keep their area to a width a screen holds, however wide the page", () => {
    expect(area(stageAt(2560)).width).toBe(area(stageAt(1920)).width);
    expect(area(stageAt(1024)).width).toBeLessThan(area(stageAt(1440)).width);
  });

  it("rest in place under reduced motion, whole and unmoving", () => {
    const stage = stageAt(1440);
    for (const key of PANE_ORDER) {
      const early = paneFrame(key, stage, 0, true);
      expect(early).toEqual(paneFrame(key, stage, 37.5, true));
      expect(early.opacity).toBe(PLACEMENTS[key].opacity);
    }
  });

  it("fly in from nothing and have all arrived within two seconds", () => {
    const stage = stageAt(1440);
    for (const key of PANE_ORDER) {
      expect(paneFrame(key, stage, 0, false).opacity).toBe(0);
      expect(paneFrame(key, stage, 2, false).opacity).toBe(PLACEMENTS[key].opacity);
    }
  });

  it("keep the window on the right nearest the text the faintest of them", () => {
    const right = onSide("right");
    const nearest = right.reduce((a, b) => (PLACEMENTS[a].x <= PLACEMENTS[b].x ? a : b));
    for (const key of right) expect(PLACEMENTS[nearest].opacity).toBeLessThanOrEqual(PLACEMENTS[key].opacity);
  });
});
