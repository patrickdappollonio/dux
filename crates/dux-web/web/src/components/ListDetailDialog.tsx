import {
  Fragment,
  isValidElement,
  useCallback,
  useEffect,
  useId,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
} from "react"
import type { CSSProperties, KeyboardEvent, ReactNode, Ref, RefObject } from "react"
import {
  DndContext,
  MouseSensor,
  TouchSensor,
  closestCenter,
  useSensor,
  useSensors,
} from "@dnd-kit/core"
import type { DragEndEvent } from "@dnd-kit/core"
import {
  SortableContext,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable"
import { ChevronRight, Plus, Trash2 } from "lucide-react"

import { EllipsisMenuTrigger } from "@/components/EllipsisMenuTrigger"
import { ErrorLine } from "@/components/ErrorLine"
import { listDetailDragId, useSessionState } from "@/components/listDetailState"
import { MatchHighlight } from "@/components/MatchHighlight"
import { Modal, type ModalCloseReason, type ModalLeadingAction } from "@/components/modal"
import { isTextEntry } from "@/components/modal/focus"
import { LIST_DETAIL_CONTROL_HEIGHT, SegmentedChoice } from "@/components/SegmentedChoice"
import { StaleSaveNotice } from "@/components/StaleSaveNotice"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
} from "@/components/ui/dropdown-menu"
import { EmptyState, ListLine } from "@/components/ui/empty"
import { FailedLoad } from "@/components/ui/retry-button"
import { ScrollList, scrollListMoveTarget } from "@/components/ui/scroll-list"
import { SearchField } from "@/components/ui/search-field"
import { useIsCoarsePointer } from "@/hooks/use-coarse-pointer"
import { useIsMobile } from "@/hooks/use-mobile"
import { MOUSE_DRAG_ACTIVATION, TOUCH_DRAG_ACTIVATION } from "@/lib/dragActivation"
import { rowDragTransform, SORT_MODIFIERS } from "@/lib/dragBounds"
import { renderProse, type Prose } from "@/lib/prose"
import { matchCharRanges } from "@/lib/searchMatch"
import { unsavedChangesLabel } from "@/lib/unsavedChanges"
import { cn } from "@/lib/utils"

// Each mark one unbreakable box, which an ellipsis hides whole, so a hidden
// match leaves no sliver of its colour beside the ellipsis.
const WHOLE_MARKS = "[&_mark]:inline-block"

// The row takes the focus; its ring is drawn on the entry's cell, as `FOCUS_RING`
// would draw it there, so it does not take in the menu button.
const ROW_FOCUS_RING =
  "group-focus-visible/row:border-ring group-focus-visible/row:ring-3 group-focus-visible/row:ring-ring/50"

export interface ListDetailRow {
  icon?: ReactNode
  title: string
  emptyTitle: string
  subtitle: string
  /** Shown in italic (not monospace) when `subtitle` is empty. */
  emptySubtitle?: string
  meta?: string
  modified: boolean
}

export interface ListDetailFilter<T, F extends string> {
  value: F
  label: string
  match: (item: T) => boolean
}

export interface ListDetailMenuItem {
  label: string
  icon: ReactNode
  disabled?: boolean
  /** True when picking this item opens a confirm dialog, so the closing menu
   * does not steal focus back to its trigger from the confirm's Cancel. */
  opensDialog?: boolean
  onSelect: () => void
}

export interface ListDetailMenu {
  label: string
  sheetTitle: string
  groups: readonly (readonly ListDetailMenuItem[])[]
}

/** The footer's danger action for the selected entry; absent when it cannot delete one. */
export interface ListDetailDeleteAction<T> {
  label: string
  canDelete: (item: T) => boolean
  onSelect: (item: T) => void
}

export interface ListDetailProblem<K> {
  key: K
  message: Prose
  showLabel: string
  /** Hide the bottom problem line while the entry at fault is on screen, when
   * its own fields already render inline errors. */
  hideWhenOnScreen?: boolean
}

export interface ListDetailLoadError {
  message: ReactNode
  saveDisabledReason: string
  onRetry: () => void
}

export interface ListDetailStaleNotice {
  message: ReactNode
  reloadLabel: string
  onKeepEditing: () => void
  onReload: () => void
}

export interface ListDetailEmptyState {
  icon: ReactNode
  title: ReactNode
  description: ReactNode | ((phone: boolean) => ReactNode)
  actionLabel: string
}

export interface ListDetailLoadingState {
  message: string
  saveDisabledReason: string
}

export interface ListDetailDetailContext {
  phone: boolean
  /** True while an async save or reload holds edits off. */
  disabled: boolean
  /** Attach to the primary editable field of the detail form so opening a new,
   * duplicated, or set-aside entry puts focus there. */
  primaryFocusRef: (el: HTMLElement | null) => void
  /** Id of the dialog-level validation error line, for `FormGroup`'s `describedBy`. */
  problemId: string
}

export interface ListDetailHandle<K extends string | number, F extends string = string> {
  /** Selects `key`, updates list-return focus, and focuses the detail primary
   * field; optionally switches filter or clears search to keep it visible. */
  selectAndFocus: (key: K, options?: { filter?: F; clearSearch?: boolean }) => void
  /** Chooses the neighbouring visible row after `removedKey` is deleted,
   * updates selection and list-return focus, and returns to the list on phone. */
  afterRemove: (removedKey: K) => void
  /** The list row focus should land on after a confirmed delete closes, else
   * the empty state's New button or search field, else null. */
  listFocusTarget: () => HTMLElement | null
  /** The row `⋯` or footer Delete that opened a confirm (or fallback inside the
   * dialog), for returning focus when it closes without removing the entry. */
  menuFocusTarget: () => HTMLElement | null
  /** Entry currently open in the detail pane (null on the phone's list step). */
  activeKey: () => K | null
}

