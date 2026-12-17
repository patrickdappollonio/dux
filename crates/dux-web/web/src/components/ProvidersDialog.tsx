import { useCallback, useId, useRef } from "react"
import { CircleAlert, Copy, RotateCcw, Trash2 } from "lucide-react"

import {
  ListDetailDialog,
  type ListDetailFilter,
  type ListDetailHandle,
} from "@/components/ListDetailDialog"
import { useSessionState } from "@/components/listDetailState"
import { useHeldWhileClosed, useModalLifetime } from "@/components/modal"
import { Notice } from "@/components/Notice"
import { ProviderIcon } from "@/components/ProviderIcon"
import {
  ConfirmDeleteProvider,
  ConfirmResetProvider,
  type DefaultCandidate,
} from "@/components/ProvidersConfirmDialogs"
import {
  PASTE_MODE_OPTIONS,
  SAMPLE_DROPPED_PATH,
  SCROLL_MODE_OPTIONS,
  addProvider,
  approvalHookLabel,
  changeCount,
  cliLabel,
  cliOptionsFor,
  differsFromShipped,
  droppedPathExample,
  duplicateProvider,
  effectiveDefaultName,
  fieldDiffersFromShipped,
  firstDraftProblem,
  forwardScrollOf,
  hookAskingCli,
  isEffectiveDefault,
  isModifiedFromBaseline,
  isProviderInUse,
  isValidProviderName,
  matchesProviderFilter,
  matchesProviderSearch,
  namesInSentence,
  nextKey,
  pasteModeLabel,
  providerFieldErrors,
  providerRowMeta,
  providerRowSubtitle,
  removeProvider,
  resetToShipped,
  scrollModeOf,
  shippedFieldNote,
  shouldShowProviderErrors,
  statusSourceLabel,
  trackingLabel,
  unknownCliNote,
  updateProvider,
  visibleDraftProblem,
  type DraftProvider,
  type DraftProviderPatch,
  type EditableProviderField,
  type ProviderFilter,
  type ProvidersEdit,
  type ShippedField,
} from "@/components/providersDraft"
import { ProviderWarningIcon } from "@/components/ProviderWarningIcon"
import { LIST_DETAIL_CONTROL_HEIGHT, SegmentedChoice } from "@/components/SegmentedChoice"
import { FormGroup, type NoteLine } from "@/components/ui/form-group"
import { InlineCode } from "@/components/ui/inline-code"
import { Input } from "@/components/ui/input"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { chip, prose, renderProse } from "@/lib/prose"
import { commandFileName } from "@/lib/providerArgs"
import { providerMarkForProgram } from "@/lib/providerMark"
import type { KnownCliEntry, WebDragDropPaste } from "@/lib/providersApi"
import {
  closeProvidersDialog,
  dismissProvidersConflict,
  dismissProvidersDrivenRefusal,
  leaveProvidersWhileSaving,
  providersDialogReturnFocus,
  reloadProvidersDraft,
  retryLoadProviders,
  saveProviders,
  setAsideProvidersDraft,
  useDux,
} from "@/lib/store"
import { cn } from "@/lib/utils"

const FILTERS: readonly ListDetailFilter<DraftProvider, ProviderFilter>[] = [
  { value: "all", label: "All", match: (item) => matchesProviderFilter(item, "all") },
  { value: "built-in", label: "Built in", match: (item) => matchesProviderFilter(item, "built-in") },
  { value: "yours", label: "Yours", match: (item) => matchesProviderFilter(item, "yours") },
]

const DESCRIPTION = (
  <>
    The programs dux runs in a terminal for each agent. Saved to{" "}
    <InlineCode>config.toml</InlineCode>. A change reaches new agents and tabs; running ones keep
    what they started with.
  </>
)

const SHIPPED_CHANGED_LABEL = "Changed from what dux ships:"

// Agent providers editor dialog; all edits stay in a local draft until Save
// writes the whole set.
export function ProvidersDialog() {
  const { providersDialogOpen } = useDux()
  const life = useModalLifetime(providersDialogOpen)
  return life.mounted ? (
    <ProvidersEditor key={life.epoch} open={providersDialogOpen} onClosed={life.onClosed} />
  ) : null
}

