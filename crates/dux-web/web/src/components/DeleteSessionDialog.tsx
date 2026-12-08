import { useEffect, useRef, useState, type ReactNode, type RefObject } from "react"
import { Check, CircleAlert, TriangleAlert } from "lucide-react"
import { Spinner } from "@/components/Spinner"
import { CheckboxRow } from "@/components/CheckboxRow"
import { ErrorLine } from "@/components/ErrorLine"
import { Notice } from "@/components/Notice"
import { WorktreeFilesNote } from "@/components/WorktreeFilesNote"
import { InlineCode } from "@/components/ui/inline-code"
import { AttachedSection } from "@/components/AttachedSection"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import { Modal } from "@/components/modal"
import { useAttachedOverride } from "@/hooks/use-attached-override"
import { folderWorkspace, managedWorkspace, sessionLabel } from "@/lib/agentWorkspace"
import {
  boxCountFailures,
  branchesCheckFailedProse,
  branchesCheckedProse,
  currentBranchCheckFailedProse,
  branchesCheckingProse,
  currentBranchLabelProse,
  branchLossProse,
  currentBranchWarningProse,
  folderBoxLabelProse,
  folderFilesProse,
  otherBranchesLabelProse,
  otherBranchesWarningProse,
  protectedBranchesProse,
  type UnpushedAnswer,
  uncommittedAnswer,
  worktreeFilesNote,
} from "@/lib/deleteAgent"
import { errorNotice } from "@/lib/jsonRequest"
import type { Notice as NoticeText } from "@/lib/notify"
import { joinProse, type Prose, renderProse } from "@/lib/prose"
import { cn } from "@/lib/utils"
import {
  type BranchBoxAnswer,
  type BranchOffer,
  type DeleteBranchAnswers,
  type FolderFilesReply,
  type OfferedBranch,
  sessionsApi,
} from "@/lib/sessionsApi"
import { closeDelete, deleteSession, useDux } from "@/lib/store"

// Branch offer lifecycle; checkboxes are enabled only once `ready` pins each
// offered branch to the commit OID the server inspected.
type OfferState =
  | { state: "pending" }
  | { state: "failed"; notice: NoticeText }
  | { state: "ready"; offer: BranchOffer }

const PENDING: OfferState = { state: "pending" }

// Missing `current` on a non-protected branch means git could not read it.
function currentBranchFailed(offer: BranchOffer): boolean {
  return offer.current === null && !offer.protected.includes(offer.current_name)
}

// Summary state for the branch-check pill; `none` means only protected
// branches exist (no checkboxes offered), whereas `failed` covers read/count errors.
type BranchCheck =
  | { state: "pending" }
  | { state: "checked"; prose: Prose; losesCommits: boolean }
  | { state: "none"; prose: Prose }
  | { state: "failed"; prose: Prose }

const REASON_SLOT = "\0"

function withProseReason(template: Prose, reason: Prose): Prose {
  const pieces: Prose[] = []
  for (const segment of template) {
    if (typeof segment !== "string" || !segment.includes(REASON_SLOT)) {
      pieces.push([segment])
      continue
    }
    segment.split(REASON_SLOT).forEach((part, index) => {
      if (index > 0) pieces.push(reason)
      if (part !== "") pieces.push([part])
    })
  }
  return joinProse(pieces, "")
}

function branchCheck(offer: OfferState): BranchCheck {
  if (offer.state === "pending") return offer
  if (offer.state === "failed") {
    return {
      state: "failed",
      prose:
        typeof offer.notice === "string"
          ? branchesCheckFailedProse(offer.notice)
          : withProseReason(branchesCheckFailedProse(REASON_SLOT), offer.notice),
    }
  }
  const ready = offer.offer
  if (currentBranchFailed(ready))
    return {
      state: "failed",
      prose: currentBranchCheckFailedProse(
        ready.current_name,
        "git could not read the branch",
      ),
    }
  const answer = branchesCheckedProse(
    ready.current?.name ?? null,
    lossAnswer(ready.current_unpushed, ready.current_unpushed_error),
    ready.others.map((other) => other.name),
    lossAnswer(ready.others_unpushed, ready.others_unpushed_error),
    lossAnswer(ready.both_unpushed, ready.both_unpushed_error),
  )
  if ("failed" in answer) return { state: "failed", prose: answer.failed }
  return answer.ok === null
    ? { state: "none", prose: protectedBranchesProse(ready.protected) }
    : { state: "checked", ...answer.ok }
}

