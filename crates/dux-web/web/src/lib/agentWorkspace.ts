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
      /** True when a look found a folder at the worktree's path that dux cannot confirm it
       *  made, so dux reads and writes nothing there. Absent on older servers. */
      worktree_replaced?: boolean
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
      /** Why no recreate is offered for a working copy that is gone, said in place of the
       * line that offers it; null or absent otherwise. */
      recreate_refused?: string | null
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
  | {
      /** A project's worktree the person made: dux never deletes it, nor its branch. */
      kind: "external"
      project_id: string
      branch_name: string
      initial_branch: string
      source_branch: string
      worktree_path: string
      /** Server-side `~`-collapsed path. */
      worktree_label: string
      repo_status: FolderRepoStatus
      /** Why the changes region is quiet, when it is; empty while it is not. */
      quiet_reason: string
      /** True during detached HEAD, rebase, or bisect (`branch_name` keeps the last branch). */
      no_branch_checked_out: boolean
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
    case "external":
      return on.external(workspace)
    default:
      return assertNever(workspace)
  }
}

/** Returns the payload of a worktree dux made, or `null` for any other kind; prefer `matchWorkspace` when behavior differs by kind. */
export function managedWorkspace(
  workspace: AgentWorkspaceWire,
): Extract<AgentWorkspaceWire, { kind: "managed" }> | null {
  return matchWorkspace(workspace, {
    managed: (w) => w,
    folder: () => null,
    external: () => null,
  })
}

/** Returns the folder payload or `null` for a project's worktree; prefer `matchWorkspace` when behavior differs by kind. */
export function folderWorkspace(
  workspace: AgentWorkspaceWire,
): Extract<AgentWorkspaceWire, { kind: "folder" }> | null {
  return matchWorkspace(workspace, {
    managed: () => null,
    folder: (w) => w,
    external: () => null,
  })
}

/** The branches of a project's worktree, whoever made it, or `null` for standalone;
 *  mirrors `dux_core::model::AgentWorkspace::project_worktree`. */
export function projectWorktree(
  workspace: AgentWorkspaceWire,
): { branch_name: string; initial_branch: string; source_branch: string } | null {
  return matchWorkspace<{
    branch_name: string
    initial_branch: string
    source_branch: string
  } | null>(workspace, {
    managed: (w) => w,
    folder: () => null,
    external: (w) => w,
  })
}

/** Whether branch-identity features (fork, PR branch detection, push/pull, startup command)
 *  exist; mirrors `AgentWorkspace::supports_branch_git`, false only for standalone agents
 *  (use `changesQuietReason` for the changes panel). */
export function supportsBranchGit(workspace: AgentWorkspaceWire): boolean {
  return matchWorkspace(workspace, {
    managed: () => true,
    folder: () => false,
    external: () => true,
  })
}

/** The worktree the person made that the agent runs in, which a delete never removes,
 *  or `null` for any other kind; mirrors `AgentWorkspace::persons_worktree`. */
export function personsWorktree(
  workspace: AgentWorkspaceWire,
): { label: string; branch: string } | null {
  return matchWorkspace<{ label: string; branch: string } | null>(workspace, {
    managed: () => null,
    folder: () => null,
    external: (w) => ({ label: w.worktree_label, branch: w.branch_name }),
  })
}

/** Where an agent works, as a project delete sorts it: a worktree dux made, one the person
 *  made (each by its full path and the label a sentence names it by), or neither. */
export type AgentWorktree =
  | { kind: "duxs"; path: string; label: string }
  | { kind: "persons"; path: string; label: string }
  | { kind: "none" }

export function agentWorktree(workspace: AgentWorkspaceWire): AgentWorktree {
  return matchWorkspace<AgentWorktree>(workspace, {
    managed: (w) => ({
      kind: "duxs",
      path: w.worktree_path,
      label: w.worktree_label ?? w.worktree_path,
    }),
    folder: () => ({ kind: "none" }),
    external: (w) => ({ kind: "persons", path: w.worktree_path, label: w.worktree_label }),
  })
}

/** Whether renaming the agent may also rename its git branch: only a branch of a worktree dux made. */
export function supportsBranchRename(workspace: AgentWorkspaceWire): boolean {
  return matchWorkspace(workspace, {
    managed: () => true,
    folder: () => false,
    external: () => false,
  })
}

/** Last branch name to display during detached HEAD/rebase/bisect, or `null` otherwise. */
export function branchShownWithoutCheckout(
  workspace: AgentWorkspaceWire,
): string | null {
  return matchWorkspace(workspace, {
    managed: (w) => (w.no_branch_checked_out === true ? w.branch_name : null),
    folder: () => null,
    external: (w) => (w.no_branch_checked_out ? w.branch_name : null),
  })
}

/** Whether this workspace lists plain folder files in the Changes pane
 *  (a standalone folder dux created that has no git repository). */
export function isPlainFolderChanges(workspace: AgentWorkspaceWire): boolean {
  return matchWorkspace(workspace, {
    managed: () => false,
    folder: (w) => w.created_by_dux === true && w.repo_status === "no_repo",
    external: () => false,
  })
}

/** Reason the changes panel is quiet, or `null` when it is active (single predicate shared
 *  by pane body and menu; empty/absent reasons normalize to `null`). */
