import { useRef, useState } from "react"
import type { ReactNode } from "react"
import { ArrowUpToLine, Copy, SquareSlash, Trash2 } from "lucide-react"

import {
  ListDetailDialog,
  type ListDetailFilter,
  type ListDetailHandle,
} from "@/components/ListDetailDialog"
import { useSessionState } from "@/components/listDetailState"
import { Modal, useModalLifetime } from "@/components/modal"
import { LIST_DETAIL_CONTROL_HEIGHT, SegmentedChoice } from "@/components/SegmentedChoice"
import {
  addItem,
  changeCount,
  draftToEdit,
  draftToMacros,
  duplicateItem,
  isModified,
  matchesFilter,
  matchesSearch,
  moveItem,
  moveToTop,
  nextKey,
  removeItem,
  seedDraft,
  updateItem,
  type DraftMacro,
  type MacroFilter,
} from "@/components/macrosDraft"
import { FormGroup } from "@/components/ui/form-group"
import { InlineCode } from "@/components/ui/inline-code"
import { Input } from "@/components/ui/input"
import { Textarea } from "@/components/ui/textarea"
import {
  MACRO_SURFACE_OPTIONS,
  macroTextPreview,
  savedMacrosEdit,
  validateMacros,
} from "@/lib/macros"
import { chip, type Prose } from "@/lib/prose"
import {
  closeMacrosDialog,
  dismissMacrosConflict,
  macrosDialogReturnFocus,
  reloadMacrosDraft,
  saveMacros,
  setAsideMacrosDraft,
  useDux,
} from "@/lib/store"
import type { MacroSurface } from "@/lib/types"

const SURFACE_LABEL: Record<MacroSurface, string> = {
  agent: "Agent",
  terminal: "Terminal",
  both: "Both",
}

const FILTERS: readonly ListDetailFilter<DraftMacro, MacroFilter>[] = [
  { value: "all", label: "All", match: (item) => matchesFilter(item.surface, "all") },
  { value: "agent", label: "Agent", match: (item) => matchesFilter(item.surface, "agent") },
  { value: "terminal", label: "Terminal", match: (item) => matchesFilter(item.surface, "terminal") },
]

const DESCRIPTION = "Text you send to an agent or a terminal from its Macros… button."

// The macro editor: list and editor side by side on a computer; on a phone the
// list, and the editor as a second step of the same cover. Nothing is written
// until Save sends the whole list.
export function MacrosDialog() {
  const { macrosDialogOpen } = useDux()
  const life = useModalLifetime(macrosDialogOpen)
  return life.mounted ? (
    <MacrosEditor key={life.epoch} open={macrosDialogOpen} onClosed={life.onClosed} />
  ) : null
}

