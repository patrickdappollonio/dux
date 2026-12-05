// GitHub PR state presentation, shared by the sidebar icon and PR banner to match the TUI.
// This is the web UI's one intentional semantic-color exception (open/draft/merged/closed).

import type { PrKeyView, PrView } from "@/lib/types"

// Widened with `string` so unknown future server states fall through to neutral styles.
type PrStateLike = PrView["state"] | (string & {})

export function prStateLabel(state: PrStateLike): string {
  if (state === "open") return "open"
  if (state === "draft") return "draft"
  if (state === "merged") return "merged"
  if (state === "closed") return "closed"
  return "unknown"
}

// Spells out "Pull request" for screen readers and omits unrecognized states.
export function prAriaLabel(number: number, state: PrStateLike): string {
  const label = prStateLabel(state)
  return label === "unknown"
    ? `Pull request #${number}`
    : `Pull request #${number}, ${label}`
}

export function prIconClass(state: PrStateLike): string {
  if (state === "open") return "text-dux-pr-open"
  if (state === "draft") return "text-dux-pr-draft"
  if (state === "merged") return "text-dux-pr-merged"
  if (state === "closed") return "text-dux-pr-closed"
  return "text-muted-foreground"
}

// Explicit same-hue hover tint so the row's hover surface does not wash out the glyph.
export function prIconHoverClass(state: PrStateLike): string {
  if (state === "open") return "hover:bg-dux-pr-open-tint/15 hover:text-dux-pr-open-hover"
  if (state === "draft") return "hover:bg-dux-pr-draft-tint/15 hover:text-dux-pr-draft-hover"
  if (state === "merged") return "hover:bg-dux-pr-merged-tint/15 hover:text-dux-pr-merged-hover"
  if (state === "closed") return "hover:bg-dux-pr-closed-tint/15 hover:text-dux-pr-closed-hover"
  return "hover:bg-muted hover:text-foreground"
}

// Omits hover styling because only the banner's anchor is a link, not its trailing controls.
export function prBannerClass(state: PrStateLike): string {
  if (state === "open") return "bg-dux-pr-open-tint/10 border-dux-pr-open-tint/30 text-dux-pr-open"
  if (state === "draft")
    return "bg-dux-pr-draft-tint/10 border-dux-pr-draft-tint/30 text-dux-pr-draft"
  if (state === "merged")
    return "bg-dux-pr-merged-tint/10 border-dux-pr-merged-tint/30 text-dux-pr-merged"
  if (state === "closed")
    return "bg-dux-pr-closed-tint/10 border-dux-pr-closed-tint/30 text-dux-pr-closed"
  return "bg-muted border-border text-muted-foreground"
}

export function prBannerLinkHoverClass(state: PrStateLike): string {
  if (state === "open") return "hover:bg-dux-pr-open-tint/5"
  if (state === "draft") return "hover:bg-dux-pr-draft-tint/5"
  if (state === "merged") return "hover:bg-dux-pr-merged-tint/5"
  if (state === "closed") return "hover:bg-dux-pr-closed-tint/5"
  return "hover:bg-muted/80"
}

// Falls back to the legacy single `pr` field sent by older servers.
export function sessionPrs(session: { pr?: PrView; prs?: PrView[] }): PrView[] {
  return session.prs ?? (session.pr ? [session.pr] : [])
}

// Uses `#N` when `own_repo` is omitted (older servers) or true; `owner/repo#N` otherwise.
export function prName(pr: PrView): string {
  return pr.own_repo === false && pr.owner_repo
    ? `${pr.owner_repo}#${pr.number}`
    : `#${pr.number}`
}

export function prKeyOf(pr: PrView): PrKeyView | null {
  return pr.host && pr.owner_repo
    ? { host: pr.host, owner_repo: pr.owner_repo, number: pr.number }
    : null
}

export function samePrKey(a: PrKeyView, b: PrKeyView): boolean {
  return a.number === b.number && a.host === b.host && a.owner_repo === b.owner_repo
}

export function prHasKey(pr: PrView, key: PrKeyView): boolean {
  const own = prKeyOf(pr)
  return own !== null && samePrKey(own, key)
}

export function prCursorIndex(prs: readonly PrView[], key: PrKeyView | null): number {
  if (!key) return 0
  const at = prs.findIndex((pr) => prHasKey(pr, key))
  return at < 0 ? 0 : at
}

export function stepPrIndex(len: number, from: number, dir: 1 | -1): number {
  if (len <= 0) return 0
  return (((from + dir) % len) + len) % len
}

// User-attached PRs detach (reverting to found if also discovered); found-only PRs hide.
export function prRowAction(pr: PrView): "detach" | "hide" {
  return (pr.attached ?? pr.overridden) ? "detach" : "hide"
}

export type PrOrigin = { kind: "branch"; name: string } | { kind: "attached" }

export function prOrigin(pr: PrView): PrOrigin | null {
  const found = pr.found ?? !(pr.attached ?? pr.overridden)
  if (found && pr.head_branch) return { kind: "branch", name: pr.head_branch }
  if (pr.attached ?? pr.overridden) return { kind: "attached" }
  return null
}

const RELATIVE_STEPS: readonly [Intl.RelativeTimeFormatUnit, number][] = [
  ["year", 365 * 86_400_000],
  ["month", 30 * 86_400_000],
  ["week", 7 * 86_400_000],
  ["day", 86_400_000],
  ["hour", 3_600_000],
  ["minute", 60_000],
]

function relativeWords(iso: string, now: number): string | null {
  const then = Date.parse(iso)
  if (Number.isNaN(then)) return null
  const delta = then - now
  const format = new Intl.RelativeTimeFormat("en", { numeric: "auto" })
  for (const [unit, ms] of RELATIVE_STEPS) {
    if (Math.abs(delta) >= ms) return format.format(Math.round(delta / ms), unit)
  }
  return "just now"
}

export function prActivity(pr: PrView, now: number = Date.now()): string | null {
  const [verb, at] =
    pr.state === "merged"
      ? ["merged", pr.merged_at]
      : pr.state === "closed"
        ? ["closed", pr.closed_at]
        : ["updated", pr.updated_at]
  if (!at) return null
  const words = relativeWords(at, now)
  return words ? `${verb} ${words}` : null
}

export function prBadgeTooltip(prs: readonly PrView[]): string {
  const [shown] = prs
  const more = prs.length - 1
  const noun = more === 1 ? "pull request" : "pull requests"
  return `${prName(shown)} ${prStateLabel(shown.state)} · ${shown.title}. ${more} more ${noun}; the banner steps through them.`
}
