import { describe, expect, it } from "vitest";

import { createClock, drawAtMost, followConditions, followPointer, type Condition } from "./heroPlayback";
import { createTourPlayer } from "./tourPlayer";
import type { Tour } from "./tour";

// A recording of two frames that holds for a second after the last.
const TOUR: Tour = {
  format: 1,
  columns: 4,
  rows: 1,
  background: "#000000",
  foreground: "#ffffff",
  duration: 100,
  endHold: 1000,
  poster: 0,
  styles: [[null, null, 0]],
  frames: [
    [0, [[0, [0, "a"]]], null],
    [100, [[0, [0, "b"]]], null],
  ],
};

/** A condition the test turns on and off. */
function condition(matches: boolean): Condition & { set(value: boolean): void; listeners(): number } {
  const listeners = new Set<() => void>();
  return {
    matches,
    subscribe(fn) {
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
    set(value) {
      this.matches = value;
      for (const fn of [...listeners]) fn();
    },
    listeners: () => listeners.size,
  };
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

/** The hero's rules as the stage wires them: conditions to the player, the player to the windows' clock. */
async function setUp(initial: { wide?: boolean; reduced?: boolean; tab?: boolean; view?: boolean } = {}) {
  const conditions = {
    wide: condition(initial.wide ?? true),
    reduced: condition(initial.reduced ?? false),
    tab: condition(initial.tab ?? true),
    view: condition(initial.view ?? true),
  };
  let nextId = 1;
  const pending = new Map<number, (now: number) => void>();
  const host = {
    requestFrame: (callback: (now: number) => void) => {
      pending.set(nextId, callback);
      return nextId++;
    },
    cancelFrame: (id: number) => void pending.delete(id),
    now: () => 0,
  };
  const clock = createClock(host, () => {});
  const player = createTourPlayer({
    fetchTour: async () => TOUR,
    ...host,
    draw: () => {},
    playingChanged: (playing) => clock.run(playing),
    unavailable: () => {},
    startAt: "beginning",
  });
  await player.prepare();
  let placed = 0;
  const stop = followConditions(player, conditions, () => void placed++);
  await flush();
  return { conditions, player, clock, pending: () => pending.size, placed: () => placed, stop };
}

describe("when the hero's windows play", () => {
  it("plays, on its own clock, when it is wide, in view, on a tab that shows and motion is allowed", async () => {
    const t = await setUp();
    expect(t.player.playing).toBe(true);
    expect(t.clock.running).toBe(true);
    expect(t.pending()).toBeGreaterThan(0);
  });

  it("stops when scrolled out of view, and carries on when it is back", async () => {
    const t = await setUp();
    t.conditions.view.set(false);
    await flush();
    expect(t.player.playing).toBe(false);
    expect(t.clock.running).toBe(false);
    expect(t.pending()).toBe(0);
    t.conditions.view.set(true);
    await flush();
    expect(t.clock.running).toBe(true);
  });

  it("stops when the tab is hidden", async () => {
    const t = await setUp();
    t.conditions.tab.set(false);
    await flush();
    expect(t.clock.running).toBe(false);
    expect(t.pending()).toBe(0);
  });

  it("stops when the page is narrowed below the width the windows show at", async () => {
    const t = await setUp();
    t.conditions.wide.set(false);
    await flush();
    expect(t.clock.running).toBe(false);
    expect(t.pending()).toBe(0);
  });

  it("never plays under reduced motion, and the windows rest", async () => {
    const t = await setUp({ reduced: true });
    expect(t.player.playing).toBe(false);
    expect(t.clock.running).toBe(false);
    expect(t.pending()).toBe(0);
  });

  it("stops when reduced motion is asked for while it plays", async () => {
    const t = await setUp();
    t.conditions.reduced.set(true);
    await flush();
    expect(t.clock.running).toBe(false);
    expect(t.pending()).toBe(0);
  });

  it("draws the windows again after each change, for the ones that rest", async () => {
    const t = await setUp({ view: false });
    const before = t.placed();
    t.conditions.tab.set(false);
    expect(t.placed()).toBeGreaterThan(before);
  });

  it("lets go of every condition when it is stopped", async () => {
    const t = await setUp();
    t.stop();
    expect(Object.values(t.conditions).map((c) => c.listeners())).toEqual([0, 0, 0, 0]);
  });
});

describe("the windows' clock", () => {
  it("moves only while it runs, by the time between frames, and by no more than a tenth of a second at once", () => {
    let nextId = 1;
    const pending = new Map<number, (now: number) => void>();
    let now = 1000;
    const clock = createClock(
      { requestFrame: (cb) => (pending.set(nextId, cb), nextId++), cancelFrame: (id) => void pending.delete(id), now: () => now },
      () => {},
    );
    const frame = (to: number) => {
      now = to;
      for (const [id, cb] of [...pending]) {
        pending.delete(id);
        cb(to);
      }
    };
    clock.run(true);
    frame(1050);
    expect(clock.seconds).toBeCloseTo(0.05);
    frame(5000);
    expect(clock.seconds).toBeCloseTo(0.15);
    clock.run(false);
    frame(6000);
    expect(clock.seconds).toBeCloseTo(0.15);
    expect(pending.size).toBe(0);
  });
});

describe("a faint window drawn at most every so often", () => {
  const setup = () => {
    let now = 0;
    const timers: Array<{ at: number; fn: () => void; live: boolean }> = [];
    const draws: Array<{ rows: number[]; screen: string; at: number }> = [];
    const view = drawAtMost<string, null>(
      250,
      {
        now: () => now,
        later(fn, ms) {
          const timer = { at: now + ms, fn, live: true };
          timers.push(timer);
          return () => void (timer.live = false);
        },
      },
      (rows, screen, _cursor, at) => draws.push({ rows: [...rows].sort((a, b) => a - b), screen, at }),
    );
    const advance = (to: number) => {
      now = to;
      for (const timer of timers.filter((t) => t.live && t.at <= to)) {
        timer.live = false;
        timer.fn();
      }
    };
    return { view, draws, advance, pending: () => timers.filter((t) => t.live).length };
  };

  it("is drawn at once the first time, then holds the rows that change until the time is up and draws them together from the latest screen", () => {
    const { view, draws, advance } = setup();
    view.draw([0, 1, 2], "first", null, 0);
    expect(draws).toEqual([{ rows: [0, 1, 2], screen: "first", at: 0 }]);
    advance(60);
    view.draw([4], "second", null, 60);
    advance(120);
    view.draw([7, 4], "third", null, 120);
    expect(draws).toHaveLength(1);
    advance(250);
    expect(draws[1]).toEqual({ rows: [4, 7], screen: "third", at: 120 });
  });

  it("draws at once again when the time since the last draw is up", () => {
    const { view, draws, advance, pending } = setup();
    view.draw([0], "first", null, 0);
    advance(400);
    view.draw([3], "later", null, 400);
    expect(draws.map((d) => d.screen)).toEqual(["first", "later"]);
    expect(pending()).toBe(0);
  });

  it("draws nothing more once stopped", () => {
    const { view, draws, advance } = setup();
    view.draw([0], "first", null, 0);
    view.draw([1], "held", null, 10);
    view.stop();
    advance(1000);
    expect(draws).toHaveLength(1);
  });
});

describe("the pointer that tilts the windows", () => {
  function target() {
    const added: string[] = [];
    return {
      added,
      addEventListener: (type: string) => void added.push(type),
      removeEventListener: (type: string) => void added.splice(added.indexOf(type), 1),
    };
  }

  it("is listened to while motion is allowed", () => {
    const hero = target();
    followPointer(hero as never, condition(false), () => {}, () => {});
    expect(hero.added.sort()).toEqual(["pointerleave", "pointermove"]);
  });

  it("is not listened to at all under reduced motion", () => {
    const hero = target();
    followPointer(hero as never, condition(true), () => {}, () => {});
    expect(hero.added).toEqual([]);
  });

  it("is let go when reduced motion is asked for, and listened to again when it is not", () => {
    const hero = target();
    const reduced = condition(false);
    let left = 0;
    followPointer(hero as never, reduced, () => {}, () => void left++);
    reduced.set(true);
    expect(hero.added).toEqual([]);
    expect(left).toBe(1);
    reduced.set(false);
    expect(hero.added).toHaveLength(2);
  });

  it("is let go when it is stopped", () => {
    const hero = target();
    const reduced = condition(false);
    followPointer(hero as never, reduced, () => {}, () => {})();
    expect(hero.added).toEqual([]);
    expect(reduced.listeners()).toBe(0);
  });
});
