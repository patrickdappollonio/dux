// Discriminated workspace model mirroring `dux_core::viewmodel::AgentWorkspaceView`
// (same exhaustive matcher + `assertNever` pattern as `lib/terminalOwner.ts`).

import { assertNever } from "@/lib/assertNever"

/** Server-computed git status for a standalone agent's folder; only `working_repo` enables the changes panel. */
export type FolderRepoStatus =
  | "working_repo"
  | "inside_repo_rooted_elsewhere"
  | "no_repo"
  | "indeterminate"
  /** Not yet probed; gates like `indeterminate` with a waiting `quiet_reason`. */
  | "unprobed"
  /** Directory no longer exists on disk (distinct from git errors). */
  | "missing"

/** Running tabs of an agent with a missing working copy, grouped by recreate behavior; mirrors `dux_core::working_copy::RunningTabs`. */
export type RunningTabs = {
  /** Follows the folder by itself: Claude. */
  follows: string[]
  /** Cannot follow it, and picks its conversation back up once restarted. */
  restartable: string[]
  /** Cannot follow it, and would lose its conversation if restarted. */
  left_running: string[]
}

/** Mirrors `dux_core::viewmodel::RecreateView`. */
export type RecreateWire = {
  /** The running tabs, or the slot tab alone when none is running. */
  running: RunningTabs
  /** The providers of the tabs the confirmation offers to restart, one per
   * tab. Empty means no checkbox. */
  restart_offer: string[]
}

/** The serialized workspace, exactly as it arrives on `SessionView.workspace`.
 * Field names are the server's (snake_case). */
export type AgentWorkspaceWire =
  | {
      kind: "managed"
      project_id: string
      branch_name: string
      initial_branch: string
      branch_provenance: "created" | "attached" | "adopted" | "unknown"
      source_branch: string
      worktree_path: string
      /** Server-side `~`-collapsed path; absent on older servers (fall back to `worktree_path`). */
      worktree_label?: string
      /** True when the worktree directory is gone from disk (e.g. removed by the agent).
       *  Absent on older servers or before the first probe; treat as present. */
      worktree_missing?: boolean
      /** Whether this agent's provider picks its conversation back up in the
       * same directory. The recreate confirmation promises exactly that. */
      conversation_resumes?: boolean
      /** Why the changes region is quiet, when it is. Empty or absent while the
       * working copy is there. */
      quiet_reason?: string
      /** True during detached HEAD, rebase, or bisect (`branch_name` keeps the last branch).
       *  Absent on older servers; treat as a branch being checked out. */
      no_branch_checked_out?: boolean
      /** Server-computed recreate dialog payload; null or absent while the working copy exists. */
      recreate?: RecreateWire | null
    }
  | {
      kind: "folder"
      /** Path on the server's filesystem. */
      folder_path: string
      /** Server-side `~`-collapsed path (browser cannot collapse against the server's home). */
      folder_label: string
      /** True if dux created the folder (allowing deletion with the agent); absent means user-chosen. */
      created_by_dux?: boolean
      repo_status: FolderRepoStatus
      /** Server-authored explanation shown when the changes panel is quiet. */
      quiet_reason: string
    }

/** Exhaustive per-variant handler map for `matchWorkspace` so new workspace kinds fail compilation. */
export type WorkspaceMatch<T> = {
  [K in AgentWorkspaceWire["kind"]]: (
    workspace: Extract<AgentWorkspaceWire, { kind: K }>,
  ) => T
}

export function matchWorkspace<T>(
  workspace: AgentWorkspaceWire,
  on: WorkspaceMatch<T>,
): T {
  switch (workspace.kind) {
    case "managed":
      return on.managed(workspace)
    case "folder":
      return on.folder(workspace)
    default:
      return assertNever(workspace)
  }
}

/** Returns the managed payload or `null` for standalone; prefer `matchWorkspace` when behavior differs by kind. */
export function managedWorkspace(
  workspace: AgentWorkspaceWire,
): Extract<AgentWorkspaceWire, { kind: "managed" }> | null {
  return matchWorkspace(workspace, {
    managed: (w) => w,
    folder: () => null,
  })
}

/** Returns the folder payload or `null` for managed; prefer `matchWorkspace` when behavior differs by kind. */
export function folderWorkspace(
  workspace: AgentWorkspaceWire,
): Extract<AgentWorkspaceWire, { kind: "folder" }> | null {
  return matchWorkspace(workspace, {
    managed: () => null,
    folder: (w) => w,
  })
}

