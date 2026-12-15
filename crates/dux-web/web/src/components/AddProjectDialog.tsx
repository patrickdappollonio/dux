import { useId, useLayoutEffect, useRef, useState, type Ref } from "react"
import { renderNotice } from "@/components/renderNotice"
import {
  AlertTriangle,
  Ban,
  FolderPlus,
} from "lucide-react"
import { Notice } from "@/components/Notice"
import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { ErrorLine } from "@/components/ErrorLine"
import { useConfirmWait } from "@/hooks/use-confirm-wait"
import { ReplyError } from "@/lib/jsonRequest"
import type { Notice as NoticeText } from "@/lib/notify"

import { LoadingSentence } from "@/components/Spinner"
import { FolderBrowseList } from "@/components/FolderBrowseList"
import { DIALOG_ACTION_PURPOSE, Modal, useHeldWhileClosed, useModalLifetime } from "@/components/modal"
import { ActionButton } from "@/components/ui/action-button"
import { CheckboxRow } from "@/components/CheckboxRow"
import { InlineCode } from "@/components/ui/inline-code"
import { FormGroup } from "@/components/ui/form-group"
import { Input } from "@/components/ui/input"
import {
  addProjectPrimaryAction,
  branchWarningCopy,
  initRepoCopy,
  insideRepoCopy,
  noCommitsCopy,
} from "@/lib/addProjectWarning"
import type {
  AddProjectPrimaryAction,
  BranchWarningCopy,
  InitRepoCopy,
  InsideRepoCopy,
  NoCommitsCopy,
} from "@/lib/addProjectWarning"
import { browseApi } from "@/lib/browseApi"
import { chip, prose, renderProse } from "@/lib/prose"
import {
  addProject,
  addProjectCheckoutDefault,
  addProjectCreateInitialCommit,
  browseDir,
  closeAddProject,
  initProject,
  inspectProjectPath,
  useDux,
} from "@/lib/store"
import type { DuxState } from "@/lib/store"
import type { DirEntryView } from "@/lib/types"
import { cn } from "@/lib/utils"

function NewFolderControl({
  browsePath,
  buttonRef,
}: {
  browsePath: string
  buttonRef: Ref<HTMLButtonElement>
}) {
  const [editing, setEditing] = useState(false)
  const [name, setName] = useState("")
  const [creating, setCreating] = useState(false)
  const [refusal, setRefusal] = useState<MkdirRefusal | null>(null)
  const refusalId = useId()

  function reset() {
    setEditing(false)
    setName("")
    setCreating(false)
    setRefusal(null)
  }

  function create() {
    const trimmed = name.trim()
    if (!trimmed || creating) return
    setCreating(true)
    setRefusal(null)
    browseApi
      .mkdir(browsePath, trimmed)
      .then((created) => {
        reset()
        void browseDir(created.path)
      })
      .catch((e: unknown) => {
        setCreating(false)
        setRefusal(mkdirRefusal(e, trimmed))
      })
  }

  if (!editing) {
    return (
      <ActionButton ref={buttonRef} purpose="standard" size="sm" icon={FolderPlus} onClick={() => setEditing(true)}>
        New folder
      </ActionButton>
    )
  }
  return (
    <>
      <div className="flex min-w-0 items-center gap-1 max-md:w-full">
        <div className="w-40 min-w-0 flex-1">
          <FormGroup
            layout="stacked"
            control="single"
            spokenName="New folder name"
            describedBy={refusal === null ? undefined : refusalId}
            invalid={refusal?.nameInvalid ?? false}
          >
            {(field) => (
              <Input
                {...field}
                autoFocus
                value={name}
                onChange={(e) => setName(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault()
                    create()
                  } else if (e.key === "Escape") {
                    e.preventDefault()
                    // base-ui's dialog dismiss listens on document and ignores defaultPrevented,
                    // so stopPropagation prevents Escape from closing the dialog too.
                    e.stopPropagation()
                    reset()
                  }
                }}
                placeholder="Folder name"
                className="h-8 w-full min-w-0 max-md:h-10 pointer-coarse:h-10"
              />
            )}
          </FormGroup>
        </div>
        <ActionButton
          purpose="standard"
          size="sm"
          disabled={!name.trim()}
          loading={creating}
          onClick={create}
        >
          Create
        </ActionButton>
        <ActionButton purpose={DIALOG_ACTION_PURPOSE} size="sm" onClick={reset}>
          Cancel
        </ActionButton>
      </div>
      {refusal !== null && (
        // A full-width item of the toolbar's wrapping row, so it takes a line of
        // its own under the field.
        <div className="basis-full">
          <ErrorLine shape="block" id={refusalId}>
            {typeof refusal.message === "string"
              ? refusal.message
              : renderProse(refusal.message)}
          </ErrorLine>
        </div>
      )}
    </>
  )
}

