// Pure helpers for a file drop onto a terminal or agent pane. dux saves the file
// and pastes its path: no agent CLI reads a file from its input stream.

import { formatBytes } from "./formatStats"
import { chip, endProse, joinProse, type Prose, prose, proseText } from "./prose"
import type { Reason, Unanswered } from "./reply"
import { singleQuoted } from "./shellQuote"

/// How many file names one toast spells out before it points at the folder
/// instead.
export const MAX_NAMED_FILES = 5

/// Whether a drag carries files from outside the browser. `types` is all a
/// dragover can read, and an in-app drag carries no `"Files"` entry.
export function dragCarriesFiles(
  types: readonly string[] | undefined,
): boolean {
  return Array.from(types ?? []).includes("Files")
}

/// One saved file. The folder belongs per file rather than to the drop: uploads
/// are sequential and a terminal's directory can change between them.
export type SavedFile = {
  requestedName: string
  savedName: string
  // Absolute path, shown when the path was not sent.
  path: string
  // Server-shortened with `~` relative to the host's home directory.
  folderLabel: string
}

// Outcome per dropped file, kept in drop/send order.
export type DropOutcome =
  // Saved and written to an owned socket (PTY writes are unacknowledged).
  | ({ kind: "sent" } & SavedFile)
  // Saved, but not sent (no input ownership or closed socket); path shown to user.
  | ({ kind: "saved-not-sent"; reason: string } & SavedFile)
  // Not saved; `reason` is dux's own words, keeping any name chips.
  | { kind: "refused"; requestedName: string; reason: string | Prose }

// Used for remaining files skipped after a refusal about the whole row or terminal.
export const NOT_SENT_SAME_REASON = "not sent, for the same reason"

export function fileDropDisabledReason(): Prose {
  return prose`file drop is switched off on this server. Set ${chip("[server] file_drop_max_bytes")} in ${chip("config.toml")} to a size in bytes and restart to turn it back on`
}

export function fileTooLargeReason(maxBytes: number): Prose {
  return prose`it is over the ${formatBytes(maxBytes)} limit for a dropped file. Raise ${chip("[server] file_drop_max_bytes")} in ${chip("config.toml")} and restart to allow bigger files`
}

// Refuses a file in the browser before sending when file drop is switched off
// or the file exceeds the published limit; `undefined` skips the check.
export function preDropRefusal(
  file: Pick<File, "size">,
  maxBytes: number | undefined,
): Prose | null {
  if (maxBytes === undefined) return null
  if (maxBytes <= 0) return fileDropDisabledReason()
  if (file.size > maxBytes) return fileTooLargeReason(maxBytes)
  return null
}

export interface DropRefusal {
  reason: Reason | Unanswered | null
  said: string | Prose | null
  message: string
}

function nonEmptyNotice(value: string | Prose | null): string | Prose | null {
  if (value === null) return null
  if (typeof value === "string") {
    const trimmed = value.trim()
    return trimmed === "" ? null : trimmed
  }
  return proseText(value).trim() === "" ? null : value
}

// Turns a reader-classified upload refusal into the toast reason, keeping chips.
export function dropRefusalReason(reply: DropRefusal): string | Prose {
  const said = nonEmptyNotice(reply.said)
  if (reply.reason === "at-capacity") {
    return (
      said ??
      "the server was busy with other uploads, so it was not saved; try the drop again in a moment"
    )
  }
  if (
    reply.reason === "network" ||
    reply.reason === "timeout" ||
    reply.reason === "aborted"
  ) {
    return reply.message.trim() || "the server could not be reached"
  }
  if (said !== null) return said
  return reply.message.trim() || "the server refused the upload"
}

export type DropContext = {
  // Controls fallback folder wording and whether multi-folder scatter is explained.
  kind: "agent" | "terminal"
  // "sent" (default) = written to PTY; "draft" = inserted into compose bar.
  delivery?: "sent" | "draft"
  /// Set only when the batch is one long text paste dux turned into a document,
  /// and then it is that paste's character count, which leads the report.
  pastedTextChars?: number
}

function deliveredOne(ctx: DropContext): string {
  return ctx.delivery === "draft"
    ? "added its path to your message"
    : "sent its path"
}

