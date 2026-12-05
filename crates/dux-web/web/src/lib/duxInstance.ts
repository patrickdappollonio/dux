// Tracks the server's reported instance id to distinguish restarts of the same
// dux from a different instance at the same address; UI-only, never for trust/auth.

export type InstanceVerdict = "same" | "different" | "unknown"

// Missing ids (older server or failed read) return "unknown", not "different".
export function compareInstances(
  opened: string | null,
  reported: string | null,
): InstanceVerdict {
  if (opened === null || reported === null) return "unknown"
  return opened === reported ? "same" : "different"
}

let opened: string | null = null
// Separate from `opened !== null` so booting against a server without an id stays unknown.
let decided = false

export function noteBootInstance(reported: string | null): InstanceVerdict {
  if (!decided) {
    decided = true
    opened = reported
  }
  return compareInstances(opened, reported)
}

export function noteReportedInstance(reported: string | null): InstanceVerdict {
  return compareInstances(opened, reported)
}

export function openedInstance(): string | null {
  return opened
}
