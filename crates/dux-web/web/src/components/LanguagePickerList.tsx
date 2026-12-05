import { useEffect, useId, useRef, useState } from "react"
import { CheckIcon, Code2, Wand2 } from "lucide-react"

import { MatchHighlight } from "@/components/MatchHighlight"
import { EmptyState } from "@/components/ui/empty"
import { SearchField } from "@/components/ui/search-field"
import { matchLanguageChoices, type LanguageChoice } from "@/lib/editorLanguage"
import { matchCharRanges } from "@/lib/searchMatch"
import { cn } from "@/lib/utils"

// Optional chaining guards jsdom, which omits `scrollIntoView`.
function reveal(rowId: string | undefined): void {
  if (rowId === undefined) return
  document.getElementById(rowId)?.scrollIntoView?.({ block: "nearest" })
}

type RowKey = string | null
const AUTO: RowKey = null

// `reveal` is true for search/keyboard moves that should scroll into view,
// and false for pointer hover.
interface Highlight {
  row: RowKey
  reveal: boolean
}

function highlightFor(
  query: string,
  choices: readonly LanguageChoice[],
  current: string | undefined,
): Highlight | null {
  if (query.trim() !== "") {
    const best = matchLanguageChoices(choices, query)[0]
    return best === undefined ? null : { row: best.id, reveal: true }
  }
  return current !== undefined && choices.some((c) => c.id === current)
    ? { row: current, reveal: true }
    : { row: AUTO, reveal: true }
}

/** Searchable language combobox with "Auto" pinned at top (`onPick(null)` clears
 * the override). Mount inside the popup so search resets on open. */
