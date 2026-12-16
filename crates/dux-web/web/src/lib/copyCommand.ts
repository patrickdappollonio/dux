// A status that names a command the person runs outside dux, such as the one
// that opens a closed tab's conversation, carries it so its toast can copy it.

import { copyKeepingFocus, showCopyText } from "./agentCopy"
import { notifyError, notifySuccess, type NotifyAction } from "./notify"
import { chip, prose } from "./prose"

/** The command a status's `ask` offers to copy, or null when it offers none. */
export function readCopyCommand(ask: unknown): string | null {
  if (typeof ask !== "object" || ask === null) return null
  const { kind, command } = ask as { kind?: unknown; command?: unknown }
  return kind === "copy_command" && typeof command === "string" && command !== ""
    ? command
    : null
}

/** The toast button that copies `command`, replacing the toast `toastId` with
 * what happened. */
export function copyCommandAction(command: string, toastId: string): NotifyAction {
  return {
    label: "Copy command",
    onClick: () => void copyCommand(command, toastId),
  }
}

async function copyCommand(command: string, toastId: string): Promise<void> {
  if (await copyKeepingFocus(command)) {
    notifySuccess(prose`Copied ${chip(command)} to your clipboard.`, { id: toastId })
    return
  }
  notifyError(
    prose`Your browser refused to copy ${chip(command)}. Press Show text to select it and copy it yourself.`,
    {
      id: toastId,
      sticky: true,
      action: {
        label: "Show text",
        onClick: () => showCopyText({ source: "dux", text: command }),
        opensDialog: true,
      },
    },
  )
}