export interface ListDetailDialogProps<
  T,
  K extends string | number = number,
  F extends string = string,
> {
  open: boolean
  onClose: (reason: ModalCloseReason) => void
  onClosed?: () => void
  finalFocus?: RefObject<HTMLElement | null> | (() => HTMLElement | boolean)
  /** Reseeds selection, search, filter, and phone step in place when changed
   * (e.g. after a reload) without remounting the modal. */
  session?: string
  controllerRef?: Ref<ListDetailHandle<K, F>>
  title: string
  description?: ReactNode
  phoneEditTitle: string
  /** Destination named in the phone edit step's Back button (`Back to ${phoneBackLabel}`). */
  phoneBackLabel: string
  listLabel: string
  loading?: ListDetailLoadingState | null
  loadError?: ListDetailLoadError | null
  saving?: boolean
  /** Locks list, menu, notice and detail controls without showing Save as busy (e.g. during reload). */
  busy?: boolean
  onActiveKeyChange?: (key: K | null) => void
  items: readonly T[]
  itemKey: (item: T) => K
  /** Entry to open directly on (e.g. resuming set-aside edits): focuses its
   * detail field on a computer and opens the edit step on a phone. */
  initialSelectedKey?: K | null
  /** Entry kept listed regardless of search or filter (e.g. one blocking Save). */
  pinnedKey?: K | null
  describeRow: (item: T) => ListDetailRow
  search: {
    label: string
    placeholder?: string
    match: (item: T, needle: string) => boolean
  }
  filters?: {
    label: string
    options: readonly ListDetailFilter<T, F>[]
  }
  emptyFilteredText: (state: { needle: string; filter: F | null }) => string
  emptyState?: ListDetailEmptyState
  newLabel?: string
  /** Creates an entry; returning a key (or `{ key, filter }`) clears search,
   * switches filter if given, selects the entry, and focuses its detail form. */
  onAdd?: (ctx: { filter: F | null }) => K | { key: K; filter?: F } | null | void
  /** Opt-in drag-to-reorder. When omitted, no drag context or listeners mount. */
  onReorder?: (activeKey: K, overKey: K) => void
  /** `place` is the entry's 1-based place among the rows on screen. */
  itemMenu?: (item: T, place: number) => ListDetailMenu | null
  deleteAction?: ListDetailDeleteAction<T>
  renderDetail: (item: T, ctx: ListDetailDetailContext) => ReactNode
  problem?: ListDetailProblem<K> | null
  staleNotice?: ListDetailStaleNotice | null
  extraNotice?: ReactNode
  unsavedEdits: {
    changes: number
    holder: string
    leaves: Prose
    setAside?: (activeKey: K | null) => void
  }
  onSave: (activeKey: K | null) => void
  saveDisabledReason?: string | Prose | null
  unchangedSaveReason: string
}

function normalizeNeedle(query: string): string {
  return query.trim().toLowerCase()
}

function sameReactNode(a: ReactNode, b: ReactNode): boolean {
  if (Object.is(a, b)) return true
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((item, i) => sameReactNode(item, b[i]))
  }
  if (isValidElement(a) && isValidElement(b)) {
    if (a.type !== b.type || a.key !== b.key) return false
    const aProps = a.props as Record<string, unknown>
    const bProps = b.props as Record<string, unknown>
    const aKeys = Object.keys(aProps)
    const bKeys = Object.keys(bProps)
    if (aKeys.length !== bKeys.length) return false
    return aKeys.every((key) =>
      key === "children"
        ? sameReactNode(aProps.children as ReactNode, bProps.children as ReactNode)
        : Object.is(aProps[key], bProps[key]),
    )
  }
  return false
}

function sameStaleNotice(
  a: ListDetailStaleNotice | null,
  b: ListDetailStaleNotice | null,
): boolean {
  if (a === b) return true
  if (a === null || b === null) return false
  return a.reloadLabel === b.reloadLabel && sameReactNode(a.message, b.message)
}

/** Two-pane list/detail editor on desktop and two-step cover on phone;
 * edits stay in the draft until Save commits the whole list. */
export function ListDetailDialog<
  T,
  K extends string | number = number,
  F extends string = string,