/** Whether branch-identity features (fork, PR branch detection, push/pull, rename, worktree manager)
 *  exist; false for standalone agents (use `changesQuietReason` for the changes panel). */
export function supportsBranchGit(workspace: AgentWorkspaceWire): boolean {
  return managedWorkspace(workspace) !== null
}

/** Whether this workspace has a repository of its own for resolving bare pull-request numbers
 *  and tracking branch history. */
export function hasOwnPrRepository(workspace: AgentWorkspaceWire): boolean {
  return matchWorkspace(workspace, {
    managed: () => true,
    folder: () => false,
  })
}

/** Last branch name to display during detached HEAD/rebase/bisect, or `null` otherwise. */
export function branchShownWithoutCheckout(
  workspace: AgentWorkspaceWire,
): string | null {
  return matchWorkspace(workspace, {
    managed: (w) => (w.no_branch_checked_out === true ? w.branch_name : null),
    folder: () => null,
  })
}

/** Whether this workspace lists plain folder files in the Changes pane
 *  (a standalone folder dux created that has no git repository). */
export function isPlainFolderChanges(workspace: AgentWorkspaceWire): boolean {
  return matchWorkspace(workspace, {
    managed: () => false,
    folder: (w) => w.created_by_dux === true && w.repo_status === "no_repo",
  })
}

/** Reason the changes panel is quiet, or `null` when it is active (single predicate shared
 *  by pane body and menu; empty/absent reasons normalize to `null`). */
export function changesQuietReason(
  workspace: AgentWorkspaceWire,
): string | null {
  if (isPlainFolderChanges(workspace)) return null
  const reason = matchWorkspace(workspace, {
    managed: (w) => (w.worktree_missing ? w.quiet_reason : null),
    folder: (w) => (w.repo_status === "working_repo" ? null : w.quiet_reason),
  })
  return reason ? reason : null
}

const WORKING_COPY_GONE = "This working copy no longer exists on disk."
const FOLDER_GONE = "This folder no longer exists on disk."

/** Short menu-item disabled reason for Changes pane git actions, or `null` when active;
 *  delegates to `changesQuietReason` so the menu and pane body stay in agreement. */
export function changesGitBlockedReason(
  workspace: AgentWorkspaceWire,
): string | null {
  if (changesQuietReason(workspace) === null) return null
  return matchWorkspace(workspace, {
    managed: () => WORKING_COPY_GONE,
    folder: (w) => {
      switch (w.repo_status) {
        case "working_repo":
          return null
        case "inside_repo_rooted_elsewhere":
          return "This folder sits inside a repository rooted elsewhere."
        case "no_repo":
          return "This folder has no git repository."
        case "indeterminate":
          return "dux could not consult git about this folder."
        case "unprobed":
          return "dux is still looking at this folder."
        case "missing":
          return FOLDER_GONE
        default:
          return assertNever(w.repo_status)
      }
    },
  })
}

/** Disabled reason when the agent's directory is missing from disk (the only blocker for the editor), else `null`. */
export function directoryGoneReason(
  workspace: AgentWorkspaceWire,
): string | null {
  return matchWorkspace(workspace, {
    managed: (w) => (w.worktree_missing ? WORKING_COPY_GONE : null),
    folder: (w) => (w.repo_status === "missing" ? FOLDER_GONE : null),
  })
}

/** Mirrors `dux_core::working_copy::MISSING_WORKING_COPY_INFO_LINE`. */
export const MISSING_WORKING_COPY_INFO_LINE =
  "The working copy no longer exists on disk. Recreate it to get this agent running again."

/** Mirrors `dux_core::working_copy::MISSING_FOLDER_INFO_LINE`. */
export const MISSING_FOLDER_INFO_LINE =
  "The folder no longer exists on disk. Restore it, or delete this agent."

export function missingDirectoryInfoLine(
  workspace: AgentWorkspaceWire,
): string | null {
  return matchWorkspace(workspace, {
    managed: (w) => (w.worktree_missing ? MISSING_WORKING_COPY_INFO_LINE : null),
    folder: (w) => (w.repo_status === "missing" ? MISSING_FOLDER_INFO_LINE : null),
  })
}

