import { describe, expect, it } from "vitest";

import { loadWhenWide } from "./heroLoader";

function setUp(matches: boolean, loaded = true) {
  const listeners = new Set<() => void>();
  const wide = {
    matches,
    addEventListener: (_: string, fn: () => void) => void listeners.add(fn),
    removeEventListener: (_: string, fn: () => void) => void listeners.delete(fn),
  };
  const loads: Array<() => void> = [];
  let pageLoaded = loaded;
  let loadCalls = 0;
  loadWhenWide({
    wide: wide as never,
    pageLoaded: () => pageLoaded,
    onPageLoad: (fn) => loads.push(fn),
    load: () => void loadCalls++,
  });
  return {
    listeners: () => listeners.size,
    pageListeners: () => loads.length,
    loadCalls: () => loadCalls,
    resize(to: boolean) {
      wide.matches = to;
      for (const fn of [...listeners]) fn();
    },
    finishLoading() {
      pageLoaded = true;
      for (const fn of loads.splice(0)) fn();
    },
  };
}

describe("loading the hero's windows", () => {
  it("loads nothing on a phone, which keeps one listener, on the width, and none for the page's load", () => {
    const t = setUp(false, false);
    expect(t.loadCalls()).toBe(0);
    expect(t.listeners()).toBe(1);
    expect(t.pageListeners()).toBe(0);
  });

  it("loads them on a computer once the page has loaded, and lets go of the width", () => {
    const t = setUp(true, false);
    expect(t.loadCalls()).toBe(0);
    expect(t.pageListeners()).toBe(1);
    t.finishLoading();
    expect(t.loadCalls()).toBe(1);
    expect(t.listeners()).toBe(0);
  });

  it("loads them at once on a computer when the page has loaded already", () => {
    expect(setUp(true).loadCalls()).toBe(1);
  });

  it("loads them when a phone is resized across the width, once, however the width moves after", () => {
    const t = setUp(false);
    t.resize(true);
    expect(t.loadCalls()).toBe(1);
    t.resize(false);
    t.resize(true);
    expect(t.loadCalls()).toBe(1);
  });

  it("waits for the page's load when the width is crossed before it, and asks for it once", () => {
    const t = setUp(false, false);
    t.resize(true);
    t.resize(false);
    t.resize(true);
    expect(t.pageListeners()).toBe(1);
    expect(t.loadCalls()).toBe(0);
    t.finishLoading();
    expect(t.loadCalls()).toBe(1);
  });

  it("does not load them when the width is back below it by the time the page has loaded", () => {
    const t = setUp(false, false);
    t.resize(true);
    t.resize(false);
    t.finishLoading();
    expect(t.loadCalls()).toBe(0);
    expect(t.listeners()).toBe(1);
  });
});