function deliveredMany(ctx: DropContext): string {
  return ctx.delivery === "draft"
    ? "added their paths to your message"
    : "sent their paths"
}

function notDelivered(ctx: DropContext): string {
  return ctx.delivery === "draft" ? "not added" : "not sent"
}

export type DropToast = {
  tone: "success" | "warning" | "error"
  // Chip-marked sentence rendered by the toast.
  prose: Prose
  message: string
  // True only when recovery requires acting outside the toast or data could be lost.
  sticky: boolean
}

/// The form a dropped file's path takes in the prompt. These are the exact
/// strings `dux_core::config::WebDragDropPaste` publishes in `DropPasteView`.
export type DragDropPasteForm =
  | "bare"
  | "single_quoted"
  | "double_quoted"
  | "backslash_escaped"

const DRAG_DROP_PASTE_FORMS: readonly DragDropPasteForm[] = [
  "bare",
  "single_quoted",
  "double_quoted",
  "backslash_escaped",
]

// Mirrors `dux_core::viewmodel::DropPasteView`; resolved together per CLI.
export type DropPasteProfile = {
  // `DragDropPasteForm` name from the wire; validated on use.
  form: string
  // Executable basename, not provider block name (which is user-chosen free text).
  command_name: string
}

// `bootstrap.provider_drop_paste` by provider name; fallback when no process is live.
export type ConfiguredDropPaste = Record<string, DropPasteProfile> | undefined

export type DropPasteTarget =
  | {
      kind: "agent"
      // `AgentTabView.drop_paste` from the live process, or null/undefined if dormant.
      launched: DropPasteProfile | null | undefined
      // Effective provider name, used only to look up config when dormant.
      provider: string | undefined
    }
  | { kind: "terminal" }

// Plain terminals always single-quote so shells do not split or expand `$`, backticks,
// spaces, or metacharacters; non-POSIX shells are not yet measured separately.
export const TERMINAL_PASTE_FORM: DragDropPasteForm = "single_quoted"

// Launched profile wins over config so config edits apply on the tab's next launch.
export function dropPasteProfileFor(
  configured: ConfiguredDropPaste,
  target: DropPasteTarget,
): DropPasteProfile | undefined {
  if (target.kind === "terminal") return undefined
  if (target.launched != null) return target.launched
  if (target.provider === undefined) return undefined
  return configured?.[target.provider]
}

// Unknown or absent forms fall back to `bare` rather than passing unvalidated strings.
export function dragDropPasteFormFor(
  configured: ConfiguredDropPaste,
  target: DropPasteTarget,
): DragDropPasteForm {
  if (target.kind === "terminal") return TERMINAL_PASTE_FORM
  const name = dropPasteProfileFor(configured, target)?.form
  return DRAG_DROP_PASTE_FORMS.find((f) => f === name) ?? "bare"
}

// Max pasted chars a CLI still treats as a file path, keyed by command basename
// (Codex files pastes >1000 chars as large content before checking for paths).
const COMMAND_ATTACHMENT_CHAR_LIMITS: Record<string, number> = {
  codex: 1000,
}

/// The character limit that applies to a drop target, or `null` when none does.
/// A terminal has none: a shell has no composer to file a long paste away.
export function attachmentCharLimitFor(
  configured: ConfiguredDropPaste,
  target: DropPasteTarget,
): number | null {
  const command = dropPasteProfileFor(configured, target)?.command_name
  if (command === undefined) return null
  return COMMAND_ATTACHMENT_CHAR_LIMITS[command] ?? null
}

export type DropPastePlan = {
  form: DragDropPasteForm
  /// `null` means unlimited, not "zero".
  charLimit: number | null
}

export function dragDropPasteFor(
  configured: ConfiguredDropPaste,
  target: DropPasteTarget,
): DropPastePlan {
  return {
    form: dragDropPasteFormFor(configured, target),
    charLimit: attachmentCharLimitFor(configured, target),
  }
}

// Checks the full pasted payload (quoting and trailing space included) in code
// points rather than UTF-16 units, matching what the CLI counts.
export function pasteExceedsAttachmentLimit(
  payload: string,
  limit: number | null,
): boolean {
  return limit !== null && [...payload].length > limit
}