function MacrosEditor({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const state = useDux()
  const { bootstrap, macrosDraft, macrosConflict } = state
  const loading = bootstrap === null
  // One editing session for the local draft: an opening, or a reload inside
  // one, once the macros have loaded.
  const draftSession = `${loading ? "loading" : "loaded"}:${state.macrosDraftEpoch}`
  // Read once per session. The dots and the change count compare against the
  // list its edits were made against, and Save sends that list's version.
  const [start] = useSessionState(draftSession, () => {
    const edit =
      macrosDraft ??
      savedMacrosEdit(bootstrap?.macros ?? [], bootstrap?.macros_version ?? null)
    const items = seedDraft(edit)
    const picked = edit.selected === null ? undefined : items[edit.selected]
    return {
      baseline: edit.baseline,
      version: edit.version,
      items,
      initialSelectedKey: picked?.key ?? null,
    }
  })
  const { baseline, version } = start
  const [items, setItems] = useSessionState<DraftMacro[]>(draftSession, () => start.items)
  const [deleteKey, setDeleteKey] = useSessionState<number | null>(draftSession, () => null)
  // The macros added here that the user has typed into: one not typed into
  // yet is not called nameless before anything was asked of it.
  const [touched, setTouched] = useSessionState<ReadonlySet<number>>(draftSession, () => new Set())
  const controller = useRef<ListDetailHandle<number, MacroFilter>>(null)
  // Set by a confirmed delete, for the confirm's close to read.
  const deleted = useRef(false)

  const changes = changeCount(items, baseline)
  const problem = validateMacros(draftToMacros(items))
  const shownProblem = visibleProblem(items, touched)
  // The macro Save's hint is about stays listed whatever the search or the
  // filter, so the hint never speaks of a macro nobody can find.
  const blockingKey = problem === null ? null : items[problem.index].key

  function currentEdit(activeKey: number | null) {
    return draftToEdit(items, baseline, version, activeKey)
  }

  function edit(key: number, patch: Partial<Pick<DraftMacro, "name" | "text" | "surface">>) {
    setItems(updateItem(items, key, patch))
    if (!touched.has(key)) setTouched(new Set(touched).add(key))
  }

  function duplicate(key: number) {
    const copy = nextKey(items)
    setItems(duplicateItem(items, key))
    controller.current?.selectAndFocus(copy)
  }

  function confirmDelete() {
    if (deleteKey === null) return
    setItems(removeItem(items, deleteKey))
    controller.current?.afterRemove(deleteKey)
    deleted.current = true
    setDeleteKey(null)
  }

  const deleting = items.find((item) => item.key === deleteKey) ?? null

  return (
    <>
      <ListDetailDialog<DraftMacro, number, MacroFilter>
        open={open}
        onClosed={onClosed}
        // Back with edits has set them aside, which closed the dialog already.
        onClose={(reason) => {
          if (reason !== "back" || changes === 0) closeMacrosDialog()
        }}
        // Where the opener asked, else where the modal chooses.
        finalFocus={() => macrosDialogReturnFocus() ?? true}
        session={String(state.macrosDraftEpoch)}
        controllerRef={controller}
        title="Macros"
        description={DESCRIPTION}
        phoneEditTitle="Edit macro"
        phoneBackLabel="all macros"
        listLabel="Macros"
        loading={
          loading
            ? {
                message: "Loading the macros…",
                saveDisabledReason: "The macros are still loading.",
              }
            : null
        }
        items={items}
        itemKey={(item) => item.key}
        initialSelectedKey={start.initialSelectedKey}
        pinnedKey={blockingKey}
        describeRow={(item) => ({
          title: item.name,
          emptyTitle: "Untitled macro",
          subtitle: macroTextPreview(item.text),
          meta: SURFACE_LABEL[item.surface],
          modified: isModified(item, baseline),
        })}
        search={{
          label: "Search macros",
          match: matchesSearch,
        }}
        filters={{
          label: "Show macros for",
          options: FILTERS,
        }}
        emptyFilteredText={({ needle, filter }) => emptyListText(needle, filter ?? "all")}
        emptyState={{
          icon: <SquareSlash />,
          title: "No macros yet",
          description: (phone) => (
            <>
              A macro is text you send with one {phone ? "tap" : "click"}, such as a
              review request you type ten times a day, or a test command for a
              terminal.
            </>
          ),
          actionLabel: "New macro",
        }}
        onAdd={({ filter }) => {
          const surface = filter === "terminal" ? "terminal" : "agent"
          const key = nextKey(items)
          setItems(addItem(items, surface))
          return key
        }}
        onReorder={(active, over) => setItems(moveItem(items, active, over))}
        itemMenu={(item) => {
          const name = item.name.trim() === "" ? "this macro" : item.name
          return {
            label: `Actions for ${name}`,
            sheetTitle: item.name.trim() === "" ? "Untitled macro" : item.name,
            groups: [
              [
                {
                  label: "Duplicate",
                  icon: <Copy />,
                  onSelect: () => duplicate(item.key),
                },
                {
                  label: "Move to top",
                  icon: <ArrowUpToLine />,
                  disabled: items[0]?.key === item.key,
                  onSelect: () => setItems(moveToTop(items, item.key)),
                },
              ],
              [
                {
                  label: "Delete…",
                  icon: <Trash2 />,
                  opensDialog: true,
                  onSelect: () => setDeleteKey(item.key),
                },
              ],
            ],
          }
        }}
        renderDetail={(item, { phone, menu, primaryFocusRef, problemId }) => (
          <MacroFields
            macro={item}
            problemField={shownProblem?.key === item.key ? shownProblem.field : null}
            problemId={problemId}
            phone={phone}
            nameRef={primaryFocusRef}
            menu={menu}
            onChange={(patch) => edit(item.key, patch)}
          />
        )}
        problem={
          shownProblem
            ? {
                key: shownProblem.key,
                message: shownProblem.message,
                showLabel: "Show the macro",
              }
            : null
        }
        staleNotice={
          macrosConflict
            ? {
                message: macrosConflict,
                reloadLabel: "Reload macros",
                onKeepEditing: dismissMacrosConflict,
                onReload: () => void reloadMacrosDraft(),
              }
            : null
        }
        // Back cannot stop to ask, so it sets the edits aside for the next opening.
        unsavedEdits={{
          changes,
          holder: "The macros have",
          leaves: [chip("config.toml")],
          setAside: (activeKey) => setAsideMacrosDraft(currentEdit(activeKey), changes),
        }}
        onSave={(activeKey) => saveMacros(currentEdit(activeKey))}
        saveDisabledReason={problem ? problem.message : null}
        unchangedSaveReason="Nothing has changed since the macros were saved."
      />
      <ConfirmDeleteMacro
        macro={deleting}
        onCancel={() => setDeleteKey(null)}
        onConfirm={confirmDelete}
        finalFocus={() => {
          if (!deleted.current) return true
          deleted.current = false
          return controller.current?.listFocusTarget() ?? true
        }}
      />
    </>
  )
}

// The problem to show under the list: the first one, leaving out a macro
// added here and not typed into yet, which only Save's own hint mentions.
function visibleProblem(
  items: DraftMacro[],
  touched: ReadonlySet<number>,
): { message: Prose; key: number; field: "name" | "text" | "surface" } | null {
  const shown = items.filter(
    (item) =>
      item.origin !== null || touched.has(item.key) || item.name !== "" || item.text !== "",
  )
  const found = validateMacros(draftToMacros(shown))
  return found === null
    ? null
    : { message: found.message, key: shown[found.index].key, field: found.field }
}

// What an empty list says: a search found nothing, or the filter lists no
// macro (with no search, there is none to speak of).
function emptyListText(needle: string, filter: MacroFilter): string {
  if (needle !== "") return "No macro matches the search."
  return filter === "terminal" ? "No macro is shown on terminals." : "No macro is shown on agents."
}

// The selected macro's editor: its name with the `⋯` of its actions, where it
// is shown, and its text. Every keystroke changes only the draft.
function MacroFields({
  macro,
  problemField,
  problemId,
  phone,
  nameRef,
  menu,
  onChange,
}: {
  macro: DraftMacro
  // The field the shown problem is about, when it is about this macro.
  problemField: "name" | "text" | "surface" | null
  problemId: string
  phone: boolean
  nameRef: (el: HTMLElement | null) => void
  menu: ReactNode
  onChange: (patch: Partial<Pick<DraftMacro, "name" | "text" | "surface">>) => void
}) {
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3">
      <FormGroup
        layout="stacked"
        control="single"
        label="Name"
        invalid={problemField === "name"}
        describedBy={problemField === "name" ? problemId : undefined}
        after={menu}
      >
        {(field) => (
          <Input
            {...field}
            ref={nameRef}
            value={macro.name}
            onChange={(e) => onChange({ name: e.target.value })}
            placeholder="Review"
            className={LIST_DETAIL_CONTROL_HEIGHT}
          />
        )}
      </FormGroup>

      <FormGroup
        layout="stacked"
        control="group"
        label="Shown on"
        notes={[{ words: MACRO_SURFACE_OPTIONS.find((option) => option.value === macro.surface)?.description }]}
      >
        {(field) => (
          <SegmentedChoice
            field={field}
            value={macro.surface}
            options={MACRO_SURFACE_OPTIONS}
            onChange={(surface) => onChange({ surface })}
            width={phone ? "full" : "fit"}
          />
        )}
      </FormGroup>

      <FormGroup
        layout="stacked"
        height="fill"
        control="single"
        label="Text"
        help="Each new line is sent as Alt+Enter, so the macro arrives as one prompt; you press Enter to send it."
        invalid={problemField === "text"}
        describedBy={problemField === "text" ? problemId : undefined}
      >
        {(field) => (
          <Textarea
            {...field}
            value={macro.text}
            onChange={(e) => onChange({ text: e.target.value })}
            placeholder="review this code for bugs"
            className="min-h-30 flex-1 resize-none font-mono field-sizing-fixed"
          />
        )}
      </FormGroup>
    </div>
  )
}

