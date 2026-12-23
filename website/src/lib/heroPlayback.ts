/**
 * When the hero's windows play and when they rest: the conditions of the page that decide
 * it, the clock the windows move on, and the pointer that tilts them. Each takes what it
 * watches as an argument, so the rules run under a test with none of a browser.
 */
import type { TourPlayer } from "./tourPlayer";

/** A condition of the page that comes and goes: a media query, the tab's visibility, the hero in view. */
export interface Condition {
  readonly matches: boolean;
  /** Calls `fn` whenever `matches` may have changed; returns the way to stop. */
  subscribe(fn: () => void): () => void;
}

/** A media query as a condition. */
export function fromQuery(query: MediaQueryList): Condition {
  return {
    get matches() {
      return query.matches;
    },
    subscribe(fn) {
      query.addEventListener("change", fn);
      return () => query.removeEventListener("change", fn);
    },
  };
}

/** Whether the tab shows. */
export function tabShows(doc: Document): Condition {
  return {
    get matches() {
      return !doc.hidden;
    },
    subscribe(fn) {
      doc.addEventListener("visibilitychange", fn);
      return () => doc.removeEventListener("visibilitychange", fn);
    },
  };
}

/** Whether `el` is in view, from the first time the browser reports it; false until then. */
export function inView(el: Element, threshold: number): Condition & { dispose(): void } {
  let matches = false;
  const subscribers = new Set<() => void>();
  const observer = new IntersectionObserver(([entry]) => {
    matches = entry.isIntersecting;
    for (const fn of [...subscribers]) fn();
  }, { threshold });
  observer.observe(el);
  return {
    get matches() {
      return matches;
    },
    subscribe(fn) {
      subscribers.add(fn);
      return () => subscribers.delete(fn);
    },
    dispose: () => observer.disconnect(),
  };
}

export interface PlaybackConditions {
  /** From the stage's width up. */
  wide: Condition;
  reduced: Condition;
  /** The tab shows. */
  tab: Condition;
  /** The hero is in view. */
  view: Condition;
}

/**
 * Hands the conditions to the player, which plays only while the hero is wide, in view and on
 * a tab that shows, and never by itself under reduced motion. `changed` is called after each
 * change, for whatever must be drawn again when nothing plays.
 */
export function followConditions(
  player: Pick<TourPlayer, "setShown" | "setReducedMotion" | "setTabVisible" | "setInView">,
  conditions: PlaybackConditions,
  changed: () => void,
): () => void {
  const apply = () => {
    void player.setShown(conditions.wide.matches);
    void player.setReducedMotion(conditions.reduced.matches);
    void player.setTabVisible(conditions.tab.matches);
    void player.setInView(conditions.view.matches);
    changed();
  };
  const stops = Object.values(conditions).map((condition: Condition) => condition.subscribe(apply));
  apply();
  return () => {
    for (const stop of stops) stop();
  };
}

export interface ClockHost {
  requestFrame(callback: (now: number) => void): number;
  cancelFrame(id: number): void;
  now(): number;
}

/**
 * The windows' own clock, which runs only while the recording plays, so the windows rest
 * where they are whenever it stops and carry on from there. A frame that comes late, after
 * a stall, moves it no more than a tenth of a second.
 */
export function createClock(host: ClockHost, tick: (seconds: number) => void) {
  let seconds = 0;
  let running = false;
  let last = 0;
  let request = 0;
  const loop = (now: number) => {
    seconds += Math.min(0.1, (now - last) / 1000);
    last = now;
    tick(seconds);
    request = host.requestFrame(loop);
  };
  return {
    get seconds() {
      return seconds;
    },
    get running() {
      return running;
    },
    run(on: boolean) {
      running = on;
      host.cancelFrame(request);
      if (on) {
        last = host.now();
        request = host.requestFrame(loop);
      }
    },
  };
}

/**
 * Follows the pointer over `target` for as long as motion is allowed: no listener is kept
 * while `reduced` holds, and `left` is called when one is let go, so a tilt eases back to rest.
 */
export function followPointer(
  target: EventTarget,
  reduced: Condition,
  moved: (event: PointerEvent) => void,
  left: () => void,
): () => void {
  let stop: (() => void) | null = null;
  const sync = () => {
    if (reduced.matches) {
      stop?.();
      stop = null;
      left();
    } else if (!stop) {
      target.addEventListener("pointermove", moved as EventListener);
      target.addEventListener("pointerleave", left);
      stop = () => {
        target.removeEventListener("pointermove", moved as EventListener);
        target.removeEventListener("pointerleave", left);
      };
    }
  };
  const unsubscribe = reduced.subscribe(sync);
  sync();
  return () => {
    unsubscribe();
    stop?.();
  };
}

export interface ThrottleHost {
  now(): number;
  /** Calls `fn` after `ms`; returns the way to cancel. */
  later(fn: () => void, ms: number): () => void;
}

/**
 * Draws the rows that changed at most once every `everyMs`, for a window too faint for each
 * change to be seen: the rows that change in between are kept and drawn together, from the
 * screen as it stands then, so none is left out. The first draw is at once.
 */
export function drawAtMost<Screen, Cursor>(
  everyMs: number,
  host: ThrottleHost,
  draw: (rows: Iterable<number>, screen: Screen, cursor: Cursor, at: number) => void,
) {
  const pending = new Set<number>();
  let latest: { screen: Screen; cursor: Cursor; at: number } | null = null;
  let last = -Infinity;
  let cancel: (() => void) | null = null;
  const flush = () => {
    cancel = null;
    last = host.now();
    if (!latest) return;
    const rows = [...pending];
    pending.clear();
    draw(rows, latest.screen, latest.cursor, latest.at);
  };
  return {
    draw(rows: Iterable<number>, screen: Screen, cursor: Cursor, at: number) {
      for (const row of rows) pending.add(row);
      latest = { screen, cursor, at };
      if (cancel) return;
      const wait = last + everyMs - host.now();
      if (wait <= 0) flush();
      else cancel = host.later(flush, wait);
    },
    stop() {
      cancel?.();
      cancel = null;
    },
  };
}
