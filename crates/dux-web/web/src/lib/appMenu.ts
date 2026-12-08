// Pure-data model for the web app menu, rendered by both the desktop cog flyout and mobile sheet.

import {
  Activity,
  ArrowDownAZ,
  Bot,
  PartyPopper,
  ArrowUpDown,
  CalendarPlus,
  Clock,
  FileCode,
  FolderGit2,
  FolderKanban,
  GitPullRequestArrow,
  Globe,
  LogOut,
  Monitor,
  MonitorSmartphone,
  Plus,
  RefreshCw,
  Rocket,
  SlidersHorizontal,
  Smartphone,
  SquarePen,
  Wrench,
  type LucideIcon,
} from "lucide-react"
import { notifyError, notifyInfo } from "@/lib/notify"

import { signOut } from "@/lib/authGate"
import { configApi } from "@/lib/configApi"
import {
  currentShellLayout,
  setLayoutChoice,
  type ShellLayout,
} from "@/lib/shellLayout"
import { addProjectMenuItems, newMenuItems } from "@/lib/creationMenus"
import {
  openConfigEditor,
  openReleaseNotes,
  openWelcomeScreen,
  openCustomizeWebapp,
  openGlobalEnv,
  openTaskManager,
  openMacrosDialog,
  openProvidersDialog,
  openProjects,
  reloadConfig,
  sortAgents,
} from "@/lib/store"

export type AppMenuEntry = AppMenuItem | AppMenuSubmenu | AppMenuSeparator

export interface AppMenuItem {
  kind: "item"
  /** Stable, test-facing id (client-owned, not a Rust palette id). */
  id: string
  /** Human title. Trailing "…" iff it opens a dialog or asks to confirm. */
  title: string
  icon: LucideIcon
  run: () => void
}

export interface AppMenuSubmenu {
  kind: "submenu"
  id: string
  title: string
  icon: LucideIcon
  entries: AppMenuEntry[]
}

export interface AppMenuSeparator {
  kind: "separator"
  /** Unique across the tree, separators included, for stable React keys. */
  id: string
}

export interface AppMenuContext {
  /** Whether `gh` is usable; gates the from-PR agent entry. */
  ghAvailable: boolean
  /** Whether GitHub integration is enabled (independent of `ghAvailable`);
   *  gates "Re-check GitHub" even when `gh` is unavailable. */
  githubIntegrationEnabled: boolean
  /** True only when a password is active on this connection and this browser
   *  is signed in; false when there is no session to end. */
  canSignOut: boolean
  /** Active layout and per-device override (null when automatic). */
  layout: { shown: ShellLayout; choice: ShellLayout | null }
  /** True while the initial workspace read has failed and no workspace has arrived. */
  workspaceUnreachable?: boolean
}

/** Shared with the Settings dialog so both refer to the config editor with the same label. */
export const EDIT_CONFIG_TITLE = "Edit config file…"

