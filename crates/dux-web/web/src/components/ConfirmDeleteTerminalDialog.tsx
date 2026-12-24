import { AttachedSection } from "@/components/AttachedSection"
import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { DialogCallout } from "@/components/DialogCallout"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import { Modal } from "@/components/modal"
import { useConfirmWait } from "@/hooks/use-confirm-wait"
import {
  closeDeleteTerminal,
  closeDeleteTerminalRow,
  deleteTerminal,
  deleteTerminalRow,
  useDux,
} from "@/lib/store"
import { closingTerminalsOf, rowClosingTerminals } from "@/lib/closing"
import {
  closeTerminalProse,
  renderProse,
  rowClosingTabsProse,
  terminalRunningProse,
} from "@/lib/prose"
import { ownerRefFromWire, ownerSessionId } from "@/lib/terminalOwner"
import { terminalForeground, terminalRowTabs } from "@/lib/terminals"
import type { TerminalView } from "@/lib/types"

export function ConfirmDeleteTerminalDialog() {
  const { deleteTerminalTarget, spine } = useDux()

  const terminal: TerminalView | undefined =
    deleteTerminalTarget && spine
      ? spine.terminals.find((t) => t.id === deleteTerminalTarget)
      : undefined

  const isOpen = deleteTerminalTarget !== null && terminal !== undefined
  const { blockers, pending, refusal, cancelRef, confirm } = useConfirmWait(
    isOpen,
    deleteTerminalTarget,
  )
  // Use the static label in the title; any running command is named in the body.
  const title = terminal?.label ?? ""
  const sessionId = terminal ? ownerSessionId(ownerRefFromWire(terminal.owner)) : null
  const row =
    terminal === undefined ? null : sessionId !== null ? { sessionId } : { terminalId: terminal.id }
  const foreground = terminal ? terminalForeground(terminal) : null

  async function handleConfirm() {
    if (!deleteTerminalTarget) return
    const target = deleteTerminalTarget
    const done = await confirm((accepted) => deleteTerminal(target, accepted))
    if (done) closeDeleteTerminal()
  }

  const body = (
    <>
      {foreground ? (
        <DialogCallout kind="destroys">
          {renderProse(terminalRunningProse(foreground, null))}
        </DialogCallout>
      ) : null}
      {blockers?.length ? <AttachedSection blockers={blockers} /> : null}
      <ConfirmRefusal refusal={refusal} />
    </>
  )
  return (
    <Modal
      kind="confirm"
      open={deleteTerminalTarget !== null}
      vanished={terminal === undefined}
      onClose={closeDeleteTerminal}
      row={row}
      title={<>{renderProse(closeTerminalProse(title, 1))}</>}
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb: "Close terminal",
        blockers,
        pending,
        onConfirm: () => void handleConfirm(),
      })}
    >
      {foreground || blockers?.length || refusal !== null ? body : null}
    </Modal>
  )
}

export function ConfirmDeleteTerminalRowDialog() {
  const { deleteTerminalRowTarget, spine } = useDux()
  const tabs =
    deleteTerminalRowTarget === null || spine === null
      ? []
      : terminalRowTabs(spine.terminals, deleteTerminalRowTarget)
  // The row's tabs already closing are counted and force-stopped with it; a row
  // with none open left is a force-stop, which its own dialog asks.
  const closing =
    deleteTerminalRowTarget === null
      ? []
      : rowClosingTerminals(closingTerminalsOf(spine), deleteTerminalRowTarget)
  const named = tabs[0]
  const isOpen = deleteTerminalRowTarget !== null && named !== undefined
  const { blockers, pending, refusal, cancelRef, confirm } = useConfirmWait(
    isOpen,
    deleteTerminalRowTarget,
  )
  const running = tabs.flatMap((t) => {
    const foreground = terminalForeground(t)
    return foreground === null ? [] : [{ id: t.id, tab: t.label, foreground }]
  })
  const total = tabs.length + closing.length
  const one = total === 1
  const forceStop = closing.length > 0

  async function handleConfirm() {
    if (!deleteTerminalRowTarget) return
    const target = deleteTerminalRowTarget
    const done = await confirm((accepted) => deleteTerminalRow(target, accepted, forceStop))
    if (done) closeDeleteTerminalRow()
  }

  return (
    <Modal
      kind="confirm"
      open={deleteTerminalRowTarget !== null}
      vanished={named === undefined}
      onClose={closeDeleteTerminalRow}
      row={named === undefined ? null : { terminalId: named.id }}
      title={<>{renderProse(closeTerminalProse(named?.label ?? "", total))}</>}
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb: one ? "Close terminal" : `Close ${total} tabs`,
        blockers,
        pending,
        onConfirm: () => void handleConfirm(),
      })}
    >
      {running.length > 0 || forceStop || blockers?.length || refusal !== null ? (
        <>
          {running.length > 0 || forceStop ? (
            <DialogCallout kind="destroys">
              {running.map(({ id, tab, foreground }) => (
                <p key={id}>{renderProse(terminalRunningProse(foreground, tab))}</p>
              ))}
              {forceStop ? <p>{renderProse(rowClosingTabsProse(closing.length))}</p> : null}
            </DialogCallout>
          ) : null}
          {blockers?.length ? <AttachedSection blockers={blockers} /> : null}
          <ConfirmRefusal refusal={refusal} />
        </>
      ) : null}
    </Modal>
  )
}