// Delete only takes the macro out of the draft; Save is what writes it. A
// sibling of the editor's modal, never inside it: a dialog nested in another
// draws no overlay of its own.
function ConfirmDeleteMacro({
  macro: live,
  onCancel,
  onConfirm,
  finalFocus,
}: {
  macro: DraftMacro | null
  onCancel: () => void
  onConfirm: () => void
  finalFocus: () => HTMLElement | boolean
}) {
  // The macro it asked about, kept while the close animates.
  const [last, setLast] = useState(live)
  if (live !== null && live !== last) setLast(live)
  const macro = live ?? last
  const name = macro?.name.trim() ?? ""
  return (
    <Modal
      kind="confirm"
      open={live !== null}
      onClose={onCancel}
      title="Delete this macro?"
      description={
        <>
          {name !== "" ? <InlineCode>{name}</InlineCode> : "This untitled macro"}{" "}
          {macro !== null && macro.origin !== null ? (
            <>
              leaves the list now and from <InlineCode>config.toml</InlineCode> when
              you save.
            </>
          ) : (
            "leaves the list now. It was never saved, so nothing else changes."
          )}
        </>
      }
      cancelLabel="Cancel"
      confirm={{ label: "Delete", tone: "destructive", onSelect: onConfirm }}
      finalFocus={finalFocus}
    />
  )
}
