import { useState, type ReactNode } from "react"
import { Copy, FileWarning, FolderGit2, FolderX, Trash2 } from "lucide-react"

import { Spinner } from "@/components/Spinner"
import { ErrorLine } from "@/components/ErrorLine"
import { EllipsisMenuTrigger } from "@/components/EllipsisMenuTrigger"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import {
  Modal,
  ModalGroupHeading,
  useHeldWhileClosed,
  useModalLifetime,
} from "@/components/modal"
import { CheckboxRow } from "@/components/CheckboxRow"
import { DialogCallout } from "@/components/DialogCallout"
import { InlineCode } from "@/components/ui/inline-code"
import { EmptyState } from "@/components/ui/empty"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
} from "@/components/ui/dropdown-menu"
import { AgentNameInput } from "@/components/AgentNameFields"
import { StartsProviderNote } from "@/components/ProviderWarningIcon"
import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { useConfirmWait } from "@/hooks/use-confirm-wait"
import { FormGroup } from "@/components/ui/form-group"
import { ScrollArea } from "@/components/ui/scroll-area"
import { ScrollList, ScrollListRows } from "@/components/ui/scroll-list"
import { INVALID_AGENT_NAME, isValidAgentName, sanitizeAgentName } from "@/lib/agentName"
import { branchCheckboxLabel, predatesSentence } from "@/lib/branchWarning"
import { clipboardWorktree } from "@/lib/flatClipboard"
import {
  leftoverBranchFateProse,
  leftoverDeleteBodyProse,
  leftoverDeleteTitle,
  leftoverKeptBranchProse,
} from "@/lib/leftoverFolder"
import {
  chip,
  externalWorktreeNoteProse,
  goneFolderRemovalProse,
  makerDoubtCaptionProse,
  type Prose,
  renderProse,
  unknownMakerRemovalProse,
  type WorktreeDirt,
  worktreeUnavailableCaptionProse,
} from "@/lib/prose"
import {
  attachWorktree,
  closeAttachWorktree,
  closeDeleteLeftover,
  closeDeleteWorktree,
  deleteLeftoverFolder,
  deleteProjectWorktree,
  openDeleteLeftover,
  openDeleteWorktree,
  openNewAgentPicker,
  useDux,
} from "@/lib/store"
import type {
  LeftoverFolderView,
  PersonsWorktreeView,
  ProjectWorktreeEntryView,
} from "@/lib/types"
import { sessionLabel } from "@/lib/agentWorkspace"

function pathTail(path: string): string {
  const parts = path.split("/").filter(Boolean)
  return parts.length > 0 ? parts[parts.length - 1] : path
}

function rowTooltip(entry: ProjectWorktreeEntryView): ReactNode {
  return (
    <span className="flex flex-col gap-0.5">
      {entry.reason ? <span>{entry.reason}</span> : null}
      <span className="font-mono">{entry.branch_name}</span>
      <span>{entry.worktree_path}</span>
    </span>
  )
}

function WorktreeRowBody({
  entry,
  heldBy,
  inUse,
}: {
  entry: ProjectWorktreeEntryView
  heldBy?: string
  // Server's sentence for non-agent use of this worktree.
  inUse?: string | null
}) {
  const doubt = entry.maker_doubt
  return (
    <>
      <FolderGit2 className="size-4 shrink-0 text-muted-foreground" />
      {/* Path wraps in full because it disambiguates worktrees; branch truncates. */}
      <div className="flex min-w-0 flex-1 flex-col">
        <span className="truncate font-mono text-sm">{entry.branch_name}</span>
        <span className="text-xs break-all text-muted-foreground">
          {entry.worktree_path}
        </span>
        {doubt !== null ? (
          <span className="text-xs text-muted-foreground">
            {renderProse(makerDoubtCaptionProse(doubt))}
          </span>
        ) : null}
        {entry.note !== null ? (
          <span className="text-xs text-muted-foreground">{renderProse(entry.note)}</span>
        ) : null}
        {heldBy ? (
          <span className="truncate text-xs text-muted-foreground">
            Held by <InlineCode>{heldBy}</InlineCode>
          </span>
        ) : null}
        {inUse ? (
          <span className="truncate text-xs text-muted-foreground">{inUse}</span>
        ) : null}
      </div>
      {entry.dirty ? (
        <SimpleTooltip content="This worktree has changes that are not committed anywhere.">
          {/* On phone, wraps onto its own line indented 26px (icon + gap) under the path. */}
          <span className="flex shrink-0 items-center gap-1 text-xs text-dux-warning max-md:basis-full max-md:pl-[26px]">
            <FileWarning className="size-3.5" />
            Uncommitted changes
          </span>
        </SimpleTooltip>
      ) : null}
    </>
  )
}