export function LanguagePickerList({
  choices,
  current,
  onPick,
  fieldRef,
}: {
  choices: readonly LanguageChoice[]
  /** Active language override, or `undefined` for Auto. */
  current: string | undefined
  onPick: (id: string | null) => void
  /** Ref to the search input for popups that pass it as initial focus. */
  fieldRef?: React.Ref<HTMLInputElement>
}) {
  const baseId = useId()
  const listId = `${baseId}-list`
  const rowId = (key: RowKey): string =>
    key === AUTO ? `${baseId}-auto` : `${baseId}-language-${key}`

  const [search, setSearch] = useState("")
  const [highlight, setHighlight] = useState(() =>
    highlightFor("", choices, current),
  )
  const matches = matchLanguageChoices(choices, search)
  const needle = search.trim().toLowerCase()
  const rows: RowKey[] = [AUTO, ...matches.map((c) => c.id)]
  const active =
    highlight !== null && rows.includes(highlight.row) ? highlight : null
  const activeId = active === null ? undefined : rowId(active.row)

  // Re-reveal on resize to survive post-mount popup capping and soft keyboards;
  // user scroll input cancels pending reveals so manual scroll position sticks.
  const scrollerRef = useRef<HTMLDivElement | null>(null)
  const pendingReveal = useRef<string | undefined>(undefined)
  const revealing = active !== null && active.reveal
  useEffect(() => {
    pendingReveal.current = revealing ? activeId : undefined
    if (revealing) reveal(activeId)
  }, [activeId, revealing])
  useEffect(() => {
    const scroller = scrollerRef.current
    if (scroller === null) return
    const cancel = () => {
      pendingReveal.current = undefined
    }
    const events = ["wheel", "touchmove", "pointerdown"] as const
    for (const name of events) {
      scroller.addEventListener(name, cancel, { passive: true })
    }
    const observer =
      typeof ResizeObserver === "function"
        ? new ResizeObserver(() => reveal(pendingReveal.current))
        : null
    observer?.observe(scroller)
    return () => {
      for (const name of events) scroller.removeEventListener(name, cancel)
      observer?.disconnect()
    }
  }, [])

  function changeSearch(next: string): void {
    setSearch(next)
    setHighlight(highlightFor(next, choices, current))
  }

  function move(step: 1 | -1): void {
    const at = active === null ? -1 : rows.indexOf(active.row)
    const next = at === -1 ? (step === 1 ? 0 : rows.length - 1) : at + step
    if (next < 0 || next >= rows.length) return
    setHighlight({ row: rows[next], reveal: true })
  }

  // Mirrors `useSearchPick` keybindings directly: that hook has no empty-query
  // highlight and starts on row 0, whereas this list preserves `current` and skips Auto.
  function onKeyDown(event: React.KeyboardEvent<HTMLInputElement>): void {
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
    if (down || up) {
      event.preventDefault()
      move(down ? 1 : -1)
    } else if (plain && event.key === "Enter") {
      event.preventDefault()
      if (active !== null) onPick(active.row)
    }
  }

  function keepFieldFocus(event: React.PointerEvent | React.MouseEvent): void {
    if (event.target instanceof HTMLInputElement) return
    event.preventDefault()
  }

  function renderRow(
    key: RowKey,
    icon: React.ReactNode,
    label: React.ReactNode,
  ): React.ReactNode {
    const checked = key === AUTO ? current === undefined : current === key
    const selected = active !== null && active.row === key
    return (
      <div
        key={key ?? "auto"}
        id={rowId(key)}
        role="option"
        aria-selected={selected}
        aria-checked={checked}
        // "true", not mere presence: the theme's `data-selected:` variant
        // matches [data-selected=true].
        data-selected={selected}
        data-checked={checked}
        onPointerMove={() => {
          if (!selected) setHighlight({ row: key, reveal: false })
        }}
        onClick={() => onPick(key)}
        // Matches `CommandItem` row styling in `ui/command.tsx`.
        className="relative flex min-h-11 cursor-pointer items-center gap-2 rounded-sm px-2 py-1.5 text-sm outline-hidden select-none data-selected:bg-muted data-selected:text-foreground md:not-pointer-coarse:min-h-0 [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4"
      >
        {icon}
        {label}
        <CheckIcon className={cn("ml-auto", !checked && "opacity-0")} />
      </div>
    )
  }

  return (
    <div
      className="flex min-h-0 flex-col overflow-hidden rounded-xl bg-popover p-1 text-popover-foreground"
      // Prevents presses outside the input from blurring it while letting clicks fire.
      onPointerDown={keepFieldFocus}
      onMouseDown={keepFieldFocus}
    >
      <div className="p-1 pb-0">
        <SearchField
          inputRef={fieldRef}
          role="combobox"
          label="Search languages"
          placeholder="Search languages…"
          aria-expanded="true"
          aria-controls={listId}
          aria-autocomplete="list"
          aria-activedescendant={activeId}
          autoComplete="off"
          autoCorrect="off"
          spellCheck={false}
          // Deliberately focuses on phones too so typing starts immediately.
          autoFocus
          value={search}
          onChange={changeSearch}
          onKeyDown={onKeyDown}
        />
      </div>
      <div
        ref={scrollerRef}
        className="no-scrollbar min-h-0 scroll-py-1 overflow-x-hidden overflow-y-auto"
      >
        <div id={listId} role="listbox" aria-label="Languages" className="p-1">
          {renderRow(AUTO, <Wand2 />, "Auto")}
          <div aria-hidden="true" className="-mx-1 my-1 h-px bg-border" />
          {matches.map((choice) =>
            renderRow(
              choice.id,
              <Code2 />,
              <span>
                <MatchHighlight
                  text={choice.label}
                  ranges={matchCharRanges(choice.label, [needle])}
                />
              </span>,
            ),
          )}
        </div>
        {/* Always mounted, so a screen reader announces the sentence when it
            appears rather than missing a region that arrived with it. */}
        <div role="status">
          {matches.length === 0 ? (
            <EmptyState size="compact" title="No language matches that search." />
          ) : null}
        </div>
      </div>
    </div>
  )
}
