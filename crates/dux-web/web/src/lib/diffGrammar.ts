// Unified-diff grammar for Monaco (which ships none), used by `DiffHeadViewer`.
// Tracks header vs body state so `---`/`+++` inside a hunk (e.g. removed `--`) stays content.

// Custom token names rather than Monaco's `string`/`comment` scopes, whose
// vs-dark colours (salmon/green) are inverted for diff additions and deletions.
export const DIFF_TOKEN = {
  header: "header",
  hunk: "hunk",
  inserted: "inserted",
  deleted: "deleted",
  text: "",
} as const

export type DiffState = "header" | "body"

export interface DiffRule {
  pattern: RegExp
  token: string
  next?: DiffState
}

export const DIFF_HEADER_RULES: readonly DiffRule[] = [
  { pattern: /^@@.*$/, token: DIFF_TOKEN.hunk, next: "body" },
  {
    pattern:
      /^(?:diff |index |new file mode |deleted file mode |similarity index |dissimilarity index |rename from |rename to |copy from |copy to |old mode |new mode |Binary files |GIT binary patch|--- |\+\+\+ ).*$/,
    token: DIFF_TOKEN.header,
  },
  { pattern: /^.*$/, token: DIFF_TOKEN.text },
]

export const DIFF_BODY_RULES: readonly DiffRule[] = [
  { pattern: /^diff --git .*$/, token: DIFF_TOKEN.header, next: "header" },
  { pattern: /^@@.*$/, token: DIFF_TOKEN.hunk },
  { pattern: /^\+.*$/, token: DIFF_TOKEN.inserted },
  { pattern: /^-.*$/, token: DIFF_TOKEN.deleted },
  // git's "\ No newline at end of file" marker: about the patch, not content.
  { pattern: /^\\.*$/, token: DIFF_TOKEN.hunk },
  { pattern: /^.*$/, token: DIFF_TOKEN.text },
]

export function diffLineToken(
  line: string,
  state: DiffState,
): { token: string; next: DiffState } {
  const rules = state === "header" ? DIFF_HEADER_RULES : DIFF_BODY_RULES
  for (const rule of rules) {
    if (rule.pattern.test(line)) {
      return { token: rule.token, next: rule.next ?? state }
    }
  }
  return { token: DIFF_TOKEN.text, next: state }
}

export function diffTokens(text: string): string[] {
  let state: DiffState = "header"
  return text.split("\n").map((line) => {
    const answer = diffLineToken(line, state)
    state = answer.next
    return answer.token
  })
}