interface MkdirRefusal {
  message: NoticeText
  nameInvalid: boolean
}

function mkdirNameIsInvalid(e: ReplyError): boolean {
  return e.field === "name"
}

/** Why the folder was not made, in dux's words when it gave them. */
function mkdirRefusal(e: unknown, name: string): MkdirRefusal {
  if (e instanceof ReplyError) {
    const nameInvalid = mkdirNameIsInvalid(e)
    if (e.said !== null) return { message: e.said, nameInvalid }
    if (e.unsure) {
      return {
        message: prose`dux did not answer, so it is not known whether the folder ${chip(name)} was made. Look in the list before trying again.`,
        nameInvalid: false,
      }
    }
    return {
      message: e.message || "Could not create the folder.",
      nameInvalid,
    }
  }
  return {
    message: e instanceof Error ? e.message : "Could not create the folder.",
    nameInvalid: false,
  }
}

// Read-only copyable path scrolled to its tail on change; "column" omits
// flex-basis because in a flex column basis sets height instead of width.
function PathField({ value, place, name, help }: { value: string; place: "row" | "column"; name: string; help?: string }) {
  const ref = useRef<HTMLInputElement>(null)
  // Layout effect so scroll-to-tail happens before paint without flashing the start.
  useLayoutEffect(() => {
    const el = ref.current
    if (el) el.scrollLeft = el.scrollWidth
  }, [value])
  return (
    <div className={cn("min-w-0", place === "row" && "flex-1 basis-56")}>
      <FormGroup layout="stacked" control="single" spokenName={name} help={help} helpAt="above">
        {(field) => (
          <input
            {...field}
            ref={ref}
            readOnly
            // Skips tab order and initial dialog focus while staying click-selectable.
            tabIndex={-1}
            value={value}
            className="w-full min-w-0 rounded-lg border border-input bg-input/30 px-2 py-1 font-mono text-xs text-muted-foreground outline-none focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50"
          />
        )}
      </FormGroup>
    </div>
  )
}

interface InspectionMessagesProps {
  init: InitRepoCopy | null
  blocked: InsideRepoCopy | null
  noCommits: NoCommitsCopy | null
  branch: BranchWarningCopy | null
  checkoutDefault: boolean
  setCheckoutDefault: (checked: boolean) => void
  /** The checkout box's own; a fieldset does not reach it. */
  held: boolean
}

function InspectionMessages({
  init,
  blocked,
  noCommits,
  branch,
  checkoutDefault,
  setCheckoutDefault,
  held,
}: InspectionMessagesProps) {
  return (
    <>
      {init ? (
        <Notice shape="box" tone="warning" announce="static" icon={AlertTriangle}>
          <div className="grid gap-1">
            <span>{init.message}</span>
            <span className="text-xs text-muted-foreground">
              {renderProse(init.noteProse)}
            </span>
          </div>
        </Notice>
      ) : null}
      {blocked ? (
        <Notice shape="box" tone="warning" announce="static" icon={Ban}>
          {renderProse(blocked.messageProse)}
        </Notice>
      ) : null}
      {noCommits ? (
        <Notice shape="box" tone="warning" announce="static" icon={AlertTriangle}>
          <div className="grid gap-1">
            <span>{noCommits.message}</span>
            <span className="text-xs text-muted-foreground">
              {noCommits.note}
            </span>
          </div>
        </Notice>
      ) : null}
      {branch ? (
        <Notice
          shape="box"
          tone="warning"
          announce="static"
          icon={AlertTriangle}
          below={
            branch.canCheckoutDefault && branch.defaultBranch ? (
              <CheckboxRow
                id="add-project-checkout-default"
                checked={checkoutDefault}
                onCheckedChange={setCheckoutDefault}
                disabled={held}
              >
                Check out <InlineCode>{branch.defaultBranch}</InlineCode> before
                adding
              </CheckboxRow>
            ) : null
          }
        >
          <div className="grid gap-1">
            <span>{renderProse(branch.messageProse)}</span>
            <span
              data-tone={branch.worktreeTone}
              className={
                branch.worktreeTone === "warning"
                  ? "text-dux-warning"
                  : "text-muted-foreground"
              }
            >
              {renderProse(branch.worktreeNoteProse)}
            </span>
            {branch.heuristicNote ? (
              <span className="text-xs text-muted-foreground">
                {branch.heuristicNote}
              </span>
            ) : null}
          </div>
        </Notice>
      ) : null}
    </>
  )
}

