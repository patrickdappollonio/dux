import { describe, expect, it } from "vitest";

import { area, LEFT_STEP_SECONDS, moveDue, paneFrame, PANE_ORDER, PLACEMENTS, UNDER_TEXT, type PaneKey, type Stage } from "./heroLayout";

const left = (transform: string) => Number(/translate3d\(([-\d.]+)px/.exec(transform)![1]);
const paneTop = (transform: string) => Number(/translate3d\([-\d.]+px, ([-\d.]+)px/.exec(transform)![1]);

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

// Where a window's top and bottom edges land on the screen at rest, with the stage's
// perspective and the windows' scale but not their small turns, which move an edge by a few
// pixels. The sizes are the windows' own, as Hero.astro and heroStage.ts draw them.
const PERSPECTIVE = 1400;
const HEIGHTS: Record<PaneKey, number> = {
  palette: 380 * (1296 / 1992),
  web: 560 * (900 / 1440),
  tui: 36 * (4 / 0.6) * 1.32,
  roster: 14 * (6 / 0.6) * 1.32,
  changes: 7 * (6 / 0.6) * 1.32,
  phone: 8 + 150 * (844 / 390),
  conversation: 24 * (7 / 0.6) * 1.32,
  agents: 33 * (6 / 0.6) * 1.32,
};
const FADE = 144;

function edges(key: PaneKey, stage: Stage) {
  const { scale } = area(stage);
  const place = PLACEMENTS[key];
  const originY = stage.height * 0.45;
  const depth = PERSPECTIVE / (PERSPECTIVE - place.z);
  const onScreen = (y: number) => {
    const scaled = stage.height * 0.4 + (y - stage.height * 0.4) * scale;
    return originY + (scaled - originY) * depth;
  };
  const top = place.y * stage.height;
  return { top: onScreen(top), bottom: onScreen(top + HEIGHTS[key] * scale) };
}

// How wide each window is, as Hero.astro and heroStage.ts draw it: a recording's grid is as
// wide as its columns at its cell's width.
const WIDTHS: Record<PaneKey, number> = {
  palette: 380,
  web: 560,
  tui: 144 * 4,
  roster: 29 * 6,
  changes: 33 * 6,
  phone: 158,
  conversation: 82 * 7,
  agents: 29 * 6,
};

// Each window's 1 px border, on every edge, outside the sizes above.
const BORDER = 1;

/**
 * The lowest point of a window on the screen, `drop` pixels below its resting place and turned
 * `sway` degrees further about the vertical: its four corners turned about its centre as CSS
 * turns them, the set scaled about the windows' area, then seen through the stage's perspective.
 */
function lowestOnScreen(key: PaneKey, stage: Stage, drop: number, sway: number): number {
  const { scale } = area(stage);
  const [, y, z, ry, rx] = /translate3d\(([-\d.]+)px, ([-\d.]+)px, ([-\d.]+)px\) rotateY\(([-\d.]+)deg\) rotateX\(([-\d.]+)deg\)/
    .exec(paneFrame(key, stage, 0, true).transform)!
    .slice(1)
    .map(Number);
  const [w, h] = [WIDTHS[key] + 2 * BORDER, HEIGHTS[key] + 2 * BORDER];
  const [turnX, turnY] = [(rx * Math.PI) / 180, ((ry + sway) * Math.PI) / 180];
  const originY = stage.height * 0.45;
  let lowest = -Infinity;
  for (const [cx, cy] of [[-w / 2, -h / 2], [w / 2, -h / 2], [-w / 2, h / 2], [w / 2, h / 2]]) {
    const [turnedY, nearer] = [cy * Math.cos(turnX), cy * Math.sin(turnX)];
    const depth = z - cx * Math.sin(turnY) + nearer * Math.cos(turnY);
    const scaledY = stage.height * 0.4 + (y + drop + h / 2 + turnedY - stage.height * 0.4) * scale;
    lowest = Math.max(lowest, originY + (scaledY - originY) * (PERSPECTIVE / (PERSPECTIVE - depth)));
  }
  return lowest;
}

const turnY = (transform: string) => Number(/rotateY\(([-\d.]+)deg\)/.exec(transform)![1]);

// How far below its resting place a window bobs and how far it sways either way, read from its
// flight once it has arrived. Each is taken at its worst, whether or not the two meet.
const reach = (key: PaneKey, stage: Stage) => {
  const rest = paneFrame(key, stage, 0, true).transform;
  let [drop, sway] = [0, 0];
  for (let seconds = 2; seconds < 60; seconds += 0.05) {
    const moving = paneFrame(key, stage, seconds, false).transform;
    drop = Math.max(drop, paneTop(moving) - paneTop(rest));
    sway = Math.max(sway, Math.abs(turnY(moving) - turnY(rest)));
  }
  return { drop, sway };
};

const lowestReached = (key: PaneKey, stage: Stage) => {
  const { drop, sway } = reach(key, stage);
  return Math.max(lowestOnScreen(key, stage, drop, sway), lowestOnScreen(key, stage, drop, -sway));
};

/** How far every window ends above the hero's bottom edge, at the lowest it reaches. */
const SPARE = 8;

// The hero is the screen less the site's 56-pixel header.
const screens = [
  [1024, 768],
  [1280, 800],
  [1440, 800],
  [1440, 900],
  [1536, 864],
  [1920, 1080],
].map(([width, height]) => stageAt(width, height - 56));

describe("the terminal UI and the web UI windows", () => {
  it.each(screens.map((stage) => [stage.width, stage]))("show the web UI's top bar, agents list and terminal above the terminal UI at %i wide", (_, stage) => {
    const web = edges("web", stage);
    const shown = (edges("tui", stage).top - web.top) / (web.bottom - web.top);
    expect(shown).toBeGreaterThanOrEqual(0.4);
  });

  it("keep the terminal UI in front of the web UI", () => {
    expect(PLACEMENTS.tui.z).toBeGreaterThan(PLACEMENTS.web.z);
  });

  it.each(screens.map((stage) => [`${stage.width}x${stage.height + 56}`, stage]))("keep the terminal UI clear of the hero's fade and every window inside the hero with room to spare, at the lowest of its bob and sway, on a %s screen", (_, stage) => {
    expect(edges("tui", stage).bottom).toBeLessThanOrEqual(stage.height - FADE);
    for (const key of PANE_ORDER) expect(lowestReached(key, stage), key).toBeLessThanOrEqual(stage.height - SPARE);
  });
});

describe("how often a window is moved", () => {
  it("moves a window on the right on every frame", () => {
    for (const key of onSide("right")) expect(moveDue(key, 30, 30 - 0.001)).toBe(true);
  });

  it("moves a window on the left on every frame of its flight, then only every step", () => {
    for (const key of onSide("left")) {
      expect(moveDue(key, 0.5, 0.49)).toBe(true);
      expect(moveDue(key, 30, 30 - LEFT_STEP_SECONDS / 2)).toBe(false);
      expect(moveDue(key, 30, 30 - LEFT_STEP_SECONDS)).toBe(true);
      expect(moveDue(key, 30, -Infinity)).toBe(true);
    }
  });

  it("keeps a window on the left within a pixel of where it would be between two steps", () => {
    const stage = stageAt(1920, 1024);
    for (const key of onSide("left")) {
      for (let seconds = 5; seconds < 60; seconds += 0.37) {
        const drift = Math.abs(paneTop(paneFrame(key, stage, seconds + LEFT_STEP_SECONDS, false).transform) - paneTop(paneFrame(key, stage, seconds, false).transform));
        expect(drift).toBeLessThan(1);
      }
    }
  });
});
