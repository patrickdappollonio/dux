import { afterEach, describe, expect, it, vi } from "vitest";

import { dotLight, glowAt, leavesTrail, mountHeroDots, RIPPLE, Ripples, VISIBLE_GLOW } from "./heroDots";

const ringFrom = (x: number, y: number, bornSec: number, amp = RIPPLE.glideAmp) => [{ x, y, bornSec, amp }];

describe("a ring of light through the hero's dots", () => {
  it("lights the dots on its front and leaves those it has passed dark again", () => {
    const ring = ringFrom(0, 0, 0);
    const front = 1 * RIPPLE.speedPxPerSec;
    expect(glowAt(ring, front, 0, 1)).toBeGreaterThan(0.2);
    expect(glowAt(ring, 0, 0, 1)).toBeLessThan(VISIBLE_GLOW);
    expect(glowAt(ring, front + 200, 0, 1)).toBeLessThan(VISIBLE_GLOW);
  });

  it("fades as it ages and is gone at the end of its life", () => {
    const ring = ringFrom(0, 0, 0);
    const onFront = (sec: number) => glowAt(ring, sec * RIPPLE.speedPxPerSec, 0, sec);
    expect(onFront(0.5)).toBeGreaterThan(onFront(1.5));
    expect(onFront(1.5)).toBeGreaterThan(onFront(2.8));
    expect(onFront(RIPPLE.lifeSec)).toBe(0);
  });

  it("never lights a dot past the brightest level, however many rings overlap there", () => {
    const rings = Array.from({ length: RIPPLE.slots }, () => ringFrom(0, 0, 0, RIPPLE.pressAmp)[0]);
    expect(glowAt(rings, 0, 0, 0)).toBe(RIPPLE.maxGlow);
  });
});

describe("the rings a pointer leaves", () => {
  it("leaves one ring per stretch of motion, however many moves arrive in it", () => {
    const ripples = new Ripples();
    expect(ripples.glide(10, 10, 1000)).toBe(true);
    expect(ripples.glide(20, 10, 1050)).toBe(false);
    expect(ripples.glide(30, 10, 1000 + RIPPLE.throttleMs)).toBe(true);
    expect(ripples.alive(1.2)).toHaveLength(2);
  });

  it("keeps the newest rings when more arrive than are kept at once", () => {
    const ripples = new Ripples();
    for (let i = 0; i <= RIPPLE.slots; i++) ripples.press(i, 0, 0);
    const xs = ripples.alive(0.1).map((ring) => ring.x);
    expect(xs).toHaveLength(RIPPLE.slots);
    expect(xs).not.toContain(0);
    expect(xs).toContain(RIPPLE.slots);
  });

  it("has none alive once the last ring has run its life, so nothing is drawn", () => {
    const ripples = new Ripples();
    ripples.press(0, 0, 5);
    expect(ripples.alive(5 + RIPPLE.lifeSec - 0.01)).toHaveLength(1);
    expect(ripples.alive(5 + RIPPLE.lifeSec)).toHaveLength(0);
  });

  it("comes only from a mouse that hovers, and never under reduced motion", () => {
    expect(leavesTrail("mouse", false, true)).toBe(true);
    expect(leavesTrail("mouse", true, true)).toBe(false);
    expect(leavesTrail("mouse", false, false)).toBe(false);
    expect(leavesTrail("touch", false, true)).toBe(false);
    expect(leavesTrail("pen", false, true)).toBe(false);
  });
});

describe("a lit dot", () => {
  it("is the accent where a ring is faint and nearly white at a ring's crest", () => {
    const [r, g, b] = dotLight(0.4, 0);
    expect(r).toBeLessThan(10);
    expect(b).toBeGreaterThan(g);
    const crest = dotLight(RIPPLE.maxGlow, 0);
    expect(crest[0]).toBeGreaterThan(150);
  });

  it("adds no light with no glow, and none far from its centre", () => {
    expect(dotLight(0, 0)).toEqual([0, 0, 0]);
    expect(dotLight(1, 9)).toEqual([0, 0, 0]);
  });
});

describe("mounting the dots", () => {
  // The browser pieces the dots make or listen to, counted: what a mount leaves behind is what it costs.
  function browser(reducedMotion: boolean) {
    const made = { canvases: 0, resizeObservers: 0, intersectionObservers: 0, documentListeners: 0 };
    const queries = new Map<string, { matches: boolean; listeners: Set<() => void> }>();
    const query = (text: string) => {
      if (!queries.has(text)) {
        queries.set(text, { matches: text.includes("reduce") ? reducedMotion : true, listeners: new Set() });
      }
      const q = queries.get(text)!;
      return {
        get matches() {
          return q.matches;
        },
        addEventListener: (_: string, fn: () => void) => void q.listeners.add(fn),
        removeEventListener: (_: string, fn: () => void) => void q.listeners.delete(fn),
      };
    };
    const ctx = { clearRect() {}, drawImage() {}, createImageData: (w: number, h: number) => ({ data: new Uint8ClampedArray(w * h * 4) }), putImageData() {} };
    vi.stubGlobal("document", {
      hidden: false,
      createElement: () => {
        made.canvases++;
        return { getContext: () => ctx, remove() {}, width: 0, height: 0 };
      },
      addEventListener: () => void made.documentListeners++,
      removeEventListener() {},
    });
    vi.stubGlobal("window", { devicePixelRatio: 1 });
    vi.stubGlobal("matchMedia", query);
    vi.stubGlobal("requestAnimationFrame", () => 1);
    vi.stubGlobal("cancelAnimationFrame", () => {});
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor() {
          made.resizeObservers++;
        }
        observe() {}
        disconnect() {}
      },
    );
    vi.stubGlobal(
      "IntersectionObserver",
      class {
        constructor() {
          made.intersectionObservers++;
        }
        observe() {}
        disconnect() {}
      },
    );
    const heroListeners: string[] = [];
    const layer = { appendChild() {}, clientWidth: 100, clientHeight: 100, getBoundingClientRect: () => ({ left: 0, top: 0, width: 100, height: 100 }) };
    const hero = {
      querySelector: () => layer,
      addEventListener: (type: string) => void heroListeners.push(type),
      removeEventListener() {},
    };
    return { made, heroListeners, hero: hero as never, desktop: query("(min-width: 1024px)") as never };
  }

  afterEach(() => vi.unstubAllGlobals());

  it("makes no canvas, no observer and no listener on the hero or the page under reduced motion", () => {
    const b = browser(true);
    mountHeroDots(b.hero, b.desktop);
    expect(b.made).toEqual({ canvases: 0, resizeObservers: 0, intersectionObservers: 0, documentListeners: 0 });
    expect(b.heroListeners).toEqual([]);
  });

  it("makes the canvas, both observers and the pointer listeners when motion is allowed", () => {
    const b = browser(false);
    mountHeroDots(b.hero, b.desktop);
    expect(b.made.canvases).toBeGreaterThan(0);
    expect(b.made.resizeObservers).toBe(1);
    expect(b.made.intersectionObservers).toBe(1);
    expect(b.heroListeners.sort()).toEqual(["pointerdown", "pointermove"]);
  });
});