interface SelectionDetailsProps extends InspectionMessagesProps {
  selected: string
  name: string
  inspecting: boolean
  inspectError: NoticeText | null
  setName: (name: string) => void
}

function SelectionDetails({
  selected,
  name,
  inspecting,
  inspectError,
  setName,
  ...messages
}: SelectionDetailsProps) {
  return (
    <div className="flex shrink-0 flex-col gap-2">
      <FormGroup layout="stacked" control="single" label="Project name" optional>
        {(field) => <Input {...field} value={name} onChange={(event) => setName(event.target.value)} />}
      </FormGroup>
      <PathField value={selected} place="column" name="Chosen folder" help="The project is added from this folder." />
      {inspecting ? (
        <LoadingSentence spinner="glyph" size="xs">
          Checking the folder…
        </LoadingSentence>
      ) : null}
      {inspectError !== null ? (
        <ErrorLine shape="block">
          {renderNotice(inspectError)}
        </ErrorLine>
      ) : null}
      <InspectionMessages {...messages} />
    </div>
  )
}

type ProjectInspection = NonNullable<DuxState["projectPathInspection"]>

function currentInspection(
  selected: string | null,
  candidate: DuxState["projectPathInspection"],
): ProjectInspection | null {
  if (!selected || candidate?.path !== selected) return null
  return candidate
}

function inspectionKind(inspection: ProjectInspection | null) {
  if (!inspection || inspection.error) return "repo" as const
  return inspection.kind
}

function requiresInitialCommit(
  inspection: ProjectInspection | null,
): boolean {
  if (
    !inspection ||
    inspection.error ||
    inspection.loading ||
    inspection.hasCommits
  ) {
    return false
  }
  return inspection.kind !== "plain" && inspection.kind !== "repo_subdir"
}

function inspectionBranch(
  inspection: ProjectInspection | null,
  needsInitialCommit: boolean,
  checkoutDefault: boolean,
): BranchWarningCopy | null {
  if (
    needsInitialCommit ||
    !inspection ||
    inspection.error ||
    !inspection.warning ||
    !inspection.currentBranch
  ) {
    return null
  }
  return branchWarningCopy(
    inspection.warning,
    inspection.currentBranch,
    checkoutDefault,
  )
}

function inspectionPanels(
  inspection: ProjectInspection | null,
  primaryAction: string,
  needsInitialCommit: boolean,
) {
  const noCommits = needsInitialCommit ? noCommitsCopy() : null
  if (!inspection || inspection.loading) {
    return { init: null, blocked: null, noCommits }
  }
  return {
    init:
      primaryAction === "init-repo"
        ? initRepoCopy(inspection.gitignoreCandidates ?? [])
        : null,
    blocked:
      primaryAction === "blocked"
        ? insideRepoCopy(inspection.repoRoot ?? null)
        : null,
    noCommits,
  }
}

function inspectionState(
  selected: string | null,
  candidate: DuxState["projectPathInspection"],
  checkoutDefault: boolean,
) {
  const inspection = currentInspection(selected, candidate)
  const kind = inspectionKind(inspection)
  const needsInitialCommit = requiresInitialCommit(inspection)
  const branch = inspectionBranch(inspection, needsInitialCommit, checkoutDefault)
  const willCheckout = Boolean(branch?.canCheckoutDefault && checkoutDefault)
  const primary = addProjectPrimaryAction({
    kind,
    hasCommits: !needsInitialCommit,
    willCheckout,
    hasBranchWarning: Boolean(branch),
  })
  return {
    inspection,
    inspecting: inspection?.loading ?? false,
    primary,
    branch,
    ...inspectionPanels(inspection, primary.action, needsInitialCommit),
  }
}

