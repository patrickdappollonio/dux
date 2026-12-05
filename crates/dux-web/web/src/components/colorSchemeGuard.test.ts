// The browser UI is dark-only, so index.css holds one set of colour values.
// A second declaration of a colour token is a colour scheme the page never
// shows: the light values that once sat in `:root` were always overridden by
// `.dark`. This guard keeps every colour value declared exactly once.
import { readFileSync } from "node:fs"

import { describe, expect, it } from "vitest"

const CSS = readFileSync(new URL("../index.css", import.meta.url), "utf8")
const COLOR_VALUE = /^(?:#|(?:rgb|hsl|oklch|oklab|lch|lab|hwb|color|color-mix|light-dark)\()/i

type Declaration = { selector: string; property: string; value: string }

function customProperties(source: string): Declaration[] {
  const out: Declaration[] = []
  const css = source.replace(/\/\*[\s\S]*?\*\//g, "")
  for (const rule of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const selector = rule[1].trim()
    for (const declaration of rule[2].split(";")) {
      const colon = declaration.indexOf(":")
      if (colon < 0) continue
      const property = declaration.slice(0, colon).trim()
      if (!property.startsWith("--")) continue
      out.push({ selector, property, value: declaration.slice(colon + 1).trim() })
    }
  }
  return out
}

describe("the dark-only colour scheme", () => {
  it("declares every colour token once, so no second scheme can hide in the stylesheet", () => {
    const seen = new Map<string, Declaration[]>()
    for (const declaration of customProperties(CSS)) {
      if (!COLOR_VALUE.test(declaration.value)) continue
      const declarations = seen.get(declaration.property) ?? []
      declarations.push(declaration)
      seen.set(declaration.property, declarations)
    }
    expect(seen.size).toBeGreaterThan(0)
    const repeated = [...seen]
      .filter(([, declarations]) => declarations.length > 1)
      .map(
        ([property, declarations]) =>
          `${property}: ${declarations.map((d) => `${d.value} in ${d.selector}`).join(", ")}`,
      )
    expect(repeated).toEqual([])
  })
})
