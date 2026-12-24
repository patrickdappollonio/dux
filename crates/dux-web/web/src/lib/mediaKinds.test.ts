import { describe, expect, it } from "vitest"

import { mediaKindForPath } from "./mediaKinds"

describe("mediaKindForPath", () => {
  it("names every video and audio kind the player promises", () => {
    for (const p of ["a.mp4", "a.m4v", "a.webm", "a.mov", "a.ogv"]) {
      expect(mediaKindForPath(`media/${p}`), p).toBe("video")
    }
    for (const p of ["a.mp3", "a.wav", "a.ogg", "a.oga", "a.m4a", "a.aac", "a.flac", "a.opus", "a.weba"]) {
      expect(mediaKindForPath(`media/${p}`), p).toBe("audio")
    }
  })

  it("is not fooled by case, dotfiles or a folder named like a file", () => {
    expect(mediaKindForPath("Clip.MP4")).toBe("video")
    expect(mediaKindForPath(".mp4")).toBe(null)
    expect(mediaKindForPath("v.mp4/notes.txt")).toBe(null)
    expect(mediaKindForPath("logo.png")).toBe(null)
  })
})
