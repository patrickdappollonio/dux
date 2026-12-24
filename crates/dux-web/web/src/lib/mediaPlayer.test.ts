import { describe, expect, it } from "vitest"

import {
  fractionAtPointer,
  formatMediaTime,
  loadedFraction,
  playerKeyAction,
  seekTarget,
  statusAfter,
  stepVolume,
  type PlayerStatus,
} from "./mediaPlayer"

describe("formatMediaTime", () => {
  it("writes minutes and seconds, and hours only when the length has them", () => {
    expect(formatMediaTime(0, 59)).toBe("0:00")
    expect(formatMediaTime(65.9, 200)).toBe("1:05")
    expect(formatMediaTime(3723, 4000)).toBe("1:02:03")
    // The current time takes the length's shape, so the two line up.
    expect(formatMediaTime(65, 4000)).toBe("0:01:05")
  })

  it("writes an unknown time as dashes", () => {
    expect(formatMediaTime(NaN, 10)).toBe("--:--")
    expect(formatMediaTime(Infinity, Infinity)).toBe("--:--")
    expect(formatMediaTime(12, NaN)).toBe("0:12")
  })
})

describe("the scrubber's arithmetic", () => {
  it("turns a pointer into a fraction of the track, held inside it", () => {
    expect(fractionAtPointer(150, { left: 100, width: 200 })).toBe(0.25)
    expect(fractionAtPointer(50, { left: 100, width: 200 })).toBe(0)
    expect(fractionAtPointer(400, { left: 100, width: 200 })).toBe(1)
    expect(fractionAtPointer(150, { left: 100, width: 0 })).toBe(0)
  })

  it("shows as loaded the end of the stretch the playhead is in", () => {
    const ranges = [
      { start: 0, end: 20 },
      { start: 50, end: 80 },
    ]
    expect(loadedFraction(ranges, 10, 100)).toBe(0.2)
    expect(loadedFraction(ranges, 60, 100)).toBe(0.8)
    // A jump past what has loaded shows nothing loaded ahead of it.
    expect(loadedFraction(ranges, 30, 100)).toBe(0)
    expect(loadedFraction(ranges, 10, NaN)).toBe(0)
  })

  it("steps the playhead without leaving the file", () => {
    expect(seekTarget(10, 5, 100)).toBe(15)
    expect(seekTarget(2, -5, 100)).toBe(0)
    expect(seekTarget(98, 5, 100)).toBe(100)
    expect(seekTarget(10, 5, NaN)).toBe(10)
  })

  it("steps the volume between silent and full", () => {
    expect(stepVolume(0.5, 0.1)).toBe(0.6)
    expect(stepVolume(0.95, 0.1)).toBe(1)
    expect(stepVolume(0.05, -0.1)).toBe(0)
  })
})

describe("the player's keys", () => {
  it("plays and pauses, steps and changes the volume", () => {
    expect(playerKeyAction(" ")).toEqual({ kind: "toggle" })
    expect(playerKeyAction("ArrowLeft")).toEqual({ kind: "seek", by: -5 })
    expect(playerKeyAction("ArrowRight")).toEqual({ kind: "seek", by: 5 })
    expect(playerKeyAction("ArrowUp")).toEqual({ kind: "volume", by: 0.1 })
    expect(playerKeyAction("ArrowDown")).toEqual({ kind: "volume", by: -0.1 })
    expect(playerKeyAction("Enter")).toBe(null)
    expect(playerKeyAction("k")).toBe(null)
  })
})

describe("statusAfter", () => {
  const playing = { paused: false, ended: false }
  const paused = { paused: true, ended: false }
  const atEnd = { paused: true, ended: true }

  it("loads until the browser knows the file, then waits paused: it never starts by itself", () => {
    let s: PlayerStatus = statusAfter("loading", "loadstart", paused)
    expect(s).toBe("loading")
    // Asked for the metadata only, a browser need not say it can play until Play.
    s = statusAfter(s, "loadedmetadata", paused)
    expect(s).toBe("paused")
    expect(statusAfter("paused", "canplay", paused)).toBe("paused")
  })

  it("waits paused when the browser holds off loading until Play, as a phone does", () => {
    expect(statusAfter("loading", "suspend", paused)).toBe("paused")
    expect(statusAfter("playing", "suspend", playing)).toBe("playing")
  })

  it("plays, buffers when data runs short, and plays again", () => {
    let s = statusAfter("paused", "playing", playing)
    expect(s).toBe("playing")
    s = statusAfter(s, "waiting", playing)
    expect(s).toBe("buffering")
    s = statusAfter(s, "canplay", playing)
    expect(s).toBe("playing")
    s = statusAfter(s, "pause", paused)
    expect(s).toBe("paused")
  })

  it("ends on the last frame, and a seek back leaves it paused", () => {
    // The browser pauses, then says it ended.
    let s = statusAfter("playing", "pause", atEnd)
    expect(s).toBe("ended")
    s = statusAfter(s, "ended", atEnd)
    expect(s).toBe("ended")
    s = statusAfter(s, "seeked", paused)
    expect(s).toBe("paused")
    expect(statusAfter("ended", "playing", playing)).toBe("playing")
  })

  it("fails on an error and stays failed until the file loads again", () => {
    let s = statusAfter("loading", "error", paused)
    expect(s).toBe("failed")
    s = statusAfter(s, "canplay", paused)
    expect(s).toBe("failed")
    s = statusAfter(s, "loadstart", paused)
    expect(s).toBe("loading")
  })
})
