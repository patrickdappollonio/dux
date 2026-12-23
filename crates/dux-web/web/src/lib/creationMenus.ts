// Pure creation-menu data shared by the cog menu, New dialog, and launcher corner;
// matches `appMenu.ts`'s `kind` tag so it can splice entries without an import cycle.

import {
  Bot,
  CloudDownload,
  FolderGit2,
  FolderOpen,
  FolderPlus,
  GitBranchPlus,
  GitPullRequest,
  SquareTerminal,
  Terminal,
  type LucideIcon,
} from "lucide-react"

import {
  WORKSPACE_UNREACHABLE_REASON,
  createStandaloneTerminal,
  isWorkspaceUnreachable,
  openAddProject,
  openAddProjectForInit,
  openCloneProject,
  openCreateAgentFromPr,
  openNewAgentPicker,
  openStandaloneAgentPicker,
  type DuxState,
} from "@/lib/store"

export interface CreationMenuAction {
  kind: "item"
  /** Globally unique across all creation lists because `appMenu.ts` splices them into one tree. */
  id: string
  /** Trailing "…" iff activating the item opens a dialog (`newLauncherModel` reads this). */
  title: string
  icon: LucideIcon
  run: () => void
}

export interface CreationMenuSeparator {
  kind: "separator"
  /** Ids stay unique across the tree, separators included, so every renderer
   *  can key off `id` instead of inventing an index-based key. */
  id: string
}

export type CreationMenuItem = CreationMenuAction | CreationMenuSeparator

export const NEW_AGENT_PLAIN_ID = "new-agent-plain"

/** Shared by the "New standalone agent…" item and the New agent picker footer so both stay identical. */
export const STANDALONE_AGENT_CREATION = {
  icon: FolderOpen,
  run: () => openStandaloneAgentPicker(),
} as const satisfies { icon: LucideIcon; run: () => void }

export function newMenuItems(ctx: {
  ghAvailable: boolean
}): CreationMenuItem[] {
  const items: CreationMenuItem[] = [
    {
      kind: "item",
      id: NEW_AGENT_PLAIN_ID,
      title: "New agent…",
      icon: Bot,
      run: () => openNewAgentPicker("new"),
    },
  ]
  if (ctx.ghAvailable) {
    items.push({
      kind: "item",
      id: "new-agent-from-pr",
      title: "New agent from PR…",
      icon: GitPullRequest,
      run: () => openCreateAgentFromPr(null),
    })
  }
  items.push(
    {
      kind: "item",
      id: "new-agent-from-worktree",
      title: "New agent from existing worktree…",
      icon: FolderGit2,
      run: () => openNewAgentPicker("from_worktree"),
    },
    // Above the separator because the rule divides agents from terminals.
    {
      kind: "item",
      id: "new-standalone-agent",
      title: "New standalone agent…",
      ...STANDALONE_AGENT_CREATION,
    },
    { kind: "separator", id: "sep-new-terminals" },
    {
      kind: "item",
      id: "new-standalone-terminal",
      title: "New standalone terminal in your home folder",
      icon: Terminal,
      run: () => createStandaloneTerminal(),
    },
  )
  return items
}

/** Splits `items` on separators (dropping separator rows) while preserving
 * empty chunks so chunk indices stay stable when gated items are hidden. */
export function splitCreationGroups(
  items: CreationMenuItem[],
): CreationMenuAction[][] {
  const groups: CreationMenuAction[][] = [[]]
  for (const entry of items) {
    if (entry.kind === "separator") {
      groups.push([])
      continue
    }
    groups[groups.length - 1].push(entry)
  }
  return groups
}

export function addProjectMenuItems(): CreationMenuItem[] {
  return [
    {
      kind: "item",
      id: "add-project-picker",
      title: "Add project…",
      icon: FolderPlus,
      run: () => openAddProject(),
    },
    {
      kind: "item",
      id: "clone-repository",
      title: "Clone a repository…",
      icon: CloudDownload,
      run: () => openCloneProject(),
    },
    {
      kind: "item",
      id: "init-repository",
      title: "Initialize a repository…",
      icon: GitBranchPlus,
      run: () => openAddProjectForInit(),
    },
  ]
}

