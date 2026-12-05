// Pure decision logic for "user is actively viewing this tab" pings, which keep
// `needs_attention` down only for a foregrounded input owner.

/** Viewed-ping cadence in ms; kept under the engine's 3s `ATTENTION_ENGAGED_WINDOW` (pinned by `viewedPing.test.ts`). */
export const VIEWED_PING_INTERVAL_MS = 2000

/** Fallback attention grace (seconds) before bootstrap arrives; duplicates
 * `dux_core::config::UiConfig::attention_grace_seconds`'s default (not enforced by tests). */
export const DEFAULT_ATTENTION_GRACE_SECONDS = 3

/** True while `now` is within the post-visibility-transition grace window (`graceMs`);
 * mirrors `dux_core::focus::within_attention_grace` (pinned by shared vectors in `viewedPing.test.ts`). */
export function withinAttentionGrace(
  now: number,
  visibleSince: number | undefined,
  graceMs: number,
): boolean {
  if (visibleSince === undefined) return false
  if (graceMs <= 0) return false
  return now - visibleSince < graceMs
}

/** True when this foregrounded, on-screen input owner should send a viewed ping outside grace. */
export function shouldSendViewed(ctx: {
  isOwner: boolean
  visible: boolean
  /** False when kept mounted off-screen in a stack; absent means on-screen. */
  onScreen?: boolean
  now?: number
  visibleSince?: number
  graceMs?: number
}): boolean {
  if (!ctx.isOwner || !ctx.visible) return false
  if (ctx.onScreen === false) return false
  if (ctx.now === undefined || ctx.graceMs === undefined) return true
  return !withinAttentionGrace(ctx.now, ctx.visibleSince, ctx.graceMs)
}

/** Updates the `hidden -> visible` timestamp; arms only on an observed `false -> true` edge. */
export function visibleSinceAfterTransition(
  prevVisible: boolean | undefined,
  nowVisible: boolean,
  prevSince: number | undefined,
  now: number,
): number | undefined {
  if (!nowVisible) return undefined
  if (prevVisible === true) return prevSince
  if (prevVisible === false) return now
  return undefined
}