>({
  open,
  onClose,
  onClosed,
  finalFocus,
  session = "default",
  controllerRef,
  title,
  description,
  phoneEditTitle,
  phoneBackLabel,
  listLabel,
  loading = null,
  loadError = null,
  saving = false,
  busy = false,
  onActiveKeyChange,
  items,
  itemKey,
  initialSelectedKey = null,
  pinnedKey = null,
  describeRow,
  search,
  filters,
  emptyFilteredText,
  emptyState,
  newLabel = "New",
  onAdd,
  onReorder,
  itemMenu,
  deleteAction,
  renderDetail,
  problem = null,
  staleNotice = null,
  extraNotice = null,
  unsavedEdits,
  onSave,
  saveDisabledReason = null,
  unchangedSaveReason,
}: ListDetailDialogProps<T, K, F>) {
  const phone = useIsMobile()
  const coarse = useIsCoarsePointer()
  const problemId = useId()
  // Hold the last notice while closing so it survives the fade; compare by
  // content since callers construct `staleNotice` inline on each render.
  const [heldStale, setHeldStale] = useState(staleNotice)
  if (open && !sameStaleNotice(heldStale, staleNotice)) setHeldStale(staleNotice)
  const shownStale = open ? staleNotice : heldStale
  const defaultFilter: F | null = filters && filters.options.length > 0 ? filters.options[0].value : null
  // Transitioning out of `loading` or `loadError` reseeds selection and step
  // without requiring the caller to encode the phase into `session`.
  const phase = loading ? "loading" : loadError ? "error" : "loaded"
  const viewSession = `${phase}:${session}`

  const [start] = useSessionState(viewSession, () => {
    const pickedItem =
      initialSelectedKey === null
        ? undefined
        : items.find((item) => itemKey(item) === initialSelectedKey)
    const firstKey = items[0] !== undefined ? itemKey(items[0]) : null
    const selected = pickedItem !== undefined ? itemKey(pickedItem) : firstKey
    return {
      picked: pickedItem !== undefined,
      selected,
      step: pickedItem !== undefined && phone ? ("edit" as const) : ("list" as const),
    }
  })

  const [selectedKey, setSelectedKey] = useSessionState<K | null>(viewSession, () => start.selected)
  const [query, setQuery] = useSessionState(viewSession, () => "")
  const [filter, setFilter] = useSessionState<F | null>(viewSession, () => defaultFilter)
  const [step, setStep] = useSessionState<"list" | "edit">(viewSession, () => start.step)
  // Bumped to put focus in the primary field of the selected detail form.
  const [focusDetail, setFocusDetail] = useState(0)

  const detailFocusRef = useRef<HTMLElement | null>(null)
  const detailScrollRef = useRef<HTMLDivElement | null>(null)
  const actionTriggerRef = useRef<HTMLElement | null>(null)
  const deleteButtonRef = useRef<HTMLButtonElement | null>(null)
  const searchRef = useRef<HTMLInputElement | null>(null)
  const emptyNewRef = useRef<HTMLButtonElement | null>(null)
  const rowEls = useRef(new Map<K, HTMLElement>())
  // The row a press just selected, which is already where the pointer is.
  const pressed = useRef<K | null>(null)
  // The row still to be brought into view, for when it is not drawn yet.
  const owedScroll = useRef<K | null>(null)
  // Focus targets scoped to `viewSession`: a session change discards stale
  // targets before child ModalParts's layout effect calls initialFocus().
  const focusMemory = useRef<{
    session: string
    listKey: K | null
    editorPrimary: boolean
  } | null>(null)

  // State rather than a ref so the height-measuring effect re-runs once the
  // dialog portal mounts this container.
  const [listRoom, setListRoom] = useState<HTMLDivElement | null>(null)

  // Switching entries or reloading starts the desktop detail pane at the top;
  // any programmatic field focus runs in an effect after layout and scrolls in.
  useLayoutEffect(() => {
    if (detailScrollRef.current) detailScrollRef.current.scrollTop = 0
  }, [selectedKey, viewSession])

  useEffect(() => {
    if (focusDetail > 0) detailFocusRef.current?.focus()
  }, [focusDetail])

  const setPrimaryFocus = useCallback((el: HTMLElement | null) => {
    detailFocusRef.current = el
  }, [])

  const scrollOwed = useCallback((key: K | null, el: HTMLElement) => {
    if (key === null || owedScroll.current !== key) return
    owedScroll.current = null
    el.scrollIntoView?.({ block: "nearest" })
  }, [])

  // A selection made anywhere but on its own row (opening on an entry, Show
  // the entry, the arrow keys) brings the row into view.
  useEffect(() => {
    const byPress = pressed.current === selectedKey
    pressed.current = null
    owedScroll.current = byPress ? null : selectedKey
    const el = selectedKey === null ? undefined : rowEls.current.get(selectedKey)
    if (el) scrollOwed(selectedKey, el)
  }, [selectedKey, scrollOwed])

  function visibleOf(list: readonly T[], q: string, f: F | null): T[] {
    const needle = normalizeNeedle(q)
    const activeFilter =
      f === null ? null : (filters?.options.find((option) => option.value === f) ?? null)
    return list.filter((item) => {
      const key = itemKey(item)
      if (pinnedKey !== null && key === pinnedKey) return true
      return (activeFilter === null || activeFilter.match(item)) && search.match(item, needle)
    })
  }

  const needle = normalizeNeedle(query)
  const visible = visibleOf(items, query, filter)
  const listHeight = useWholeRowsHeight(listRoom, visible.length)
  const selected =
    selectedKey === null ? null : (items.find((item) => itemKey(item) === selectedKey) ?? null)
  const editing = phone && step === "edit" && selected !== null

  // Only a search or filter moves the selection off an entry it hides; an edit
  // that takes the entry out of the list leaves it selected.
  function narrow(q: string, f: F | null) {
    setQuery(q)
    setFilter(f)
    const shown = visibleOf(items, q, f)
    if (!shown.some((item) => itemKey(item) === selectedKey)) {
      setSelectedKey(shown[0] !== undefined ? itemKey(shown[0]) : null)
    }
  }

  function openEditor(key: K, focusPrimary = false) {
    focusMemory.current = { session: viewSession, listKey: key, editorPrimary: focusPrimary }
    setStep("edit")
  }

  function activate(key: K) {
    pressed.current = key
    setSelectedKey(key)
    if (phone) openEditor(key)
  }

  function handleAdd() {
    if (!onAdd) return
    const result = onAdd({ filter })
    if (result === null || result === undefined) return
    const created =
      typeof result === "object" && "key" in result ? result : { key: result, filter: undefined }
    setQuery("")
    if (created.filter !== undefined) setFilter(created.filter)
    setSelectedKey(created.key)
    if (phone) openEditor(created.key, true)
    setFocusDetail((n) => n + 1)
  }

  function showProblem(key: K) {
    if (!visible.some((item) => itemKey(item) === key)) {
      setQuery("")
      setFilter(defaultFilter)
    }
    setSelectedKey(key)
    if (phone) openEditor(key, true)
    if (!phone || editing) setFocusDetail((n) => n + 1)
  }

  function currentListFocus(): K | null {
    if (focusMemory.current?.session === viewSession) return focusMemory.current.listKey
    return start.picked ? start.selected : null
  }

  function currentEditorFocusesPrimary(): boolean {
    return focusMemory.current?.session === viewSession && focusMemory.current.editorPrimary
  }

  function listFocusRow(): HTMLElement | null {
    const key = currentListFocus()
    const row = key === null ? undefined : rowEls.current.get(key)
    return row ?? emptyNewRef.current
  }

  function listFocusTarget(): HTMLElement | null {
    return listFocusRow() ?? searchRef.current
  }

  function menuFocusTarget(): HTMLElement | null {
    const trigger = actionTriggerRef.current
    if (trigger?.isConnected) return trigger
    if (deleteButtonRef.current?.isConnected) return deleteButtonRef.current
    if (detailFocusRef.current?.isConnected) return detailFocusRef.current
    return listFocusTarget()
  }

  const activeKey = phone && step === "list" ? null : selectedKey
  const activeKeyChangeRef = useRef(onActiveKeyChange)
  useEffect(() => {
    activeKeyChangeRef.current = onActiveKeyChange
  })
  useEffect(() => {
    activeKeyChangeRef.current?.(activeKey)
  }, [activeKey])

  useImperativeHandle(controllerRef, () => ({
    selectAndFocus(key: K, options?: { filter?: F; clearSearch?: boolean }) {
      if (options?.clearSearch) setQuery("")
      if (options?.filter !== undefined) setFilter(options.filter)
      setSelectedKey(key)
      if (phone) openEditor(key, true)
      else focusMemory.current = { session: viewSession, listKey: key, editorPrimary: false }
      setFocusDetail((n) => n + 1)
    },
    afterRemove(removedKey: K) {
      const at = visible.findIndex((item) => itemKey(item) === removedKey)
      const rest = visible.filter((item) => itemKey(item) !== removedKey)
      const next = rest[Math.min(Math.max(at, 0), rest.length - 1)]
      const nextKey = next === undefined ? null : itemKey(next)
      if (selectedKey === removedKey) setSelectedKey(nextKey)
      focusMemory.current = { session: viewSession, listKey: nextKey, editorPrimary: false }
      if (phone) setStep("list")
    },
    listFocusTarget,
    menuFocusTarget,
    activeKey: () => activeKey,
  }))

  // Place focus back inside the dialog after an in-step reload or a dismissed
  // notice unmounts its button, when ModalParts did not step.
  const modalStep = loading
    ? "loading"
    : loadError
      ? "error"
      : phone
        ? editing
          ? "edit"
          : "list"
        : "ready"
  const hasAlertNotice = Boolean(shownStale) || Boolean(extraNotice)
  const focusPlacedFor = useRef<{ session: string; modalStep: string; hadNotice: boolean }>({
    session: viewSession,
    modalStep,
    hadNotice: hasAlertNotice,
  })
  useLayoutEffect(() => {
    const prev = focusPlacedFor.current
    focusPlacedFor.current = { session: viewSession, modalStep, hadNotice: hasAlertNotice }
    if (!open || prev.modalStep !== modalStep) return
    const sessionChanged = prev.session !== viewSession
    const noticeClosed = prev.hadNotice && !hasAlertNotice
    if (!sessionChanged && !noticeClosed) return
    const active = document.activeElement
    if (
      active instanceof HTMLElement &&
      active.closest("[data-stale-save], [data-list-detail-notice]")
    ) {
      return
    }
    const popup =
      (
        searchRef.current ??
        detailFocusRef.current ??
        emptyNewRef.current ??
        actionTriggerRef.current ??
        deleteButtonRef.current
      )?.closest<HTMLElement>('[data-slot="dialog-content"]') ?? null
    if (!sessionChanged && active instanceof HTMLElement && popup?.contains(active)) {
      return
    }
    let target: HTMLElement | null
    if (sessionChanged) {
      if (!phone) {
        target = start.picked
          ? detailFocusRef.current
          : (emptyNewRef.current ?? searchRef.current)
      } else if (step === "edit") {
        target = detailFocusRef.current ?? popup
      } else {
        target = listFocusRow() ?? searchRef.current
      }
    } else {
      target =
        !phone || editing
          ? (detailFocusRef.current ?? searchRef.current ?? emptyNewRef.current)
          : (listFocusRow() ?? searchRef.current)
    }
    if (coarse && target !== null && isTextEntry(target)) {
      target = popup
    }
    ;(target ?? popup)?.focus({ preventScroll: true })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, viewSession, modalStep, hasAlertNotice, coarse])

  // What takes focus when the modal opens or changes step; null leaves it to
  // the modal, which on a computer picks the search field.
  function initialFocus(): HTMLElement | null {
    // A refused save's notice put focus on its Keep editing as it mounted:
    // reloading throws the edits away, so the focus stays there.
    const active = document.activeElement
    if (
      active instanceof HTMLElement &&
      active.closest("[data-stale-save], [data-list-detail-notice]")
    ) {
      return active
    }
    if (!phone) return start.picked ? detailFocusRef.current : emptyNewRef.current
    if (step === "edit") return currentEditorFocusesPrimary() ? detailFocusRef.current : null
    return listFocusRow() ?? searchRef.current
  }

  const changes = unsavedEdits.changes
  const locked = saving || busy
  const emptyText = emptyFilteredText({ needle, filter })
  const showEmptyPage = items.length === 0 && emptyState !== undefined

  const editor = selected !== null ? (
    <DetailPane
      key={String(itemKey(selected))}
      item={selected}
      renderDetail={renderDetail}
      phone={phone}
      disabled={locked}
      primaryFocusRef={setPrimaryFocus}
      problemId={problemId}
    />
  ) : (
    <div className="m-auto">
      <EmptyState size="compact" title={emptyText} />
    </div>
  )

  const list = (
    <EntryList
      items={visible}
      itemKey={itemKey}
      describeRow={describeRow}
      needle={needle}
      selectedKey={selectedKey}
      phone={phone}
      disabled={locked}
      listLabel={listLabel}
      emptyText={emptyText}
      rowEls={rowEls}
      itemMenu={itemMenu}
      onActionTrigger={(el) => {
        if (el !== null) actionTriggerRef.current = el
      }}
      onRowDrawn={scrollOwed}
      onHighlight={setSelectedKey}
      onActivate={activate}
      onReorder={onReorder}
    />
  )

  const listHead = (
    <>
      <div className="flex items-center gap-2">
        <SearchField
          inputRef={searchRef}
          value={query}
          disabled={locked}
          onChange={(value) => narrow(value, filter)}
          label={search.label}
          placeholder={search.placeholder}
        />
        {onAdd ? (
          <Button
            variant="outline"
            disabled={locked}
            className={cn("shrink-0", LIST_DETAIL_CONTROL_HEIGHT)}
            onClick={handleAdd}
          >
            <Plus />
            {newLabel}
          </Button>
        ) : null}
      </div>
      {filters && filters.options.length > 1 && filter !== null ? (
        <SegmentedChoice
          field={{ "aria-label": filters.label }}
          value={filter}
          disabled={locked}
          options={filters.options.map((option) => ({
            value: option.value,
            label: (
              <>
                {option.label}
                <span className="tabular-nums">{items.filter(option.match).length}</span>
              </>
            ),
          }))}
          onChange={(next) => narrow(query, next)}
          width="full"
        />
      ) : null}
    </>
  )

  const empty = emptyState ? (
    <EmptyState
      size="page"
      icon={emptyState.icon}
      title={emptyState.title}
      description={
        typeof emptyState.description === "function"
          ? emptyState.description(phone)
          : emptyState.description
      }
      actions={
        onAdd ? (
          <Button
            ref={emptyNewRef}
            disabled={locked}
            className="max-md:min-h-10 pointer-coarse:min-h-10"
            onClick={handleAdd}
          >
            <Plus />
            {emptyState.actionLabel}
          </Button>
        ) : undefined
      }
    />
  ) : null

  const problemOnScreen =
    problem !== null && problem.key === selectedKey && (!phone || editing)
  const showProblemBlock =
    problem !== null && items.length > 0 && !(problem.hideWhenOnScreen === true && problemOnScreen)
  const hasNotices = Boolean(shownStale) || Boolean(extraNotice) || showProblemBlock
  const notices = hasNotices ? (
    <div className="flex shrink-0 flex-col gap-2">
      {shownStale ? (
        <fieldset disabled={locked} className="m-0 min-w-0 border-0 p-0">
          <StaleSaveNotice
            message={shownStale.message}
            reloadLabel={shownStale.reloadLabel}
            onKeepEditing={() => {
              if (!locked) shownStale.onKeepEditing()
            }}
            onReload={() => {
              if (!locked) shownStale.onReload()
            }}
          />
        </fieldset>
      ) : null}
      {extraNotice ? (
        <fieldset
          disabled={locked}
          data-list-detail-notice=""
          className="m-0 min-w-0 border-0 p-0"
        >
          {extraNotice}
        </fieldset>
      ) : null}
      {showProblemBlock ? (
        <div className="flex items-center gap-3">
          <div className="min-w-0 flex-1">
            {/* Silent live region because validation updates on every keystroke. */}
            <ErrorLine announce="silent" size="xs" id={problemId}>
              {renderProse(problem.message)}
            </ErrorLine>
          </div>
          {problemOnScreen ? null : (
            <Button
              variant="link"
              disabled={locked}
              className="h-auto shrink-0 p-0 text-xs max-md:min-h-10 pointer-coarse:min-h-10"
              onClick={() => showProblem(problem.key)}
            >
              {problem.showLabel}
            </Button>
          )}
        </div>
      ) : null}
    </div>
  ) : null

  const saveHint = loading
    ? loading.saveDisabledReason
    : (saveDisabledReason ?? (changes === 0 ? unchangedSaveReason : null))
  const quiet = items.length === 0 && changes === 0

  const deleteItem =
    deleteAction !== undefined &&
    activeKey !== null &&
    selected !== null &&
    deleteAction.canDelete(selected)
      ? selected
      : null
  const deleteFooterActions: readonly ModalLeadingAction[] | undefined =
    deleteAction !== undefined && deleteItem !== null
      ? [
          {
            label: deleteAction.label,
            tone: "destructive",
            icon: Trash2,
            disabled: locked,
            onSelect: () => {
              actionTriggerRef.current = deleteButtonRef.current
              deleteAction.onSelect(deleteItem)
            },
          },
        ]
      : undefined
  const desktopFooterNote = (
    <span aria-live="polite">{changes > 0 ? unsavedChangesLabel(changes) : null}</span>
  )

  const common = {
    kind: "form",
    open,
    busy: saving,
    onClosed,
    onClose,
    beforeClose: (reason: ModalCloseReason) => {
      if (reason !== "back" || !editing) return "close"
      setStep("list")
      return "stay"
    },
    unsavedEdits: {
      changes,
      holder: unsavedEdits.holder,
      leaves: unsavedEdits.leaves,
      setAside: unsavedEdits.setAside
        ? () => unsavedEdits.setAside!(activeKey)
        : undefined,
    },
    size: "w880",
    height: "h640",
    initialFocus,
    finalFocus,
    cancelLabel: quiet ? "Close" : "Cancel",
    submit: {
      label: phone && changes > 0 ? `Save ${changes} ${changes === 1 ? "change" : "changes"}` : "Save",
      tone: "primary",
      busy: saving,
      onSelect: () => onSave(activeKey),
      disabledReason: saveHint,
    },
  } as const

  if (loading) {
    return (
      <Modal {...common} title={title} step="loading">
        <ListLine muted>{loading.message}</ListLine>
      </Modal>
    )
  }

  if (loadError) {
    return (
      <Modal
        {...common}
        title={title}
        step="error"
        cancelLabel="Close"
        submit={{
          label: "Save",
          tone: "primary",
          onSelect: () => onSave(activeKey),
          disabledReason: loadError.saveDisabledReason,
        }}
      >
        <FailedLoad layout="list" message={loadError.message} onRetry={loadError.onRetry} />
      </Modal>
    )
  }

  if (phone) {
    return (
      <Modal
        {...common}
        title={editing ? phoneEditTitle : title}
        step={editing ? "edit" : "list"}
        back={editing ? { label: phoneBackLabel, onSelect: () => setStep("list") } : undefined}
        toolbar={
          editing || showEmptyPage ? undefined : (
            <div className="flex flex-col gap-2">{listHead}</div>
          )
        }
        footerLeading={deleteFooterActions}
        footerLeadingRef={deleteButtonRef}
        footerNote={notices ?? undefined}
      >
        {editing ? (
          editor
        ) : showEmptyPage ? (
          empty
        ) : (
          <ScrollList scroll="enclosing">{list}</ScrollList>
        )}
      </Modal>
    )
  }

  return (
    <Modal
      {...common}
      title={title}
      description={description}
      step="ready"
      footerLeading={deleteFooterActions}
      footerLeadingRef={deleteButtonRef}
      footerNote={desktopFooterNote}
    >
      {showEmptyPage ? (
        <div className="flex min-h-0 flex-1 flex-col">{empty}</div>
      ) : (
        <div className="grid min-h-0 flex-1 grid-cols-[18rem_minmax(0,1fr)] gap-4">
          <div className="flex min-h-0 flex-col gap-2">
            {listHead}
            <div ref={setListRoom} className="flex min-h-0 flex-1 flex-col">
              <ScrollList scroll="own" height={{ px: listHeight }} scrollbar="gutter" reveal="flush">
                {list}
              </ScrollList>
            </div>
          </div>
          <div
            ref={detailScrollRef}
            data-slot="list-detail-pane"
            className="flex min-h-0 flex-col overflow-y-auto rounded-lg border p-4"
          >
            {editor}
          </div>
        </div>
      )}
      {notices}
    </Modal>
  )
}

