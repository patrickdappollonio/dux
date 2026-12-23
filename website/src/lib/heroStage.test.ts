import { describe, expect, it } from "vitest";

import { PANE_ORDER, PLACEMENTS, type PaneKey, type Stage } from "./heroLayout";
import { createPanes, recordingViews } from "./heroStage";

const FRAME_MS = 1000 / 60;
const stage: Stage = { width: 1440, height: 844, textRight: 672 };
const onLeft = (key: PaneKey) => PLACEMENTS[key].side === "left";

/** A clock that only moves when the test moves it, with the timers it is asked for. */
function testClock() {
  let now = 0;
  let timers: Array<{ at: number; fn: () => void }> = [];
  return {
    host: {
      now: () => now,
      later(fn: () => void, ms: number) {
        const timer = { at: now + ms, fn };
        timers.push(timer);
        return () => (timers = timers.filter((t) => t !== timer));
      },
    },
    // Each timer runs at its own time, not at the end of the step, so a test sees the
    // gaps the code asked for and not the frames they were rounded to.
    advance(ms: number) {
      const end = now + ms;
      for (;;) {
        const next = timers.filter((t) => t.at <= end).sort((a, b) => a.at - b.at)[0];
        if (!next) break;
        timers = timers.filter((t) => t !== next);
        now = next.at;
        next.fn();
      }
      now = end;
    },
  };
}

/** A window's element that counts how often it is moved. */
function element() {
  let transform = "";
  const el = {
    hidden: false,
    moves: 0,
    style: {
      get transform() {
        return transform;
      },
      set transform(value: string) {
        transform = value;
        el.moves += 1;
      },
      opacity: "",
    },
  };
  return el;
}

describe("the windows that show the recording", () => {
  it("draw those on the left at most twice a second and the rest on every frame", () => {
    const clock = testClock();
    const draws = new Map<PaneKey, number[]>();
    const { views } = recordingViews((key) => ({ draw: () => draws.set(key, [...(draws.get(key) ?? []), clock.host.now()]) }), clock.host);
    for (let frame = 0; frame < 120; frame++) {
      for (const view of views) view.draw([0], [], null, frame * FRAME_MS);
      clock.advance(FRAME_MS);
    }
    expect([...draws.keys()].some(onLeft)).toBe(true);
    for (const [key, times] of draws) {
      if (!onLeft(key)) {
        expect(times.length, key).toBe(120);
        continue;
      }
      expect(times.length, key).toBeGreaterThan(1);
      for (let i = 1; i < times.length; i++) expect(times[i] - times[i - 1], key).toBeGreaterThanOrEqual(500);
    }
  });
});

describe("the stage's windows", () => {
  const panesOf = () => PANE_ORDER.map((key) => ({ key, el: element() }));

  it("move those on the left at most ten times a second once they have arrived, and the rest on every frame", () => {
    const panes = panesOf();
    const stageWindows = createPanes(panes);
    stageWindows.show(PANE_ORDER, 0);
    // A thousand frames a second, so a step shorter than a tenth of a second shows as one.
    const movedAt = new Map<PaneKey, number[]>();
    for (let frame = 0; frame < 2000; frame++) {
      const seconds = 5 + frame / 1000;
      const before = panes.map(({ el }) => el.moves);
      stageWindows.place(seconds, stage, false, true);
      panes.forEach(({ key, el }, i) => {
        if (el.moves > before[i]) movedAt.set(key, [...(movedAt.get(key) ?? []), seconds]);
      });
    }
    for (const { key } of panes) {
      const times = movedAt.get(key) ?? [];
      if (!onLeft(key)) {
        expect(times.length, key).toBe(2000);
        continue;
      }
      expect(times.length, key).toBeGreaterThan(1);
      for (let i = 1; i < times.length; i++) expect(times[i] - times[i - 1], key).toBeGreaterThanOrEqual(0.1 - 1e-9);
    }
  });

  it("leave a window where it is until it is shown", () => {
    const panes = panesOf();
    const stageWindows = createPanes(panes);
    stageWindows.show(["tui"], 0);
    stageWindows.place(1, stage, false);
    for (let frame = 0; frame < 30; frame++) stageWindows.place(1 + frame / 60, stage, false, true);
    for (const { key, el } of panes) {
      if (key === "tui") expect(el.moves).toBeGreaterThan(0);
      else expect(el.moves, key).toBe(0);
    }
  });

  it("hide a window that was left out, and only that one", () => {
    const panes = panesOf();
    const stageWindows = createPanes(panes);
    stageWindows.omit(["web"]);
    for (const { key, el } of panes) expect(el.hidden, key).toBe(key === "web");
    expect(stageWindows.omitted("web")).toBe(true);
    expect(stageWindows.omitted("phone")).toBe(false);
  });
});
