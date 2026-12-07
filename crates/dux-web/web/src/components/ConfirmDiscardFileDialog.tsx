import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { Modal } from "@/components/modal"
import { InlineCode } from "@/components/ui/inline-code"
import { useConfirmWait } from "@/hooks/use-confirm-wait"
import { useEffect } from "react"

import { isPlainFolderChanges } from "@/lib/agentWorkspace"
import { countWords, deletableFileCount, isFolderRow } from "@/lib/changedFiles"
import { useExpansions } from "@/lib/changesExpansion"
import { loadedChildren } from "@/lib/changesTree"
import {
  bareRepositoriesKept,
  changedSinceOpened,
  changedWhileOpen,
} from "@/lib/discardOutcome"
import { renderProse } from "@/lib/prose"
import { notifyWarning } from "@/lib/notify"
import { closeDiscard, discardFile, useDux } from "@/lib/store"

export function ConfirmDiscardFileDialog() {
  const { discardTarget, changes, spine } = useDux()
  const expansions = useExpansions(discardTarget?.sessionId ?? "")
  const session =
    discardTarget !== null
      ? spine?.sessions.find((s) => s.id === discardTarget.sessionId)
      : undefined
  const plainFolder = session !== undefined && isPlainFolderChanges(session.workspace)

  const live =
    discardTarget !== null && changes.sessionId === discardTarget.sessionId
      ? (changes.unstaged.find((f) => f.path === discardTarget.path) ??
        loadedChildren(expansions, "unstaged", changes.unstaged).find(
          (f) => f.path === discardTarget.path,
        ))
      : undefined
  // Close with a warning if the target's kind or count changed since opening,
  // rather than silently re-wording a confirmation under the user's click.
  const changedKind =
    !plainFolder &&
    discardTarget !== null &&
    live !== undefined &&
    changedSinceOpened(discardTarget.row, live)
  useEffect(() => {
    if (!changedKind || discardTarget === null || live === undefined) return
    notifyWarning(changedWhileOpen(discardTarget.row, live))
    closeDiscard()
  }, [changedKind, discardTarget, live])
  const path = discardTarget?.path ?? ""
  const untracked = discardTarget?.untracked ?? false
  const row = discardTarget?.row
  const kind = row?.kind
  const plainName = row && isFolderRow(row) ? `${path}/` : path
  const bareKept = bareRepositoriesKept(
    row?.bare_repositories ?? [],
    row?.files_in_bare_repositories ?? 0,
    "it",
  )

  const { pending, refusal, confirm } = useConfirmWait(
    discardTarget !== null && live !== undefined,
    discardTarget && `${discardTarget.sessionId}/${discardTarget.path}`,
  )

  async function handleConfirm() {
    if (!discardTarget) return
    const { sessionId, row: confirmed } = discardTarget
    if (await confirm(() => discardFile(sessionId, confirmed))) closeDiscard()
  }

  return (
    <Modal
      kind="confirm"
      open={discardTarget !== null && !changedKind}
      vanished={live === undefined}
      onClose={closeDiscard}
      row={discardTarget && { sessionId: discardTarget.sessionId }}
      title={
        plainFolder ? (
          <>
            Discard <InlineCode>{plainName}</InlineCode>?
          </>
        ) : kind === "directory" ? (
          <>
            Delete the untracked folder <InlineCode>{`${path}/`}</InlineCode>?
          </>
        ) : kind === "nested_repository" ? (
          <>
            Delete <InlineCode>{`${path}/`}</InlineCode>?
          </>
        ) : (
          <>
            Discard changes to <InlineCode>{path}</InlineCode>?
          </>
        )
      }
      cancelLabel="Cancel"
      confirm={{
        label: plainFolder ? "Discard" : kind ? "Delete" : "Discard",
        tone: "destructive",
        busy: pending,
        onSelect: () => void handleConfirm(),
      }}
    >
      <p className="text-sm text-destructive">
        {plainFolder ? (
          <>
            <InlineCode>{plainName}</InlineCode> will be permanently DELETED from disk.
            This action cannot be undone.
          </>
        ) : kind === "directory" ? (
          <>
            The {countWords(row ? deletableFileCount(row) : 0, "file", "files")} inside{" "}
            <InlineCode>{`${path}/`}</InlineCode> will be permanently DELETED from disk.
            Files the repository ignores inside it are kept.
            {bareKept && <> {renderProse(bareKept)}</>}
            {(row?.nested_repositories ?? 0) > 0 && (
              <>
                {" "}
                The{" "}
                {countWords(
                  row?.nested_repositories ?? 0,
                  "nested repository",
                  "nested repositories",
                )}{" "}
                inside it {row?.nested_repositories === 1 ? "is" : "are"} kept.
              </>
            )}
            {(row?.linked_worktrees ?? 0) > 0 && (
              <>
                {" "}
                The{" "}
                {countWords(
                  row?.linked_worktrees ?? 0,
                  "worktree of this repository",
                  "worktrees of this repository",
                )}{" "}
                inside it {row?.linked_worktrees === 1 ? "is" : "are"} kept.
              </>
            )}{" "}
            This action cannot be undone.
          </>
        ) : kind === "nested_repository" ? (
          <>
            <InlineCode>{`${path}/`}</InlineCode> is a repository of its own. Deleting
            it removes the whole repository, including its history and any commits not
            pushed anywhere else. This action cannot be undone.
          </>
        ) : untracked ? (
          <>
            <InlineCode>{path}</InlineCode> is untracked and will be{" "}
            permanently DELETED from disk. This action cannot be undone.
          </>
        ) : (
          <>
            All changes to <InlineCode>{path}</InlineCode> will be{" "}
            restored to its last committed state. This action cannot be undone.
          </>
        )}
      </p>
      <ConfirmRefusal refusal={refusal} />
    </Modal>
  )
}
