import { chip, type Prose } from "@/lib/prose"
import type { StartupLogsScope } from "@/lib/store"

/** Copy for `StartupLogsDialog` across `StartupCommandLogScope` variants; missing entity names fall back to plain prose rather than chips. */
export function startupLogsCopy(
  scope: StartupLogsScope,
  projectName: string | undefined,
  agentName: string | undefined,
): { title: Prose; description: string; emptyMessage: string } {
  if (scope === "project") {
    return {
      title: projectName
        ? ["Startup command logs: ", chip(projectName), " (all agents)"]
        : ["Startup command logs: project (all agents)"],
      description:
        "Output from each run of the project startup command across every agent in this project, newest first.",
      emptyMessage:
        "No startup command logs yet. Run the startup command for an agent in this project to generate one.",
    }
  }
  return {
    title:
      agentName !== undefined
        ? ["Startup command logs: ", chip(agentName)]
        : ["Startup command logs: agent"],
    description:
      "Output from each run of the project startup command in this agent's worktree, newest first.",
    emptyMessage:
      "No startup command logs yet. Run the startup command for this agent to generate one.",
  }
}
