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

/** Which question this is: the dux run that asked it and its place in that
 * run's order of questions and settles (mirrors `QuestionId`). Sent back as is. */
export interface QuestionId {
  run: string
  turn: number
}

/** What the answer "stop them and delete" acts on (mirrors `StopProgramsTarget`). */
export interface StopProgramsTarget {
  asked: QuestionId
  project_id: string
  folder: string
  delete_branch: boolean
  /** The delete was of a worktree dux cannot tell it made. */
  maker_unknown: boolean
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

function isQuestionId(value: unknown): value is QuestionId {
  if (typeof value !== "object" || value === null) return false
  const { run, turn } = value as Record<string, unknown>
  return typeof run === "string" && typeof turn === "number"
}

/** The question in a status's or a reply's `ask`, or null when it is no such question. */
export function readStopProgramsAsk(ask: unknown): StopProgramsAsk | null {
  if (typeof ask !== "object" || ask === null) return null
  const { kind, target, question } = ask as Record<string, unknown>
  if (kind !== "stop_programs") return null
  if (typeof target !== "object" || target === null) return null
  const { asked, project_id, folder, delete_branch, maker_unknown, programs } = target as Record<
    string,
    unknown
  >
  if (
    !isQuestionId(asked) ||
    typeof project_id !== "string" ||
    typeof folder !== "string" ||
    typeof delete_branch !== "boolean" ||
    typeof maker_unknown !== "boolean" ||
    !Array.isArray(programs) ||
    programs.length === 0 ||
    !programs.every(isProgram) ||
    !Array.isArray(question) ||
    !question.every(isSegment)
  ) {
    return null
  }
  return {
    target: { asked, project_id, folder, delete_branch, maker_unknown, programs },
    question,
  }
}

/** A settle every browser hears as a cleared status: the question about a
 * worktree, or every question about a project's worktrees, answered, its
 * worktree being removed, or its project gone (mirrors
 * `dux_core::folder_programs::Settle::key`). */
export interface HeardSettle {
  of: "worktree" | "project"
  /** The folder, or the project's id. */
  about: string
  run: string
  turn: number
}

const SETTLE_PREFIXES = [
  ["stop-programs-settled:", "worktree"],
  ["stop-programs-settled-project:", "project"],
] as const

/** The settle `key` announces, or null when it announces none. */
export function readSettle(key: string): HeardSettle | null {
  for (const [prefix, of] of SETTLE_PREFIXES) {
    if (!key.startsWith(prefix)) continue
    const [run, turn, ...about] = key.slice(prefix.length).split(":")
    if (run === undefined || turn === undefined || about.length === 0 || !/^\d+$/.test(turn)) {
      return null
    }
    return { of, about: about.join(":"), run, turn: Number(turn) }
  }
  return null
}

/** Whether `settle` closes the question that acts on `target`: one about the
 * same worktree or project, asked earlier in the same run of dux. */
export function settlesStopPrograms(settle: HeardSettle, target: StopProgramsTarget): boolean {
  const about = settle.of === "worktree" ? target.folder : target.project_id
  return (
    settle.about === about && settle.run === target.asked.run && settle.turn > target.asked.turn
  )
}