export function tooLongToAttachReason(limit: number): string {
  return (
    `the path is longer than this agent reads as a file path ` +
    `(${limit} characters, counting the quoting dux adds), so it would have been ` +
    `taken as ordinary pasted text rather than attached`
  )
}

// ASCII-only: escaping non-ASCII codepoints adds noise for no shell-lexing gain.
const SHELL_SIGNIFICANT = /[\s"#$&'()*;<>?[\\\]`{|}~]/g

// Escapes `, $, ", and \ so double-quoted paths stay lossless under shell lexing and eval.
function doubleQuoted(path: string): string {
  return `"${path.replaceAll(/[\\"$`]/g, (c) => `\\${c}`)}"`
}

function backslashEscaped(path: string): string {
  return path.replace(SHELL_SIGNIFICANT, (c) => `\\${c}`)
}

// Formats one path with a trailing space and no newline (which would submit the
// prompt); see `dux_core::config::WebDragDropPaste` for the per-CLI behaviour table.
export function pastePayload(path: string, form: DragDropPasteForm): string {
  switch (form) {
    case "single_quoted":
      return `${singleQuoted(path)} `
    case "double_quoted":
      return `${doubleQuoted(path)} `
    case "backslash_escaped":
      return `${backslashEscaped(path)} `
    case "bare":
      return `${path} `
  }
}

function foldersOf(saved: SavedFile[]): string[] {
  return [...new Set(saved.map((s) => s.folderLabel).filter(Boolean))]
}

// Single destination phrase, or empty when files scattered across folders.
function folderPhrase(saved: SavedFile[], ctx: DropContext): Prose {
  const folders = foldersOf(saved)
  if (folders.length === 1) return [chip(folders[0])]
  if (folders.length === 0) {
    return ctx.kind === "agent"
      ? ["the agent's upload folder"]
      : ["the terminal's folder"]
  }
  return []
}

function folderBreakdown(saved: SavedFile[], ctx: DropContext): Prose {
  if (folderPhrase(saved, ctx).length > 0) return []
  const order: string[] = []
  const byFolder = new Map<string, string[]>()
  for (const s of saved) {
    const names = byFolder.get(s.folderLabel)
    if (names) names.push(s.savedName)
    else {
      byFolder.set(s.folderLabel, [s.savedName])
      order.push(s.folderLabel)
    }
  }
  const clauses = order.map((folder) => {
    const names = byFolder.get(folder) ?? []
    const listed: Prose =
      names.length > MAX_NAMED_FILES
        ? [`${names.length} files`]
        : joinProse(
            names.map((name) => [chip(name)]),
            " and ",
          )
    return prose`${listed} to ${chip(folder)}`
  })
  // Only a terminal can scatter a drop across folders, so only it has a why.
  const why =
    ctx.kind === "terminal" ? "A terminal moves, so they" : "They"
  return prose` ${why} did not all land together: ${joinProse(clauses, ", ")}.`
}

function toPhrase(saved: SavedFile[], ctx: DropContext): Prose {
  const where = folderPhrase(saved, ctx)
  return where.length === 0 ? [] : prose` to ${where}`
}

// Groups stranded files by reason in first-seen order (sequential uploads can hit distinct causes).
function strandedByReason(
  notSent: (SavedFile & { reason: string })[],
): { reason: string; files: SavedFile[] }[] {
  const groups: { reason: string; files: SavedFile[] }[] = []
  for (const n of notSent) {
    const group = groups.find((g) => g.reason === n.reason)
    if (group) group.files.push(n)
    else groups.push({ reason: n.reason, files: [n] })
  }
  return groups
}

function strandedList(files: SavedFile[]): Prose {
  const named = joinProse(
    files
      .slice(0, MAX_NAMED_FILES)
      .map((f) => prose`${chip(f.savedName)} (${chip(f.path)})`),
    ", ",
  )
  return files.length > MAX_NAMED_FILES
    ? prose`${named} and ${files.length - MAX_NAMED_FILES} more`
    : named
}

