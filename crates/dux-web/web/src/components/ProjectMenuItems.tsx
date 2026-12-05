import {
  DropdownMenuItem,
  DropdownMenuSeparator,
} from "@/components/ui/dropdown-menu"
import { MenuItemReason } from "@/components/MenuReason"
import { useMenuReason } from "@/hooks/use-menu-reason"
import { PROJECT_FOLDER_MISSING } from "@/lib/projects"
import {
  createProjectTerminal,
  openAttachWorktree,
  openChangeBaseBranch,
  openCheckoutDefaultBranch,
  openCreateAgent,
  openCreateAgentFromPr,
  openDeleteProject,
  openProjectInfo,
  openProjectSettings,
  openProjectStartupLogs,
  openRemoveProject,
  pullProject,
  useDux,
} from "@/lib/store"
import {
  Bot,
  Download,
  FolderGit2,
  FolderX,
  GitBranch,
  GitBranchPlus,
  GitPullRequest,
  Info,
  ScrollText,
  Settings,
  SquareTerminal,
  Trash2,
} from "lucide-react"

/** Project dropdown menu items (caller supplies the menu wrapper); `onLeave`
 * fires only before actions that navigate away, not dialogs that open over the host. */
export function ProjectMenuItems({
  id,
  onLeave,
}: {
  id: string
  onLeave?: () => void
}) {
  const { spine, bootstrap } = useDux()
  const ghAvailable = bootstrap?.gh_available ?? false
  const project = spine?.projects.find((p) => p.id === id)
  const orphaned = project === undefined
  const missing = project?.path_missing ? PROJECT_FOLDER_MISSING : null
  const terminalReason = useMenuReason(missing)
  const baseBranchReason = useMenuReason(missing)

  return (
    <>
      {!orphaned && (
        <>
          <DropdownMenuItem
            onClick={() => {
              onLeave?.()
              openCreateAgent(id)
            }}
          >
            <Bot />
            New agent…
          </DropdownMenuItem>
          {ghAvailable && (
            <DropdownMenuItem
              onClick={() => {
                onLeave?.()
                openCreateAgentFromPr(id)
              }}
            >
              <GitPullRequest />
              New agent from PR…
            </DropdownMenuItem>
          )}
          <DropdownMenuItem onClick={() => openAttachWorktree(id)}>
            <FolderGit2 />
            Worktrees…
          </DropdownMenuItem>
          <DropdownMenuItem
            disabled={project.path_missing}
            aria-describedby={terminalReason.describedBy}
            onClick={() => {
              onLeave?.()
              createProjectTerminal(id)
            }}
          >
            <SquareTerminal />
            New terminal at the project root
          </DropdownMenuItem>
          <MenuItemReason reason={terminalReason} />
          <DropdownMenuItem onClick={() => pullProject(id)}>
            <Download />
            Pull project
          </DropdownMenuItem>
          <DropdownMenuItem onClick={() => openCheckoutDefaultBranch(id)}>
            <GitBranch />
            Check out default branch…
          </DropdownMenuItem>
          <DropdownMenuItem
            disabled={project.path_missing}
            aria-describedby={baseBranchReason.describedBy}
            onClick={() => openChangeBaseBranch(id)}
          >
            <GitBranchPlus />
            Change base branch…
          </DropdownMenuItem>
          <MenuItemReason reason={baseBranchReason} />
          <DropdownMenuSeparator />
          <DropdownMenuItem onClick={() => openProjectInfo(id)}>
            <Info />
            Project info…
          </DropdownMenuItem>
          <DropdownMenuItem onClick={() => openProjectSettings(id)}>
            <Settings />
            Project settings…
          </DropdownMenuItem>
          {/* Project-wide log scope, phrased distinctly from the agent menu's "Startup command logs…". */}
          <DropdownMenuItem onClick={() => openProjectStartupLogs(id)}>
            <ScrollText />
            Startup command logs for all agents…
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          {/* Omitted for orphaned projects: DeleteProject 404s when no project record exists. */}
          <DropdownMenuItem onClick={() => openDeleteProject(id)}>
            <FolderX />
            Delete project…
          </DropdownMenuItem>
        </>
      )}
      <DropdownMenuItem onClick={() => openRemoveProject(id)}>
        <Trash2 />
        Remove project…
      </DropdownMenuItem>
    </>
  )
}