// What dux knows of an `unknown` row's uncommitted files, as its confirmation says it.
function dirtOf(entry: ProjectWorktreeEntryView): WorktreeDirt {
  if (entry.folder === "gone") return { state: "no_folder" }
  if (entry.uncommitted_files_error !== null) {
    return { state: "unchecked", reason: entry.uncommitted_files_error }
  }
  if (entry.uncommitted_files === 0) return { state: "clean" }
  return { state: "dirty", files: entry.uncommitted_files }
}

// Whether the manager offers to remove the row, as the server decided it.
function removable(entry: ProjectWorktreeEntryView): boolean {
  return entry.removal === "offered"
}

// Defaults branch deletion on (unlike the server's `false` default) so a
// leftover branch does not block recreating an agent with the same name.
// A worktree dux cannot tell it made, and one whose folder is not there, has no branch box:
// its branch is kept.
function ConfirmDeleteWorktree() {
  const { deleteWorktreeTarget, attachWorktreeEntries } = useDux()
  const open = deleteWorktreeTarget !== null
  const target = useHeldWhileClosed(open, deleteWorktreeTarget)
  // Keyed by worktree path so reopening on another row resets to the default.
  const [answer, setAnswer] = useState<{ path: string; deleteBranch: boolean } | null>(null)
  const targetPath = target?.entry.worktree_path ?? null
  const deleteBranch = answer !== null && answer.path === targetPath ? answer.deleteBranch : true
  const setDeleteBranch = (next: boolean) => {
    if (targetPath !== null) setAnswer({ path: targetPath, deleteBranch: next })
  }
  const stillListed =
    deleteWorktreeTarget !== null &&
    attachWorktreeEntries.some(
      (e) =>
        e.worktree_path === deleteWorktreeTarget.entry.worktree_path &&
        removable(e),
    )
  const entry = target?.entry
  const branch = entry?.branch ?? null
  const makerUnknown = entry?.maker === "unknown"
  const folderGone = entry?.folder === "gone"
  const offersBranch = branch !== null && !makerUnknown && !folderGone
  const wait = useConfirmWait(open, targetPath)

  async function handleConfirm() {
    if (!deleteWorktreeTarget || wait.pending) return
    const { projectId, entry: targetEntry } = deleteWorktreeTarget
    const unknown = targetEntry.maker === "unknown"
    const withBranch = offersBranch && deleteBranch
    if (
      await wait.confirm(() =>
        deleteProjectWorktree(projectId, targetEntry.worktree_path, withBranch, unknown),
      )
    ) {
      closeDeleteWorktree()
    }
  }

  return (
    <Modal
      kind="confirm"
      open={open}
      vanished={open && !stillListed}
      onClose={closeDeleteWorktree}
      onClosed={() => setAnswer(null)}
      title={
        <>
          Delete the worktree for <InlineCode>{entry?.branch_name}</InlineCode>?
        </>
      }
      cancelLabel="Cancel"
      confirm={{
        label: "Delete worktree",
        tone: "destructive",
        busy: wait.pending,
        onSelect: () => void handleConfirm(),
      }}
    >
      <div data-testid="delete-worktree-confirm" className="grid gap-2">
        {entry && folderGone ? (
          <DialogCallout kind="caution">
            <p>{renderProse(goneFolderRemovalProse(entry.worktree_path, branch))}</p>
          </DialogCallout>
        ) : entry && makerUnknown ? (
          <DialogCallout kind="destroys">
            <p>{renderProse(unknownMakerRemovalProse(entry.worktree_path, branch, dirtOf(entry)))}</p>
          </DialogCallout>
        ) : (
          <>
            <DialogCallout kind="destroys">
              <p>
                <InlineCode>{entry?.worktree_path}</InlineCode> will be
                removed from disk. This action cannot be undone: dux has no trash and
                removes the directory forcibly.
              </p>
              {entry?.dirty ? (
                <p>
                  This worktree has uncommitted changes, and they go with it. Nothing
                  in there that is not committed exists anywhere else.
                </p>
              ) : null}
              {branch !== null && deleteBranch ? (
                <p>
                  The branch <InlineCode>{branch}</InlineCode> will be
                  deleted with it, forcibly. Any commits on it that are not merged
                  anywhere else go too.
                </p>
              ) : null}
            </DialogCallout>
            {branch === null ? (
              <p className="text-sm text-muted-foreground">
                This worktree is not on a branch, so there is no branch to keep or
                delete. Only the working directory is removed.
              </p>
            ) : deleteBranch ? null : (
              <p className="text-sm text-muted-foreground">
                The branch <InlineCode>{branch}</InlineCode> is kept.
                Only the working directory is removed.
              </p>
            )}
          </>
        )}
      </div>
      {offersBranch ? (
        <CheckboxRow
          id="delete-worktree-branch"
          checked={deleteBranch}
          disabled={wait.pending}
          onCheckedChange={setDeleteBranch}
        >
          Also delete the branch{" "}
          <InlineCode>{branch}</InlineCode>
        </CheckboxRow>
      ) : null}
      <ConfirmRefusal refusal={wait.refusal} />
    </Modal>
  )
}

