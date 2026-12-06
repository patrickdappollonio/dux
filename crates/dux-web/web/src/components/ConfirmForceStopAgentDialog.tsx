import { AttachedSection } from "@/components/AttachedSection"
import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import { Modal } from "@/components/modal"
import { useConfirmWait } from "@/hooks/use-confirm-wait"
import { sessionLabel } from "@/lib/agentWorkspace"
import { forceStopConfirmProse } from "@/lib/detachAgent"
import { renderProse } from "@/lib/prose"
import { closeForceStopAgent, killSessionPty, useDux } from "@/lib/store"

export function ConfirmForceStopAgentDialog() {
  const { forceStopAgentTarget, spine } = useDux()

  const session = forceStopAgentTarget
    ? spine?.sessions.find((s) => s.id === forceStopAgentTarget)
    : undefined
  const label = session ? sessionLabel(session) : ""

  const isOpen = forceStopAgentTarget !== null && session !== undefined
  const { blockers, pending, refusal, cancelRef, confirm } = useConfirmWait(
    isOpen,
    forceStopAgentTarget,
  )

  async function handleConfirm() {
    if (!forceStopAgentTarget) return
    const target = forceStopAgentTarget
    const done = await confirm((accepted) =>
      killSessionPty(target, true, accepted),
    )
    if (done) closeForceStopAgent()
  }

  return (
    <Modal
      kind="confirm"
      open={forceStopAgentTarget !== null}
      vanished={session === undefined}
      onClose={closeForceStopAgent}
      row={forceStopAgentTarget === null ? null : { sessionId: forceStopAgentTarget }}
      title="Force stop agent?"
      description={renderProse(forceStopConfirmProse(label))}
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb: "Force stop",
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
