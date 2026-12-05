// Reconnect-replay idempotency guard: each open tags its scrollback replay
// with a server-monotonic generation so duplicate or late blobs are dropped.

export function shouldApplyReplay(
  gen: number | null | undefined,
  lastAppliedGen: number | null,
): boolean {
  // No generation on the wire (an older server that predates the tag): apply, so
  // the guard is backward-safe and never suppresses a legitimate replay.
  if (gen === null || gen === undefined) return true
  if (lastAppliedGen === null) return true
  return gen > lastAppliedGen
}

// Folds the last-applied generation forward. An untagged replay leaves the
// high-water mark unchanged, so a later tagged one still compares sensibly.
export function nextAppliedGeneration(
  gen: number | null | undefined,
  lastAppliedGen: number | null,
): number | null {
  return typeof gen === "number" ? gen : lastAppliedGen
}