export function appMenuModel(ctx: AppMenuContext): AppMenuEntry[] {
  // Type-checked pass-through rather than a cast so union drift fails at compile time.
  const asEntries = (
    items: ReturnType<typeof addProjectMenuItems>,
  ): AppMenuEntry[] => items
  return [
    ...(ctx.workspaceUnreachable
      ? []
      : ([
          // Titled "New" because the submenu also holds the standalone terminal.
          {
            kind: "submenu",
            id: "new-agent",
            title: "New",
            icon: Plus,
            entries: asEntries(newMenuItems(ctx)),
          },
          {
            kind: "submenu",
            id: "add-project",
            title: "Add project",
            icon: FolderGit2,
            entries: asEntries(addProjectMenuItems()),
          },
        ] as AppMenuEntry[])),
    {
      kind: "item",
      id: "projects",
      title: "Projects…",
      icon: FolderKanban,
      run: () => openProjects(),
    },
    { kind: "separator", id: "sep-create" },
    {
      kind: "item",
      id: "preferences",
      title: "Preferences…",
      icon: SlidersHorizontal,
      run: () => openCustomizeWebapp(),
    },
    ...layoutEntries(ctx.layout),
    { kind: "separator", id: "sep-preferences" },
    {
      kind: "submenu",
      id: "sort-agents",
      title: "Sort agents by",
      icon: ArrowUpDown,
      // One-shot reorders into manual drag order, so these are plain actions with no checked state.
      entries: [
        {
          kind: "item",
          id: "sort-updated",
          title: "Recently updated",
          icon: Clock,
          run: () => sortAgents("updated"),
        },
        {
          kind: "item",
          id: "sort-created",
          title: "Created",
          icon: CalendarPlus,
          run: () => sortAgents("created"),
        },
        {
          kind: "item",
          id: "sort-name",
          title: "Name",
          icon: ArrowDownAZ,
          run: () => sortAgents("name"),
        },
      ],
    },
    {
      kind: "submenu",
      id: "configuration",
      title: "Configuration",
      icon: Wrench,
      entries: [
        {
          kind: "item",
          id: "edit-config",
          title: EDIT_CONFIG_TITLE,
          icon: FileCode,
          run: () => openConfigEditor(),
        },
        {
          kind: "item",
          id: "edit-macros",
          title: "Edit macros…",
          icon: SquarePen,
          run: () => openMacrosDialog(),
        },
        {
          kind: "item",
          id: "edit-providers",
          title: "Edit agent providers…",
          icon: Bot,
          run: () => openProvidersDialog(),
        },
        {
          kind: "item",
          id: "global-env",
          title: "Global environment…",
          icon: Globe,
          run: () => openGlobalEnv(),
        },
        { kind: "separator", id: "sep-config" },
        {
          kind: "item",
          id: "reload-config",
          title: "Reload config",
          icon: RefreshCw,
          run: () => reloadConfig(),
        },
        ...(ctx.githubIntegrationEnabled
          ? ([
              {
                kind: "item",
                id: "recheck-github",
                title: "Re-check GitHub",
                icon: GitPullRequestArrow,
                run: () => {
                  configApi
                    .recheckGithub()
                    .catch((e) =>
                      notifyError(
                        e instanceof Error
                          ? e.message
                          : "Could not ask the server to re-check the GitHub CLI.",
                      ),
                    )
                },
              },
            ] as AppMenuEntry[])
          : []),
      ],
    },
    { kind: "separator", id: "sep-agents" },
    {
      kind: "item",
      id: "task-manager",
      title: "Task Manager…",
      icon: Activity,
      run: () => openTaskManager(),
    },
    { kind: "separator", id: "sep-about" },
    {
      kind: "item",
      id: "welcome-screen",
      title: "Welcome screen…",
      icon: Rocket,
      run: () => openWelcomeScreen(),
    },
    {
      kind: "item",
      id: "release-notes",
      title: "What's new…",
      icon: PartyPopper,
      run: () => openReleaseNotes(),
    },
    ...(ctx.canSignOut
      ? ([
          { kind: "separator", id: "sep-sign-out" },
          {
            kind: "item",
            id: "sign-out",
            title: "Sign out",
            icon: LogOut,
            run: () => {
              void signOut().then((answer) => {
                if (answer.kind === "ok" && answer.reopened) {
                  notifyInfo(
                    "Signed out. This connection doesn't need a password, so dux opened again.",
                  )
                } else if (answer.kind === "unreachable") {
                  notifyError(
                    "Could not reach dux to sign out, so this browser is still signed in. Try again once dux is reachable.",
                  )
                } else if (answer.kind === "refused") {
                  notifyError(answer.message)
                }
              })
            },
          },
        ] as AppMenuEntry[])
      : []),
  ]
}

// Only returning to automatic toasts, because it can leave the active layout unchanged.
function layoutEntries(layout: AppMenuContext["layout"]): AppMenuEntry[] {
  const other: ShellLayout = layout.shown === "phone" ? "computer" : "phone"
  const entries: AppMenuEntry[] = [
    other === "computer"
      ? {
          kind: "item",
          id: "layout-computer",
          title: "Use the computer layout",
          icon: Monitor,
          run: () => setLayoutChoice("computer"),
        }
      : {
          kind: "item",
          id: "layout-phone",
          title: "Use the phone layout",
          icon: Smartphone,
          run: () => setLayoutChoice("phone"),
        },
  ]
  if (layout.choice !== null) {
    entries.push({
      kind: "item",
      id: "layout-automatic",
      title: "Choose the layout automatically",
      icon: MonitorSmartphone,
      run: () => {
        setLayoutChoice(null)
        notifyInfo(
          `dux chooses the layout for this screen again, and it chose the ${currentShellLayout()} layout.`,
        )
      },
    })
  }
  return entries
}

/** Depth-first lookup of a submenu by id. */
export function findSubmenu(
  entries: AppMenuEntry[],
  id: string,
): AppMenuSubmenu | null {
  for (const entry of entries) {
    if (entry.kind !== "submenu") continue
    if (entry.id === id) return entry
    const nested = findSubmenu(entry.entries, id)
    if (nested) return nested
  }
  return null
}