/** True only for a missing managed worktree (drives the recreate action; never true for standalone folders). */
export function workingCopyMissing(workspace: AgentWorkspaceWire): boolean {
  return matchWorkspace(workspace, {
    managed: (w) => w.worktree_missing === true,
    folder: () => false,
  })
}

export function workspaceProjectId(
  workspace: AgentWorkspaceWire,
): string | null {
  return matchWorkspace(workspace, {
    managed: (w) => w.project_id,
    folder: () => null,
  })
}

export function workspaceBranchName(
  workspace: AgentWorkspaceWire,
): string | null {
  return matchWorkspace(workspace, {
    managed: (w) => w.branch_name,
    folder: () => null,
  })
}

/** Working directory path (worktree or standalone folder); does not imply a git repository. */
export function workspaceDirectory(workspace: AgentWorkspaceWire): string {
  return matchWorkspace(workspace, {
    managed: (w) => w.worktree_path,
    folder: (w) => w.folder_path,
  })
}

export function workspacePlace(workspace: AgentWorkspaceWire): "worktree" | "folder" {
  return matchWorkspace(workspace, {
    managed: () => "worktree" as const,
    folder: () => "folder" as const,
  })
}

export function newTerminalLabel(workspace: AgentWorkspaceWire): string {
  return `New terminal tab in the ${workspacePlace(workspace)}`
}

/** Tagged second-line row location (project id or `~`-collapsed folder) so rows pick the right glyph. */
export type AgentLocation =
  { kind: "project"; projectId: string } | { kind: "folder"; label: string }

export function workspaceLocation(
  workspace: AgentWorkspaceWire,
): AgentLocation {
  return matchWorkspace<AgentLocation>(workspace, {
    managed: (w) => ({ kind: "project", projectId: w.project_id }),
    folder: (w) => ({ kind: "folder", label: w.folder_label }),
  })
}

/** Display name for an agent (title, else managed branch or standalone folder default);
 *  mirrors `AgentSession::display_label`. */
export function sessionLabel(session: {
  title: string | null
  workspace: AgentWorkspaceWire
}): string {
  if (session.title) {
    return session.title
  }
  return matchWorkspace(session.workspace, {
    managed: (w) => w.branch_name,
    folder: (w) => standaloneAgentDefaultName(w.folder_path),
  })
}

/** Default standalone agent name derived from `folderPath` (fallback `"standalone-agent"`);
 *  mirrors `dux_core::git::standalone_agent_name_from_folder`. */
export function standaloneAgentDefaultName(folderPath: string): string {
  let out = ""
  // Inside a run of characters a name cannot hold, so a literal dash beside it
  // joins that run's one separator instead of doubling it.
  let inSeparator = false
  for (const ch of folderName(folderPath) ?? "") {
    if (/^[A-Za-z0-9_]$/.test(ch)) {
      out += ch
      inSeparator = false
    } else if (ch === "-") {
      if (!inSeparator) out += "-"
    } else {
      if (!out.endsWith("-")) out += "-"
      inSeparator = true
    }
  }
  const trimmed = out.replace(/^[-_]+|[-_]+$/g, "")
  return trimmed === "" ? "standalone-agent" : trimmed
}

/** Last named path component, or `null` if none; mirrors Rust `Path::file_name`. */
export function folderName(folderPath: string): string | null {
  const named = folderPath.split("/").filter((s) => s !== "" && s !== ".")
  const last = named[named.length - 1]
  if (last === undefined || last === "..") return null
  return last
}

/** Reports whether a managed agent's branch differs from `initial_branch` (always false
 *  when `initial_branch` is empty or for standalone); mirrors `dux_core::agent_tabs::branch_drifted`. */
export function branchDriftOf(workspace: AgentWorkspaceWire): {
  drifted: boolean
  initial: string
} {
  return matchWorkspace(workspace, {
    managed: (w) => ({
      drifted: !!w.initial_branch && w.initial_branch !== w.branch_name,
      initial: w.initial_branch,
    }),
    folder: () => ({ drifted: false, initial: "" }),
  })
}

/** Short sidebar folder label: last path component, or `"$HOME"` for bare `"~"` (`"/"` stays `"/"`). */
export function folderDisplayName(label: string): string {
  const trimmed = label.replace(/\/+$/, "")
  if (label === "~" || trimmed === "~") return "$HOME"
  if (trimmed === "") return label === "" ? "" : "/"
  return trimmed.split("/").pop() || trimmed
}
