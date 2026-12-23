import { describe, expect, it } from "vitest";

import { createTourPlayer } from "./tourPlayer";
import { rowText, type Runs, type Tour } from "./tour";

// Two rows; the second frame comes 100 ms in and changes row 0; the tour then holds
// for 50 ms before it starts again.
const TOUR: Tour = {
  format: 1,
  columns: 10,
  rows: 2,
  background: "#000000",
  foreground: "#ffffff",
  duration: 100,
  endHold: 50,
  poster: 0,
  styles: [[null, null, 0]],
  frames: [
    [0, [[0, [0, "a"]], [1, [0, "b"]]], null],
    [100, [[0, [0, "c"]]], null],
  ],
};

function setUp(options: { startAt?: "poster" | "beginning"; tour?: Tour } = {}) {
  let clock = 1000;
  let nextId = 1;
  const pending = new Map<number, (now: number) => void>();
  const fetches: Array<{ resolve: (tour: unknown) => void; reject: (error: Error) => void; signal: AbortSignal }> = [];
  const drawn: string[][] = [];
  const states: boolean[] = [];
  const unavailable: string[] = [];
  const times: number[] = [];
  const player = createTourPlayer({
    fetchTour: (signal) => new Promise((resolve, reject) => fetches.push({ resolve, reject, signal })),
    requestFrame: (callback) => {
      pending.set(nextId, callback);
      return nextId++;
    },
    cancelFrame: (id) => void pending.delete(id),
    now: () => clock,
    draw: (rows, screen: Runs[], _cursor, at) => {
      drawn.push([...rows].sort().map((row) => `${row}:${rowText(screen[row])}`));
      times.push(at);
    },
    playingChanged: (playing) => states.push(playing),
    unavailable: (reason) => unavailable.push(reason),
    startAt: options.startAt,
  });
  return {
    player,
    fetches,
    drawn,
    states,
    unavailable,
    times,
    pending: () => pending.size,
    /** Move the clock on and run the frames that were waiting, as a browser would. */
    advance(ms: number) {
      clock += ms;
      for (const [id, callback] of [...pending]) {
        pending.delete(id);
        callback(clock);
      }
    },
    /** The recording arrives, and everything waiting on it carries on. */
    async arrive() {
      fetches[0].resolve(options.tour ?? TOUR);
      await flush();
    },
  };
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

describe("the tour player", () => {
  it("starts once it is in view, and fetches the recording only then", async () => {
    const t = setUp();
    expect(t.fetches).toHaveLength(0);
    void t.player.setInView(true);
    await t.arrive();
    expect(t.fetches).toHaveLength(1);
    expect(t.player.playing).toBe(true);
    expect(t.pending()).toBe(1);
    t.advance(100);
    expect(t.drawn).toEqual([["0:c"]]);
  });

  it("pauses out of view, and carries on from where it was when it is back", async () => {
    const t = setUp();
    void t.player.setInView(true);
    await t.arrive();
    t.advance(60);
    await t.player.setInView(false);
    expect(t.player.playing).toBe(false);
    expect(t.pending()).toBe(0);
    const drawnBefore = t.drawn.length;
    t.advance(500);
    expect(t.drawn).toHaveLength(drawnBefore);

    await t.player.setInView(true);
    t.advance(30);
    expect(t.drawn.at(-1)).toEqual([]);
    t.advance(20);
    expect(t.drawn.at(-1)).toEqual(["0:c"]);
  });

  it("pauses in a hidden tab and resumes when the tab shows again", async () => {
    const t = setUp();
    void t.player.setInView(true);
    await t.arrive();
    await t.player.setTabVisible(false);
    expect(t.player.playing).toBe(false);
    expect(t.pending()).toBe(0);
    await t.player.setTabVisible(true);
    expect(t.player.playing).toBe(true);
    expect(t.pending()).toBe(1);
  });

  it("pauses while the web UI is chosen and carries on from where it was when the recording is chosen again", async () => {
    const t = setUp();
    void t.player.setInView(true);
    await t.arrive();
    t.advance(60);
    await t.player.setShown(false);
    expect(t.player.playing).toBe(false);
    expect(t.pending()).toBe(0);
    // The clock keeps going while the web UI is shown; the recording must not.
    const drawnBefore = t.drawn.length;
    t.advance(500);
    expect(t.drawn).toHaveLength(drawnBefore);

    await t.player.setShown(true);
    expect(t.player.playing).toBe(true);
    t.advance(30);
    expect(t.drawn.at(-1)).toEqual([]);
    t.advance(20);
    expect(t.drawn.at(-1)).toEqual(["0:c"]);
  });

  it("keeps a pause the person pressed through a switch to the web UI and back", async () => {
    const t = setUp();
    void t.player.setInView(true);
    await t.arrive();
    await t.player.press();
    await t.player.setShown(false);
    await t.player.setShown(true);
    expect(t.player.playing).toBe(false);
    expect(t.pending()).toBe(0);
    await t.player.press();
    expect(t.player.playing).toBe(true);
    expect(t.pending()).toBe(1);
  });

  it("fetches nothing while the web UI is chosen", async () => {
    const t = setUp();
    await t.player.setShown(false);
    void t.player.setInView(true);
    await flush();
    expect(t.fetches).toHaveLength(0);
    expect(t.player.playing).toBe(false);
  });

  it("stops a play a person pressed under reduced motion while the web UI is chosen, and plays again after", async () => {
    const t = setUp();
    await t.player.setReducedMotion(true);
    await t.player.setInView(true);
    void t.player.press();
    await t.arrive();
    await t.player.setShown(false);
    expect(t.player.playing).toBe(false);
    expect(t.pending()).toBe(0);
    await t.player.setShown(true);
    expect(t.player.playing).toBe(true);
  });

  it("starts over after the last frame has held", async () => {
    const t = setUp();
    void t.player.setInView(true);
    await t.arrive();
    t.advance(100);
    expect(t.drawn.at(-1)).toEqual(["0:c"]);
    t.advance(49);
    expect(t.drawn.at(-1)).toEqual([]);
    t.advance(1);
    expect(t.drawn.at(-1)).toEqual(["0:a", "1:b"]);
    t.advance(100);
    expect(t.drawn.at(-1)).toEqual(["0:c"]);
  });

  it("never starts by itself under reduced motion, and plays when a person asks", async () => {
    const t = setUp();
    await t.player.setReducedMotion(true);
    await t.player.setInView(true);
    expect(t.fetches).toHaveLength(0);
    expect(t.player.playing).toBe(false);

    const pressed = t.player.press();
    await t.arrive();
    await pressed;
    expect(t.player.playing).toBe(true);
    // Scrolling about does not take back what the person asked for while it is in view.
    await t.player.setInView(true);
    await t.player.setTabVisible(true);
    expect(t.player.playing).toBe(true);
    expect(t.pending()).toBe(1);

    await t.player.press();
    expect(t.player.playing).toBe(false);
    await t.player.setInView(false);
    await t.player.setInView(true);
    expect(t.player.playing).toBe(false);
    expect(t.pending()).toBe(0);
  });

  it("keeps a pause the person pressed until they press play", async () => {
    const t = setUp();
    void t.player.setInView(true);
    await t.arrive();
    await t.player.press();
    await t.player.setInView(false);
    await t.player.setInView(true);
    await t.player.setTabVisible(false);
    await t.player.setTabVisible(true);
    expect(t.player.playing).toBe(false);
    await t.player.press();
    expect(t.player.playing).toBe(true);
    expect(t.pending()).toBe(1);
  });

  it("reports that it cannot play, once, when the recording cannot be fetched", async () => {
    const t = setUp();
    void t.player.setInView(true);
    t.fetches[0].reject(new Error("the recording answered 404"));
    await flush();
    expect(t.unavailable).toEqual(["the recording answered 404"]);
    expect(t.player.playing).toBe(false);
    expect(t.states.at(-1)).toBe(false);
    await t.player.press();
    expect(t.fetches).toHaveLength(1);
    expect(t.unavailable).toHaveLength(1);
    expect(t.pending()).toBe(0);
  });

  it("reports a recording that cannot be played", async () => {
    const t = setUp();
    void t.player.setInView(true);
    t.fetches[0].resolve({ ...TOUR, frames: [] });
    await flush();
    expect(t.unavailable).toEqual(["the recording cannot be played: it has no frames"]);
    expect(t.player.playing).toBe(false);
  });

  describe("while the recording is still being fetched", () => {
    it("never starts it when the web UI is chosen meanwhile, and stops the download", async () => {
      const t = setUp();
      void t.player.setInView(true);
      expect(t.fetches).toHaveLength(1);
      await t.player.setShown(false);
      expect(t.fetches[0].signal.aborted).toBe(true);
      expect(t.player.playing).toBe(false);
      // A real fetch rejects when it is aborted; that is not a recording that cannot play.
      t.fetches[0].reject(new DOMException("aborted", "AbortError"));
      await flush();
      expect(t.unavailable).toEqual([]);
      expect(t.player.playing).toBe(false);
      expect(t.pending()).toBe(0);
    });

    it("fetches the recording again when the terminal UI comes back", async () => {
      const t = setUp();
      void t.player.setInView(true);
      await t.player.setShown(false);
      t.fetches[0].reject(new DOMException("aborted", "AbortError"));
      await flush();
      void t.player.setShown(true);
      expect(t.fetches).toHaveLength(2);
      t.fetches[1].resolve(TOUR);
      await flush();
      expect(t.player.playing).toBe(true);
      expect(t.pending()).toBe(1);
    });

    it("never starts it when the recording arrives after the web UI was chosen", async () => {
      const t = setUp();
      void t.player.press();
      await t.player.setShown(false);
      // A fetch that ignores its signal may still deliver; the player must not start.
      t.fetches[0].resolve(TOUR);
      await flush();
      expect(t.player.playing).toBe(false);
      expect(t.pending()).toBe(0);
    });

    it("runs one playback after play, pause and play pressed quickly", async () => {
      const t = setUp();
      void t.player.press();
      void t.player.press();
      void t.player.press();
      expect(t.fetches).toHaveLength(1);
      await t.arrive();
      expect(t.player.playing).toBe(true);
      expect(t.pending()).toBe(1);
      t.advance(100);
      expect(t.pending()).toBe(1);
      expect(t.drawn).toEqual([["0:c"]]);
    });

    it("stays paused after play and pause", async () => {
      const t = setUp();
      void t.player.press();
      void t.player.press();
      await t.arrive();
      expect(t.player.playing).toBe(false);
      expect(t.pending()).toBe(0);
    });

    it("runs one playback after the view goes out and in again", async () => {
      const t = setUp();
      void t.player.setInView(true);
      void t.player.setInView(false);
      void t.player.setInView(true);
      await t.arrive();
      expect(t.player.playing).toBe(true);
      expect(t.pending()).toBe(1);
    });

    it("is not stopped by scrolling when a person under reduced motion pressed play", async () => {
      const t = setUp();
      await t.player.setReducedMotion(true);
      void t.player.press();
      void t.player.setInView(true);
      await t.arrive();
      expect(t.player.playing).toBe(true);
      expect(t.pending()).toBe(1);
    });
  });

  describe("for a page that draws its own still", () => {
    // The poster is the second frame, so where the tour starts can be told apart.
    const POSTER_LATE: Tour = { ...TOUR, poster: 1 };

    it("fetches the recording without playing and hands over the poster's screen", async () => {
      const t = setUp({ tour: POSTER_LATE });
      const prepared = t.player.prepare();
      await t.arrive();
      const snapshot = await prepared;
      expect(snapshot?.screen.map(rowText)).toEqual(["c", "b"]);
      expect(snapshot?.at).toBe(100);
      expect(t.player.playing).toBe(false);
      expect(t.pending()).toBe(0);
    });

    it("hands over nothing when the recording cannot be fetched", async () => {
      const t = setUp();
      const prepared = t.player.prepare();
      t.fetches[0].reject(new Error("offline"));
      expect(await prepared).toBeNull();
      expect(t.unavailable).toHaveLength(1);
    });

    it("plays from the first frame when asked to, and says how far in each drawing is", async () => {
      const t = setUp({ tour: POSTER_LATE, startAt: "beginning" });
      const prepared = t.player.prepare();
      await t.arrive();
      expect((await prepared)?.screen.map(rowText)).toEqual(["a", "b"]);
      await t.player.setInView(true);
      t.advance(40);
      t.advance(60);
      expect(t.drawn.slice(-2)).toEqual([[], ["0:c"]]);
      expect(t.times.slice(-2)).toEqual([40, 100]);
    });
  });
});
