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
import { chip, type Prose, renderProse } from "@/lib/prose"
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
import type { LeftoverFolderView, ProjectWorktreeEntryView } from "@/lib/types"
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
  return (
    <>
      <FolderGit2 className="size-4 shrink-0 text-muted-foreground" />
      {/* Path wraps in full because it disambiguates worktrees; branch truncates. */}
      <div className="flex min-w-0 flex-1 flex-col">
        <span className="truncate font-mono text-sm">{entry.branch_name}</span>
        <span className="text-xs break-all text-muted-foreground">
          {entry.worktree_path}
        </span>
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

// Defaults branch deletion on (unlike the server's `false` default) so a
// leftover branch does not block recreating an agent with the same name.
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
        e.adoptable,
    )
  const entry = target?.entry
  const branch = entry?.branch ?? null
  const wait = useConfirmWait(open, targetPath)

  async function handleConfirm() {
    if (!deleteWorktreeTarget || wait.pending) return
    const { projectId, entry: targetEntry } = deleteWorktreeTarget
    const withBranch = branch !== null && deleteBranch
    if (
      await wait.confirm(() =>
        deleteProjectWorktree(projectId, targetEntry.worktree_path, withBranch),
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
      <div
        data-testid="delete-worktree-confirm"
        className="grid gap-2 text-sm text-destructive"
      >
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
        {branch === null ? (
          <p className="text-muted-foreground">
            This worktree is not on a branch, so there is no branch to keep or
            delete. Only the working directory is removed.
          </p>
        ) : deleteBranch ? (
          <p>
            The branch <InlineCode>{branch}</InlineCode> will be
            deleted with it, forcibly. Any commits on it that are not merged
            anywhere else go too.
          </p>
        ) : (
          <p className="text-muted-foreground">
            The branch <InlineCode>{branch}</InlineCode> is kept.
            Only the working directory is removed.
          </p>
        )}
      </div>
      {branch !== null ? (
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
      <div
        data-testid="delete-leftover-confirm"
        className="grid gap-2 text-sm text-destructive"
      >
        <p>
          {renderProse(
            leftoverDeleteBodyProse(
              folder?.path ?? "",
              folderPresent,
              folder?.left_by !== "manager",
            ),
          )}
        </p>
        {branches.length > 0 ? (
          <p
            data-testid="delete-leftover-branch-fate"
            className={deleteBranches ? undefined : "text-muted-foreground"}
          >
            {renderProse(
              leftoverBranchFateProse(branches, deleteBranches, folderPresent),
            )}
          </p>
        ) : null}
        {undeletable.map((branch) => (
          <p
            key={branch.name}
            data-testid="delete-leftover-kept-branch"
            className="text-muted-foreground"
          >
            {renderProse(leftoverKeptBranchProse(branch))}
          </p>
        ))}
      </div>
      {branches.length > 0 ? (
        <div className="grid gap-2">
          {folderPresent ? (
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
          {warning !== null ? (
            <p
              data-testid="delete-leftover-branch-warning"
              className="text-sm text-destructive"
            >
              {renderProse(warning)}
            </p>
          ) : null}
        </div>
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
  const adoptable = attachWorktreeEntries.filter((e) => e.adoptable)
  const attached = attachWorktreeEntries.filter(
    (e) => !e.adoptable && !e.being_removed && e.agent_id !== null,
  )
  // Occupied by a non-owning process (e.g. standalone agent or stopping CLI).
  const inUse = attachWorktreeEntries.filter(
    (e) => !e.adoptable && !e.being_removed && e.agent_id === null,
  )
  const beingRemoved = attachWorktreeEntries.filter((e) => e.being_removed)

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
    ? "Pick an unused worktree first."
    : empty
      ? "Type a display name for the agent first."
      : invalidNonEmpty
        ? INVALID_AGENT_NAME
        : null

  function handleSelect(entry: ProjectWorktreeEntryView) {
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
      description="Every worktree dux manages for this project. Pick an unused one to start an agent on its existing branch, or remove one you are done with."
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
              <Spinner kind="glyph" size="lg" tone="muted" />
            </div>
          ) : adoptable.length === 0 &&
            attached.length === 0 &&
            inUse.length === 0 &&
            beingRemoved.length === 0 &&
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
                  title="This project has no worktrees dux manages yet. Create an agent and one appears here."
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