// The computer's list box height: as many whole rows as the room holds, so at
// rest no row is cut in half; undefined until a row is drawn to measure.
function useWholeRowsHeight(
  el: HTMLElement | null,
  rowCount: number,
): number | undefined {
  const [height, setHeight] = useState<number | undefined>(undefined)
  useEffect(() => {
    if (el === null || typeof ResizeObserver === "undefined") return
    const measure = () => {
      const row = el.querySelector<HTMLElement>('[role="row"]')
      const list = row?.closest<HTMLElement>('[role="treegrid"]')
      if (!row || !list) {
        setHeight(undefined)
        return
      }
      const gap = parseFloat(getComputedStyle(list).rowGap) || 0
      const pitch = row.offsetHeight + gap
      if (pitch <= 0) return
      const rows = Math.max(1, Math.floor((el.clientHeight + gap) / pitch))
      setHeight(rows * pitch - gap)
    }
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(el)
    return () => observer.disconnect()
  }, [el, rowCount])
  return height
}

interface EntryListProps<T, K extends string | number> {
  items: readonly T[]
  itemKey: (item: T) => K
  describeRow: (item: T) => ListDetailRow
  needle: string
  selectedKey: K | null
  phone: boolean
  disabled: boolean
  listLabel: string
  emptyText: string
  rowEls: RefObject<Map<K, HTMLElement>>
  itemMenu?: (item: T, place: number) => ListDetailMenu | null
  onActionTrigger: (el: HTMLElement | null) => void
  onRowDrawn: (key: K, el: HTMLElement) => void
  onHighlight: (key: K) => void
  onActivate: (key: K) => void
  onReorder?: (activeKey: K, overKey: K) => void
}