/** Launcher-only row id; opens the agent-picking step rather than a direct store action. */
export const NEW_AGENT_TERMINAL_ID = "new-terminal-for-agent"

type NewLauncherAction =
  | { kind: "run"; run: () => void }
  | { kind: "pick-agent" }

export interface NewLauncherRow {
  id: string
  title: string
  /** What the entry does, under its title in the New dialog and the launcher's dropdown. */
  description: string
  /** The title as a menu entry: a trailing "…" iff a dialog follows. */
  menuTitle: string
  icon: LucideIcon
  opensStep: boolean
  disabled: boolean
  /** What a disabled row is waiting for: a project, which its group's lead
   *  sentence names, or an agent, which nothing says yet. Null when enabled. */
  waitingFor: "project" | "agent" | null
  disabledReason: string | null
  action: NewLauncherAction
}

export interface NewLauncherGroup {
  id: "agents" | "terminals" | "projects"
  title: string
  caption: string
  /** A sentence leading the group, said only when it is the next thing to do. */
  lead: string | null
  rows: NewLauncherRow[]
}

// Titles omit trailing "…" because dialog rows show a chevron; `menuTitle` re-adds it.
// One sentence per entry, said alike by the New dialog and the launcher's dropdown.
const LAUNCHER_COPY: Record<string, { title: string; description: string }> = {
  [NEW_AGENT_PLAIN_ID]: {
    title: "New agent",
    description:
      "Start an AI coding tool on one of your projects, on a new branch in its own copy of the code. Your own checkout stays untouched.",
  },
  "new-agent-from-pr": {
    title: "New agent from PR",
    description:
      "Start an agent on a GitHub pull request's branch, in its own copy of the project.",
  },
  "new-agent-from-worktree": {
    title: "New agent from existing worktree",
    description:
      "Start an agent in a worktree the project already has, one an earlier agent left behind or one you made. Its branch and files stay as they are.",
  },
  "new-standalone-agent": {
    title: "New standalone agent",
    description:
      "An agent that works right in a folder and edits the files there. No branch, no copy, no git needed.",
  },
  "new-standalone-terminal": {
    title: "New standalone terminal",
    description: "A shell in your home folder, with no agent. Opens right away.",
  },
  "add-project-picker": {
    title: "Add project",
    description:
      "Add a git repository that is already on this computer. Nothing is copied.",
  },
  "clone-repository": {
    title: "Clone a repository",
    description: "Download a repository and add it as a project.",
  },
  "init-repository": {
    title: "Initialize a repository",
    description:
      "Make a folder a new git repository and add it as a project. dux may add a starter .gitignore; nothing else in it changes.",
  },
}

/** The sentence the New dialog and the launcher's dropdown say under an entry,
 * for a control elsewhere that starts the same thing. */
export function creationDescription(
  id: "add-project-picker" | "new-standalone-agent",
): string {
  return LAUNCHER_COPY[id].description
}

const NEEDS_A_PROJECT = new Set([
  NEW_AGENT_PLAIN_ID,
  "new-agent-from-pr",
  "new-agent-from-worktree",
])

/** Builds the New dialog's groups from the shared menus; `null` counts mean
 * the spine is still loading, so only a confirmed `0` disables rows or leads with Projects. */