// A row of the person's own worktrees, or of the worktrees dux cannot tell
// who made that it never removes: it says why dux cannot tell, and why no
// agent can start in it when that is something else.
function PersonsWorktreeRowBody({ worktree }: { worktree: PersonsWorktreeView }) {
  const captions: Prose[] = []
  if (worktree.maker_doubt !== null) captions.push(makerDoubtCaptionProse(worktree.maker_doubt))
  if (worktree.unavailable !== null && worktree.unavailable.kind !== "maker_unknown") {
    captions.push(worktreeUnavailableCaptionProse(worktree.unavailable))
  }
  return (
    <>
      <FolderGit2 className="size-4 shrink-0 text-muted-foreground" />
      <div className="flex min-w-0 flex-1 flex-col">
        <span className="truncate font-mono text-sm">{worktree.branch_name}</span>
        <span className="text-xs break-all text-muted-foreground">
          {worktree.worktree_label}
        </span>
        {captions.map((caption, index) => (
          <span key={index} className="text-xs text-muted-foreground">
            {renderProse(caption)}
          </span>
        ))}
      </div>
    </>
  )
}

// A worktree the person made that an agent can start in: picking it is its one
// action, so it has no menu.
function PersonsWorktreeRow({
  worktree,
  selected,
  pending,
  onSelect,
}: {
  worktree: PersonsWorktreeView
  selected: boolean
  pending: boolean
  onSelect: () => void
}) {
  return (
    <div
      className={`flex min-h-11 w-full items-center pr-1 md:pointer-coarse:min-h-10 md:not-pointer-coarse:min-h-0 ${
        pending
          ? "cursor-not-allowed opacity-70"
          : selected
            ? "bg-accent"
            : "hover:bg-accent/60"
      }`}
    >
      <button
        type="button"
        onClick={onSelect}
        className="flex min-h-11 min-w-0 flex-1 items-center gap-x-2.5 px-3 py-2 text-left max-md:flex-wrap disabled:cursor-not-allowed md:pointer-coarse:min-h-10 md:not-pointer-coarse:min-h-0"
      >
        <PersonsWorktreeRowBody worktree={worktree} />
      </button>
    </div>
  )
}

function keptBranchesLine(branches: string[]): Prose {
  if (branches.length === 1) return ["Kept branch ", chip(branches[0])]
  return [
    "Kept branches ",
    ...branches.flatMap((branch, index): Prose =>
      index === 0 ? [chip(branch)] : [" and ", chip(branch)],
    ),
  ]
}

// Closes the confirm dialog if any field its copy or delete payload depends on changes.
function sameLeftover(listed: LeftoverFolderView, opened: LeftoverFolderView): boolean {
  return (
    listed.path === opened.path &&
    !listed.in_use &&
    listed.offers_delete === opened.offers_delete &&
    listed.folder_present === opened.folder_present &&
    listed.branches.length === opened.branches.length &&
    listed.branches.every((branch, index) => branch === opened.branches[index]) &&
    listed.undeletable.length === opened.undeletable.length &&
    listed.undeletable.every(
      (branch, index) =>
        branch.name === opened.undeletable[index].name &&
        branch.why === opened.undeletable[index].why,
    )
  )
}

