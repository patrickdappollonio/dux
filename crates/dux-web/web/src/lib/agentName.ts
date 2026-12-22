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

/** Counting an ASCII character as 1 and any other as 4. */
const FOLDER_NAME_MAX_UNITS = 200

/** Control characters (C0, DEL, C1), the line and paragraph separators, the
 *  zero-width space, the byte order mark and the bidi controls. */
const NEVER_IN_A_NAME =
  /[\p{Cc}\u2028\u2029\u200B\uFEFF\u202A-\u202E\u2066-\u2069\u200E\u200F\u061C]/u

/** `\p{Alphabetic}` and `\p{N}` are Rust's `char::is_alphanumeric`. */
const KEPT_IN_A_BRANCH = /[\p{Alphabetic}\p{N}_./]/u

const WHITE_SPACE_RUNS = new RegExp(`[${WHITE_SPACE}]+`, "g")

export type AgentNameRefusal =
  | { kind: "control" }
  | { kind: "too_long"; chars: number }

/** `raw` without surrounding whitespace and with each inner run of whitespace
 *  as one plain space; empty means no name. */
export function normalizeAgentName(raw: string): string {
  return raw.split(WHITE_SPACE_RUNS).filter((word) => word !== "").join(" ")
}

/** Why `raw` cannot be an agent name, or null when it can. */
export function agentNameRefusal(raw: string): AgentNameRefusal | null {
  if (NEVER_IN_A_NAME.test(raw)) return { kind: "control" }
  const chars = [...normalizeAgentName(raw)].length
  return chars > AGENT_NAME_MAX_CHARS ? { kind: "too_long", chars } : null
}

/** The branch an agent called `name` gets when nobody types one, or null when
 *  nothing in the name can be used in a branch name. A name git accepts as a
 *  branch is its own branch. */
export function deriveBranchName(name: string): string | null {
  const normalized = normalizeAgentName(name)
  if (isValidAgentName(normalized)) return normalized
  const cut = repairParts(cutAtDash(repairParts(separatorsToDashes(normalized))))
  return isValidAgentName(cut) ? cut : null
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

function cutAtDash(text: string): string {
  const chars = [...text]
  if (chars.length <= DERIVED_BRANCH_MAX_CHARS) return text
  // A dash right after the limit ends a whole run, so one more is looked at.
  const reach = chars.slice(0, DERIVED_BRANCH_MAX_CHARS + 1)
  const dash = reach.lastIndexOf("-")
  return reach.slice(0, dash === -1 ? DERIVED_BRANCH_MAX_CHARS : dash).join("")
}

/** The folder a new standalone agent called `name` gets, or null when no
 *  folder name can be made from it; twin of
 *  `dux_core::agent_name::standalone_folder_name`. */
export function standaloneFolderName(name: string): string | null {
  const branch = deriveBranchName(name)
  if (branch === null) return null
  let used = 0
  let kept = ""
  for (const ch of branch.replaceAll("/", "-")) {
    used += ch.charCodeAt(0) < 0x80 ? 1 : 4
    if (used > FOLDER_NAME_MAX_UNITS) break
    kept += ch
  }
  kept = kept.replace(/[-.]+$/, "")
  return kept === "" || kept.startsWith(".") ? null : kept
}
