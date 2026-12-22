import { matchWorkspace, type AgentWorkspaceWire } from "@/lib/agentWorkspace"

export const MENU_GROUP_LABELS = {
  input: "Input",
  pane: "Pane",
  running: "Running",
  agent: "Agent",
  startup: "Startup",
  remove: "Remove",
  terminal: "Terminal",
  theater: "Theater",
  app: "App",
  pullRequests: "Pull requests",
} as const

export function tabsGroupLabel(workspace: AgentWorkspaceWire): string {
  return matchWorkspace(workspace, {
    managed: () => "Tabs and project",
    folder: () => "Tabs",
    external: () => "Tabs and project",
  })
}

export function locationGroupLabel(workspace: AgentWorkspaceWire): string {
  return matchWorkspace(workspace, {
    managed: () => "Worktree",
    folder: () => "Folder",
    external: () => "Worktree",
  })
}
