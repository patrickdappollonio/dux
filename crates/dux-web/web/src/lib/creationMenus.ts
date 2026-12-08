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
  /** Full sentence shown in the New dialog. */
  excerpt: string
  /** The title as a menu entry: a trailing "…" iff a dialog follows. */
  menuTitle: string
  /** Short sentence for the launcher corner menu; null for the corner's primary row. */
  summary: string | null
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
const LAUNCHER_COPY: Record<
  string,
  { title: string; excerpt: string; summary?: string }
> = {
  [NEW_AGENT_PLAIN_ID]: {
    title: "New agent",
    excerpt:
      "Start an AI coding tool on one of your projects. It gets its own copy of the code on a new branch, so your work stays untouched.",
  },
  "new-agent-from-pr": {
    title: "New agent from PR",
    excerpt:
      "Pick up a GitHub pull request. dux fetches its branch and starts an agent on it, ready to review or carry on.",
    summary: "Start an agent on a GitHub pull request's branch.",
  },
  "new-agent-from-worktree": {
    title: "New agent from existing worktree",
    excerpt:
      "Start an agent in a copy of a project you already have on disk, on the branch it's already on.",
    summary: "Use a copy of a project already on disk, on its branch.",
  },
  "new-standalone-agent": {
    title: "New standalone agent",
    excerpt:
      "Pick a name and start talking. dux creates a folder for the agent, and no project or git is needed.",
    summary: "Pick a name. dux creates a folder for it.",
  },
  "new-standalone-terminal": {
    title: "New standalone terminal",
    excerpt:
      "Open a command line in your home folder, not tied to any project. Opens right away.",
    summary: "Opens right away, in your home folder.",
  },
  "add-project-picker": {
    title: "Add project",
    excerpt: "Point dux at a git repository that's already on this computer.",
    summary: "Point dux at a git repository on this computer.",
  },
  "clone-repository": {
    title: "Clone a repository",
    excerpt:
      "Download a repository from GitHub or any git address, then add it as a project.",
    summary: "Download a repository, then add it as a project.",
  },
  "init-repository": {
    title: "Initialize a repository",
    excerpt:
      "Turn a folder into a brand-new git repository and add it as a project.",
    summary: "Turn a folder into a new git repository and project.",
  },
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
      summary: copy.summary ?? null,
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
        excerpt:
          "Open a command line in an agent's copy of the code, to run its tests or look around beside it.",
        menuTitle: "New terminal for an agent…",
        summary: "Open a command line in an agent's copy of the code.",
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