// Keyed by session id so switching targets never displays a previous agent's offer.
interface OfferEntry {
  target: string
  offer: OfferState
}

function lossAnswer(
  count: { count: number; has_remote_refs: boolean } | null,
  error: string | null,
): UnpushedAnswer {
  return count ?? { failed: error ?? "no count came back" }
}

// Per-box count failure reasons as `[current, others]`; a non-null entry disables that box.
function countFailures(offer: BranchOffer): [string | null, string | null] {
  return boxCountFailures(
    offer.current === null
      ? null
      : lossAnswer(offer.current_unpushed, offer.current_unpushed_error),
    offer.others.length === 0
      ? null
      : lossAnswer(offer.others_unpushed, offer.others_unpushed_error),
    lossAnswer(offer.both_unpushed, offer.both_unpushed_error),
  )
}

function worktreeFiles(offer: OfferState, agent: string) {
  if (offer.state === "failed") {
    return typeof offer.notice === "string"
      ? worktreeFilesNote(agent, { failed: offer.notice })
      : {
          prose: withProseReason(
            worktreeFilesNote(agent, { failed: REASON_SLOT })!.prose,
            offer.notice,
          ),
          tone: "failed" as const,
        }
  }
  return worktreeFilesNote(
    agent,
    offer.state === "pending"
      ? null
      : uncommittedAnswer(
          offer.offer.uncommitted_files,
          offer.offer.uncommitted_files_error,
        ),
  )
}

function lossProse(
  offer: BranchOffer,
  deleteCurrent: boolean,
  deleteOthers: boolean,
): Prose | null {
  const current = deleteCurrent ? offer.current : null
  const others = deleteOthers ? offer.others : []
  const deleted = [
    ...(current ? [current.name] : []),
    ...others.map((other) => other.name),
  ]
  if (deleted.length === 0) return null
  const lost =
    current && others.length > 0
      ? lossAnswer(offer.both_unpushed, offer.both_unpushed_error)
      : current
        ? lossAnswer(offer.current_unpushed, offer.current_unpushed_error)
        : lossAnswer(offer.others_unpushed, offer.others_unpushed_error)
  return branchLossProse(deleted, lost)
}

function currentDefault(current: OfferedBranch): boolean {
  return current.origin === "dux" || current.origin === "after"
}

function othersDefault(others: OfferedBranch[]): boolean {
  return others.length > 0 && others.every((other) => other.origin === "dux")
}

function boxAnswer(branches: OfferedBranch[], ticked: boolean): BranchBoxAnswer {
  return {
    delete: ticked,
    branches: ticked ? branches.map(({ name, oid }) => ({ name, oid })) : [],
    offered: branches.map(({ name }) => name),
  }
}

function unchecked(
  why: "pending" | "failed" | "not_offered",
): BranchBoxAnswer {
  return { delete: false, branches: [], unchecked: why }
}

// Always populates both `current` and `others` (using `unchecked` when not
// answerable), because omitting a box lets the server fall back to its own rule.
function branchAnswers(
  offer: OfferState,
  deleteCurrent: boolean,
  deleteOthers: boolean,
): DeleteBranchAnswers {
  if (offer.state !== "ready") {
    const why = unchecked(offer.state)
    return { current: why, others: why }
  }
  // Uses the branch snapshot from the offer, not live worktree state.
  const { current, others } = offer.offer
  const [currentUncounted, othersUncounted] = countFailures(offer.offer)
  return {
    current: current
      ? currentUncounted !== null
        ? unchecked("failed")
        : boxAnswer([current], deleteCurrent)
      : unchecked(currentBranchFailed(offer.offer) ? "failed" : "not_offered"),
    others:
      others.length === 0
        ? unchecked("not_offered")
        : othersUncounted !== null
          ? unchecked("failed")
          : boxAnswer(others, deleteOthers),
  }
}

