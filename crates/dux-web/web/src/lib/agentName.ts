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
