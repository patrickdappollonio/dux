// Pure model builder for the "full vitals" agent tooltip, shared by the collapsed icon rail
// and the expanded sidebar agent rows (components/AgentVitalsTooltip.tsx).

import { statusDotColorClass } from "@/lib/agentRow"
import { changedFileCount } from "@/lib/changedFiles"
import { formatRegularCount } from "@/lib/formatRegularCount"
import type { ChangesSlice } from "@/lib/store"
import type { SessionView } from "@/lib/types"
import {
  folderWorkspace,
  managedWorkspace,
  sessionLabel,
} from "@/lib/agentWorkspace"

export interface AgentVitalsRow {
  key: string
  label: string
  value: string
  mono?: boolean
}

export interface AgentVitalsModel {
  name: string
  provider: string
  statusLabel: string
  statusColorClass: string
  projectName: string
  rows: AgentVitalsRow[]
}

function vitalsStatusLabel(session: SessionView): string {
  if (session.needs_attention) return "Needs attention"
  if (session.turn_failed_unseen) return "Failed"
  if (session.status === "active" && session.working) return "Working"
  if (session.status === "active" && session.turn_failed) return "Failed"
  if (session.status === "active") return "Active"
  return session.status.charAt(0).toUpperCase() + session.status.slice(1)
}

// Null for a single-tab agent since the status line already shows its liveness.
function tabsSummary(session: SessionView): string | null {
  const total = session.tabs.length
  if (total <= 1) return null
  const live = session.tabs.filter((t) => t.has_live_process).length
  return `${live} of ${total} live`
}

// The tabs' providers in first-appearance order, each counted when it holds more than one
// tab (`claude (2), codex`). Tab provider strings arrive already resolved.
export function providersSummary(session: SessionView): string {
  if (session.tabs.length === 0) return session.provider
  const counts = new Map<string, number>()
  for (const tab of session.tabs) {
    counts.set(tab.provider, (counts.get(tab.provider) ?? 0) + 1)
  }
  return [...counts.entries()]
    .map(([name, n]) => (n > 1 ? `${name} (${n})` : name))
    .join(", ")
}

function branchValue(session: SessionView): string | null {
  const managed = managedWorkspace(session.workspace)
  if (!managed) return null
  if (
    managed.initial_branch &&
    managed.initial_branch !== managed.branch_name
  ) {
    return `${managed.initial_branch} → ${managed.branch_name}`
  }
  return managed.branch_name
}

/** Returns the loaded changed-file count only when `changes` belongs to `sessionId`, else `null`. */
export function changesCountFor(
  changes: ChangesSlice | null | undefined,
  sessionId: string,
): number | null {
  if (changes?.sessionId !== sessionId || changes.phase !== "loaded") {
    return null
  }
  // A folded folder counts the files inside it, not one.
  return [...changes.staged, ...changes.unstaged].reduce(
    (sum, file) => sum + changedFileCount(file),
    0,
  )
}

export function buildAgentVitals(
  session: SessionView,
  projectName: string,
  changesCount: number | null,
): AgentVitalsModel {
  const rows: AgentVitalsRow[] = []

  const branch = branchValue(session)
  if (branch) rows.push({ key: "branch", label: "Branch", value: branch, mono: true })

  const managed = managedWorkspace(session.workspace)
  if (
    managed &&
    managed.source_branch &&
    managed.source_branch !== managed.branch_name
  ) {
    rows.push({
      key: "source",
      label: "Source",
      value: managed.source_branch,
      mono: true,
    })
  }

  // Standalone gets a folder row; managed intentionally omits worktree (the branch row identifies it).
  const folder = folderWorkspace(session.workspace)
  if (folder) {
    rows.push({
      key: "folder",
      label: "Folder",
      value: folder.folder_label,
      mono: true,
    })
  }

  if (changesCount !== null && changesCount > 0) {
    rows.push({
      key: "changes",
      label: "Changes",
      value: formatRegularCount(changesCount, "file"),
    })
  }

  const tabs = tabsSummary(session)
  if (tabs) rows.push({ key: "tabs", label: "Tabs", value: tabs })

  if (session.pr) {
    rows.push({
      key: "pr",
      label: "PR",
      value: `#${session.pr.number} ${session.pr.state}`,
    })
  }

  const statusLabel = vitalsStatusLabel(session)
  return {
    name: sessionLabel(session),
    provider: providersSummary(session),
    statusLabel,
    statusColorClass: statusDotColorClass(
      session.status,
      session.needs_attention,
      statusLabel === "Failed",
    ),
    projectName,
    rows,
  }
}
