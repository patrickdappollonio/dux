import { AttachedSection } from "@/components/AttachedSection"
import { ErrorLine } from "@/components/ErrorLine"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import { Modal } from "@/components/modal"
import { useAttachedOverride } from "@/hooks/use-attached-override"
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
  const { blockers, pending, refusal, cancelRef, confirmChange } = useAttachedOverride(
    isOpen,
    forceStopAgentTarget,
  )

  async function handleConfirm() {
    if (!forceStopAgentTarget) return
    const target = forceStopAgentTarget
    const done = await confirmChange((accepted) =>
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
          <ErrorLine announce="silent">{refusal}</ErrorLine>
        </>
      ) : null}
    </Modal>
  )
}