function LeftoverRow({
  projectId,
  folder,
}: {
  projectId: string
  folder: LeftoverFolderView
}) {
  const kept = [
    ...folder.branches,
    ...folder.undeletable.map((branch) => branch.name),
  ]
  return (
    <div className="flex min-h-11 w-full items-center gap-1 pr-1 hover:bg-accent/60 md:min-h-0">
      <div className="flex min-w-0 flex-1 items-center gap-2.5 px-3 py-2">
        <FolderX className="size-4 shrink-0 text-muted-foreground" />
        <div className="flex min-w-0 flex-1 flex-col">
          <span className="truncate font-mono text-sm">{pathTail(folder.path)}</span>
          <span className="text-xs break-all text-muted-foreground">
            {folder.path}
          </span>
          {folder.folder_present ? null : (
            <span className="truncate text-xs text-muted-foreground">
              {kept.length === 1
                ? "Folder already removed; branch kept"
                : "Folder already removed; branches kept"}
            </span>
          )}
          {kept.length > 0 ? (
            <span className="truncate text-xs text-muted-foreground">
              {renderProse(keptBranchesLine(kept))}
            </span>
          ) : null}
          {folder.offers_delete
            ? null
            : folder.undeletable.map((branch) => (
                <span
                  key={branch.name}
                  data-testid="leftover-kept-branch"
                  className="text-xs text-muted-foreground"
                >
                  {renderProse(leftoverKeptBranchProse(branch))}
                </span>
              ))}
          {folder.in_use ? (
            <span className="truncate text-xs text-muted-foreground">
              {folder.in_use}
            </span>
          ) : null}
        </div>
      </div>
      <DropdownMenu>
        <EllipsisMenuTrigger placement="row" aria-label="Left-over folder actions" />
        <DropdownMenuContent align="end">
          <DropdownMenuItem onClick={() => clipboardWorktree(folder.path)}>
            <Copy />
            Copy path
          </DropdownMenuItem>
          {folder.in_use || !folder.offers_delete ? null : (
            <DropdownMenuItem
              onClick={() => openDeleteLeftover(projectId, folder)}
            >
              <Trash2 />
              {folder.folder_present
                ? "Delete folder…"
                : folder.branches.length === 1
                  ? "Delete branch…"
                  : "Delete branches…"}
            </DropdownMenuItem>
          )}
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  )
}

// Copy comes from `lib/leftoverFolder.ts` (shared with the TUI). Null
// provenance defaults ticked because the user already confirmed branch deletion.
function ConfirmDeleteLeftoverFolder() {
  const { deleteLeftoverTarget, attachWorktreeLeftovers } = useDux()
  const open = deleteLeftoverTarget !== null
  const folder = useHeldWhileClosed(open, deleteLeftoverTarget)?.folder
  const provenance = folder?.branch_provenance ?? null
  const tickedByDefault = provenance === null || provenance === "created"
  // Keyed by folder path so reopening on another row resets to its default.
  const [answer, setAnswer] = useState<{ path: string; ticked: boolean } | null>(null)
  const choice = answer !== null && answer.path === folder?.path ? answer.ticked : null
  const folderPresent = folder?.folder_present ?? true
  const deleteBranches = !folderPresent || (choice ?? tickedByDefault)
  const stillListed =
    deleteLeftoverTarget !== null &&
    attachWorktreeLeftovers.some((f) =>
      sameLeftover(f, deleteLeftoverTarget.folder),
    )
  const branches = folder?.branches ?? []
  const undeletable = folder?.undeletable ?? []
  const warning =
    branches.length > 0 && provenance !== null
      ? predatesSentence(provenance, branches)
      : null
  const wait = useConfirmWait(open, folder?.path ?? null)

  async function handleConfirm() {
    if (!deleteLeftoverTarget || wait.pending) return
    const { projectId, folder: targetFolder } = deleteLeftoverTarget
    const selectedBranches = deleteBranches ? branches : []
    if (
      await wait.confirm(() =>
        deleteLeftoverFolder(projectId, targetFolder.path, selectedBranches),
      )
    ) {
      closeDeleteLeftover()
    }
  }

  return (
    <Modal
      kind="confirm"
      open={open}
      vanished={open && !stillListed}
      onClose={closeDeleteLeftover}
      onClosed={() => setAnswer(null)}
      title={leftoverDeleteTitle(folderPresent, branches.length)}
      cancelLabel="Cancel"
      confirm={{
        label: folderPresent
          ? "Delete folder"
          : branches.length === 1
            ? "Delete branch"
            : "Delete branches",
        tone: "destructive",
        busy: wait.pending,
        onSelect: () => void handleConfirm(),
      }}
    >
      <div data-testid="delete-leftover-confirm" className="grid gap-2">
        <DialogCallout kind="destroys">
          <p>
            {renderProse(
              leftoverDeleteBodyProse(
                folder?.path ?? "",
                folderPresent,
                folder?.left_by !== "manager",
              ),
            )}
          </p>
          {branches.length > 0 && deleteBranches ? (
            <p data-testid="delete-leftover-branch-fate">
              {renderProse(
                leftoverBranchFateProse(branches, deleteBranches, folderPresent),
              )}
            </p>
          ) : null}
          {warning !== null && deleteBranches ? (
            <p data-testid="delete-leftover-branch-warning">{renderProse(warning)}</p>
          ) : null}
        </DialogCallout>
        {branches.length > 0 && !deleteBranches ? (
          <p data-testid="delete-leftover-branch-fate" className="text-sm text-muted-foreground">
            {renderProse(
              leftoverBranchFateProse(branches, deleteBranches, folderPresent),
            )}
          </p>
        ) : null}
        {warning !== null && !deleteBranches ? (
          <p data-testid="delete-leftover-branch-warning" className="text-sm text-muted-foreground">
            {renderProse(warning)}
          </p>
        ) : null}
        {undeletable.map((branch) => (
          <p
            key={branch.name}
            data-testid="delete-leftover-kept-branch"
            className="text-sm text-muted-foreground"
          >
            {renderProse(leftoverKeptBranchProse(branch))}
          </p>
        ))}
      </div>
      {branches.length > 0 && folderPresent ? (
        <CheckboxRow
          id="delete-leftover-branches"
          checked={deleteBranches}
          disabled={wait.pending}
          onCheckedChange={(ticked) => {
            if (folder) setAnswer({ path: folder.path, ticked })
          }}
        >
          {renderProse(branchCheckboxLabel(branches))}
        </CheckboxRow>
      ) : null}
      <ConfirmRefusal refusal={wait.refusal} />
    </Modal>
  )
}

