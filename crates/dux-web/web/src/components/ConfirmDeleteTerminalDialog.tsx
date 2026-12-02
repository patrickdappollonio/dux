import { AttachedSection } from "@/components/AttachedSection"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import { Modal } from "@/components/modal"
import { useAttachedOverride } from "@/hooks/use-attached-override"
import { InlineCode } from "@/components/ui/inline-code"
import {
  closeDeleteTerminal,
  closeDeleteTerminalRow,
  deleteTerminal,
  deleteTerminalRow,
  useDux,
} from "@/lib/store"
import { ownerRefFromWire, ownerSessionId } from "@/lib/terminalOwner"
import { terminalForeground, terminalRowTabs } from "@/lib/terminals"
import type { TerminalView } from "@/lib/types"

// Confirmation before closing a companion terminal, whose running process is
// killed. Cancel takes focus, as in the TUI, and the row's ✕ opens this rather
// than deleting on a single click.
export function ConfirmDeleteTerminalDialog() {
  const { deleteTerminalTarget, spine } = useDux()

  // Derived from the ViewModel so a process that exits while the dialog is open
  // closes it through the effect below. One flat collection, so this is a lookup
  // by id and cannot miss an owner kind.
  const terminal: TerminalView | undefined =
    deleteTerminalTarget && spine
      ? spine.terminals.find((t) => t.id === deleteTerminalTarget)
      : undefined

  // Closes the dialog when the terminal vanishes from the ViewModel (its
  // process exited).
  const isOpen = deleteTerminalTarget !== null && terminal !== undefined
  const { blockers, pending, cancelRef, confirm } = useAttachedOverride(
    isOpen,
    deleteTerminalTarget,
  )
  // The title names the STATIC label like the TUI's prompt does ("delete
  // Terminal 1?"); the running command appears in the warning body instead,
  // avoiding the redundant "Close vim?" + "vim is running…" phrasing.
  const title = terminal?.label ?? ""
  // Closing changes the row the terminal belongs to: its agent's, or its own.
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

  // Only an app running in the foreground is worth warning about: an idle
  // shell confirms with just the title.
  const body = (
    <>
      {foreground ? (
        <p className="text-sm text-destructive">
          <InlineCode>{foreground}</InlineCode> is running in this
          terminal and will be killed.
        </p>
      ) : null}
      {blockers?.length ? <AttachedSection blockers={blockers} /> : null}
    </>
  )
  return (
    <Modal
      kind="confirm"
      open={deleteTerminalTarget !== null}
      vanished={terminal === undefined}
      onClose={closeDeleteTerminal}
      row={row}
      title={
        <>
          Close <InlineCode>{title}</InlineCode>?
        </>
      }
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb: "Close terminal",
        blockers,
        pending,
        onConfirm: () => void handleConfirm(),
      })}
    >
      {foreground || blockers?.length ? body : null}
    </Modal>
  )
}

// Confirmation before closing a terminal row, every tab of it: it says how many
// tabs close and which running apps are killed, and leaves when the row does.
export function ConfirmDeleteTerminalRowDialog() {
  const { deleteTerminalRowTarget, spine } = useDux()
  const tabs =
    deleteTerminalRowTarget === null || spine === null
      ? []
      : terminalRowTabs(spine.terminals, deleteTerminalRowTarget)
  const named = tabs[0]
  const isOpen = deleteTerminalRowTarget !== null && named !== undefined
  const { blockers, pending, cancelRef, confirm } = useAttachedOverride(
    isOpen,
    deleteTerminalRowTarget,
  )
  const running = tabs.flatMap((t) => {
    const foreground = terminalForeground(t)
    return foreground === null ? [] : [{ id: t.id, tab: t.label, foreground }]
  })
  // Read on every render, so a tab opened or closed while this is up shows; a
  // row down to one tab reads as the close of one terminal.
  const one = tabs.length === 1

  async function handleConfirm() {
    if (!deleteTerminalRowTarget) return
    const target = deleteTerminalRowTarget
    const done = await confirm((accepted) => deleteTerminalRow(target, accepted))
    if (done) closeDeleteTerminalRow()
  }

  return (
    <Modal
      kind="confirm"
      open={deleteTerminalRowTarget !== null}
      vanished={named === undefined}
      onClose={closeDeleteTerminalRow}
      row={named === undefined ? null : { terminalId: named.id }}
      title={
        one ? (
          <>
            Close <InlineCode>{named?.label ?? ""}</InlineCode>?
          </>
        ) : (
          <>
            Close all {tabs.length} tabs of <InlineCode>{named?.label ?? ""}</InlineCode>?
          </>
        )
      }
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb: one ? "Close terminal" : `Close ${tabs.length} tabs`,
        blockers,
        pending,
        onConfirm: () => void handleConfirm(),
      })}
    >
      {running.length > 0 || blockers?.length ? (
        <>
          {running.map(({ id, tab, foreground }) => (
            <p key={id} className="text-sm text-destructive">
              <InlineCode>{foreground}</InlineCode> is running in{" "}
              <InlineCode>{tab}</InlineCode> and will be killed.
            </p>
          ))}
          {blockers?.length ? <AttachedSection blockers={blockers} /> : null}
        </>
      ) : null}
    </Modal>
  )
}