// Server reasons are full sentences while dux's own are fragments; normalize to one terminator.
export function endSentence(text: string): string {
  const trimmed = text.trimEnd()
  if (trimmed === "") return trimmed
  return /[.!?]$/.test(trimmed) ? trimmed : `${trimmed}.`
}

// Strips trailing periods before embedding a reason inside a clause or parentheses.
export function asClause(text: string): string {
  return text.trimEnd().replace(/\.+$/, "")
}

export function asClauseProse(text: string | Prose): Prose {
  if (typeof text === "string") return [asClause(text)]
  const out = [...text]
  const last = out.length - 1
  if (last >= 0 && typeof out[last] === "string") {
    out[last] = asClause(out[last] as string)
  }
  return out
}

function namedGroupFiles(shown: readonly string[], extra: number): Prose {
  const listed = joinProse(
    shown.map((name) => [chip(name)]),
    ", ",
  )
  return extra > 0 ? prose`${listed} and ${extra} more` : listed
}

/** Refused files grouped by sentence so a shared refusal is read once.
 * Deliberately omits a trailing period because one caller continues the sentence. */
export function refusedReasonList(
  items: { requestedName: string; reason: string | Prose }[],
): Prose {
  const groups: { key: string; reason: Prose; files: string[] }[] = []
  for (const item of items) {
    const reason = asClauseProse(item.reason)
    const key = proseText(reason)
    const group = groups.find((g) => g.key === key)
    if (group) group.files.push(item.requestedName)
    else groups.push({ key, reason, files: [item.requestedName] })
  }
  const shown: { reason: Prose; files: string[]; extra: number }[] = []
  let remaining = MAX_NAMED_FILES
  let nextIndex = 0
  for (; nextIndex < groups.length && remaining > 0; nextIndex++) {
    const group = groups[nextIndex]
    const take = Math.min(group.files.length, remaining)
    shown.push({
      reason: group.reason,
      files: group.files.slice(0, take),
      extra: group.files.length - take,
    })
    remaining -= take
  }
  const sep = shown.some((g) => g.files.length > 1 || g.extra > 0) ? "; " : ", "
  const listed = joinProse(
    shown.map((g) => prose`${namedGroupFiles(g.files, g.extra)} (${g.reason})`),
    sep,
  )
  const unshownGroups = groups.slice(nextIndex)
  const skipped = unshownGroups.reduce((n, g) => n + g.files.length, 0)
  if (skipped === 0) return listed
  const why = unshownGroups.length === 1 ? "for another reason" : "for other reasons"
  return prose`${listed}; and ${skipped} more ${why}`
}

function renameNote(saved: SavedFile[], ctx: DropContext): Prose {
  const renamed = saved.filter((s) => s.requestedName !== s.savedName)
  if (renamed.length === 0) return []
  if (renamed.length > MAX_NAMED_FILES) {
    const where = folderPhrase(renamed, ctx)
    const listedIn: Prose = where.length === 0 ? ["the folders above"] : where
    // Avoids "already existed": upload folders also rename to sanitize filenames.
    return prose` ${renamed.length} were saved under different names, which are listed in ${listedIn}.`
  }
  const pairs = joinProse(
    renamed.map((r) => prose`${chip(r.requestedName)} was saved as ${chip(r.savedName)}`),
    ", ",
  )
  return prose` ${pairs}.`
}

function dropToast(
  tone: DropToast["tone"],
  sticky: boolean,
  sentence: Prose,
): DropToast {
  return { tone, sticky, prose: sentence, message: proseText(sentence) }
}

// One toast per drop, picking the worst rung so failures are never reported as success.
export function dropToastFor(
  outcomes: DropOutcome[],
  ctx: DropContext,
): DropToast {
  const report = savedFilesToast(outcomes, ctx)
  if (ctx.pastedTextChars === undefined) return report
  const anySaved = outcomes.some(
    (o) => o.kind === "sent" || o.kind === "saved-not-sent",
  )
  return dropToast(
    report.tone,
    // Sticky on total failure: the cancelled paste survives only on the clipboard.
    report.sticky || !anySaved,
    prose`${pastedTextLead(ctx.pastedTextChars, anySaved, ctx)}${report.prose}${PASTED_TEXT_RECOVERY}`,
  )
}