function addRefusal(
  selected: string | null,
  inspecting: boolean,
  inspected: boolean,
  action: AddProjectPrimaryAction["action"],
): string | null {
  if (!selected) return "Choose a folder with Use this folder first."
  if (inspecting || !inspected) return "dux is still checking the folder."
  if (action === "blocked") return "This folder is inside a git repository. Add that repository instead."
  return null
}

function AddProjectBrowser({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const state = useDux()
  const { browsePath, browseEntries, browseLoading } = state
  // Closing clears these in the store; hold them through the close animation.
  const projectPathInspection = useHeldWhileClosed(open, state.projectPathInspection)
  const addProjectIntent = useHeldWhileClosed(open, state.addProjectIntent)
  const [selected, setSelected] = useState<string | null>(null)
  const [name, setName] = useState("")
  const [checkoutDefault, setCheckoutDefault] = useState(true)
  const newFolderRef = useRef<HTMLButtonElement | null>(null)
  const wait = useConfirmWait(open, selected, JSON.stringify([name, checkoutDefault]))

  const {
    inspection,
    inspecting,
    primary,
    branch,
    init,
    blocked,
    noCommits,
  } = inspectionState(selected, projectPathInspection, checkoutDefault)

  function selectTarget(path: string) {
    setSelected(path)
    setCheckoutDefault(true)
    inspectProjectPath(path)
  }

  function handleEntryClick(entry: DirEntryView) {
    // Clicking any row (git repos included) navigates into it; only the pinned
    // "Use this folder" row selects a target.
    setSelected(null)
    void browseDir(entry.path)
  }

  async function handleAdd() {
    if (!selected || wait.pending) return
    if (primary.action === "blocked") return
    // State is left intact for the close animation; the next open remounts fresh.
    // An add that changes the folder first closes at once: it can end partly
    // done, and the status notices report its end.
    if (primary.action === "init-repo") {
      initProject(selected, name)
    } else if (primary.action === "initial-commit") {
      addProjectCreateInitialCommit(selected, name)
    } else if (primary.action === "checkout-default") {
      addProjectCheckoutDefault(selected, name)
    } else {
      const path = selected
      if (!(await wait.confirm(() => addProject(path, name)))) return
    }
    closeAddProject()
  }

  return (
    <Modal
      kind="form"
      open={open}
      onClose={closeAddProject}
      onClosed={onClosed}
      size="xl"
      title="Add a project"
      description={
        addProjectIntent === "init"
          ? "Pick or create a folder, then choose Use this folder; dux will initialize a git repository in it."
          : undefined
      }
      initialFocus={newFolderRef}
      toolbar={
        // While dux has the add, nothing changes the folder it was asked for;
        // the way out stays.
        <fieldset disabled={wait.pending} className="contents">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <PathField value={browsePath} place="row" name="Current folder" />
            <NewFolderControl browsePath={browsePath} buttonRef={newFolderRef} />
          </div>
        </fieldset>
      }
      submit={{
        label: primary.label,
        tone: branch ? "destructive" : "primary",
        onSelect: () => void handleAdd(),
        busy: wait.pending,
        disabledReason: addRefusal(selected, inspecting, !!inspection, primary.action),
      }}
    >
      <fieldset disabled={wait.pending} className="contents">
        <FolderBrowseList
          shrinkable
          path={browsePath}
          entries={browseEntries}
          loading={browseLoading}
          commitLabel="Use this folder"
          committed={selected === browsePath}
          onCommit={selectTarget}
          onOpen={handleEntryClick}
        />

        {selected ? (
          <SelectionDetails
            selected={selected}
            name={name}
            inspecting={inspecting}
            inspectError={inspection?.error ?? null}
            setName={setName}
            init={init}
            blocked={blocked}
            noCommits={noCommits}
            branch={branch}
            checkoutDefault={checkoutDefault}
            setCheckoutDefault={setCheckoutDefault}
            held={wait.pending}
          />
        ) : null}
      </fieldset>
      <ConfirmRefusal refusal={wait.refusal} />
    </Modal>
  )
}

export function AddProjectDialog() {
  const { addProjectOpen } = useDux()
  const life = useModalLifetime(addProjectOpen)
  // Keyed by the open, so the selection and the name start empty on every one.
  return life.mounted ? (
    <AddProjectBrowser key={life.epoch} open={addProjectOpen} onClosed={life.onClosed} />
  ) : null
}