// Animates height via CSS grid rows; top padding lives inside so closed collapses to 0px.
function Collapse({ open, children }: { open: boolean; children: ReactNode }) {
  return (
    <div
      className={cn(
        "grid transition-[grid-template-rows,opacity] duration-200 ease-out motion-reduce:transition-none",
        open ? "grid-rows-[1fr] opacity-100" : "grid-rows-[0fr] opacity-0",
      )}
      aria-hidden={!open}
      inert={!open}
    >
      <div className="min-h-0 overflow-hidden">
        <div className="flex flex-col gap-4 pt-4">{children}</div>
      </div>
    </div>
  )
}

function AnimatedHeight({ children }: { children: ReactNode }) {
  const inner = useRef<HTMLDivElement>(null)
  const [height, setHeight] = useState<number | null>(null)
  useEffect(() => {
    const el = inner.current
    if (!el || typeof ResizeObserver === "undefined") return
    const observer = new ResizeObserver((entries) => {
      const box = entries[entries.length - 1]?.borderBoxSize?.[0]
      setHeight(box ? box.blockSize : el.getBoundingClientRect().height)
    })
    observer.observe(el)
    return () => observer.disconnect()
  }, [])
  return (
    <div
      className="overflow-hidden transition-[height] duration-200 ease-out motion-reduce:transition-none"
      style={height === null ? undefined : { height }}
    >
      <div ref={inner} className="flex flex-col items-start">
        {children}
      </div>
    </div>
  )
}

function useWrapped(el: RefObject<HTMLElement | null>): boolean {
  const [wrapped, setWrapped] = useState(false)
  useEffect(() => {
    const node = el.current
    if (!node || typeof ResizeObserver === "undefined") return
    const observer = new ResizeObserver((entries) => {
      const box = entries[entries.length - 1]?.borderBoxSize?.[0]
      const height = box ? box.blockSize : node.getBoundingClientRect().height
      const line = parseFloat(getComputedStyle(node).lineHeight)
      setWrapped(Number.isFinite(line) && height > line * 1.5)
    })
    observer.observe(node)
    return () => observer.disconnect()
  }, [el])
  return wrapped
}

// Reserves a two-line pill height from frame one to avoid layout shift:
// 10px vertical padding + 2px border + 1px extra for an inline code chip.
const PILL_SLOT = "min-h-[calc(2*var(--text-xs)*var(--text-xs--line-height)+13px)]"

const QUIET_PILL = "border-border/60 bg-muted/40 text-muted-foreground"
const WARNING_PILL = "border-dux-warning/30 bg-dux-warning/10"

function BranchCheckPill({ check }: { check: BranchCheck }) {
  const text = useRef<HTMLSpanElement>(null)
  const wrapped = useWrapped(text)
  const [icon, prose, tone] =
    check.state === "pending"
      ? [
          <span className="mt-px flex">
            <Spinner kind="ring" size="sm" />
          </span>,
          branchesCheckingProse(),
          QUIET_PILL,
        ]
      : check.state === "none" ||
          (check.state === "checked" && !check.losesCommits)
        ? [
            <Check className="mt-px size-3.5 shrink-0" />,
            check.prose,
            QUIET_PILL,
          ]
        : [
            <CircleAlert className="mt-px size-3.5 shrink-0 text-dux-warning" />,
            check.prose,
            WARNING_PILL,
          ]
  return (
    <div
      role="status"
      className={cn(
        "flex items-start gap-1.5 self-start border px-2.5 py-[5px] text-xs",
        check.state === "failed" || wrapped ? "rounded-lg" : "rounded-full",
        tone,
      )}
    >
      {icon}
      <span ref={text} className="min-w-0">
        {renderProse(prose)}
      </span>
    </div>
  )
}

function BranchWarning({ prose }: { prose: Prose | null }) {
  if (prose === null || prose.length === 0) return null
  return <p className="text-sm text-destructive">{renderProse(prose)}</p>
}