function pastedTextLead(
  chars: number,
  saved: boolean,
  ctx: DropContext,
): string {
  const verb = saved ? "saved" : "tried to save"
  const instead =
    ctx.delivery === "draft"
      ? "putting the text in your message"
      : "typing it into the agent"
  return `That paste was ${chars} characters, so dux ${verb} it as a file rather than ${instead}. `
}

// Names both platforms rather than sniffing one, matching the docs.
const PASTED_TEXT_RECOVERY =
  ' Your text is still on the clipboard: press Ctrl+Shift+v (Cmd+Shift+v on a Mac) to paste it as text, or change when this happens under "Save long pastes as a file" in Preferences.'

function savedFilesToast(
  outcomes: DropOutcome[],
  ctx: DropContext,
): DropToast {
  const sent = outcomes.filter((o) => o.kind === "sent")
  const notSent = outcomes.filter((o) => o.kind === "saved-not-sent")
  const refused = outcomes.filter((o) => o.kind === "refused")
  const savedFiles: SavedFile[] = [...sent, ...notSent]

  if (savedFiles.length === 0) {
    if (refused.length === 1) {
      return dropToast(
        "error",
        false,
        endProse(
          prose`Could not save ${chip(refused[0].requestedName)}: ${refused[0].reason}`,
        ),
      )
    }
    return dropToast(
      "error",
      false,
      endProse(
        prose`Could not save any of the ${refused.length} dropped files. ${refusedReasonList(refused)}`,
      ),
    )
  }

  if (notSent.length > 0) {
    const groups = strandedByReason(notSent)
    const alsoRefused: Prose =
      refused.length > 0
        ? prose` ${refusedReasonList(refused)} ${refused.length === 1 ? "was" : "were"} not saved at all.`
        : []
    const head =
      groups.length === 1
        ? prose`Saved${toPhrase(savedFiles, ctx)}, but the path was ${notDelivered(ctx)}: ${endSentence(groups[0].reason)} The file is at ${strandedList(groups[0].files)}.`
        : prose`Saved${toPhrase(savedFiles, ctx)}, but ${notSent.length} paths were ${notDelivered(ctx)}: ${joinProse(
            groups.map(
              (g) => prose`${strandedList(g.files)} because ${asClause(g.reason)}`,
            ),
            "; ",
          )}.`
    return dropToast(
      "warning",
      // Sticky: nothing else on screen names the stranded file's disk path.
      true,
      prose`${head}${alsoRefused}${renameNote(savedFiles, ctx)}${folderBreakdown(savedFiles, ctx)}`,
    )
  }

  if (refused.length > 0) {
    const total = outcomes.length
    const delivered = savedFiles.length === 1 ? deliveredOne(ctx) : deliveredMany(ctx)
    return dropToast(
      "warning",
      // Not sticky: the originals are still wherever they were dragged from.
      false,
      prose`Saved ${savedFiles.length} of ${total} files${toPhrase(savedFiles, ctx)} and ${delivered}. Refused: ${endProse(refusedReasonList(refused))}${renameNote(savedFiles, ctx)}${folderBreakdown(savedFiles, ctx)}`,
    )
  }

  if (savedFiles.length === 1) {
    const one = savedFiles[0]
    const where = toPhrase(savedFiles, ctx)
    const named =
      one.requestedName === one.savedName
        ? prose`Saved ${chip(one.savedName)}${where} and ${deliveredOne(ctx)}.`
        : prose`Saved ${chip(one.requestedName)}${where} as ${chip(one.savedName)}, and ${deliveredOne(ctx)}.`
    return dropToast("success", false, named)
  }
  return dropToast(
    "success",
    false,
    prose`Saved ${savedFiles.length} files${toPhrase(savedFiles, ctx)} and ${deliveredMany(ctx)}.${renameNote(savedFiles, ctx)}${folderBreakdown(savedFiles, ctx)}`,
  )
}

// Per-drop toast id shared across drop surfaces so concurrent drops do not overwrite each other.
let fileDropSeq = 0
export function nextFileDropToastId(): string {
  fileDropSeq += 1
  return `file-drop-${fileDropSeq}`
}
