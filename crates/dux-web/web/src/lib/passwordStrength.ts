// Client-side zxcvbn-ts estimator (lazy-loaded due to dictionary size) on the server's 0-4 scale.
// Server validation remains authoritative because the JS and Rust dictionaries differ slightly.

import type { ZxcvbnFactory } from "@zxcvbn-ts/core"

export const STRENGTH_LABELS = ["Weak", "Fair", "Good", "Strong", "Excellent"] as const

export type StrengthScore = 0 | 1 | 2 | 3 | 4

export interface Strength {
  score: StrengthScore
  label: string
  /** zxcvbn's warning, else its first suggestion, else null. */
  hint: string | null
}

// Fallbacks matching `[server.auth]` defaults when server status omits them.
export const DEFAULT_MINIMUM_PASSWORD_LENGTH = 12
export const DEFAULT_MINIMUM_PASSWORD_SCORE = 2

export interface PasswordMinimums {
  length: number
  score: number
}

export function passwordMinimums(status: {
  minimum_password_length: number | null
  minimum_password_score: number | null
}): PasswordMinimums {
  return {
    length: status.minimum_password_length ?? DEFAULT_MINIMUM_PASSWORD_LENGTH,
    score: status.minimum_password_score ?? DEFAULT_MINIMUM_PASSWORD_SCORE,
  }
}

let factory: Promise<ZxcvbnFactory> | null = null

function loadFactory(): Promise<ZxcvbnFactory> {
  if (factory) return factory
  factory = Promise.all([
    import("@zxcvbn-ts/core"),
    import("@zxcvbn-ts/language-common"),
    import("@zxcvbn-ts/language-en"),
  ]).then(
    ([core, common, en]) =>
      new core.ZxcvbnFactory({
        dictionary: { ...common.dictionary, ...en.dictionary },
        graphs: common.adjacencyGraphs,
        translations: en.translations,
      }),
  )
  // Clear cached promise on chunk-load failure so the next keystroke retries.
  factory.catch(() => {
    factory = null
  })
  return factory
}

export async function estimateStrength(password: string): Promise<Strength> {
  const zxcvbn = await loadFactory()
  const result = zxcvbn.check(password)
  const score = Math.max(0, Math.min(4, result.score)) as StrengthScore
  const hint = result.feedback.warning || result.feedback.suggestions[0] || null
  return { score, label: STRENGTH_LABELS[score], hint }
}

export interface PasswordDraft {
  current: string
  next: string
  confirm: string
}

export type PasswordWrite =
  | { kind: "none" }
  | { kind: "invalid"; message: string }
  | { kind: "write"; current?: string; next: string }

/** Validates password draft fields before submit; leaves strength-score enforcement to the server. */
export function passwordWrite(
  draft: PasswordDraft,
  ctx: { passwordSet: boolean; mins: PasswordMinimums },
): PasswordWrite {
  if (draft.current === "" && draft.next === "" && draft.confirm === "") {
    return { kind: "none" }
  }
  if (ctx.passwordSet && draft.current === "") {
    return { kind: "invalid", message: "Type your current password to change it." }
  }
  // Characters, not UTF-16 units or bytes, matching what the user counts.
  if ([...draft.next].length < ctx.mins.length) {
    return { kind: "invalid", message: `Use at least ${ctx.mins.length} characters.` }
  }
  if (draft.confirm !== draft.next) {
    return { kind: "invalid", message: "The two new passwords do not match." }
  }
  return ctx.passwordSet
    ? { kind: "write", current: draft.current, next: draft.next }
    : { kind: "write", next: draft.next }
}
