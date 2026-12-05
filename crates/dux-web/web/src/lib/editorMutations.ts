// Toast sentences for file mutations whose outcome is not obvious on screen
// (move, rename, delete); creates are shown by the new row/tab and say nothing.

import { chip, type Prose, prose } from "./prose"

// Mirrors `NewEntryTarget.kind` in `components/NewEntryDialog.tsx`.
export type EntryKind = "file" | "folder"

function noun(isDir: boolean): EntryKind {
  return isDir ? "folder" : "file"
}

export function movedMessage(from: string, destDir: string): string {
  if (destDir === "") return `Moved ${from} to the worktree root`
  return `Moved ${from} to ${destDir}/`
}

export function renamedMessage(from: string, newName: string): Prose {
  return prose`Renamed ${chip(from)} to ${chip(newName)}.`
}

export function deletedMessage(path: string, isDir: boolean): string {
  return `Deleted ${noun(isDir)} ${path}`
}