export function changesQuietReason(
  workspace: AgentWorkspaceWire,
): string | null {
  if (isPlainFolderChanges(workspace)) return null
  const reason = matchWorkspace(workspace, {
    managed: (w) =>
      w.worktree_missing || w.worktree_replaced ? w.quiet_reason : null,
    folder: (w) => (w.repo_status === "working_repo" ? null : w.quiet_reason),
    external: (w) => w.quiet_reason,
  })
  return reason ? reason : null
}

const WORKING_COPY_GONE = "This working copy no longer exists on disk."
const WORKING_COPY_REPLACED =
  "dux cannot confirm the folder at this working copy is the one it made."
const FOLDER_GONE = "This folder no longer exists on disk."
const WORKTREE_GONE = "This worktree no longer exists on disk."

/** Short menu-item disabled reason for Changes pane git actions, or `null` when active;
 *  delegates to `changesQuietReason` so the menu and pane body stay in agreement. */
export function changesGitBlockedReason(
  workspace: AgentWorkspaceWire,
): string | null {
  if (changesQuietReason(workspace) === null) return null
  return matchWorkspace(workspace, {
    managed: (w) =>
      w.worktree_replaced ? WORKING_COPY_REPLACED : WORKING_COPY_GONE,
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
    external: (w) =>
      w.repo_status === "missing"
        ? WORKTREE_GONE
        : "Changes are not shown for this worktree.",
  })
}

/** Disabled reason when the agent's directory is missing from disk (the only blocker for the editor), else `null`. */
export function directoryGoneReason(
  workspace: AgentWorkspaceWire,
): string | null {
  return matchWorkspace(workspace, {
    managed: (w) => (w.worktree_missing ? WORKING_COPY_GONE : null),
    folder: (w) => (w.repo_status === "missing" ? FOLDER_GONE : null),
    external: (w) => (w.repo_status === "missing" ? WORKTREE_GONE : null),
  })
}

/** Mirrors `dux_core::working_copy::MISSING_WORKING_COPY_INFO_LINE`. */
export const MISSING_WORKING_COPY_INFO_LINE =
  "The working copy no longer exists on disk. Recreate it to get this agent running again."

/** Mirrors `dux_core::working_copy::MISSING_FOLDER_INFO_LINE`. */
export const MISSING_FOLDER_INFO_LINE =
  "The folder no longer exists on disk. Restore it, or delete this agent."

/** The info line for a worktree the person made that is gone; dux never recreates it. */
export const MISSING_EXTERNAL_WORKTREE_INFO_LINE =
  "The worktree no longer exists on disk. You made it, so bring it back with git, or delete this agent."

export function missingDirectoryInfoLine(
  workspace: AgentWorkspaceWire,
): string | null {
  return matchWorkspace(workspace, {
    managed: (w) =>
      w.worktree_missing
        ? (w.recreate_refused ?? MISSING_WORKING_COPY_INFO_LINE)
        : null,
    folder: (w) => (w.repo_status === "missing" ? MISSING_FOLDER_INFO_LINE : null),
    external: (w) =>
      w.repo_status === "missing" ? MISSING_EXTERNAL_WORKTREE_INFO_LINE : null,
  })
}

/** True only for a missing managed worktree (drives the recreate action; never true for standalone folders). */
export function workingCopyMissing(workspace: AgentWorkspaceWire): boolean {
  return matchWorkspace(workspace, {
    managed: (w) => w.worktree_missing === true,
    folder: () => false,
    external: () => false,
  })
}

export function workspaceProjectId(
  workspace: AgentWorkspaceWire,
): string | null {
  return matchWorkspace(workspace, {
    managed: (w) => w.project_id,
    folder: () => null,
    external: (w) => w.project_id,
  })
}

export function workspaceBranchName(
  workspace: AgentWorkspaceWire,
): string | null {
  return matchWorkspace(workspace, {
    managed: (w) => w.branch_name,
    folder: () => null,
    external: (w) => w.branch_name,
  })
}

/** Working directory path (worktree or standalone folder); does not imply a git repository. */
export function workspaceDirectory(workspace: AgentWorkspaceWire): string {
  return matchWorkspace(workspace, {
    managed: (w) => w.worktree_path,
    folder: (w) => w.folder_path,
    external: (w) => w.worktree_path,
  })
}

export function workspacePlace(workspace: AgentWorkspaceWire): "worktree" | "folder" {
  return matchWorkspace(workspace, {
    managed: () => "worktree" as const,
    folder: () => "folder" as const,
    external: () => "worktree" as const,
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
    external: (w) => ({ kind: "project", projectId: w.project_id }),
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
    external: (w) => w.branch_name,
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

/** Reports whether a project agent's branch differs from `initial_branch` (always false
 *  when `initial_branch` is empty or for standalone); mirrors `dux_core::agent_tabs::branch_drifted`. */
export function branchDriftOf(workspace: AgentWorkspaceWire): {
  drifted: boolean
  initial: string
} {
  const worktree = projectWorktree(workspace)
  if (!worktree) return { drifted: false, initial: "" }
  return {
    drifted: !!worktree.initial_branch && worktree.initial_branch !== worktree.branch_name,
    initial: worktree.initial_branch,
  }
}

/** Short sidebar folder label: last path component, or `"$HOME"` for bare `"~"` (`"/"` stays `"/"`). */
export function folderDisplayName(label: string): string {
  const trimmed = label.replace(/\/+$/, "")
  if (label === "~" || trimmed === "~") return "$HOME"
  if (trimmed === "") return label === "" ? "" : "/"
  return trimmed.split("/").pop() || trimmed
}