// The list is a tree grid of flat rows: a row takes focus as a listbox option
// would, and its menu button is a cell of it, one arrow key away.
function EntryList<T, K extends string | number>(props: EntryListProps<T, K>) {
  const { items, itemKey, selectedKey, disabled, rowEls, onHighlight, emptyText, onReorder } = props
  // The menu button that holds the list's Tab stop, for as long as the
  // selection it was focused under lasts.
  const [menuStop, setMenuStop] = useState<{ key: K; selected: K | null } | null>(null)
  const triggerEls = useRef(new Map<K, HTMLElement>())
  if (items.length === 0) {
    return <EmptyState size="compact" title={emptyText} />
  }

  function moveTo(index: number) {
    if (disabled) return
    const target = items[index]
    if (target === undefined) return
    const key = itemKey(target)
    onHighlight(key)
    rowEls.current.get(key)?.focus()
  }

  const menus = placedMenus(
    items.map((item, index) => rowMenu(props.itemMenu?.(item, index + 1) ?? null)),
  )
  const tabStop = items.some((item) => itemKey(item) === selectedKey)
    ? selectedKey
    : itemKey(items[0])
  const stopOnMenu =
    !disabled &&
    menuStop !== null &&
    menuStop.selected === selectedKey &&
    items.some((item, index) => itemKey(item) === menuStop.key && menus[index] !== null)
      ? menuStop.key
      : null

  const rows = items.map((item, index): EntryRowProps & { key: K } => {
    const key = itemKey(item)
    return {
      key,
      row: props.describeRow(item),
      needle: props.needle,
      selected: key === selectedKey,
      tabbable: stopOnMenu === null && key === tabStop,
      menuTabbable: stopOnMenu === key,
      phone: props.phone,
      disabled,
      menu: menus[index],
      onActionTrigger: props.onActionTrigger,
      rowRef: (el) => {
        if (el) {
          rowEls.current.set(key, el)
          props.onRowDrawn(key, el)
        } else rowEls.current.delete(key)
      },
      triggerRef: (el) => {
        if (el) triggerEls.current.set(key, el)
        else triggerEls.current.delete(key)
      },
      onActivate: () => props.onActivate(key),
      onRowFocus: () => setMenuStop(null),
      onRowKeyDown: (event) => {
        if (event.key === "ArrowRight") {
          const trigger = triggerEls.current.get(key)
          if (disabled || trigger === undefined) return
          event.preventDefault()
          trigger.focus()
          return
        }
        const target = scrollListMoveTarget(event.key, index, items.length)
        if (target !== null) {
          event.preventDefault()
          moveTo(target)
          return
        }
        if (!disabled && props.phone && (event.key === "Enter" || event.key === " ")) {
          event.preventDefault()
          props.onActivate(key)
        }
      },
      onTriggerFocus: () => setMenuStop({ key, selected: selectedKey }),
      onTriggerKeyDown: (event) => {
        if (event.key !== "ArrowLeft") return
        event.preventDefault()
        moveTo(index)
      },
    }
  })

  const grid = (
    <div role="treegrid" aria-label={props.listLabel} className="flex flex-col gap-0.5">
      {rows.map(({ key, ...row }) =>
        onReorder ? (
          <SortableEntryRow key={String(key)} dragId={listDetailDragId(key)} {...row} />
        ) : (
          <EntryRowView key={String(key)} {...row} />
        ),
      )}
    </div>
  )
  return onReorder ? (
    <SortableEntryList items={items} itemKey={itemKey} disabled={disabled} onReorder={onReorder}>
      {grid}
    </SortableEntryList>
  ) : (
    grid
  )
}