export function DeleteSessionDialog() {
  const { deleteTarget, spine } = useDux()
  const [deleteWorktree, setDeleteWorktree] = useState(false)
  // `null` means untouched so each agent uses its own branch default.
  const [currentAnswer, setCurrentAnswer] = useState<boolean | null>(null)
  const [othersAnswer, setOthersAnswer] = useState<boolean | null>(null)
  const [entry, setEntry] = useState<OfferEntry | null>(null)
  const [deleteFolder, setDeleteFolder] = useState(true)
  const [folderFiles, setFolderFiles] = useState<
    | { target: string; state: "ready"; reply: FolderFilesReply }
    | { target: string; state: "failed"; notice: NoticeText }
    | null
  >(null)

  const session = spine?.sessions.find((s) => s.id === deleteTarget)
  const ours = entry !== null && entry.target === deleteTarget ? entry : null
  const offer = ours?.offer ?? PENDING
  const name = session ? sessionLabel(session) : undefined
  const managed = session ? managedWorkspace(session.workspace) : null
  const folder = session ? folderWorkspace(session.workspace) : null
  const ready = offer.state === "ready" ? offer.offer : null
  const current = ready?.current ?? null
  const others = ready?.others ?? []
  const own = ready?.protected ?? []
  const [currentUncounted, othersUncounted] = ready
    ? countFailures(ready)
    : [null, null]
  const currentAnswerable = current !== null && currentUncounted === null
  const othersAnswerable = others.length > 0 && othersUncounted === null
  const deleteCurrent =
    current && currentAnswerable
      ? (currentAnswer ?? currentDefault(current))
      : false
  const deleteOthers = othersAnswerable
    ? (othersAnswer ?? othersDefault(others))
    : false
  const check = branchCheck(offer)
  const files = managed ? worktreeFiles(offer, name ?? managed.branch_name) : null
  // Hidden only for protected branches; read failures keep the box visible and disabled.
  const firstBoxShown =
    ready === null || current !== null || currentBranchFailed(ready)

  const createdFolder = folder?.created_by_dux === true ? folder : null
  const currentFolderFiles =
    folderFiles !== null && folderFiles.target === deleteTarget ? folderFiles : null
  const filesWarning =
    createdFolder !== null && deleteFolder && currentFolderFiles?.state === "ready"
      ? folderFilesProse(currentFolderFiles.reply.files)
      : null
  const filesError =
    createdFolder !== null && deleteFolder && currentFolderFiles?.state === "failed"
      ? currentFolderFiles.notice
      : null

  function reset() {
    setDeleteFolder(true)
    setFolderFiles(null)
    setDeleteWorktree(false)
    setCurrentAnswer(null)
    setOthersAnswer(null)
    setEntry(null)
  }

  const isOpen = deleteTarget !== null && session !== undefined

  const { blockers, pending, cancelRef, confirm } = useAttachedOverride(
    isOpen,
    deleteTarget,
  )

  // Prefetched once on dialog open so toggling the worktree box does not re-query git.
  const askOffer = isOpen && managed !== null
  const asked = ours !== null
  useEffect(() => {
    if (!askOffer || !deleteTarget || asked) return
    let live = true
    const answered = (next: OfferState) => {
      if (live) setEntry({ target: deleteTarget, offer: next })
    }
    sessionsApi
      .branchUnpushed(deleteTarget)
      .then((answer) => answered({ state: "ready", offer: answer }))
      .catch((e: unknown) =>
        answered({
          state: "failed",
          notice: errorNotice(e, "the request failed"),
        }),
      )
    return () => {
      live = false
    }
  }, [askOffer, deleteTarget, asked])

  const askFiles = isOpen && createdFolder !== null
  useEffect(() => {
    if (!askFiles || !deleteTarget) return
    let live = true
    sessionsApi
      .folderFiles(deleteTarget)
      .then((reply) => {
        if (live) setFolderFiles({ target: deleteTarget, state: "ready", reply })
      })
      .catch((e: unknown) => {
        if (live) {
          setFolderFiles({
            target: deleteTarget,
            state: "failed",
            notice: errorNotice(e, "dux could not count the files in the folder."),
          })
        }
      })
    return () => {
      live = false
    }
  }, [askFiles, deleteTarget])

  async function handleConfirm() {
    if (!deleteTarget) return
    // The server REFUSES a worktree-removing delete on a standalone agent, and this
    // component outlives an open, so a leftover tick would wedge it with no control.
    const removeWorktree = managed ? deleteWorktree : false
    const branchesToSend =
      removeWorktree && managed
        ? branchAnswers(offer, deleteCurrent, deleteOthers)
        : null
    const target = deleteTarget
    const folderAnswer = createdFolder !== null ? deleteFolder : null
    const done = await confirm((accepted) =>
      deleteSession(target, removeWorktree, branchesToSend, accepted, folderAnswer),
    )
    if (!done) return
    reset()
    closeDelete()
  }

  // The component stays mounted across opens, so every close, a vanished
  // target's included, resets the boxes, or the next confirm opens pre-checked.
  function handleClose() {
    reset()
    closeDelete()
  }

  return (
    <Modal
      kind="confirm"
      open={deleteTarget !== null}
      vanished={session === undefined}
      onClose={handleClose}
      row={deleteTarget === null ? null : { sessionId: deleteTarget }}
      title="Delete agent?"
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb: "Delete",
        blockers,
        pending,
        onConfirm: () => void handleConfirm(),
      })}
    >
      <p className="text-sm text-muted-foreground">
        This removes the agent session <InlineCode>{name}</InlineCode> from
        dux.
      </p>
      {createdFolder !== null && (
        <div className="flex flex-col gap-3">
          <CheckboxRow
            id="delete-folder"
            checked={deleteFolder}
            onCheckedChange={setDeleteFolder}
          >
            {renderProse(folderBoxLabelProse(createdFolder.folder_label))}
          </CheckboxRow>
          {filesWarning !== null && (
            <Notice shape="box" tone="warning" icon={TriangleAlert} announce="static">
              {renderProse(filesWarning)}
            </Notice>
          )}
          {filesError !== null && (
            <ErrorLine shape="block" announce="silent">
              {typeof filesError === "string" ? filesError : renderProse(filesError)}
            </ErrorLine>
          )}
        </div>
      )}
      {folder && createdFolder === null && (
        <p className="text-sm text-muted-foreground">
          Its folder <InlineCode>{folder.folder_label}</InlineCode> is left
          untouched: dux never moves or removes a folder you chose for a
          standalone agent. Anything the agent wrote there is still there.
        </p>
      )}
      {managed && (
        // One child of the modal's body, so the rows collapsing inside it
        // take their spacing with them instead of leaving a gap behind.
        <div className="flex flex-col">
          <CheckboxRow
            id="delete-worktree"
            checked={deleteWorktree}
            onCheckedChange={setDeleteWorktree}
          >
            Also delete the git worktree (irreversible)
          </CheckboxRow>
          {/* Hidden until worktree deletion is checked: git refuses to delete a checked-out branch. */}
          <Collapse open={deleteWorktree}>
            <WorktreeFilesNote note={files} />
            {firstBoxShown && (
              <CheckboxRow
                id="delete-branch"
                checked={deleteCurrent}
                disabled={!currentAnswerable}
                onCheckedChange={setCurrentAnswer}
              >
                {renderProse(
                  currentBranchLabelProse(
                    current?.name ?? ready?.current_name ?? managed.branch_name,
                  ),
                )}
              </CheckboxRow>
            )}
            {ready && current && (
              <BranchWarning prose={currentBranchWarningProse(current.origin)} />
            )}
            {ready && others.length > 0 && (
              <>
                <CheckboxRow
                  id="delete-other-branches"
                  checked={deleteOthers}
                  disabled={!othersAnswerable}
                  onCheckedChange={setOthersAnswer}
                >
                  {renderProse(
                    otherBranchesLabelProse(others.map((o) => o.name)),
                  )}
                </CheckboxRow>
                <BranchWarning
                  prose={otherBranchesWarningProse(others, deleteOthers)}
                />
              </>
            )}
            {ready && (
              <BranchWarning
                prose={lossProse(ready, deleteCurrent, deleteOthers)}
              />
            )}
            {/* The pill already says it when it is all there is to say. */}
            {own.length > 0 && check.state !== "none" && (
              <p className="text-sm text-muted-foreground">
                {renderProse(protectedBranchesProse(own))}
              </p>
            )}
          </Collapse>
          <div className="pt-4">
            <div data-slot="branch-check-slot" className={PILL_SLOT}>
              <AnimatedHeight>
                <BranchCheckPill check={check} />
              </AnimatedHeight>
            </div>
          </div>
        </div>
      )}
      <AttachedSection blockers={blockers} />
    </Modal>
  )
}
