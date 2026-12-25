import * as React from "react"

/** Keyboard navigation (Arrows, Ctrl-n/j/p/k, Enter) over filtered `items`,
 * tracking the active row by key across reorders and resetting on query change.
 * @param items Visible, pickable rows in display order.
 * @returns `fieldProps` for the input, `rowId(key)` for row `id`s, and `activeKey`/`shownKey`.
 */
export function useSearchPick<T>({
  query,
  items,
  keyOf,
  onPick,
  pinnedKey = null,
}: {
  query: string
  items: readonly T[]
  keyOf: (item: T) => string
  onPick: (item: T) => void
  /** The row the keyboard starts on while the query is empty, where no row is
   * otherwise active; an arrow key or a typed query takes over from it, and a
   * new pin takes over from an arrow key. */
  pinnedKey?: string | null
}) {
  const baseId = React.useId()
  const [fieldFocused, setFieldFocused] = React.useState(false)
  // `key` pins the user-chosen row (null = first); `scroll` increments only on
  // moves and query changes so background list updates do not scroll the view.
  const [nav, setNav] = React.useState<{
    query: string
    key: string | null
    scroll: number
    pinned: string | null
  }>({ query, key: null, scroll: 0, pinned: pinnedKey })
  if (nav.query !== query || nav.pinned !== pinnedKey) {
    setNav({ query, key: null, scroll: nav.scroll + 1, pinned: pinnedKey })
  }
  const wanted = nav.key ?? (query.trim() === "" ? pinnedKey : null)
  const found =
    wanted === null ? -1 : items.findIndex((item) => keyOf(item) === wanted)
  const live = items.length > 0 && (query.trim() !== "" || found >= 0)
  // Clear a vanished key so its later return cannot steal the highlight back.
  if (nav.key !== null && found < 0 && nav.query === query) {
    setNav({ ...nav, key: null })
  }
  const index = live ? Math.max(found, 0) : -1
  const active = index >= 0 ? items[index]! : null
  const activeKey = active === null ? null : keyOf(active)

  const rowId = React.useCallback(
    (key: string) => `${baseId}-${encodeURIComponent(key)}`,
    [baseId],
  )

  const activeKeyRef = React.useRef(activeKey)
  React.useEffect(() => {
    activeKeyRef.current = activeKey
  })
  React.useEffect(() => {
    const key = activeKeyRef.current
    if (key === null) return
    document.getElementById(rowId(key))?.scrollIntoView?.({ block: "nearest" })
  }, [nav.scroll, rowId, pinnedKey])

  function move(by: 1 | -1) {
    const next = items[Math.max(0, Math.min(index + by, items.length - 1))]!
    setNav({ query, key: keyOf(next), scroll: nav.scroll + 1, pinned: pinnedKey })
  }

  function onKeyDown(event: React.KeyboardEvent<HTMLInputElement>) {
    if (active === null) return
    // 229 is the browser keyCode for keys consumed by an active IME composition.
    if (event.nativeEvent.isComposing || event.keyCode === 229) return
    const chord =
      event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey
    const plain =
      !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey
    const down =
      (plain && event.key === "ArrowDown") ||
      (chord && (event.key === "n" || event.key === "j"))
    const up =
      (plain && event.key === "ArrowUp") ||
      (chord && (event.key === "p" || event.key === "k"))
    let handled = true
    if (down) {
      move(1)
    } else if (up) {
      move(-1)
    } else if (plain && event.key === "Enter") {
      onPick(active)
    } else {
      handled = false
    }
    // The arrows would otherwise move the caret to either end of the text.
    if (handled) event.preventDefault()
  }

  return {
    activeKey,
    /** `activeKey` only while the input is focused (when Enter will pick it). */
    shownKey: fieldFocused ? activeKey : null,
    rowId,
    fieldProps: {
      onKeyDown,
      onFocus: () => setFieldFocused(true),
      onBlur: () => setFieldFocused(false),
      "aria-activedescendant": activeKey === null ? undefined : rowId(activeKey),
    },
  }
}
