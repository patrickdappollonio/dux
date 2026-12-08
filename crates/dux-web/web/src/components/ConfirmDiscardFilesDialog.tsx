import { TriangleAlert } from "lucide-react"
import { useEffect, useMemo, useRef, useState } from "react"

import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { Modal } from "@/components/modal"
import { Notice } from "@/components/Notice"
import { useConfirmWait } from "@/hooks/use-confirm-wait"
import {
  changedFileCount,
  countWords,
  deletableFileCount,
  fileStatusMeta,
  isFolderRow,
} from "@/lib/changedFiles"
import { formatRegularCount } from "@/lib/formatRegularCount"
import {
  bareRepositoriesKept,
  changedWhileOpen,
  discardConfirmation,
  discardLeftOutReason,
  firstChangedKind,
  plainDiscardBody,
  plainDiscardTitle,
  singleDiscardCopy,
} from "@/lib/discardOutcome"
import type { DiscardConfirmation } from "@/lib/git"
import { notifyWarning } from "@/lib/notify"
import { joinProse, prose, renderProse, type Prose } from "@/lib/prose"
import type { ConfirmAnswer } from "@/lib/store"
import type { ChangedFileView } from "@/lib/types"

const NO_TARGETS: ChangedFileView[] = []
const NO_REASONS: Prose[] = []
const NO_BARE: string[] = []
const EMPTY_SUMMARY = {
  bare: NO_BARE,
  filesInBare: 0,
  untracked: 0,
  tracked: 0,
  repositories: 0,
  folders: 0,
  nestedInside: 0,
  worktreesInside: 0,
}

interface Props {
  open: boolean
  plainFolder?: boolean
  sessionId: string
  paths: string[]
  unstaged: ChangedFileView[]
  onCancel: () => void
  // Called with discardable paths and each folder's kind/count as confirmed at open.
  onConfirm: (
    paths: string[],
    confirmations: Record<string, DiscardConfirmation>,
  ) => Promise<ConfirmAnswer> | void
}

