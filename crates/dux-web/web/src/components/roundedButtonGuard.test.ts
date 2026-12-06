import { readFileSync } from "node:fs"
import { relative } from "node:path"
import { fileURLToPath } from "node:url"
import { describe, expect, it } from "vitest"

import { sourceFilesUnder, withoutComments } from "@/test/sourceFiles"

// A button is never fully rounded, except the floating button set: the theater
// pill and the phone's flap. This guard reads every source file under `src`
// (tests excluded) and fails on a fully rounded shape (`rounded-full`,
// `rounded-4xl`, an arbitrary radius of a thousand pixels or more, of
// `calc(infinity…)` or of 50% or more, or both radii of a side pair such as
// `rounded-l-full rounded-r-full` in one class string) that sits
//
// - in the opening tag of a pressable element (`button`, `a`, or a component
//   named for a button, toggle, trigger or switch), or
// - outside any element, as a shared class string a control may use.
//
// A fully rounded `span`, `div` or other element is a dot, a bar or a scroll
// thumb, and is left alone. Each allowed occurrence is
// matched by its file and its text, one entry to one occurrence. It reads text,
// not the program: a radius set in a stylesheet or built at runtime is not seen.

const root = fileURLToPath(new URL("../", import.meta.url))

// Both of a side pair fully rounded, read within one class string.
const pair = (a: string, b: string) => String.raw`rounded-${a}-full(?![\w-])(?=[^"'\x60\n]*\brounded-${b}-full(?![\w-]))`
const ROUND = new RegExp(
  [
    String.raw`rounded-(?:full|4xl)(?![\w-])`,
    String.raw`rounded(?:-[a-z]{1,2})?-\[(?:9{3,}px|[1-9]\d{3,}px|calc\(infinity[^\]]*\)|(?:[5-9]\d|[1-9]\d{2,})(?:\.\d+)?%)\]`,
    ...[["l", "r"], ["r", "l"], ["t", "b"], ["b", "t"], ["s", "e"], ["e", "s"]].map(([a, b]) => pair(a, b)),
  ].join("|"),
  "g",
)
const PRESSABLE = /^(?:button|a|[\w.]*(?:Button|Toggle|Trigger|Switch)\w*(?:\.Root)?)$/

/** Where the opening tag that starts at `from` ends, or -1 when it never does. */
function tagEnd(source: string, from: number): number {
  let depth = 0
  for (let i = from; i < source.length; i++) {
    const c = source[i]
    if (c === '"' || c === "'" || c === "`") {
      const close = source.indexOf(c, i + 1)
      if (close < 0) return -1
      i = close
    } else if (c === "{") depth++
    else if (c === "}") depth--
    else if (c === ">" && depth === 0) return i
  }
  return -1
}

/** The name of the innermost opening tag that holds `at`, or null when none does. */
function enclosingTag(source: string, at: number): string | null {
  for (let from = source.lastIndexOf("<", at); from >= 0 && at - from < 4000; from = from > 0 ? source.lastIndexOf("<", from - 1) : -1) {
    const opens = /[A-Za-z]/.test(source[from + 1] ?? "") && !/[\w$)\]]/.test(source[from - 1] ?? "")
    if (opens && tagEnd(source, from) > at) return /^[\w.]+/.exec(source.slice(from + 1))![0]
  }
  return null
}

interface Found {
  file: string
  tag: string | null
  text: string
}

function findRoundButtons(files: Record<string, string>): Found[] {
  const out: Found[] = []
  for (const [file, raw] of Object.entries(files)) {
    const source = withoutComments(raw)
    for (const match of source.matchAll(ROUND)) {
      const tag = enclosingTag(source, match.index)
      if (tag !== null && !PRESSABLE.test(tag)) continue
      const start = source.lastIndexOf("\n", match.index) + 1
      const end = source.indexOf("\n", match.index)
      out.push({ file, tag, text: source.slice(start, end < 0 ? undefined : end).trim() })
    }
  }
  return out
}

interface Allowed {
  file: string
  text: string
  reason: string
}
const ALLOWED: Allowed[] = [
  {
    file: "components/PaneActionCluster.tsx",
    text: 'const CLUSTER_BUTTON = "size-10 shrink-0 rounded-full"',
    reason: "the floating button set: the phone flap's and the theater pill's bare circles",
  },
  {
    file: "components/PaneActionCluster.tsx",
    text: 'className="h-10 w-auto shrink-0 gap-1.5 rounded-full px-3"',
    reason: "the floating button set: the changed-files count in the flap and the pill",
  },
  {
    file: "components/PaneActionCluster.tsx",
    text: 'toTerminals ? "h-10 w-auto shrink-0 gap-1.5 rounded-full px-3" : CLUSTER_BUTTON',
    reason: "the floating button set: the agent and terminals switch in the flap and the pill",
  },
  {
    file: "components/MacroPopover.tsx",
    text: 'className="size-10 shrink-0 rounded-full"',
    reason: "the floating button set: the macro button inside the flap and the pill",
  },
  {
    file: "components/ellipsisPlacements.ts",
    text: 'floating: "size-10 shrink-0 rounded-full"',
    reason: "the floating button set: the menu button inside the flap and the pill",
  },
  {
    file: "components/theaterPillBox.ts",
    text: '"absolute z-30 flex items-center gap-0.5 rounded-full border p-1"',
    reason: "the floating button set: the theater pill's own surface",
  },
  {
    file: "components/TheaterPill.tsx",
    text: '"dux-pill-grip h-10 w-[18px] shrink-0 cursor-grab',
    reason: "the floating button set: the theater pill's drag handle",
  },
  {
    file: "components/ui/switch.tsx",
    text: "inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full",
    reason: "a switch's track, not a button: its round ends are how an on/off switch reads",
  },
  {
    file: "components/ui/badge.tsx",
    text: "rounded-4xl",
    reason: "a label, not a control: the class string is shared and no button uses it",
  },
  {
    file: "components/ui/actionButtonTypeContract.tsx",
    text: 'className="rounded-full" />',
    reason: "a type contract: the line must fail to compile, because the icon group takes no class, and is never rendered",
  },
]

