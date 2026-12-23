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
    advance(ms: number) {
      now += ms;
      const due = timers.filter((t) => t.at <= now);
      timers = timers.filter((t) => t.at > now);
      for (const timer of due) timer.fn();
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
    const draws = new Map<PaneKey, number>();
    const { views } = recordingViews((key) => ({ draw: () => draws.set(key, (draws.get(key) ?? 0) + 1) }), clock.host);
    for (let frame = 0; frame < 120; frame++) {
      for (const view of views) view.draw([0], [], null, frame * FRAME_MS);
      clock.advance(FRAME_MS);
    }
    expect([...draws.keys()].some(onLeft)).toBe(true);
    for (const [key, count] of draws) {
      if (onLeft(key)) expect(count, key).toBeLessThanOrEqual(5);
      else expect(count, key).toBe(120);
    }
  });
});

describe("the stage's windows", () => {
  const panesOf = () => PANE_ORDER.map((key) => ({ key, el: element() }));

  it("move those on the left at most ten times a second once they have arrived, and the rest on every frame", () => {
    const panes = panesOf();
    const stageWindows = createPanes(panes);
    stageWindows.show(PANE_ORDER, 0);
    for (let frame = 0; frame < 120; frame++) stageWindows.place(5 + frame / 60, stage, false, true);
    for (const { key, el } of panes) {
      if (onLeft(key)) expect(el.moves, key).toBeLessThanOrEqual(21);
      else expect(el.moves, key).toBe(120);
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