// Menu buttons that would share a name, as entries named alike do, are told
// apart by their row's place on screen.
function placedMenus(menus: (ListDetailMenu | null)[]): (ListDetailMenu | null)[] {
  const uses = new Map<string, number>()
  for (const menu of menus) {
    if (menu !== null) uses.set(menu.label, (uses.get(menu.label) ?? 0) + 1)
  }
  return menus.map((menu, index) =>
    menu !== null && (uses.get(menu.label) ?? 0) > 1
      ? { ...menu, label: `${menu.label}, row ${index + 1}` }
      : menu,
  )
}

function rowMenu(menu: ListDetailMenu | null): ListDetailMenu | null {
  if (menu === null) return null
  const groups = menu.groups.filter((group) => group.length > 0)
  return groups.length === 0 ? null : { ...menu, groups }
}

function SortableEntryList<T, K extends string | number>({
  items,
  itemKey,
  disabled,
  onReorder,
  children,
}: {
  items: readonly T[]
  itemKey: (item: T) => K
  disabled: boolean
  onReorder: (activeKey: K, overKey: K) => void
  children: ReactNode
}) {
  const sensors = useSensors(
    useSensor(MouseSensor, { activationConstraint: MOUSE_DRAG_ACTIVATION }),
    useSensor(TouchSensor, { activationConstraint: TOUCH_DRAG_ACTIVATION }),
  )

  function handleDragEnd(event: DragEndEvent) {
    if (disabled || !event.over) return
    const activeId = String(event.active.id)
    const overId = String(event.over.id)
    const activeItem = items.find((item) => listDetailDragId(itemKey(item)) === activeId)
    const overItem = items.find((item) => listDetailDragId(itemKey(item)) === overId)
    if (activeItem === undefined || overItem === undefined) return
    onReorder(itemKey(activeItem), itemKey(overItem))
  }

  return (
    <DndContext
      sensors={sensors}
      modifiers={SORT_MODIFIERS}
      collisionDetection={closestCenter}
      onDragEnd={handleDragEnd}
    >
      <SortableContext
        items={items.map((item) => listDetailDragId(itemKey(item)))}
        strategy={verticalListSortingStrategy}
      >
        {children}
      </SortableContext>
    </DndContext>
  )
}

