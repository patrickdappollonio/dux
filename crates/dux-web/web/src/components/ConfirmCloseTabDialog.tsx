import { AttachedSection } from "@/components/AttachedSection"
import { ErrorLine } from "@/components/ErrorLine"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import { Modal } from "@/components/modal"
import { useAttachedOverride } from "@/hooks/use-attached-override"
import { InlineCode } from "@/components/ui/inline-code"
import { closeTabConsequences, sessionAsShown } from "@/lib/agentTabs"
import { DOCS_AGENT_TABS_CLOSING } from "@/lib/docs"
import { renderProse } from "@/lib/prose"
import { closeCloseTab, closeTab, useDux } from "@/lib/store"

export function ConfirmCloseTabDialog() {
  const { closeTabTarget, spine, pendingTabOrder, pendingSlotTab } = useDux()

  // Apply pending tab order so the named successor matches the strip on screen.
  const listed = closeTabTarget
    ? spine?.sessions.find((s) => s.id === closeTabTarget.sessionId)
    : undefined
  const session =
    listed && closeTabTarget
      ? sessionAsShown(
          listed,
          pendingTabOrder[closeTabTarget.sessionId],
          pendingSlotTab[closeTabTarget.sessionId],
        )
      : undefined
  const tab = closeTabTarget
    ? session?.tabs.find((t) => t.id === closeTabTarget.tabId)
    : undefined
  const { sessionLabel, willDetach, successorLabel } = closeTabConsequences(
    session,
    tab,
  )

  const isOpen = closeTabTarget !== null && tab !== undefined
  const { blockers, pending, refusal, cancelRef, confirmChange } = useAttachedOverride(
    isOpen,
    closeTabTarget && `${closeTabTarget.sessionId}/${closeTabTarget.tabId}`,
  )

  async function handleConfirm() {
    if (!closeTabTarget) return
    const { sessionId, tabId } = closeTabTarget
    const done = await confirmChange((accepted) =>
      closeTab(sessionId, tabId, accepted),
    )
    if (done) closeCloseTab()
  }

  return (
    <Modal
      kind="confirm"
      open={closeTabTarget !== null}
      vanished={tab === undefined}
      onClose={closeCloseTab}
      row={closeTabTarget && { sessionId: closeTabTarget.sessionId }}
      title="Close tab?"
      description={
        <>
          This ends {renderProse(sessionLabel)} in this tab and deletes the
          tab for good. A new tab always starts fresh, so use your
          provider&rsquo;s own history command to get back to this
          conversation.
          {willDetach
            ? " It's this agent's last live tab, so the agent detaches and stays in Projects, reopenable."
            : ""}
          {successorLabel ? (
            <>
              {" "}
              <InlineCode>{successorLabel}</InlineCode> takes its place as the
              agent&rsquo;s first tab.
            </>
          ) : null}{" "}
          <a
            href={DOCS_AGENT_TABS_CLOSING}
            target="_blank"
            rel="noopener noreferrer"
            className="text-primary underline underline-offset-2"
          >
            How closing a tab works →
          </a>
        </>
      }
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb: "Close tab",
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
