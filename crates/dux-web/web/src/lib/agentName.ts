import { WHITE_SPACE } from "./nameCut"

// Characters git forbids in ref names plus bidi controls (stripped in lib/bidi.ts)
// that git accepts but would spoof how a name renders.
// eslint-disable-next-line no-control-regex
const NEVER_IN_AN_AGENT_NAME = /[\u0000-\u001f\u007f ~^:?*[\\\u202A-\u202E\u2066-\u2069\u200E\u200F\u061C]/

/** Mirrors `dux_core::git::agent_name_char_map` over a full input value. */
export function sanitizeAgentName(next: string): string {
  let out = ""
  for (const raw of next) {
    const ch = raw === " " ? "-" : raw
    if (NEVER_IN_AN_AGENT_NAME.test(ch)) continue
    out += ch
  }
  return out
}

export const INVALID_AGENT_NAME = "That name is not one git accepts for a branch."

/** Port of `dux_core::git::is_valid_agent_name` (`git check-ref-format --branch`),
 *  pinned against Rust by `agent_name_cross_language.json`. */
export function isValidAgentName(name: string): boolean {
  if (name === "" || name.startsWith("-") || name === "HEAD" || name === "@") {
    return false
  }
  if (NEVER_IN_AN_AGENT_NAME.test(name)) return false
  if (name.includes("..") || name.includes("@{") || name.endsWith(".")) {
    return false
  }
  return name
    .split("/")
    .every(
      (part) =>
        part !== "" && !part.startsWith(".") && !part.endsWith(".lock"),
    )
}

/** Retains `generated` only while `draft` still equals it, so unchecking
 *  randomize can tell an auto-filled name from a user edit. */
export function generatedNameAfterEdit(
  draft: string,
  generated: string | null,
): string | null {
  return draft === generated ? generated : null
}

/** Clears `draft` when unchecking randomize only if it still equals `generated`. */
export function draftAfterRandomizeOff(
  draft: string,
  generated: string | null,
): string {
  return draft === generated ? "" : draft
}

/** Standalone agent folder name for `name`; mirrors `dux_core::agent_folders::folder_name_for`. */
export function agentFolderName(name: string): string {
  return name.trim().replaceAll("/", "-")
}

// The rules for a free agent name, twins of `dux_core::agent_name`, pinned by
// `agent_name_rules_cross_language.json`. Characters are counted as code
// points, as Rust counts chars, never as UTF-16 units.

/** The most characters an agent name may have, counted after normalizing. */
export const AGENT_NAME_MAX_CHARS = 120

const DERIVED_BRANCH_MAX_CHARS = 60

/** With fewer kept, a cut at a dash is made at the limit instead. */
const DERIVED_BRANCH_MIN_KEPT_CHARS = DERIVED_BRANCH_MAX_CHARS / 2

const FILE_NAME_MAX_BYTES = 255

/** A file name with `.lock` after it, as git writes a ref. */
const BRANCH_PART_MAX_BYTES = FILE_NAME_MAX_BYTES - ".lock".length

/** What a branch that would be `HEAD`, which git refuses, gets after it. */
const AFTER_HEAD = "-agent"

const BLACK_FLAG = 0x1f3f4
const CANCEL_TAG = 0xe007f

/** Control characters (C0, DEL, C1), the line and paragraph separators and
 *  the bidi controls. */
const NEVER_IN_A_NAME = /[\p{Cc}\u2028\u2029\u202A-\u202E\u2066-\u2069\u200E\u200F\u061C]/u

/** Characters that show nothing on their own: the zero-width space, the byte
 *  order mark, the word joiner and the invisible operators, the soft hyphen,
 *  the combining grapheme joiner, the Hangul fillers and the tag characters;
 *  in the browser also a lone surrogate. */
const SHOWS_NOTHING =
  /^(?:[\u200B\uFEFF\u2060-\u2064\u00AD\u115F\u1160\u3164\uFFA0\u{E0000}-\u{E007F}\p{Cs}]|\u034F)$/u

/** `\p{Alphabetic}` and `\p{N}` are Rust's `char::is_alphanumeric`. */
const KEPT_IN_A_BRANCH = /[\p{Alphabetic}\p{N}_./]/u

const WHITE_SPACE_RUNS = new RegExp(`[${WHITE_SPACE}]+`, "g")

const graphemes = new Intl.Segmenter(undefined, { granularity: "grapheme" })
const utf8 = new TextEncoder()

export type AgentNameRefusal =
  | { kind: "control" }
  | { kind: "invisible" }
  | { kind: "too_long"; chars: number }

/** How many code points at the start of `afterFlag` are the tags of a
 *  subdivision flag (tag letters, digits or signs, then the cancel tag), or 0. */
function flagTagsLength(afterFlag: string[]): number {
  let spec = 0
  while (spec < afterFlag.length) {
    const code = afterFlag[spec].codePointAt(0) ?? 0
    if (code < 0xe0020 || code > 0xe007e) break
    spec++
  }
  return spec > 0 && afterFlag[spec]?.codePointAt(0) === CANCEL_TAG ? spec + 1 : 0
}

/** `text` without the characters that show nothing, keeping the tags of a
 *  subdivision flag, and whether it held any. */
function withoutInvisible(text: string): { kept: string; heldAny: boolean } {
  const chars = [...text]
  let kept = ""
  let heldAny = false
  let at = 0
  while (at < chars.length) {
    const ch = chars[at]
    if (ch.codePointAt(0) === BLACK_FLAG) {
      const end = at + 1 + flagTagsLength(chars.slice(at + 1))
      kept += chars.slice(at, end).join("")
      at = end
      continue
    }
    if (SHOWS_NOTHING.test(ch)) heldAny = true
    else kept += ch
    at++
  }
  return { kept, heldAny }
}

function collapseWhiteSpace(text: string): string {
  return text.split(WHITE_SPACE_RUNS).filter((word) => word !== "").join(" ")
}

/** `raw` without the characters that show nothing, without surrounding
 *  whitespace and with each inner run of whitespace as one plain space; empty
 *  means no name. */
export function normalizeAgentName(raw: string): string {
  return collapseWhiteSpace(withoutInvisible(raw).kept)
}

/** Why `raw` cannot be an agent name, or null when it can. A name of only
 *  whitespace and characters that show nothing is no name, not a refused one. */
export function agentNameRefusal(raw: string): AgentNameRefusal | null {
  if (NEVER_IN_A_NAME.test(raw)) return { kind: "control" }
  const { kept, heldAny } = withoutInvisible(raw)
  const chars = [...collapseWhiteSpace(kept)].length
  if (chars === 0) return null
  if (heldAny) return { kind: "invisible" }
  return chars > AGENT_NAME_MAX_CHARS ? { kind: "too_long", chars } : null
}

/** The branch an agent called `name` gets when nobody types one, or null when
 *  the name is refused or nothing in it can be used. A name git accepts is its
 *  own branch while each part fits a file name with `.lock` after it; else it
 *  is cut, and any other name is rebuilt and cut. */
export function deriveBranchName(name: string): string | null {
  if (agentNameRefusal(name) !== null) return null
  const normalized = normalizeAgentName(name)
  const accepted = isValidAgentName(normalized)
  if (accepted && fitsInRefFiles(normalized)) return normalized
  const built = accepted ? normalized : repairParts(separatorsToDashes(normalized))
  let cut = repairParts(cutToLength(built))
  if (cut === "HEAD") cut += AFTER_HEAD
  return isValidAgentName(cut) ? cut : null
}

function fitsInRefFiles(branch: string): boolean {
  return branch.split("/").every((part) => utf8.encode(part).length <= BRANCH_PART_MAX_BYTES)
}

function separatorsToDashes(text: string): string {
  let out = ""
  let inSeparator = false
  for (const ch of text) {
    if (KEPT_IN_A_BRANCH.test(ch)) {
      out += ch
      inSeparator = false
    } else if (!inSeparator) {
      out += "-"
      inSeparator = true
    }
  }
  return out
}

function repairParts(text: string): string {
  return text
    .split("/")
    .map((raw) => {
      let part = raw
      while (part.includes("..")) part = part.replaceAll("..", ".")
      part = part.replace(/^[.-]+|[.-]+$/g, "")
      return part.endsWith(".lock") ? `${part.slice(0, -".lock".length)}-lock` : part
    })
    .filter((part) => part !== "")
    .join("/")
}

/** `text` cut to the limit at a whole grapheme: before the last dash that
 *  leaves no more than the limit and at least half of it, else after the last
 *  grapheme that fits. */
function cutToLength(text: string): string {
  if ([...text].length <= DERIVED_BRANCH_MAX_CHARS) return text
  let charsBefore = 0
  let atDash: number | null = null
  let atLimit = 0
  for (const { segment, index } of graphemes.segment(text)) {
    // A dash right after the limit ends a whole run, so it is looked at too.
    if (charsBefore > DERIVED_BRANCH_MAX_CHARS) break
    if (segment === "-" && charsBefore >= DERIVED_BRANCH_MIN_KEPT_CHARS) atDash = index
    charsBefore += [...segment].length
    if (charsBefore <= DERIVED_BRANCH_MAX_CHARS) atLimit = index + segment.length
  }
  return text.slice(0, atDash ?? atLimit)
}

/** The folder a new standalone agent called `name` gets, or null when no
 *  folder name can be made from it; twin of
 *  `dux_core::agent_name::standalone_folder_name`. A name git accepts keeps
 *  the folder `agentFolderName` gives it; any other gets its derived branch
 *  with `/` as `-`; one past a file name is cut as a branch is. */
export function standaloneFolderName(name: string): string | null {
  if (agentNameRefusal(name) !== null) return null
  const normalized = normalizeAgentName(name)
  let folder: string
  if (isValidAgentName(normalized)) {
    folder = agentFolderName(normalized)
  } else {
    const branch = deriveBranchName(normalized)
    if (branch === null) return null
    folder = branch.replaceAll("/", "-")
  }
  return utf8.encode(folder).length <= FILE_NAME_MAX_BYTES
    ? folder
    : repairParts(cutToLength(folder))
}
