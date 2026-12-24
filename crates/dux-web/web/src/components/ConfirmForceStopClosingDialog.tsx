import { AttachedSection } from "@/components/AttachedSection"
import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { DialogCallout } from "@/components/DialogCallout"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import { Modal } from "@/components/modal"
import { useConfirmWait } from "@/hooks/use-confirm-wait"
import { tabProseLabel } from "@/lib/agentTabs"
import { sessionLabel } from "@/lib/agentWorkspace"
import { assertNever } from "@/lib/assertNever"
import {
  closingTabOf,
  closingTabsOf,
  closingTerminalOf,
  closingTerminalsOf,
  rowClosingTerminals,
} from "@/lib/closing"
import {
  forceStopTabProse,
  forceStopTabWarningProse,
  forceStopTerminalProse,
  forceStopTerminalWarningProse,
  renderProse,
  type Prose,
} from "@/lib/prose"
import {
  closeForceStopClosing,
  forceStopClosing,
  terminalRowTabIds,
  useDux,
  type DuxState,
  type ForceStopClosingTarget,
} from "@/lib/store"
import { ownerRefFromWire, ownerSessionId } from "@/lib/terminalOwner"

interface Asked {
  question: Prose
  warning: Prose
  row: { sessionId: string } | { terminalId: string }
}

/** What the dialog asks about `target`, or null once it is no longer closing. */
function asked(state: DuxState, target: ForceStopClosingTarget): Asked | null {
  const { spine } = state
  switch (target.kind) {
    case "terminal": {
      const closing = closingTerminalOf(spine, target.terminalId)
      if (closing === undefined) return null
      const sessionId = ownerSessionId(ownerRefFromWire(closing.owner))
      return {
        question: forceStopTerminalProse(closing.label, 1),
        warning: forceStopTerminalWarningProse(),
        row: sessionId !== null ? { sessionId } : { terminalId: closing.id },
      }
    }
    case "row": {
      // A row whose tabs changed since the dialog opened is no longer what it
      // asked about: a tab opened since would be closed with the rest.
      const now = terminalRowTabIds(spine, target.rowId)
      if (target.rowTabs !== undefined && now.join("\n") !== [...target.rowTabs].sort().join("\n")) {
        return null
      }
      const tabs = rowClosingTerminals(closingTerminalsOf(spine), target.rowId)
      const named = tabs[0]
      if (named === undefined) return null
      return {
        question: forceStopTerminalProse(named.label, tabs.length),
        warning: forceStopTerminalWarningProse(),
        row: { terminalId: named.id },
      }
    }
    case "tab": {
      const session = spine?.sessions.find((s) => s.id === target.sessionId)
      const tab = closingTabOf(session, target.tabId)
      if (session === undefined || tab === undefined) return null
      const label = tabProseLabel(session.tabs, tab.id, closingTabsOf(session)) ?? tab.provider
      return {
        question: forceStopTabProse(label, sessionLabel(session)),
        warning: forceStopTabWarningProse(),
        row: { sessionId: session.id },
      }
    }
    default:
      return assertNever(target)
  }
}

function targetKey(target: ForceStopClosingTarget): string {
  switch (target.kind) {
    case "terminal":
      return `terminal:${target.terminalId}`
    case "row":
      return `row:${target.rowId}`
    case "tab":
      return `tab:${target.sessionId}:${target.tabId}`
    default:
      return assertNever(target)
  }
}

/** Asks before force-stopping a terminal, a terminal row or an agent tab that
 * is already closing: dux stops its program at once, with no grace. */
export function ConfirmForceStopClosingDialog() {
  const state = useDux()
  const target = state.forceStopClosingTarget
  const question = target === null ? null : asked(state, target)
  const { blockers, pending, refusal, cancelRef, confirm } = useConfirmWait(
    question !== null,
    target === null ? null : targetKey(target),
  )

  async function handleConfirm() {
    if (target === null) return
    const done = await confirm((accepted) => forceStopClosing(target, accepted))
    if (done) closeForceStopClosing()
  }

  return (
    <Modal
      kind="confirm"
      open={target !== null}
      vanished={question === null}
      onClose={closeForceStopClosing}
      row={question?.row ?? null}
      title={question === null ? "" : <>{renderProse(question.question)}</>}
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb: "Force-stop",
        blockers,
        pending,
        onConfirm: () => void handleConfirm(),
      })}
    >
      {question === null ? null : (
        <>
          <DialogCallout kind="destroys">{renderProse(question.warning)}</DialogCallout>
          {blockers?.length ? <AttachedSection blockers={blockers} /> : null}
          <ConfirmRefusal refusal={refusal} />
        </>
      )}
    </Modal>
  )
}
