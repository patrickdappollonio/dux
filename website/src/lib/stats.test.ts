import { describe, expect, it } from "vitest";

import { formatCount, installTotal } from "./stats";

describe("a download count", () => {
  it("shows every digit, with a thousands separator, below 50,000", () => {
    expect(formatCount(999)).toEqual({ shown: "999", spoken: "999" });
    expect(formatCount(1_000)).toEqual({ shown: "1,000", spoken: "1,000" });
    expect(formatCount(49_999)).toEqual({ shown: "49,999", spoken: "49,999" });
  });

  it("is shortened with one decimal from 50,000 up, and spoken in full", () => {
    expect(formatCount(52_340)).toEqual({ shown: "52.3k", spoken: "52,340" });
    expect(formatCount(52_351).shown).toBe("52.4k");
    expect(formatCount(100_900).shown).toBe("100.9k");
  });

  it("drops a decimal that is a zero", () => {
    expect(formatCount(50_000)).toEqual({ shown: "50k", spoken: "50,000" });
    expect(formatCount(50_049)).toEqual({ shown: "50k", spoken: "50,049" });
    expect(formatCount(100_000).shown).toBe("100k");
    expect(formatCount(1_000_000)).toEqual({ shown: "1M", spoken: "1,000,000" });
    expect(formatCount(2_040_000).shown).toBe("2M");
  });

  it("moves to millions where the thousands would round to a thousand", () => {
    expect(formatCount(999_949).shown).toBe("999.9k");
    expect(formatCount(999_950)).toEqual({ shown: "1M", spoken: "999,950" });
    expect(formatCount(1_249_999).shown).toBe("1.2M");
  });
});

describe("the install total on the hero's button", () => {
  it("adds both counts and writes the sum as the counters do", () => {
    expect(installTotal(579, 1480)?.shown).toBe("2,059");
    expect(installTotal(400_000, 700_000)?.shown).toBe("1.1M");
    expect(installTotal(400_000, 600_000)?.shown).toBe("1M");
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