export function newLauncherModel(ctx: {
  ghAvailable: boolean
  projectCount: number | null
  agentCount: number | null
  workspaceUnreachable?: boolean
}): NewLauncherGroup[] {
  const unreachable = ctx.workspaceUnreachable === true
  const noProjects = !unreachable && ctx.projectCount === 0
  const noAgents = !unreachable && ctx.agentCount === 0
  const unreachableReason = unreachable ? WORKSPACE_UNREACHABLE_REASON : null
  const row = (entry: CreationMenuAction): NewLauncherRow => {
    const copy = LAUNCHER_COPY[entry.id]
    if (!copy) throw new Error(`New dialog has no words for ${entry.id}`)
    const opensStep = entry.title.endsWith("…")
    const needsProject = noProjects && NEEDS_A_PROJECT.has(entry.id)
    return {
      id: entry.id,
      ...copy,
      menuTitle: opensStep ? `${copy.title}…` : copy.title,
      icon: entry.icon,
      opensStep,
      disabled: unreachable || needsProject,
      waitingFor: needsProject ? "project" : null,
      disabledReason: unreachableReason,
      action: { kind: "run", run: entry.run },
    }
  }
  const [agentItems = [], terminalItems = []] = splitCreationGroups(
    newMenuItems({ ghAvailable: ctx.ghAvailable }),
  )
  const projectItems = addProjectMenuItems().filter(
    (entry): entry is CreationMenuAction => entry.kind === "item",
  )
  const agents: NewLauncherGroup = {
    id: "agents",
    title: "Agents",
    caption:
      "AI coding tools, like Claude Code or Codex, each in its own terminal",
    lead: null,
    rows: agentItems.map(row),
  }
  const terminals: NewLauncherGroup = {
    id: "terminals",
    title: "Terminals",
    caption: "A plain command line, like your terminal app",
    lead: null,
    rows: [
      {
        id: NEW_AGENT_TERMINAL_ID,
        title: "New terminal for an agent",
        description:
          "Open a command line in an agent's copy of the code, to run its tests or look around beside it.",
        menuTitle: "New terminal for an agent…",
        icon: SquareTerminal,
        opensStep: true,
        disabled: unreachable || noAgents,
        waitingFor: noAgents ? "agent" : null,
        disabledReason: unreachableReason,
        action: { kind: "pick-agent" },
      },
      ...terminalItems.map(row),
    ],
  }
  const projects: NewLauncherGroup = {
    id: "projects",
    title: "Projects",
    caption: "Git repositories dux knows about; agents work on copies of them",
    lead: noProjects ? "Add a project first, then start agents on it." : null,
    rows: projectItems.map(row),
  }
  return noProjects
    ? [projects, agents, terminals]
    : [agents, terminals, projects]
}

interface LauncherState {
  bootstrap: { gh_available?: boolean } | null
  spine: DuxState["spine"]
  workspaceError?: DuxState["workspaceError"]
}

// Primitive selectors so `useDuxSelector` callers re-render only when a count or flag changes.
export const selectGhAvailable = (state: LauncherState): boolean =>
  state.bootstrap?.gh_available ?? false
export const selectProjectCount = (state: LauncherState): number | null =>
  state.spine ? state.spine.projects.length : null
export const selectAgentCount = (state: LauncherState): number | null =>
  state.spine ? state.spine.sessions.length : null

export function newLauncherContext(
  state: LauncherState,
): Parameters<typeof newLauncherModel>[0] {
  return {
    ghAvailable: selectGhAvailable(state),
    projectCount: selectProjectCount(state),
    agentCount: selectAgentCount(state),
    workspaceUnreachable: isWorkspaceUnreachable(state),
  }
}

export function launcherCornerModel(groups: NewLauncherGroup[]): {
  primary: NewLauncherRow
  menu: NewLauncherGroup[]
} {
  const primary = groups
    .flatMap((group) => group.rows)
    .find((row) => row.id === NEW_AGENT_PLAIN_ID)
  if (!primary) throw new Error("The launcher has no plain New agent row")
  const menu = groups
    .map((group) => ({
      ...group,
      rows: group.rows.filter((row) => row.id !== NEW_AGENT_PLAIN_ID),
    }))
    .filter((group) => group.rows.length > 0)
  return { primary, menu }
}
