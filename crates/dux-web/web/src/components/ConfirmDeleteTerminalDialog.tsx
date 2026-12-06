import { AttachedSection } from "@/components/AttachedSection"
import { ErrorLine } from "@/components/ErrorLine"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import { Modal } from "@/components/modal"
import { useAttachedOverride } from "@/hooks/use-attached-override"
import {
  closeDeleteTerminal,
  closeDeleteTerminalRow,
  deleteTerminal,
  deleteTerminalRow,
  useDux,
} from "@/lib/store"
import { closeTerminalProse, renderProse, terminalRunningProse } from "@/lib/prose"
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
  const { blockers, pending, refusal, cancelRef, confirmChange } = useAttachedOverride(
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
    const done = await confirmChange((accepted) => deleteTerminal(target, accepted))
    if (done) closeDeleteTerminal()
  }

  const body = (
    <>
      {foreground ? (
        <p className="text-sm text-destructive">
          {renderProse(terminalRunningProse(foreground, null))}
        </p>
      ) : null}
      {blockers?.length ? <AttachedSection blockers={blockers} /> : null}
      <ErrorLine announce="silent">{refusal}</ErrorLine>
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
  const named = tabs[0]
  const isOpen = deleteTerminalRowTarget !== null && named !== undefined
  const { blockers, pending, refusal, cancelRef, confirmChange } = useAttachedOverride(
    isOpen,
    deleteTerminalRowTarget,
  )
  const running = tabs.flatMap((t) => {
    const foreground = terminalForeground(t)
    return foreground === null ? [] : [{ id: t.id, tab: t.label, foreground }]
  })
  const one = tabs.length === 1

  async function handleConfirm() {
    if (!deleteTerminalRowTarget) return
    const target = deleteTerminalRowTarget
    const done = await confirmChange((accepted) => deleteTerminalRow(target, accepted))
    if (done) closeDeleteTerminalRow()
  }

  return (
    <Modal
      kind="confirm"
      open={deleteTerminalRowTarget !== null}
      vanished={named === undefined}
      onClose={closeDeleteTerminalRow}
      row={named === undefined ? null : { terminalId: named.id }}
      title={<>{renderProse(closeTerminalProse(named?.label ?? "", tabs.length))}</>}
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb: one ? "Close terminal" : `Close ${tabs.length} tabs`,
        blockers,
        pending,
        onConfirm: () => void handleConfirm(),
      })}
    >
      {running.length > 0 || blockers?.length || refusal !== null ? (
        <>
          {running.map(({ id, tab, foreground }) => (
            <p key={id} className="text-sm text-destructive">
              {renderProse(terminalRunningProse(foreground, tab))}
            </p>
          ))}
          {blockers?.length ? <AttachedSection blockers={blockers} /> : null}
          <ErrorLine announce="silent">{refusal}</ErrorLine>
        </>
      ) : null}
    </Modal>
  )
}
