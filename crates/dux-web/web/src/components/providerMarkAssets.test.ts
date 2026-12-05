import { describe, expect, it } from "vitest"

import lobehubLicence from "@/assets/provider-marks/LICENSE-lobehub-icons.txt?raw"
import notice from "@/assets/provider-marks/NOTICE.md?raw"
import { PROVIDER_MARK_BODIES, PROVIDER_MARK_SOURCES } from "@/components/providerMarkAssets"
import { PROVIDER_MARK_PROGRAMS, type ProviderMark } from "@/lib/providerMark"

const marks = Object.keys(PROVIDER_MARK_PROGRAMS) as ProviderMark[]

// A fill or stroke that pins a colour instead of taking the surrounding text's.
function ownColours(raw: string): string[] {
  return [...raw.matchAll(/\s(?:fill|stroke)="([^"]*)"/g)]
    .map((match) => match[1]!)
    .filter((value) => value !== "currentColor" && value !== "none")
}

// Every mark is one plain, final SVG copied from the reviewed set: a 24x24
// viewBox, one transformed group that paints in currentColor, and nothing with
// its own colour, style, class, id, image or gradient. The files are the source
// of truth: the component renders the body of the copied file, not a retyped
// copy of its path data.
describe("provider mark files", () => {
  it("has exactly one file for each reviewed mark", () => {
    expect(marks).toHaveLength(18)
    expect(Object.keys(PROVIDER_MARK_SOURCES).sort()).toEqual([...marks].sort())
  })

  it("keeps every file a plain currentColor drawing on the same 24x24 viewBox", () => {
    for (const mark of marks) {
      const raw = PROVIDER_MARK_SOURCES[mark]
      expect(raw, mark).toMatch(
        /^<svg xmlns="http:\/\/www\.w3\.org\/2000\/svg" viewBox="0 0 24 24">/,
      )
      expect(raw.trimEnd().endsWith("</svg>"), mark).toBe(true)
      expect(raw, mark).toContain('fill="currentColor"')
      expect(ownColours(raw), mark).toEqual([])
      expect(raw, mark).toContain("<g transform=")
      expect(raw.match(/<path d="/g)?.length ?? 0, mark).toBeGreaterThan(0)
      for (const forbidden of [
        "<image",
        "<linearGradient",
        "<radialGradient",
        "<pattern",
        "<style",
        /\sclass=/,
        /\sid=/,
      ]) {
        if (typeof forbidden === "string") {
          expect(raw, mark).not.toContain(forbidden)
        } else {
          expect(raw, mark).not.toMatch(forbidden)
        }
      }
    }
  })

  it("names the robot's real package and carries the LobeHub MIT licence", () => {
    expect(notice).toContain("lucide-react")
    expect(notice).not.toContain("lucide-static")
    expect(notice).toContain("LICENSE-lobehub-icons.txt")
    expect(lobehubLicence).toContain("MIT License")
    expect(lobehubLicence).toContain("Copyright (c) 2023 LobeHub")
  })

  it("catches a file that pins a fill or stroke colour of its own", () => {
    expect(
      ownColours('<svg><path fill="#ffffff" stroke="rgb(0 0 0)" /></svg>'),
    ).toEqual(["#ffffff", "rgb(0 0 0)"])
    expect(
      ownColours('<svg><g fill="currentColor"><path stroke="none" /></g></svg>'),
    ).toEqual([])
  })

  it("renders the copied file's body unchanged", () => {
    for (const mark of marks) {
      const raw = PROVIDER_MARK_SOURCES[mark]
      const body = PROVIDER_MARK_BODIES[mark]
      expect(raw, mark).toContain(body)
      expect(body, mark).not.toContain("<svg")
      expect(body, mark).not.toContain("</svg>")
      expect(body.startsWith("<g "), mark).toBe(true)
      expect(body.endsWith("</g>"), mark).toBe(true)
    }
  })
})
