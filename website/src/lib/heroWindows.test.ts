import { describe, expect, it } from "vitest";

import { revealWhenReady, WINDOW_WAIT_MS, windowsFor, type HeroWindow } from "./heroWindows";
import type { PaneKey } from "./heroLayout";

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

/** Content that arrives when the test says, and a clock that moves when it says. */
function setUp(keys: PaneKey[][]) {
  const arrivals = keys.map(() => {
    let settle!: (ok: boolean) => void;
    const ready = new Promise<boolean>((resolve) => (settle = resolve));
    return { ready, settle };
  });
  const windows: HeroWindow[] = keys.map((k, i) => ({ keys: k, ready: arrivals[i].ready }));
  const revealed: PaneKey[][] = [];
  const omitted: PaneKey[][] = [];
  const timers = new Map<number, { at: number; fn: () => void }>();
  let now = 0;
  let id = 0;
  revealWhenReady(windows, {
    waitMs: WINDOW_WAIT_MS,
    later: (fn, ms) => {
      const mine = id++;
      timers.set(mine, { at: now + ms, fn });
      return () => void timers.delete(mine);
    },
    reveal: (k) => revealed.push(k),
    omit: (k) => omitted.push(k),
  });
  return {
    arrivals,
    revealed,
    omitted,
    timers: () => timers.size,
    async arrive(index: number, ok = true) {
      arrivals[index].settle(ok);
      await flush();
    },
    wait(ms: number) {
      now += ms;
      for (const [mine, timer] of [...timers]) {
        if (timer.at <= now) {
          timers.delete(mine);
          timer.fn();
        }
      }
    },
  };
}

describe("when the hero's windows appear", () => {
  it("shows each window as its own content arrives, without waiting for the others", async () => {
    const t = setUp([["tui", "roster", "changes"], ["web"], ["phone"]]);
    await t.arrive(0);
    expect(t.revealed).toEqual([["tui", "roster", "changes"]]);
    await t.arrive(2);
    expect(t.revealed).toEqual([["tui", "roster", "changes"], ["phone"]]);
    expect(t.omitted).toEqual([]);
  });

  it("leaves out a window whose content has not arrived after the wait, and shows the rest", async () => {
    const t = setUp([["tui"], ["web"]]);
    await t.arrive(0);
    t.wait(WINDOW_WAIT_MS - 1);
    expect(t.omitted).toEqual([]);
    t.wait(1);
    expect(t.omitted).toEqual([["web"]]);
    expect(t.revealed).toEqual([["tui"]]);
  });

  it("keeps a window out when its content arrives after it was left out", async () => {
    const t = setUp([["web"]]);
    t.wait(WINDOW_WAIT_MS);
    await t.arrive(0);
    expect(t.revealed).toEqual([]);
    expect(t.omitted).toEqual([["web"]]);
  });

  it("leaves out a window whose content cannot be had, at once, and stops waiting for it", async () => {
    const t = setUp([["phone"]]);
    await t.arrive(0, false);
    expect(t.omitted).toEqual([["phone"]]);
    expect(t.timers()).toBe(0);
  });

  it("stops the wait of a window that arrived", async () => {
    const t = setUp([["web"]]);
    await t.arrive(0);
    expect(t.timers()).toBe(0);
    t.wait(WINDOW_WAIT_MS * 2);
    expect(t.omitted).toEqual([]);
  });

  it("counts a rejection as content that cannot be had", async () => {
    const omitted: PaneKey[][] = [];
    revealWhenReady([{ keys: ["web"], ready: Promise.reject(new Error("no")) }], {
      waitMs: 1,
      later: () => () => {},
      reveal: () => {},
      omit: (k) => omitted.push(k),
    });
    await flush();
    expect(omitted).toEqual([["web"]]);
  });
});

describe("what each of the hero's windows waits for", () => {
  /** Content that arrives when the test says. */
  function content() {
    const later = <T,>() => {
      let settle!: (value: T) => void;
      const promise = new Promise<T>((resolve) => (settle = resolve));
      return { promise, settle };
    };
    const recording = later<boolean>();
    const palette = later<boolean>();
    const web = later<boolean>();
    const phone = later<boolean>();
    const typeface = later<void>();
    const started: string[] = [];
    const windows = windowsFor({
      recording: recording.promise,
      typeface: () => typeface.promise,
      palette: palette.promise,
      pages: [
        { key: "web", page: web.promise, start: () => (started.push("web"), true) },
        { key: "phone", page: phone.promise, start: () => (started.push("phone"), true) },
      ],
    });
    const settled = new Map<string, boolean>();
    for (const w of windows) void w.ready.then((ok) => settled.set(w.keys.join("+"), ok));
    return { recording, palette, web, phone, typeface, started, settled };
  }

  it("lets the recording's windows appear while a page and the picture are still on their way", async () => {
    const c = content();
    c.recording.settle(true);
    c.typeface.settle();
    await flush();
    expect([...c.settled]).toEqual([["tui+roster+changes+conversation+agents", true]]);
  });

  it("holds a page for the recording as well as for itself, and starts it once both are here", async () => {
    const c = content();
    c.web.settle(true);
    await flush();
    expect(c.settled.has("web")).toBe(false);
    expect(c.started).toEqual([]);
    c.recording.settle(true);
    await flush();
    expect(c.settled.get("web")).toBe(true);
    expect(c.started).toEqual(["web"]);
  });

  it("does not hold the recording's windows for the other pages", async () => {
    const c = content();
    c.recording.settle(true);
    c.typeface.settle();
    c.web.settle(true);
    await flush();
    expect(c.settled.get("tui+roster+changes+conversation+agents")).toBe(true);
    expect(c.settled.get("web")).toBe(true);
    expect(c.settled.has("phone")).toBe(false);
  });

  it("shows the recording's windows even when its typeface cannot be had", async () => {
    const recording = Promise.resolve(true);
    const [, tui] = windowsFor({ recording, typeface: () => Promise.reject(new Error("no")), palette: Promise.resolve(true), pages: [] });
    await expect(tui.ready).resolves.toBe(true);
  });

  it("leaves out every window the recording is in when it cannot be had, and keeps the picture", async () => {
    const c = content();
    c.recording.settle(false);
    c.web.settle(true);
    c.palette.settle(true);
    await flush();
    expect(Object.fromEntries(c.settled)).toEqual({ palette: true, "tui+roster+changes+conversation+agents": false, web: false });
    expect(c.started).toEqual([]);
  });
});
