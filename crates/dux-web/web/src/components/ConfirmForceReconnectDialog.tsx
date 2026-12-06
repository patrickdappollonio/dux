import { AttachedSection } from "@/components/AttachedSection"
import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import { Modal } from "@/components/modal"
import { useConfirmWait } from "@/hooks/use-confirm-wait"
import { InlineCode } from "@/components/ui/inline-code"
import {
  closeForceReconnect,
  reconnectSession,
  useDux,
} from "@/lib/store"
import { sessionLabel } from "@/lib/agentWorkspace"

export function ConfirmForceReconnectDialog() {
  const { forceReconnectTarget, spine } = useDux()

  const session = forceReconnectTarget
    ? spine?.sessions.find((s) => s.id === forceReconnectTarget)
    : undefined
  const isOpen = forceReconnectTarget !== null && session !== undefined
  const { blockers, pending, refusal, cancelRef, confirm } = useConfirmWait(
    isOpen,
    forceReconnectTarget,
  )
  const name = session ? sessionLabel(session) : ""

  async function handleConfirm() {
    if (!forceReconnectTarget) return
    const target = forceReconnectTarget
    const done = await confirm((accepted) => reconnectSession(target, true, accepted))
    if (done) closeForceReconnect()
  }

  return (
    <Modal
      kind="confirm"
      open={forceReconnectTarget !== null}
      vanished={session === undefined}
      onClose={closeForceReconnect}
      row={forceReconnectTarget === null ? null : { sessionId: forceReconnectTarget }}
      title={
        <>
          Force recreate {name ? <InlineCode>{name}</InlineCode> : "agent"}?
        </>
      }
      description="Do you want to force reconnect the agent? This will start a fresh session instead of continuing the existing session."
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb: "Force recreate",
        blockers,
        pending,
        onConfirm: () => void handleConfirm(),
      })}
    >
      {blockers?.length || refusal !== null ? (
        <>
          <AttachedSection blockers={blockers} />
          <ConfirmRefusal refusal={refusal} />
        </>
      ) : null}
    </Modal>
  )
}