// Match each occurrence to one entry; what is left over on either side is wrong.
function unmatched(found: Found[], allowed: Allowed[]) {
  const free = [...allowed]
  const unexplained: string[] = []
  for (const hit of found) {
    const at = free.findIndex((a) => a.file === hit.file && hit.text.includes(a.text))
    if (at === -1) unexplained.push(`${hit.file}: ${hit.tag === null ? "outside an element" : `<${hit.tag}>`}: ${hit.text}`)
    else free.splice(at, 1)
  }
  return { unexplained, stale: free.map((a) => `${a.file}: ${a.text}`) }
}

describe("guard: a button is never fully rounded outside the floating button set", () => {
  it("has no fully rounded pressable control unless that occurrence is allowed", () => {
    const files = Object.fromEntries(
      sourceFilesUnder(root).map((p) => [relative(root, p), readFileSync(p, "utf8")]),
    )
    const { unexplained, stale } = unmatched(findRoundButtons(files), ALLOWED)
    expect(unexplained, "give the button a squared shape, or allow this occurrence with its reason").toEqual([])
    expect(stale, "an allowed occurrence is gone: remove its entry").toEqual([])
  })

  it("fails on a button given a fully rounded shape", () => {
    const seen = (source: string) => findRoundButtons({ "components/X.tsx": source }).length
    expect(seen('<Button size="icon" className="size-9 rounded-full">x</Button>')).toBe(1)
    expect(seen('<ActionButton purpose="quiet" className={cn("px-2", open && "rounded-4xl")}>x</ActionButton>')).toBe(1)
    expect(seen('<button type="button" onClick={go} className="rounded-[9999px] px-2" />')).toBe(1)
    expect(seen('<a href={url} className="rounded-full">x</a>')).toBe(1)
    expect(seen('<IconButtonGroup actions={actions} className="rounded-full" />')).toBe(1)
    expect(seen('<Button icon={<Dot className="rounded-full" />} className="rounded-full" />')).toBe(1)
    expect(seen('const PRESS = "px-2 rounded-full"')).toBe(1)
    expect(seen('<Button className="rounded-[calc(infinity*1px)]">x</Button>')).toBe(1)
    expect(seen('<Button className="rounded-[50%]">x</Button>')).toBe(1)
    expect(seen('<button type="button" className="rounded-l-full rounded-r-full px-2" />')).toBe(1)
    expect(seen('<button type="button" className="rounded-t-full px-2 rounded-b-full" />')).toBe(1)
    expect(seen('<SwitchPrimitive.Root className="h-5 w-9 rounded-full" />')).toBe(1)
  })

  it("leaves a single rounded side and a smaller percentage alone", () => {
    const seen = (source: string) => findRoundButtons({ "components/X.tsx": source }).length
    expect(seen('<Button className="rounded-l-full">x</Button>')).toBe(0)
    expect(seen('<Button className="rounded-[25%]">x</Button>')).toBe(0)
    expect(seen('<SwitchPrimitive.Thumb className="size-4 rounded-full" />')).toBe(0)
  })

  it("ignores a fully rounded dot or bar, a squared button, a comment, and a name that only starts like the class", () => {
    const seen = (source: string) => findRoundButtons({ "components/X.tsx": source }).length
    expect(seen('<span className="size-2 rounded-full bg-primary" />')).toBe(0)
    expect(seen('<div className={cn("h-1.5 flex-1", "rounded-full")} />')).toBe(0)
    expect(seen('<Button icon={<Dot className="rounded-full" />} className="rounded-lg">x</Button>')).toBe(0)
    expect(seen('<Button className="rounded-lg">x</Button>')).toBe(0)
    expect(seen("// a button is never rounded-full\nconst x = 1")).toBe(0)
    expect(seen('<Button className="rounded-fullish">x</Button>')).toBe(0)
    expect(seen('<Button className="rounded-[12px]">x</Button>')).toBe(0)
  })

  it("holds one allowed entry to one occurrence", () => {
    const entry = { file: "components/X.tsx", text: "rounded-full", reason: "x" }
    const hit = { file: "components/X.tsx", tag: "Button", text: '<Button className="rounded-full">' }
    expect(unmatched([hit, hit], [entry]).unexplained).toHaveLength(1)
    expect(unmatched([hit], [entry, entry]).stale).toHaveLength(1)
  })
})