function ProvidersEditor({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const {
    providersLoading,
    providersReloading,
    providersLoadError,
    providersSaving,
    providersDraft,
    providersConflict,
    providersDrivenRefusal,
    providersDraftEpoch,
  } = useDux()
  const locked = providersSaving || providersReloading

  const shownDrivenRefusal = useHeldWhileClosed(open, providersDrivenRefusal)
  const phase = providersLoading ? "loading" : providersLoadError ? "error" : "loaded"
  const draftSession = `${phase}:${providersDraftEpoch}`

  const [start] = useSessionState(draftSession, () => {
    const seededItems = providersDraft?.items ?? []
    return {
      baseline: providersDraft?.baseline ?? null,
      items: seededItems,
      nextDefaultProviderKey: providersDraft?.nextDefaultProviderKey ?? null,
      initialSelectedKey: providersDraft?.selectedKey ?? null,
      nextItemKey: Math.max(providersDraft?.nextItemKey ?? 0, nextKey(seededItems)),
      touchedKeys: providersDraft?.touchedKeys ?? [],
    }
  })
  const { baseline } = start

  const [items, setItems] = useSessionState<DraftProvider[]>(draftSession, () => start.items)
  const [nextItemKey, setNextItemKey] = useSessionState<number>(
    draftSession,
    () => start.nextItemKey,
  )
  const [nextDefaultProviderKey, setNextDefaultProviderKey] = useSessionState<number | null>(
    draftSession,
    () => start.nextDefaultProviderKey,
  )
  const [deleteKey, setDeleteKey] = useSessionState<number | null>(draftSession, () => null)
  const [resetKey, setResetKey] = useSessionState<number | null>(draftSession, () => null)
  // Newly-added providers that the user has edited or navigated away from: an
  // untouched blank provider does not flash red the instant New is clicked.
  const [touched, setTouched] = useSessionState<ReadonlySet<number>>(
    draftSession,
    () => new Set(start.touchedKeys),
  )
  const [activeKey, setActiveKey] = useSessionState<number | null>(
    draftSession,
    () => start.initialSelectedKey,
  )

  const controller = useRef<ListDetailHandle<number, ProviderFilter>>(null)
  const prevActiveRef = useRef<{ session: string; key: number | null }>({
    session: draftSession,
    key: null,
  })
  const deleted = useRef(false)

  const handleActiveKeyChange = useCallback(
    (next: number | null) => {
      const prev = prevActiveRef.current.session === draftSession ? prevActiveRef.current.key : null
      prevActiveRef.current = { session: draftSession, key: next }
      setActiveKey(next)
      if (prev !== null && prev !== next) {
        setTouched((existing) => {
          if (existing.has(prev)) return existing
          const nextSet = new Set(existing)
          nextSet.add(prev)
          return nextSet
        })
      }
    },
    [draftSession, setActiveKey, setTouched],
  )

  const edit: ProvidersEdit | null = baseline
    ? {
        items,
        baseline,
        nextDefaultProviderKey,
        selectedKey: activeKey,
        nextItemKey,
        touchedKeys: [...touched],
      }
    : null
  const changes = edit ? changeCount(edit) : 0
  const blockingProblem = firstDraftProblem(items)
  const shownProblem = visibleDraftProblem(items, touched, activeKey)

  function currentEdit(selectedKey: number | null): ProvidersEdit | null {
    if (!baseline) return null
    return {
      items,
      baseline,
      nextDefaultProviderKey,
      selectedKey,
      nextItemKey,
      touchedKeys: [...touched],
    }
  }

  function markTouched(key: number) {
    setTouched((existing) => {
      if (existing.has(key)) return existing
      const next = new Set(existing)
      next.add(key)
      return next
    })
  }

  function patchProvider(key: number, patch: DraftProviderPatch) {
    markTouched(key)
    setItems((prev) => updateProvider(prev, key, patch))
  }

  const deleting = deleteKey === null ? null : (items.find((p) => p.key === deleteKey) ?? null)
  const deletingIsDefault =
    deleting !== null && edit !== null ? isEffectiveDefault(edit, deleting) : false
  const deleteDefaultName = edit ? effectiveDefaultName(edit) : ""
  const deleteCandidates: DefaultCandidate[] = deleting
    ? items
        .filter((candidate) => {
          if (candidate.key === deleting.key) return false
          const name = candidate.name.trim()
          return name !== "" && isValidProviderName(name)
        })
        .map((candidate) => ({ key: candidate.key, name: candidate.name.trim() }))
    : []

  const resetting = resetKey === null ? null : (items.find((p) => p.key === resetKey) ?? null)

  const drivenNotice = shownDrivenRefusal ? (
    <Notice
      shape="box"
      tone="danger"
      icon={CircleAlert}
      actions={[
        {
          label: "Keep editing",
          look: "default",
          autoFocus: true,
          disabled: locked,
          onSelect: dismissProvidersDrivenRefusal,
        },
        ...(changes > 0
          ? [
              {
                label: "Set edits aside",
                look: "dialog" as const,
                disabled: locked,
                onSelect: () => {
                  const snapshot = currentEdit(controller.current?.activeKey() ?? activeKey)
                  if (snapshot) setAsideProvidersDraft(snapshot, changes)
                },
              },
            ]
          : []),
      ]}
    >
      {renderProse(prose`${shownDrivenRefusal}`)}
    </Notice>
  ) : null

  return (
    <>
      <ListDetailDialog<DraftProvider, number, ProviderFilter>
        open={open}
        session={draftSession}
        onClosed={onClosed}
        finalFocus={() => providersDialogReturnFocus() ?? true}
        controllerRef={controller}
        onClose={(reason) => {
          // Back with unsaved edits has set them aside, which already closed the dialog.
          if (reason !== "back" || changes === 0) closeProvidersDialog()
        }}
        title="Providers"
        description={DESCRIPTION}
        phoneEditTitle="Edit provider"
        phoneBackLabel="all providers"
        listLabel="Providers"
        loading={
          providersLoading
            ? {
                message: "Loading the providers…",
                saveDisabledReason: "The providers are still loading.",
              }
            : null
        }
        loadError={
          providersLoadError
            ? {
                message: providersLoadError,
                saveDisabledReason: "The providers could not be loaded.",
                onRetry: retryLoadProviders,
              }
            : null
        }
        saving={providersSaving}
        leaveWhileSaving={leaveProvidersWhileSaving}
        busy={providersReloading}
        onActiveKeyChange={handleActiveKeyChange}
        items={items}
        itemKey={(item) => item.key}
        initialSelectedKey={start.initialSelectedKey}
        pinnedKey={blockingProblem?.key ?? null}
        describeRow={(item) => ({
          icon: <ProviderIcon mark={providerMarkForProgram(commandFileName(item.command))} />,
          title: item.name,
          titleNote:
            item.originName === null ? undefined : (
              <ProviderWarningIcon provider={item.originName} within />
            ),
          emptyTitle: "Untitled provider",
          subtitle: providerRowSubtitle(item),
          emptySubtitle: "No command yet",
          meta: providerRowMeta(item),
          modified: baseline !== null && isModifiedFromBaseline(item, baseline),
        })}
        search={{
          label: "Search providers",
          placeholder: "Search providers",
          match: matchesProviderSearch,
        }}
        filters={{ label: "Show providers", options: FILTERS }}
        emptyFilteredText={({ needle, filter }) =>
          needle !== ""
            ? "No provider matches the search."
            : filter === "yours"
              ? "No providers of your own yet."
              : filter === "built-in"
                ? "No built-in providers."
                : "No providers."
        }
        onAdd={({ filter }) => {
          const key = Math.max(nextItemKey, nextKey(items))
          const added = addProvider(items, key)
          setNextItemKey(key + 1)
          setItems(added.items)
          return { key: added.key, filter: filter === "built-in" ? "all" : undefined }
        }}
        itemMenu={(item, place) => ({
          label:
            item.name.trim() === ""
              ? `Actions for untitled provider ${place}`
              : `Actions for ${item.name.trim()}`,
          groups: [
            {
              heading: "Provider",
              items: [
                {
                  label: "Duplicate",
                  icon: <Copy />,
                  onSelect: () => {
                    const copyKey = Math.max(nextItemKey, nextKey(items))
                    const duplicated = duplicateProvider(items, item.key, copyKey)
                    if (!duplicated) return
                    setNextItemKey(copyKey + 1)
                    setItems(duplicated.items)
                    controller.current?.selectAndFocus(duplicated.key, {
                      filter: item.built_in ? "all" : undefined,
                      clearSearch: true,
                    })
                  },
                },
              ],
            },
            {
              heading: item.built_in ? "Shipped values" : "Remove",
              items: [
                item.built_in
                  ? {
                      label: "Put back the shipped values…",
                      icon: <RotateCcw />,
                      disabled: !differsFromShipped(item),
                      opensDialog: true,
                      onSelect: () => setResetKey(item.key),
                    }
                  : {
                      label: "Delete…",
                      icon: <Trash2 />,
                      opensDialog: true,
                      onSelect: () => setDeleteKey(item.key),
                    },
              ],
            },
          ],
        })}
        deleteAction={{
          label: "Delete…",
          canDelete: (item) => !item.built_in,
          onSelect: (item) => setDeleteKey(item.key),
        }}
        renderDetail={(item, { phone, disabled, primaryFocusRef }) => (
          <ProviderFields
            item={item}
            allItems={items}
            clis={baseline?.clis ?? []}
            isDefault={edit !== null && isEffectiveDefault(edit, item)}
            showErrors={shouldShowProviderErrors(item, touched)}
            phone={phone}
            disabled={disabled}
            primaryFocusRef={primaryFocusRef}
            onChange={(patch) => patchProvider(item.key, patch)}
          />
        )}
        problem={
          shownProblem
            ? {
                key: shownProblem.key,
                message: shownProblem.message,
                showLabel: "Show the provider",
                hideWhenOnScreen: true,
              }
            : null
        }
        staleNotice={
          providersConflict
            ? {
                message: providersConflict,
                reloadLabel: "Reload providers",
                onKeepEditing: dismissProvidersConflict,
                onReload: () => void reloadProvidersDraft(),
              }
            : null
        }
        extraNotice={drivenNotice}
        unsavedEdits={{
          changes,
          holder: "The providers have",
          leaves: [chip("config.toml")],
          setAside: (active) => {
            const snapshot = currentEdit(active)
            if (snapshot) setAsideProvidersDraft(snapshot, changes)
          },
        }}
        onSave={(active) => {
          const snapshot = currentEdit(active)
          if (snapshot) void saveProviders(snapshot)
        }}
        saveDisabledReason={
          providersReloading
            ? "The providers are reloading."
            : blockingProblem
              ? blockingProblem.message
              : null
        }
        unchangedSaveReason="Nothing has changed since the providers were saved."
      />

      <ConfirmResetProvider
        provider={resetting}
        onCancel={() => setResetKey(null)}
        onConfirm={() => {
          if (resetKey === null) return
          setItems((prev) => resetToShipped(prev, resetKey))
          setResetKey(null)
        }}
        finalFocus={() => controller.current?.menuFocusTarget() ?? true}
      />

      <ConfirmDeleteProvider
        provider={deleting}
        isDefault={deletingIsDefault}
        defaultProviderName={deleteDefaultName}
        candidates={deleteCandidates}
        onCancel={() => setDeleteKey(null)}
        onConfirm={(nextDefaultKey) => {
          if (deleteKey === null || !edit) return
          const nextEdit = removeProvider(edit, deleteKey, nextDefaultKey)
          setItems(nextEdit.items)
          setNextDefaultProviderKey(nextEdit.nextDefaultProviderKey)
          setTouched((existing) => {
            if (!existing.has(deleteKey)) return existing
            const nextSet = new Set(existing)
            nextSet.delete(deleteKey)
            return nextSet
          })
          controller.current?.afterRemove(deleteKey)
          deleted.current = true
          setDeleteKey(null)
        }}
        finalFocus={() => {
          if (deleted.current) {
            deleted.current = false
            return controller.current?.listFocusTarget() ?? true
          }
          return controller.current?.menuFocusTarget() ?? true
        }}
      />
    </>
  )
}

const FOCUS_ERROR_ORDER: readonly EditableProviderField[] = [
  "name",
  "command",
  "args",
  "resumeArgs",
  "resumeWaitTimeout",
]

function shippedNotesFor(
  item: DraftProvider,
  field: ShippedField,
  clis: readonly KnownCliEntry[],
): NoteLine[] {
  const note = shippedFieldNote(item, field, clis)
  return note ? [{ words: renderProse(note) }] : []
}

function ProviderFields({
  item,
  allItems,
  clis,
  isDefault,
  showErrors,
  phone,
  disabled,
  primaryFocusRef,
  onChange,
}: {
  item: DraftProvider
  allItems: readonly DraftProvider[]
  /** Every CLI dux knows, as the server listed them. */
  clis: readonly KnownCliEntry[]
  isDefault: boolean
  showErrors: boolean
  phone: boolean
  disabled: boolean
  primaryFocusRef: (el: HTMLElement | null) => void
  onChange: (patch: DraftProviderPatch) => void
}) {
  const errors = providerFieldErrors(item, allItems)
  // What dux found when it looked for the command this provider was saved with: the row's
  // icon is no tab stop, so a keyboard reads the same sentence here, under the field.
  const savedWarning = useDux().bootstrap?.provider_warnings?.[item.originName ?? ""]
  const trackingNote = useDux().bootstrap?.provider_notes?.[item.originName ?? ""]
  const unknownCli = unknownCliNote(item, clis)
  const hookAsking = hookAskingCli(item, clis)
  const waitUnitId = useId()
  const firstErrorField = showErrors
    ? (FOCUS_ERROR_ORDER.find((field) => errors[field] !== undefined) ?? null)
    : null
  const primaryField: EditableProviderField =
    firstErrorField ?? (item.built_in ? "command" : "name")

  const trimmedName = item.name.trim()
  const inUse = isProviderInUse(item.usage, isDefault)
  const renamedInUse =
    !item.built_in &&
    item.originName !== null &&
    trimmedName !== item.originName &&
    errors.name === undefined &&
    inUse

  const nameNotes: NoteLine[] = item.built_in
    ? [{ words: "Built in: it keeps this name and cannot be deleted." }]
    : renamedInUse
      ? [
          {
            words: renderProse(
              prose`Saving renames ${chip(item.originName!)} to ${chip(trimmedName)}, and everything using it follows the new name.`,
            ),
          },
        ]
      : []

  const chosenScroll =
    SCROLL_MODE_OPTIONS.find((option) => option.value === scrollModeOf(item.forwardScroll)) ??
    SCROLL_MODE_OPTIONS[0]

  const changedFor = (field: ShippedField): string | null =>
    fieldDiffersFromShipped(item, field) ? SHIPPED_CHANGED_LABEL : null

  return (
    <div className="flex flex-col gap-5">
      <FormGroup
        layout="stacked"
        control="single"
        label="Name"
        notes={nameNotes}
        error={showErrors && errors.name ? renderProse(errors.name) : undefined}
      >
        {(field) => (
          <Input
            {...field}
            ref={primaryField === "name" ? primaryFocusRef : undefined}
            value={item.name}
            disabled={disabled || item.built_in}
            autoCapitalize="none"
            autoCorrect="off"
            spellCheck={false}
            onChange={(e) => onChange({ name: e.target.value })}
            className={LIST_DETAIL_CONTROL_HEIGHT}
          />
        )}
      </FormGroup>

      <FormGroup
        layout="stacked"
        control="single"
        label="Command"
        help="The program dux runs for this provider: a name it finds on your PATH, or a full path."
        changed={changedFor("command")}
        notes={[
          ...shippedNotesFor(item, "command", clis),
          ...(savedWarning ? [{ words: renderProse(savedWarning), tone: "warning" as const }] : []),
        ]}
        error={showErrors && errors.command ? renderProse(errors.command) : undefined}
      >
        {(field) => (
          <Input
            {...field}
            ref={primaryField === "command" ? primaryFocusRef : undefined}
            value={item.command}
            disabled={disabled}
            placeholder="aider"
            autoCapitalize="none"
            autoCorrect="off"
            spellCheck={false}
            onChange={(e) => onChange({ command: e.target.value })}
            className={cn("font-mono", LIST_DETAIL_CONTROL_HEIGHT)}
          />
        )}
      </FormGroup>

      <FormGroup
        layout="stacked"
        control="single"
        label="Arguments"
        optional
        help="Added after the command when dux starts a new session. Separate them with spaces; put quotes around one that contains a space."
        changed={changedFor("args")}
        notes={shippedNotesFor(item, "args", clis)}
        error={showErrors && errors.args ? renderProse(errors.args) : undefined}
      >
        {(field) => (
          <Input
            {...field}
            ref={primaryField === "args" ? primaryFocusRef : undefined}
            value={item.argsText}
            disabled={disabled}
            autoCapitalize="none"
            autoCorrect="off"
            spellCheck={false}
            onChange={(e) => onChange({ argsText: e.target.value })}
            className={cn("font-mono", LIST_DETAIL_CONTROL_HEIGHT)}
          />
        )}
      </FormGroup>

      <FormGroup
        layout="stacked"
        control="single"
        label="Arguments to reopen a session"
        optional
        help="Used instead of the arguments above when dux reopens an agent's earlier session. Leave it empty if the program cannot pick up a session in the same folder."
        changed={changedFor("resume_args")}
        notes={shippedNotesFor(item, "resume_args", clis)}
        error={showErrors && errors.resumeArgs ? renderProse(errors.resumeArgs) : undefined}
      >
        {(field) => (
          <Input
            {...field}
            ref={primaryField === "resumeArgs" ? primaryFocusRef : undefined}
            value={item.resumeArgsText}
            disabled={disabled}
            autoCapitalize="none"
            autoCorrect="off"
            spellCheck={false}
            onChange={(e) => onChange({ resumeArgsText: e.target.value })}
            className={cn("font-mono", LIST_DETAIL_CONTROL_HEIGHT)}
          />
        )}
      </FormGroup>

      <FormGroup
        layout="stacked"
        control="single"
        label="Wait for a reopened session"
        help="If a reopened session shows nothing for this long, dux stops it and starts a new one."
        describedBy={waitUnitId}
        changed={changedFor("resume_wait_timeout_ms")}
        notes={[{ words: "0 means no limit." }, ...shippedNotesFor(item, "resume_wait_timeout_ms", clis)]}
        error={
          showErrors && errors.resumeWaitTimeout ? renderProse(errors.resumeWaitTimeout) : undefined
        }
      >
        {(field) => (
          <div className="flex items-center gap-2">
            <Input
              {...field}
              ref={primaryField === "resumeWaitTimeout" ? primaryFocusRef : undefined}
              type="text"
              inputMode="numeric"
              disabled={disabled}
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              value={item.resumeWaitTimeoutText}
              onChange={(e) => onChange({ resumeWaitTimeoutText: e.target.value })}
              className={cn("w-24 tabular-nums", LIST_DETAIL_CONTROL_HEIGHT)}
            />
            <span id={waitUnitId} className="text-xs text-muted-foreground">
              milliseconds
            </span>
          </div>
        )}
      </FormGroup>

      <FormGroup
        layout="stacked"
        control="single"
        label="Install hint"
        optional
        help="Shown when dux cannot find the command, so you know how to install it."
        changed={changedFor("install_hint")}
        notes={shippedNotesFor(item, "install_hint", clis)}
      >
        {(field) => (
          <Input
            {...field}
            value={item.installHint}
            disabled={disabled}
            autoCapitalize="none"
            autoCorrect="off"
            spellCheck={false}
            onChange={(e) => onChange({ installHint: e.target.value })}
            className={cn("font-mono", LIST_DETAIL_CONTROL_HEIGHT)}
          />
        )}
      </FormGroup>

      <FormGroup
        layout="stacked"
        control="group"
        label="Scrolling"
        changed={changedFor("forward_scroll")}
        notes={[
          { words: chosenScroll.description },
          ...shippedNotesFor(item, "forward_scroll", clis),
        ]}
      >
        {(field) => (
          <SegmentedChoice
            field={field}
            value={scrollModeOf(item.forwardScroll)}
            disabled={disabled}
            options={SCROLL_MODE_OPTIONS.map(({ value, label }) => ({ value, label }))}
            onChange={(mode) => onChange({ forwardScroll: forwardScrollOf(mode) })}
            width={phone ? "full" : "fit"}
          />
        )}
      </FormGroup>

      <FormGroup
        layout="stacked"
        control="named"
        label="Dropped file paths"
        help="How the path of a file you drop, paste or pick in the browser is typed into the prompt. dux ships the right form for each built-in provider."
        changed={changedFor("web_dragdrop_paste")}
        notes={[
          {
            words: (
              <>
                A file at <InlineCode>{SAMPLE_DROPPED_PATH}</InlineCode> is typed as{" "}
                <InlineCode>{droppedPathExample(item.webDragDropPaste)}</InlineCode>.
              </>
            ),
          },
          ...shippedNotesFor(item, "web_dragdrop_paste", clis),
        ]}
      >
        {(field) => (
          <Select
            value={item.webDragDropPaste}
            disabled={disabled}
            onValueChange={(value) => {
              if (value) onChange({ webDragDropPaste: value as WebDragDropPaste })
            }}
          >
            <SelectTrigger
              {...field}
              className={cn(phone ? "w-full" : "w-56", LIST_DETAIL_CONTROL_HEIGHT)}
            >
              <SelectValue>{pasteModeLabel(item.webDragDropPaste)}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              {PASTE_MODE_OPTIONS.map((option) => (
                <SelectItem key={option.value} value={option.value}>
                  {option.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        )}
      </FormGroup>

      <FormGroup
        layout="stacked"
        control="named"
        label="CLI"
        help={`Which CLI this command runs. dux knows ${namesInSentence(clis.map((cli) => cli.display_name))} by their command's name and builds their command lines itself. Choose one for a wrapper script with another name; dux never runs any other command to find out.`}
        changed={changedFor("cli")}
        notes={[
          ...(unknownCli ? [{ words: renderProse(unknownCli) }] : []),
          ...shippedNotesFor(item, "cli", clis),
        ]}
      >
        {(field) => (
          <Select
            value={item.cli ?? "auto"}
            disabled={disabled}
            onValueChange={(value) => {
              onChange({ cli: value && value !== "auto" ? value : null })
            }}
          >
            <SelectTrigger
              {...field}
              className={cn(phone ? "w-full" : "w-56", LIST_DETAIL_CONTROL_HEIGHT)}
            >
              <SelectValue>{cliLabel(item.cli, clis)}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              {cliOptionsFor(item, clis).map((option) => (
                <SelectItem key={option.value ?? "auto"} value={option.value ?? "auto"}>
                  {option.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        )}
      </FormGroup>

      <FormGroup
        layout="stacked"
        control="group"
        label="Conversations"
        changed={changedFor("track_conversations")}
        notes={[
          {
            words: item.trackConversations
              ? "For a CLI dux knows, each tab keeps its own conversation and reopens it."
              : "The CLI runs like any other command: a start that resumes adds the arguments to reopen a session.",
          },
          ...(trackingNote ? [{ words: renderProse(trackingNote) }] : []),
          ...shippedNotesFor(item, "track_conversations", clis),
        ]}
      >
        {(field) => (
          <SegmentedChoice
            field={field}
            value={item.trackConversations ? "on" : "off"}
            disabled={disabled}
            options={[
              { value: "on", label: trackingLabel(true) },
              { value: "off", label: trackingLabel(false) },
            ]}
            onChange={(choice) => onChange({ trackConversations: choice === "on" })}
            width={phone ? "full" : "fit"}
          />
        )}
      </FormGroup>

      <FormGroup
        layout="stacked"
        control="group"
        label="Status"
        changed={changedFor("track_status")}
        notes={[
          {
            words: item.trackStatus
              ? "dux shows each tab's status (working, needs you, failed or idle) as its CLI reports it, and works it out from the screen when the CLI reports none."
              : "dux shows only the status it works out from the screen.",
          },
          { words: "A change applies to a tab at its next start." },
          ...shippedNotesFor(item, "track_status", clis),
        ]}
      >
        {(field) => (
          <SegmentedChoice
            field={field}
            value={item.trackStatus ? "on" : "off"}
            disabled={disabled}
            options={[
              { value: "on", label: statusSourceLabel(true) },
              { value: "off", label: statusSourceLabel(false) },
            ]}
            onChange={(choice) => onChange({ trackStatus: choice === "on" })}
            width={phone ? "full" : "fit"}
          />
        )}
      </FormGroup>

      {hookAsking !== null && (
        <FormGroup
          layout="stacked"
          control="group"
          label={`${hookAsking.display_name} hook`}
          changed={changedFor("approval_hook")}
          notes={[
            {
              words: item.approvalHook
                ? `${hookAsking.display_name} asks once to approve dux's hook, which reports the conversation at each message.`
                : `dux does not pass its hook and follows the conversation by the window title alone. Turn it on to have ${hookAsking.display_name} ask again.`,
            },
            ...shippedNotesFor(item, "approval_hook", clis),
          ]}
        >
          {(field) => (
            <SegmentedChoice
              field={field}
              value={item.approvalHook ? "on" : "off"}
              disabled={disabled}
              options={[
                { value: "on", label: approvalHookLabel(true, hookAsking) },
                { value: "off", label: approvalHookLabel(false, hookAsking) },
              ]}
              onChange={(choice) => onChange({ approvalHook: choice === "on" })}
              width={phone ? "full" : "fit"}
            />
          )}
        </FormGroup>
      )}
    </div>
  )
}
