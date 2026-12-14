// The question dux asks when a worktree it is deleting is kept because
// programs the delete did not start still have it as their current folder.
// dux finds, stops and removes; the browser only asks and sends the answer.

import type { Prose, ProseSegment } from "@/lib/prose"

/** One program the question names (mirrors `dux_core::folder_programs::NamedProgram`). */
export interface NamedProgram {
  pid: number
  /** A decimal string: the value outgrows a JavaScript number. Sent back as is. */
  start_time: string
  command: string
  /** The session it runs in: its leader's pid. */
  session: number
  /** When that session's leader started, written as `start_time` is. Sent back as is. */
  session_start: string
  under?: ProseSegment[]
}

/** What the answer "stop them and delete" acts on (mirrors `StopProgramsTarget`). */
export interface StopProgramsTarget {
  project_id: string
  folder: string
  delete_branch: boolean
  programs: NamedProgram[]
}

/** The question itself (mirrors `StopProgramsAsk`). */
export interface StopProgramsAsk {
  target: StopProgramsTarget
  question: Prose
}

function isSegment(value: unknown): value is ProseSegment {
  if (typeof value === "string") return true
  if (typeof value !== "object" || value === null) return false
  const { name, quoted } = value as Record<string, unknown>
  return typeof name === "string" && typeof quoted === "boolean"
}

function isProgram(value: unknown): value is NamedProgram {
  if (typeof value !== "object" || value === null) return false
  const { pid, start_time, command, session, session_start, under } = value as Record<
    string,
    unknown
  >
  return (
    typeof pid === "number" &&
    typeof start_time === "string" &&
    typeof command === "string" &&
    typeof session === "number" &&
    typeof session_start === "string" &&
    (under === undefined || (Array.isArray(under) && under.every(isSegment)))
  )
}

/** The question in a status's or a reply's `ask`, or null when it is no such question. */
export function readStopProgramsAsk(ask: unknown): StopProgramsAsk | null {
  if (typeof ask !== "object" || ask === null) return null
  const { kind, target, question } = ask as Record<string, unknown>
  if (kind !== "stop_programs") return null
  if (typeof target !== "object" || target === null) return null
  const { project_id, folder, delete_branch, programs } = target as Record<string, unknown>
  if (
    typeof project_id !== "string" ||
    typeof folder !== "string" ||
    typeof delete_branch !== "boolean" ||
    !Array.isArray(programs) ||
    programs.length === 0 ||
    !programs.every(isProgram) ||
    !Array.isArray(question) ||
    !question.every(isSegment)
  ) {
    return null
  }
  return {
    target: { project_id, folder, delete_branch, programs },
    question,
  }
}

/** Whether `key`, a cleared status every browser hears, settles the question
 * that acts on `target`: answered, its worktree being removed, or its project
 * gone (mirrors `dux_core::folder_programs::Settled::key`). */
export function settlesStopPrograms(key: string, target: StopProgramsTarget): boolean {
  return (
    key === `stop-programs-settled:${target.folder}` ||
    key === `stop-programs-settled-project:${target.project_id}`
  )
}