// Keyed by the open, so its selection and its name start empty on each one.
function WorktreesBody({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const state = useDux()
  const { spine } = state
  const projectId = useHeldWhileClosed(open, state.attachWorktreeTarget) ?? ""
  const attachWorktreeEntries = useHeldWhileClosed(open, state.attachWorktreeEntries)
  const attachWorktreeLeftovers = useHeldWhileClosed(open, state.attachWorktreeLeftovers)
  const attachWorktreePersons = useHeldWhileClosed(open, state.attachWorktreePersons)
  const attachWorktreeUnknown = useHeldWhileClosed(open, state.attachWorktreeUnknown)
  const attachWorktreeLoading = useHeldWhileClosed(open, state.attachWorktreeLoading)
  const attachWorktreeError = useHeldWhileClosed(open, state.attachWorktreeError) ?? null
  const attachWorktreeFromPicker = useHeldWhileClosed(open, state.attachWorktreeFromPicker)
  const [selected, setSelected] = useState<string | null>(null)
  const [name, setName] = useState("")
  const [pickedIn, setPickedIn] = useState(projectId)
  if (pickedIn !== projectId) {
    setPickedIn(projectId)
    setSelected(null)
    setName("")
  }

  const project = spine?.projects.find((p) => p.id === projectId)
  // The name it had, kept once the project is gone and the dialog is closing.
  const [projectName, setProjectName] = useState(project?.name ?? "project")
  if (project && project.name !== projectName) setProjectName(project.name)
  const duxs = attachWorktreeEntries.filter((e) => e.maker === "dux")
  const adoptable = duxs.filter((e) => e.adoptable)
  // Removed from here but no agent starts in them: under a former project
  // name, or with their folder gone. Each says why.
  const removableOnly = duxs.filter((e) => e.removal === "offered" && !e.adoptable)
  const attached = duxs.filter(
    (e) => e.removal === "held" && !e.being_removed && e.agent_id !== null,
  )
  // Another project's, or outside dux's worktree folder: each says why.
  const notHere = duxs.filter((e) => e.removal === "elsewhere" && !e.being_removed)
  // Occupied by a non-owning process (e.g. standalone agent or stopping CLI).
  const inUse = duxs.filter(
    (e) => e.removal === "held" && !e.being_removed && e.agent_id === null,
  )
  const unknownMaker = attachWorktreeEntries.filter(
    (e) => e.maker === "unknown" && !e.being_removed,
  )
  const beingRemoved = attachWorktreeEntries.filter((e) => e.being_removed)
  const pickedPersons =
    attachWorktreePersons.find((w) => w.worktree_path === selected && w.unavailable === null) ??
    null

  function agentName(entry: ProjectWorktreeEntryView): string | undefined {
    const session = spine?.sessions.find((s) => s.id === entry.agent_id)
    if (!session) return undefined
    return sessionLabel(session)
  }

  const wait = useConfirmWait(open, projectId, JSON.stringify([selected, name]))
  const empty = name.trim() === ""
  const invalidNonEmpty = !empty && !isValidAgentName(name)
  const disabled = !selected || empty || invalidNonEmpty
  const refusal = !selected
    ? "Pick a worktree no agent works in first."
    : empty
      ? "Type a display name for the agent first."
      : invalidNonEmpty
        ? INVALID_AGENT_NAME
        : null

  function handleSelect(entry: { worktree_path: string }) {
    setSelected(entry.worktree_path)
    if (name.trim() === "") setName(sanitizeAgentName(pathTail(entry.worktree_path)))
  }

  async function handleAttach() {
    if (disabled || !selected || wait.pending) return
    const path = selected
    if (await wait.confirm(() => attachWorktree(projectId, path, name.trim()))) {
      closeAttachWorktree()
    }
  }

  function handleBack() {
    closeAttachWorktree()
    openNewAgentPicker("from_worktree")
  }

  return (
    <Modal
      kind="form"
      open={open}
      vanished={open && project === undefined}
      onClose={closeAttachWorktree}
      onClosed={onClosed}
      size="xl"
      title={
        <>
          Worktrees in <InlineCode>{projectName}</InlineCode>
        </>
      }
      description="This project's worktrees, whoever made them. Pick one that dux or you made and no agent works in to start an agent on its branch. Remove one dux made, or one whose maker dux cannot tell, when you are done with it."
      back={attachWorktreeFromPicker ? { label: "Projects", onSelect: handleBack } : undefined}
      submit={{
        label: "Create agent",
        tone: "primary",
        onSelect: () => void handleAttach(),
        busy: wait.pending,
        disabledReason: refusal,
      }}
    >
      {/* While dux has the adopt, nothing changes what it was asked for; the
        * way out stays. */}
      <fieldset disabled={wait.pending} className="contents">
      <ScrollArea className="h-64 shrink-0 rounded-md border max-md:h-auto max-md:min-h-40 max-md:flex-1">
        <ScrollList scroll="enclosing">
          {attachWorktreeLoading ? (
            <div className="flex h-64 items-center justify-center max-md:h-40">
              <Spinner size="lg" tone="muted" />
            </div>
          ) : attachWorktreeEntries.length === 0 &&
            attachWorktreePersons.length === 0 &&
            attachWorktreeUnknown.length === 0 &&
            attachWorktreeLeftovers.length === 0 ? (
            // The spinner's box, so the dialog keeps its height when the list
            // turns out empty or failed to load.
            <div
              className={
                attachWorktreeError !== null
                  ? "flex h-64 items-center justify-center px-3 max-md:h-40"
                  : "flex h-64 items-center justify-center max-md:h-40"
              }
            >
              {attachWorktreeError !== null ? (
                <ErrorLine shape="block">
                  {typeof attachWorktreeError === "string"
                    ? attachWorktreeError
                    : renderProse(attachWorktreeError)}
                </ErrorLine>
              ) : (
                <EmptyState
                  size="compact"
                  title="This project has no worktrees yet. Create an agent and one appears here."
                />
              )}
            </div>
          ) : (
            <ScrollListRows gap="none" semantics="none">
              {attachWorktreeError !== null ? (
                <div className="p-2">
                  <ErrorLine shape="block">
                    {typeof attachWorktreeError === "string"
                      ? attachWorktreeError
                      : renderProse(attachWorktreeError)}
                  </ErrorLine>
                </div>
              ) : null}
              {adoptable.map((entry) => {
                const isSelected = selected === entry.worktree_path
                return (
                  <div
                    key={entry.worktree_path}
                    className={`flex min-h-11 w-full items-center gap-1 pr-1 md:pointer-coarse:min-h-10 md:not-pointer-coarse:min-h-0 ${
                      wait.pending
                        ? "cursor-not-allowed opacity-70"
                        : isSelected
                          ? "bg-accent"
                          : "hover:bg-accent/60"
                    }`}
                  >
                    <SimpleTooltip content={rowTooltip(entry)}>
                      <button
                        type="button"
                        onClick={() => handleSelect(entry)}
                        className="flex min-h-11 min-w-0 flex-1 items-center gap-x-2.5 px-3 py-2 text-left max-md:flex-wrap disabled:cursor-not-allowed md:pointer-coarse:min-h-10 md:not-pointer-coarse:min-h-0"
                      >
                        <WorktreeRowBody entry={entry} />
                      </button>
                    </SimpleTooltip>
                    <DropdownMenu>
                      <EllipsisMenuTrigger placement="row" aria-label="Worktree actions" />
                      <DropdownMenuContent align="end">
                        <DropdownMenuItem
                          onClick={() => openDeleteWorktree(projectId, entry)}
                        >
                          <Trash2 />
                          Delete worktree…
                        </DropdownMenuItem>
                      </DropdownMenuContent>
                    </DropdownMenu>
                  </div>
                )
              })}
              {removableOnly.map((entry) => (
                <div
                  key={entry.worktree_path}
                  className="flex min-h-11 w-full items-center gap-1 pr-1 md:min-h-0"
                >
                  <div className="flex min-w-0 flex-1 items-center gap-x-2.5 px-3 py-2 max-md:flex-wrap">
                    <WorktreeRowBody entry={entry} />
                  </div>
                  <DropdownMenu>
                    <EllipsisMenuTrigger placement="row" aria-label="Worktree actions" />
                    <DropdownMenuContent align="end">
                      <DropdownMenuItem onClick={() => clipboardWorktree(entry.worktree_path)}>
                        <Copy />
                        Copy path
                      </DropdownMenuItem>
                      <DropdownMenuItem onClick={() => openDeleteWorktree(projectId, entry)}>
                        <Trash2 />
                        Delete worktree…
                      </DropdownMenuItem>
                    </DropdownMenuContent>
                  </DropdownMenu>
                </div>
              ))}
              {attachWorktreePersons.length > 0 ? (
                <>
                  <div className="pt-2">
                    <ModalGroupHeading inset caption="You made these, and dux never removes them. Pick one to start an agent in it.">
                      Your own worktrees
                    </ModalGroupHeading>
                  </div>
                  {attachWorktreePersons.map((worktree) =>
                    worktree.unavailable === null ? (
                      <PersonsWorktreeRow
                        key={worktree.worktree_path}
                        worktree={worktree}
                        selected={selected === worktree.worktree_path}
                        pending={wait.pending}
                        onSelect={() => handleSelect(worktree)}
                      />
                    ) : (
                      <div
                        key={worktree.worktree_path}
                        className="flex min-h-11 cursor-not-allowed items-center gap-x-2.5 px-3 py-2 text-left opacity-70 max-md:flex-wrap md:min-h-0"
                      >
                        <PersonsWorktreeRowBody worktree={worktree} />
                      </div>
                    ),
                  )}
                </>
              ) : null}
              {unknownMaker.length > 0 || attachWorktreeUnknown.length > 0 ? (
                <>
                  <div className="pt-2">
                    <ModalGroupHeading inset caption="Either of you may have made them, so dux starts no agent in them. Each says why. Removing one, where offered, keeps its branch.">
                      dux cannot tell who made these
                    </ModalGroupHeading>
                  </div>
                  {unknownMaker.map((entry) => (
                    <div
                      key={entry.worktree_path}
                      className="flex min-h-11 w-full items-center gap-1 pr-1 md:min-h-0"
                    >
                      <div className="flex min-w-0 flex-1 items-center gap-x-2.5 px-3 py-2 max-md:flex-wrap">
                        <WorktreeRowBody entry={entry} inUse={entry.in_use} />
                      </div>
                      <DropdownMenu>
                        <EllipsisMenuTrigger placement="row" aria-label="Worktree actions" />
                        <DropdownMenuContent align="end">
                          <DropdownMenuItem onClick={() => clipboardWorktree(entry.worktree_path)}>
                            <Copy />
                            Copy path
                          </DropdownMenuItem>
                          {removable(entry) ? (
                            <DropdownMenuItem
                              onClick={() => openDeleteWorktree(projectId, entry)}
                            >
                              <Trash2 />
                              Delete worktree…
                            </DropdownMenuItem>
                          ) : null}
                        </DropdownMenuContent>
                      </DropdownMenu>
                    </div>
                  ))}
                  {attachWorktreeUnknown.map((worktree) => (
                    <div
                      key={worktree.worktree_path}
                      className="flex min-h-11 w-full items-center gap-1 pr-1 md:min-h-0"
                    >
                      <div className="flex min-w-0 flex-1 items-center gap-x-2.5 px-3 py-2 max-md:flex-wrap">
                        <PersonsWorktreeRowBody worktree={worktree} />
                      </div>
                      <DropdownMenu>
                        <EllipsisMenuTrigger placement="row" aria-label="Worktree actions" />
                        <DropdownMenuContent align="end">
                          <DropdownMenuItem onClick={() => clipboardWorktree(worktree.worktree_path)}>
                            <Copy />
                            Copy path
                          </DropdownMenuItem>
                        </DropdownMenuContent>
                      </DropdownMenu>
                    </div>
                  ))}
                </>
              ) : null}
              {attached.length > 0 ? (
                <>
                  <div className="pt-2">
                    <ModalGroupHeading inset caption="To remove one of these, delete the agent holding it.">
                      Already has an agent
                    </ModalGroupHeading>
                  </div>
                  {attached.map((entry) => (
                    <SimpleTooltip
                      key={entry.worktree_path}
                      content={rowTooltip(entry)}
                    >
                      <div className="flex min-h-11 cursor-not-allowed items-center gap-x-2.5 px-3 py-2 text-left opacity-70 max-md:flex-wrap md:min-h-0">
                        <WorktreeRowBody
                          entry={entry}
                          heldBy={agentName(entry)}
                          inUse={entry.in_use}
                        />
                      </div>
                    </SimpleTooltip>
                  ))}
                </>
              ) : null}
              {inUse.length > 0 ? (
                <>
                  <div className="pt-2">
                    <ModalGroupHeading inset caption="Something is still using these. Each row says what; remove one once that has finished.">
                      In use
                    </ModalGroupHeading>
                  </div>
                  {inUse.map((entry) => (
                    <SimpleTooltip
                      key={entry.worktree_path}
                      content={rowTooltip(entry)}
                    >
                      <div className="flex min-h-11 cursor-not-allowed items-center gap-x-2.5 px-3 py-2 text-left opacity-70 max-md:flex-wrap md:min-h-0">
                        <WorktreeRowBody entry={entry} inUse={entry.reason} />
                      </div>
                    </SimpleTooltip>
                  ))}
                </>
              ) : null}
              {notHere.length > 0 ? (
                <>
                  <div className="pt-2">
                    <ModalGroupHeading inset caption="dux made these, and this project does not remove them. Each says why.">
                      Made by dux, not removed here
                    </ModalGroupHeading>
                  </div>
                  {notHere.map((entry) => (
                    <div
                      key={entry.worktree_path}
                      className="flex min-h-11 w-full items-center gap-1 pr-1 md:min-h-0"
                    >
                      <div className="flex min-w-0 flex-1 items-center gap-x-2.5 px-3 py-2 max-md:flex-wrap">
                        <WorktreeRowBody entry={entry} />
                      </div>
                      <DropdownMenu>
                        <EllipsisMenuTrigger placement="row" aria-label="Worktree actions" />
                        <DropdownMenuContent align="end">
                          <DropdownMenuItem onClick={() => clipboardWorktree(entry.worktree_path)}>
                            <Copy />
                            Copy path
                          </DropdownMenuItem>
                        </DropdownMenuContent>
                      </DropdownMenu>
                    </div>
                  ))}
                </>
              ) : null}
              {beingRemoved.length > 0 ? (
                <>
                  <div className="pt-2">
                    <ModalGroupHeading inset caption="Their agents were just deleted. dux removes each one once that agent has stopped.">
                      Being removed
                    </ModalGroupHeading>
                  </div>
                  {beingRemoved.map((entry) => (
                    <SimpleTooltip
                      key={entry.worktree_path}
                      content={rowTooltip(entry)}
                    >
                      <div className="flex min-h-11 cursor-not-allowed items-center gap-x-2.5 px-3 py-2 text-left opacity-70 max-md:flex-wrap md:min-h-0">
                        <WorktreeRowBody entry={entry} />
                      </div>
                    </SimpleTooltip>
                  ))}
                </>
              ) : null}
              {attachWorktreeLeftovers.length > 0 ? (
                <>
                  <div className="pt-2">
                    <ModalGroupHeading inset caption="git let go of these folders, but something was still writing into them when dux deleted them.">
                      Left over after a delete
                    </ModalGroupHeading>
                  </div>
                  {attachWorktreeLeftovers.map((folder) => (
                    <LeftoverRow
                      key={folder.path}
                      projectId={projectId}
                      folder={folder}
                    />
                  ))}
                </>
              ) : null}
            </ScrollListRows>
          )}
        </ScrollList>
      </ScrollArea>

      {selected ? (
        <div className="grid shrink-0 gap-2">
          <FormGroup
            layout="stacked"
            control="single"
            spokenName="Display name"
            help="Display name only: the branch already exists. Any name git accepts for a branch."
            invalid={invalidNonEmpty}
          >
            {(field) => (
              <AgentNameInput
                field={field}
                value={name}
                onChange={(raw) => setName(sanitizeAgentName(raw))}
                onSubmit={() => void handleAttach()}
                placeholder="Display name"
                generating={false}
                autoFocus
              />
            )}
          </FormGroup>
          {project ? <StartsProviderNote provider={project.default_provider} /> : null}
          {pickedPersons !== null ? (
            <DialogCallout kind="caution" data-testid="persons-worktree-caution">
              <p>
                {renderProse(
                  externalWorktreeNoteProse(
                    pickedPersons.worktree_path,
                    pickedPersons.branch_name,
                    project?.startup_command ?? null,
                  ),
                )}
              </p>
            </DialogCallout>
          ) : null}
        </div>
      ) : null}
      </fieldset>
      <ConfirmRefusal refusal={wait.refusal} />

    </Modal>
  )
}

export function WorktreesDialog() {
  const open = useDux().attachWorktreeTarget !== null
  const life = useModalLifetime(open)
  return (
    <>
      {life.mounted ? (
        <WorktreesBody key={life.epoch} open={open} onClosed={life.onClosed} />
      ) : null}
      {/* Siblings, not children: the manager stays open behind a
         confirmation, so cancelling lands the user back on the list. */}
      <ConfirmDeleteWorktree />
      <ConfirmDeleteLeftoverFolder />
    </>
  )
}
