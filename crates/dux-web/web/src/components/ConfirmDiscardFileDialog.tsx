import { TriangleAlert } from "lucide-react"
import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { Modal } from "@/components/modal"
import { Notice } from "@/components/Notice"
import { useConfirmWait } from "@/hooks/use-confirm-wait"
import { useEffect, useRef, useState } from "react"

import { isPlainFolderChanges } from "@/lib/agentWorkspace"
import { useExpansions } from "@/lib/changesExpansion"
import { loadedChildren } from "@/lib/changesTree"
import { changedSinceOpened, changedWhileOpen, singleDiscardCopy } from "@/lib/discardOutcome"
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
  const copy =
    discardTarget !== null
      ? singleDiscardCopy(discardTarget.row, {
          plainFolder,
          untracked: discardTarget.untracked,
        })
      : null

  const targetKey = discardTarget && `${discardTarget.sessionId}/${discardTarget.path}`
  const isOpen = discardTarget !== null && live !== undefined
  const { pending, refusal, refusalRetryable, confirm } = useConfirmWait(isOpen, targetKey)
  const [warningRefusal, setWarningRefusal] = useState(false)
  const openingKey = isOpen ? targetKey : null
  const openingRef = useRef(openingKey)
  useEffect(() => {
    openingRef.current = openingKey
  }, [openingKey])

  async function handleConfirm() {
    if (!discardTarget) return
    const { sessionId, row: confirmed } = discardTarget
    const sentFor = openingKey
    setWarningRefusal(false)
    if (
      await confirm(async () => {
        const answer = await discardFile(sessionId, confirmed)
        if (openingRef.current === sentFor) {
          setWarningRefusal(answer.kind === "refused" && answer.notice === "warning")
        }
        return answer
      })
    ) {
      closeDiscard()
    }
  }

  return (
    <Modal
      kind="confirm"
      open={discardTarget !== null && !changedKind}
      vanished={live === undefined}
      onClose={closeDiscard}
      row={discardTarget && { sessionId: discardTarget.sessionId }}
      title={copy ? renderProse(copy.title) : ""}
      cancelLabel="Cancel"
      confirm={{
        label: copy?.confirmLabel ?? "Discard",
        tone: "destructive",
        busy: pending,
        onSelect: () => void handleConfirm(),
      }}
    >
      <p className="text-sm text-destructive">{copy ? renderProse(copy.body) : null}</p>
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