interface EntryRowProps {
  row: ListDetailRow
  needle: string
  selected: boolean
  tabbable: boolean
  menuTabbable: boolean
  phone: boolean
  disabled: boolean
  menu: ListDetailMenu | null
  onActionTrigger: (el: HTMLElement | null) => void
  rowRef: (el: HTMLElement | null) => void
  triggerRef: (el: HTMLButtonElement | null) => void
  onActivate: () => void
  onRowFocus: () => void
  onRowKeyDown: (event: KeyboardEvent<HTMLDivElement>) => void
  onTriggerFocus: () => void
  onTriggerKeyDown: (event: KeyboardEvent<HTMLElement>) => void
}

function SortableEntryRow({
  dragId,
  disabled,
  ...rest
}: EntryRowProps & { dragId: string }) {
  // The sortable's own attributes are left off: they would make the row a
  // button and describe a keyboard drag this list does not offer.
  const { listeners, setNodeRef, transform, transition, isDragging } = useSortable({
    id: dragId,
    disabled,
  })
  const style: CSSProperties = {
    // A vertical list: the drag is locked to the Y axis (see AgentFlatRow).
    transform: rowDragTransform(transform),
    transition,
  }
  return (
    <EntryRowView
      {...rest}
      disabled={disabled}
      rowNodeRef={setNodeRef}
      style={style}
      dragListeners={listeners}
      dragging={isDragging}
    />
  )
}

