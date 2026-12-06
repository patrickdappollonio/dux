import { AttachedSection } from "@/components/AttachedSection"
import { ErrorLine } from "@/components/ErrorLine"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import { Modal } from "@/components/modal"
import { useAttachedOverride } from "@/hooks/use-attached-override"
import { sessionLabel } from "@/lib/agentWorkspace"
import { detachConfirmProse, shutdownGraceSeconds } from "@/lib/detachAgent"
import { renderProse } from "@/lib/prose"
import { closeStopAgent, killSessionPty, useDux } from "@/lib/store"

export function ConfirmDetachAgentDialog() {
  const { stopAgentTarget, spine, bootstrap } = useDux()

  const session = stopAgentTarget
    ? spine?.sessions.find((s) => s.id === stopAgentTarget)
    : undefined
  const label = session ? sessionLabel(session) : ""
  const liveTabs = session?.tabs.filter((t) => t.has_live_process).length ?? 0

  const isOpen = stopAgentTarget !== null && session !== undefined
  const { blockers, pending, refusal, cancelRef, confirmChange } = useAttachedOverride(
    isOpen,
    stopAgentTarget,
  )

  async function handleConfirm() {
    if (!stopAgentTarget) return
    const target = stopAgentTarget
    const done = await confirmChange((accepted) =>
      killSessionPty(target, false, accepted),
    )
    if (done) closeStopAgent()
  }

  return (
    <Modal
      kind="confirm"
      open={stopAgentTarget !== null}
      vanished={session === undefined}
      onClose={closeStopAgent}
      row={stopAgentTarget === null ? null : { sessionId: stopAgentTarget }}
      title="Detach agent?"
      description={renderProse(
        detachConfirmProse(label, shutdownGraceSeconds(bootstrap), liveTabs),
      )}
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb: "Detach",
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
