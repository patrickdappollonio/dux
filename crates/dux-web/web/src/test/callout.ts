// What a test reads of the shared callout around a sentence: its tone and what
// a screen reader hears of it. The tone is read from the frame `Notice` paints,
// so a sentence drawn as bare coloured text has no callout and reads as null.

const FRAMES = [
  { tone: "danger", frame: "border-destructive/50" },
  { tone: "warning", frame: "border-dux-warning/40" },
] as const

export type CalloutTone = (typeof FRAMES)[number]["tone"]

export interface CalloutRead {
  tone: CalloutTone
  // "note" for a statement that is there when the dialog opens, "alert" and
  // "status" for words announced when they appear, null for none.
  role: string | null
  element: HTMLElement
}

export function calloutAround(el: Element): CalloutRead | null {
  for (let node = el.parentElement; node; node = node.parentElement) {
    const classes = (node.getAttribute("class") ?? "").split(/\s+/)
    const found = FRAMES.find(({ frame }) => classes.includes(frame))
    if (found) return { tone: found.tone, role: node.getAttribute("role"), element: node }
  }
  return null
}

/** Every callout under `root`, in document order. */
export function calloutsIn(root: Element): CalloutRead[] {
  return [...root.querySelectorAll<HTMLElement>("[class]")].flatMap((element) => {
    const classes = (element.getAttribute("class") ?? "").split(/\s+/)
    const found = FRAMES.find(({ frame }) => classes.includes(frame))
    return found ? [{ tone: found.tone, role: element.getAttribute("role"), element }] : []
  })
}