function EntryRowView({
  row,
  needle,
  selected,
  tabbable,
  menuTabbable,
  phone,
  disabled,
  menu,
  onActionTrigger,
  rowNodeRef,
  rowRef,
  triggerRef,
  onActivate,
  onRowFocus,
  onRowKeyDown,
  onTriggerFocus,
  onTriggerKeyDown,
  style,
  dragListeners,
  dragging = false,
}: EntryRowProps & {
  rowNodeRef?: (el: HTMLElement | null) => void
  style?: CSSProperties
  dragListeners?: Record<string, unknown>
  dragging?: boolean
}) {
  const needles = needle === "" ? [] : [needle]
  const showEmptySubtitle = row.subtitle.trim() === "" && row.emptySubtitle !== undefined
  const nameId = useId()

  return (
    <div
      ref={(el) => {
        rowNodeRef?.(el)
        rowRef(el)
      }}
      style={style}
      role="row"
      aria-labelledby={nameId}
      aria-selected={selected}
      aria-disabled={disabled || undefined}
      tabIndex={tabbable && !disabled ? 0 : -1}
      onFocus={(event) => {
        if (event.target === event.currentTarget) onRowFocus()
      }}
      onKeyDown={(event) => {
        if (event.target === event.currentTarget) onRowKeyDown(event)
      }}
      className={cn(
        "group/row flex items-center gap-1 rounded-md pr-1 outline-none hover:bg-muted/60",
        selected && "bg-muted hover:bg-muted",
        disabled && "pointer-events-none opacity-60",
        dragging && "relative z-10 bg-muted opacity-80 shadow-lg",
      )}
    >
      <div
        id={nameId}
        {...(disabled ? undefined : dragListeners)}
        role="gridcell"
        onClick={disabled ? undefined : onActivate}
        className={cn(
          "flex min-w-0 flex-1 cursor-default touch-manipulation items-center gap-2 rounded-md border border-transparent px-2 py-1.5",
          phone ? "min-h-14" : "min-h-12",
          ROW_FOCUS_RING,
        )}
      >
        {row.icon !== undefined &&
        row.icon !== null &&
        typeof row.icon !== "boolean" &&
        row.icon !== "" ? (
          <span
            aria-hidden
            className="flex shrink-0 items-center justify-center text-muted-foreground [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4"
          >
            {row.icon}
          </span>
        ) : null}
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <div className="flex min-w-0 items-center gap-1.5">
            {row.modified ? (
              <>
                <span aria-hidden className="size-1.5 shrink-0 rounded-full bg-primary" />
                <span className="sr-only">Unsaved changes:</span>
              </>
            ) : null}
            {row.title.trim() === "" ? (
              <span className="truncate font-medium text-muted-foreground italic">
                {row.emptyTitle}
              </span>
            ) : (
              <span className={cn("truncate font-medium", WHOLE_MARKS)}>
                <MatchHighlight text={row.title} ranges={matchCharRanges(row.title, needles)} />
              </span>
            )}
          </div>
          {showEmptySubtitle ? (
            <span className="truncate text-xs text-muted-foreground italic">
              {row.emptySubtitle}
            </span>
          ) : (
            <span className={cn("truncate font-mono text-xs text-muted-foreground", WHOLE_MARKS)}>
              <MatchHighlight text={row.subtitle} ranges={matchCharRanges(row.subtitle, needles)} />
            </span>
          )}
        </div>
        {row.meta ? (
          <span className="shrink-0 text-xs text-muted-foreground">{row.meta}</span>
        ) : null}
        {phone ? (
          <ChevronRight aria-hidden className="size-4 shrink-0 text-muted-foreground" />
        ) : null}
      </div>
      <div role="gridcell" className="flex shrink-0">
        {menu !== null ? (
          <EntryActionsMenu
            menu={menu}
            phone={phone}
            disabled={disabled}
            tabbable={menuTabbable}
            triggerRef={triggerRef}
            onFocus={onTriggerFocus}
            onKeyDown={onTriggerKeyDown}
            onActionTrigger={onActionTrigger}
          />
        ) : null}
      </div>
    </div>
  )
}

function DetailPane<T>({
  item,
  renderDetail,
  phone,
  disabled,
  primaryFocusRef,
  problemId,
}: {
  item: T
  renderDetail: (item: T, ctx: ListDetailDetailContext) => ReactNode
  phone: boolean
  disabled: boolean
  primaryFocusRef: (el: HTMLElement | null) => void
  problemId: string
}) {
  return renderDetail(item, { phone, disabled, primaryFocusRef, problemId })
}

function EntryActionsMenu({
  menu,
  phone,
  disabled = false,
  tabbable,
  triggerRef,
  onFocus,
  onKeyDown,
  onActionTrigger,
}: {
  menu: ListDetailMenu
  phone: boolean
  disabled?: boolean
  tabbable: boolean
  triggerRef: (el: HTMLButtonElement | null) => void
  onFocus: () => void
  onKeyDown: (event: KeyboardEvent<HTMLElement>) => void
  onActionTrigger: (el: HTMLElement | null) => void
}) {
  const trigger = useRef<HTMLButtonElement | null>(null)
  // An item that opens a confirm closes this menu at the same time; handing
  // focus back to the trigger then would take it from the confirm's Cancel.
  const confirming = useRef(false)
  return (
    <DropdownMenu>
      <EllipsisMenuTrigger
        ref={(el: HTMLButtonElement | null) => {
          trigger.current = el
          triggerRef(el)
        }}
        placement="row"
        disabled={disabled}
        tabIndex={tabbable ? 0 : -1}
        aria-label={menu.label}
        onFocus={onFocus}
        onKeyDown={onKeyDown}
      />
      <DropdownMenuContent
        align="end"
        finalFocus={() => {
          const keep = confirming.current
          confirming.current = false
          return !keep
        }}
      >
        {phone ? (
          <DropdownMenuGroup>
            <DropdownMenuLabel>{menu.sheetTitle}</DropdownMenuLabel>
          </DropdownMenuGroup>
        ) : null}
        {menu.groups.map((group, groupIndex) => (
          <Fragment key={groupIndex}>
            {groupIndex > 0 ? <DropdownMenuSeparator /> : null}
            {group.map((entry) => (
              <DropdownMenuItem
                key={entry.label}
                disabled={entry.disabled}
                onClick={() => {
                  if (entry.opensDialog) {
                    confirming.current = true
                    onActionTrigger(trigger.current)
                    trigger.current?.focus({ preventScroll: true })
                  }
                  entry.onSelect()
                }}
              >
                {entry.icon}
                {entry.label}
              </DropdownMenuItem>
            ))}
          </Fragment>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}
