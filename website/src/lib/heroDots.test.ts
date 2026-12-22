import { describe, expect, it } from "vitest";

import { dotLight, glowAt, leavesTrail, RIPPLE, Ripples, VISIBLE_GLOW } from "./heroDots";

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