// Snapshots selected rows on open so copy and confirmation match what the user
// reviewed; closes with a warning if a folder changes kind or grows while open.
export function ConfirmDiscardFilesDialog({
  open,
  plainFolder = false,
  sessionId,
  paths,
  unstaged,
  onCancel,
  onConfirm,
}: Props) {
  const [openedOn, setOpenedOn] = useState<ChangedFileView[] | null>(null)
  if (open && openedOn === null) {
    const checked = new Set(paths)
    setOpenedOn(paths.length === 0 ? NO_TARGETS : unstaged.filter((f) => checked.has(f.path)))
  } else if (!open && openedOn !== null) {
    setOpenedOn(null)
  }
  const rows = openedOn ?? NO_TARGETS
  const changed = useMemo(
    () => (open && !plainFolder ? firstChangedKind(rows, unstaged) : null),
    [open, plainFolder, rows, unstaged],
  )
  useEffect(() => {
    if (changed === null) return
    notifyWarning(changedWhileOpen(changed.before, changed.now))
    onCancel()
  }, [changed, onCancel])
  // Memoized because the dialog stays mounted beside potentially huge unstaged lists.
  const summary = useMemo(() => {
    if (rows.length === 0) {
      return { ...EMPTY_SUMMARY, targets: NO_TARGETS, leftOut: NO_REASONS }
    }
    const present = new Set(unstaged.map((f) => f.path))
    const selected = rows.filter((f) => present.has(f.path))
    const leftOut: Prose[] = []
    const targets: ChangedFileView[] = []
    for (const f of selected) {
      const reason = discardLeftOutReason(f)
      if (reason === null) targets.push(f)
      else leftOut.push(reason)
    }
    let untracked = 0
    let tracked = 0
    let repositories = 0
    let folders = 0
    let nestedInside = 0
    let worktreesInside = 0
    const bare: string[] = []
    let filesInBare = 0
    for (const f of targets) {
      if (f.kind === "nested_repository") {
        repositories += 1
      } else if (fileStatusMeta(f.status).kind === "untracked") {
        untracked += deletableFileCount(f)
        if (f.kind === "directory") {
          folders += 1
          nestedInside += f.nested_repositories ?? 0
          worktreesInside += f.linked_worktrees ?? 0
          bare.push(...(f.bare_repositories ?? []))
          filesInBare += f.files_in_bare_repositories ?? 0
        }
      } else {
        tracked += changedFileCount(f)
      }
    }
    return {
      targets,
      leftOut,
      bare,
      filesInBare,
      untracked,
      tracked,
      repositories,
      folders,
      nestedInside,
      worktreesInside,
    }
  }, [rows, unstaged])
  const {
    targets,
    leftOut,
    bare,
    filesInBare,
    untracked,
    tracked,
    repositories,
    folders,
    nestedInside,
    worktreesInside,
  } = summary

  const deleted = `${countWords(untracked, "untracked file", "untracked files")} will be permanently DELETED from disk`
  const restored = `${countWords(tracked, "tracked file", "tracked files")} will be restored to ${
    tracked === 1 ? "its" : "their"
  } last committed state`
  const outcomes = [
    untracked > 0 ? deleted : null,
    tracked > 0 ? restored : null,
  ].filter((part): part is string => part !== null)
  const sentences: string[] = []
  if (outcomes.length > 0) sentences.push(`${outcomes.join(", and ")}.`)
  if (repositories > 0) {
    sentences.push(
      `${countWords(repositories, "repository of its own", "repositories of their own")} will be deleted whole, including ${
        repositories === 1 ? "its" : "their"
      } history and any commits not pushed anywhere else.`,
    )
  }
  if (folders > 0) {
    sentences.push("Files the repository ignores inside the folders are kept.")
    if (nestedInside > 0) {
      sentences.push(
        `The ${countWords(nestedInside, "nested repository", "nested repositories")} inside them ${
          nestedInside === 1 ? "is" : "are"
        } kept.`,
      )
    }
    if (worktreesInside > 0) {
      sentences.push(
        `The ${countWords(
          worktreesInside,
          "worktree of this repository",
          "worktrees of this repository",
        )} inside them ${worktreesInside === 1 ? "is" : "are"} kept.`,
      )
    }
  }
  const leftOutSentence: Prose | null =
    leftOut.length > 0
      ? prose`${formatRegularCount(leftOut.length, "selected row")} ${
          leftOut.length === 1 ? "is" : "are"
        } left out: ${joinProse(leftOut, "; ")}.`
      : null
  const bareKept = bareRepositoriesKept(bare, filesInBare, "them")
  const closing = "This action cannot be undone."
  const plainFiles = plainFolder ? targets.filter((f) => !isFolderRow(f)).length : 0
  const plainFolders = plainFolder ? targets.filter((f) => isFolderRow(f)).length : 0
  const plainTarget = { kind: "many", files: plainFiles, folders: plainFolders } as const
  const single =
    targets.length === 1 && leftOut.length === 0
      ? singleDiscardCopy(targets[0]!, { plainFolder })
      : null
  const body = sentences.join(" ")
  const dialogOpen = open && changed === null
  const vanished = targets.length + leftOut.length === 0
  const waitOpen = dialogOpen && !vanished
  const waitTarget = dialogOpen ? sessionId : null
  const { pending, refusal, refusalRetryable, confirm } = useConfirmWait(waitOpen, waitTarget)
  const [warningRefusal, setWarningRefusal] = useState(false)
  const openingKey = waitOpen ? waitTarget : null
  const openingRef = useRef(openingKey)
  useEffect(() => {
    openingRef.current = openingKey
  }, [openingKey])

  async function handleConfirm() {
    const nextPaths = targets.map((f) => f.path)
    const confirmations = Object.fromEntries(
      targets.flatMap((f) => (f.kind ? [[f.path, discardConfirmation(f)]] : [])),
    )
    const sentFor = openingKey
    setWarningRefusal(false)
    if (
      await confirm(async () => {
        const answer = (await onConfirm(nextPaths, confirmations)) ?? { kind: "went" }
        if (openingRef.current === sentFor) {
          setWarningRefusal(answer.kind === "refused" && answer.notice === "warning")
        }
        return answer
      })
    ) {
      onCancel()
    }
  }

  return (
    <Modal
      kind="confirm"
      open={dialogOpen}
      vanished={vanished}
      onClose={onCancel}
      row={{ sessionId }}
      title={
        single
          ? renderProse(single.title)
          : plainFolder
            ? renderProse(plainDiscardTitle(plainTarget))
            : `Discard changes to ${formatRegularCount(
                targets.reduce((sum, f) => sum + changedFileCount(f), 0),
                "file",
              )}?`
      }
      cancelLabel="Cancel"
      confirm={{
        label: single?.confirmLabel ?? "Discard",
        tone: "destructive",
        busy: pending,
        disabledReason:
          targets.length === 0
            ? "Every selected row is left out, so there is nothing to discard."
            : null,
        onSelect: () => void handleConfirm(),
      }}
    >
      <p className="text-sm text-destructive">
        {single ? (
          renderProse(single.body)
        ) : plainFolder ? (
          renderProse(plainDiscardBody(plainTarget))
        ) : (
          <>
            {body}
            {bareKept && <> {renderProse(bareKept)}</>}
            {leftOutSentence && <> {renderProse(leftOutSentence)}</>} {closing}
          </>
        )}
      </p>
      {refusal !== null && (refusalRetryable || warningRefusal) ? (
        <Notice
          shape="box"
          tone="warning"
          icon={TriangleAlert}
          title={refusalRetryable ? "Try again in a moment" : undefined}
          announce="alert"
        >
          {typeof refusal === "string" ? refusal : renderProse(refusal)}
        </Notice>
      ) : (
        <ConfirmRefusal refusal={refusal} />
      )}
    </Modal>
  )
}
