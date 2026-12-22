import { describe, expect, it } from "vitest";

import { installTotal } from "./stats";

describe("the install total on the hero's button", () => {
  it("adds both counts and rounds the sum as the counters do", () => {
    expect(installTotal(579, 1480)).toBe("2.1k");
    expect(installTotal(12, 30)).toBe("42");
    expect(installTotal(400_000, 700_000)).toBe("1.1M");
  });

  it("shows nothing when either count did not arrive, rather than an undercount", () => {
    expect(installTotal(null, 1480)).toBeNull();
    expect(installTotal(579, null)).toBeNull();
    expect(installTotal(null, null)).toBeNull();
  });

  it("shows nothing rather than a zero", () => {
    expect(installTotal(0, 0)).toBeNull();
  });
});
