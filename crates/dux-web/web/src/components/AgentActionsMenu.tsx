import {
  Check,
  ClipboardCopy,
  Cpu,
  EyeOff,
  ExternalLink,
  FileCode2,
  Folder,
  FolderSync,
  GitFork,
  GitPullRequest,
  Info,
  Pencil,
  Play,
  Plus,
  RefreshCw,
  RotateCcw,
  ScrollText,
  SquareChevronRight,
  SquareTerminal,
  Trash2,
  Unplug,
  Variable,
} from "lucide-react"

import { MenuItemReason, MenuReasonsHead } from "@/components/MenuReason"
import { ProviderIcon } from "@/components/ProviderIcon"
import { ProviderName, ProviderRowTip } from "@/components/ProviderWarningIcon"
import { useMenuReason, type MenuReasonHandle } from "@/hooks/use-menu-reason"
import { ProjectMenuItems } from "@/components/ProjectMenuItems"
import {
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
} from "@/components/ui/dropdown-menu"
import { ADDING_TAB_HINT, defaultProviderForSession, tabLimitHint } from "@/lib/agentTabs"
import { InlineCode } from "@/components/ui/inline-code"
import {
  newTerminalLabel,
  supportsBranchGit,
  workspaceDirectory,
  workspaceProjectId,
} from "@/lib/agentWorkspace"
import { DEFAULT_AGENT_TABS_MAX } from "@/lib/bootstrapApi"
import type { ConfiguredDropPaste } from "@/lib/fileDrop"
import { providerMarkForProvider } from "@/lib/providerMark"
import { agentIsDetachable } from "@/lib/detachAgent"
import {
  MENU_GROUP_LABELS,
  locationGroupLabel,
  tabsGroupLabel,
} from "@/lib/menuGroupLabels"
import { canRecreateWorkingCopy } from "@/lib/recreateWorkingCopy"
import { agentRoot } from "@/lib/editorRoot"
import { clipboardWorktree } from "@/lib/flatClipboard"
import { EDITOR_TAB_REL } from "@/lib/openerPage"
import {
  addTab,
  createTerminal,
  openAgentEnv,
  openAgentInfo,
  openHeldBackVariables,
  openAgentStartupCommand,
  openPullRequests,
  openChangeProvider,
  openDelete,
  openEditor,
  openForceReconnect,
  openForkAgent,
  openRecreateWorkingCopy,
  openRename,
  openStartupLogs,
  openStopAgent,
  rerunStartupCommand,
  standaloneEditorHash,
  toggleSessionAutoReopen,
  useDux,
} from "@/lib/store"
import type { SessionView } from "@/lib/types"

// Per-agent menu items rendered inside `PaneMenuBody`, which owns the
// surrounding input group and view toggles.
export function AgentActionsMenu({
  session,
  changeReason,
}: {
  session: SessionView
  /** What `useAgentChangeReason` made for this agent, which the menu says at its head. */
  changeReason: MenuReasonHandle
}) {
  const duxState = useDux()
  const { bootstrap, spine, createTabInFlight } = duxState
  const tabCap = bootstrap?.agent_tabs_max ?? DEFAULT_AGENT_TABS_MAX
  const atTabCap = session.tabs.length >= tabCap
  const addingTab = createTabInFlight.includes(session.id)
  const providers = bootstrap?.available_providers ?? []
  const configured = bootstrap?.provider_drop_paste
  const defaultProvider = defaultProviderForSession(spine, session)
  const projectId = workspaceProjectId(session.workspace)
  const projectName = spine?.projects.find((p) => p.id === projectId)?.name
  const branchGit = supportsBranchGit(session.workspace)
  const changesBlocked = changeReason.text !== null
  const describedBy = changeReason.describedBy
  const liveProcess = agentIsDetachable(session)
  const copyMissing = canRecreateWorkingCopy(session.workspace)

  return (
    <>
      <MenuReasonsHead reasons={[changeReason]} />
      <DropdownMenuGroup>
        <DropdownMenuLabel>{tabsGroupLabel(session.workspace)}</DropdownMenuLabel>
        <AgentTabSubmenu
          sessionId={session.id}
          providers={providers}
          configured={configured}
          defaultProvider={defaultProvider}
          tabCap={tabCap}
          atTabCap={atTabCap}
          addingTab={addingTab}
          changeReason={changeReason}
        />
        <AgentProjectSubmenu projectId={projectId} projectName={projectName} />
      </DropdownMenuGroup>
      <DropdownMenuSeparator />
      <DropdownMenuGroup>
        <DropdownMenuLabel>{MENU_GROUP_LABELS.running}</DropdownMenuLabel>
        <DropdownMenuItem
          disabled={changesBlocked}
          aria-describedby={describedBy}
          onClick={() => openForceReconnect(session.id)}
        >
          <RotateCcw />
          Force recreate agent…
        </DropdownMenuItem>
        {copyMissing ? (
          <DropdownMenuItem
            disabled={changesBlocked}
            aria-describedby={describedBy}
            onClick={() => openRecreateWorkingCopy(session.id)}
          >
            <FolderSync />
            Recreate working copy…
          </DropdownMenuItem>
        ) : null}
        {liveProcess ? (
          <DropdownMenuItem
            disabled={changesBlocked}
            aria-describedby={describedBy}
            onClick={() => openStopAgent(session.id)}
          >
            <Unplug />
            Detach agent…
          </DropdownMenuItem>
        ) : null}
        <DropdownMenuItem
          disabled={changesBlocked}
          aria-describedby={describedBy}
          onClick={() => toggleSessionAutoReopen(session.id, !session.auto_reopen_enabled)}
        >
          <RefreshCw />
          {session.auto_reopen_enabled
            ? "Disable agent auto-reopen"
            : "Enable agent auto-reopen"}
        </DropdownMenuItem>
      </DropdownMenuGroup>
      <DropdownMenuSeparator />
      <DropdownMenuGroup>
        <DropdownMenuLabel>{MENU_GROUP_LABELS.agent}</DropdownMenuLabel>
        <DropdownMenuItem
          disabled={changesBlocked}
          aria-describedby={describedBy}
          onClick={() => openRename(session.id)}
        >
          <Pencil />
          Rename agent…
        </DropdownMenuItem>
        <AgentIdentityItems
          sessionId={session.id}
          branchGit={branchGit}
          changeReason={changeReason}
        />
      </DropdownMenuGroup>
      {branchGit ? (
        <>
          <DropdownMenuSeparator />
          <AgentStartupItems sessionId={session.id} changeReason={changeReason} />
        </>
      ) : null}
      <DropdownMenuSeparator />
      <DropdownMenuGroup>
        <DropdownMenuLabel>{locationGroupLabel(session.workspace)}</DropdownMenuLabel>
        {/* In-app editor overlay is desktop-only; phones use the new-tab item below. */}
        <DropdownMenuItem
          className="max-md:hidden"
          onClick={() => openEditor(agentRoot(session.id))}
        >
          <FileCode2 />
          Open editor here
        </DropdownMenuItem>
        {/* Real anchor instead of window.open so middle-click and modifier-clicks work natively. */}
        <DropdownMenuItem
          render={
            <a
              href={standaloneEditorHash(agentRoot(session.id))}
              target="_blank"
              rel={EDITOR_TAB_REL}
            />
          }
        >
          <ExternalLink />
          Open editor in new tab
        </DropdownMenuItem>
        <DropdownMenuItem
          disabled={changesBlocked}
          aria-describedby={describedBy}
          onClick={() => createTerminal(session.id)}
        >
          <SquareTerminal />
          {newTerminalLabel(session.workspace)}
        </DropdownMenuItem>
        <DropdownMenuItem
          onClick={() => clipboardWorktree(workspaceDirectory(session.workspace))}
        >
          <ClipboardCopy />
          Copy local path
        </DropdownMenuItem>
      </DropdownMenuGroup>
      <DropdownMenuSeparator />
      <DropdownMenuGroup>
        <DropdownMenuLabel>{MENU_GROUP_LABELS.remove}</DropdownMenuLabel>
        {/* Deliberately the only red destructive menu item; dimmed at rest, bright on focus. */}
        <DropdownMenuItem
          variant="destructive"
          className="not-focus:text-destructive/70! not-focus:*:[svg]:text-destructive/70!"
          disabled={changesBlocked}
          aria-describedby={describedBy}
          onClick={() => openDelete(session.id)}
        >
          <Trash2 />
          Delete agent…
        </DropdownMenuItem>
      </DropdownMenuGroup>
    </>
  )
}

function AgentTabSubmenu({
  sessionId,
  providers,
  configured,
  defaultProvider,
  tabCap,
  atTabCap,
  addingTab,
  changeReason,
}: {
  sessionId: string
  providers: string[]
  configured: ConfiguredDropPaste
  defaultProvider: string
  tabCap: number
  atTabCap: boolean
  addingTab: boolean
  changeReason: MenuReasonHandle
}) {
  const limitReason = useMenuReason(
    changeReason.text !== null
      ? null
      : atTabCap
        ? tabLimitHint(tabCap)
        : addingTab
          ? ADDING_TAB_HINT
          : null,
  )
  return (
    <>
      <DropdownMenuSub>
        <DropdownMenuSubTrigger
          disabled={atTabCap || addingTab || changeReason.text !== null}
          aria-describedby={changeReason.describedBy ?? limitReason.describedBy}
        >
          <Plus />
          <span className="min-w-0 truncate">New agent tab…</span>
        </DropdownMenuSubTrigger>
        <DropdownMenuSubContent>
          {providers.map((provider) => {
            const isDefault = provider === defaultProvider
            return (
              <ProviderRowTip key={provider} provider={provider}>
                <DropdownMenuItem onClick={() => addTab(sessionId, provider)}>
                  {isDefault ? (
                    <Check />
                  ) : (
                    <ProviderIcon mark={providerMarkForProvider(configured, provider)} />
                  )}
                  <ProviderName provider={provider} within />
                  {isDefault ? (
                    <span className="ml-auto text-xs text-muted-foreground">
                      default
                    </span>
                  ) : null}
                </DropdownMenuItem>
              </ProviderRowTip>
            )
          })}
        </DropdownMenuSubContent>
      </DropdownMenuSub>
      <MenuItemReason reason={limitReason} />
    </>
  )
}

function AgentProjectSubmenu({
  projectId,
  projectName,
}: {
  projectId: string | null
  projectName?: string
}) {
  if (projectId === null) return null
  return (
    <DropdownMenuSub>
      <DropdownMenuSubTrigger>
        <Folder />
        <span className="min-w-0 truncate">
          {projectName ? <>Project <InlineCode>{projectName}</InlineCode>…</> : <>Project…</>}
        </span>
      </DropdownMenuSubTrigger>
      <DropdownMenuSubContent>
        <ProjectMenuItems id={projectId} />
      </DropdownMenuSubContent>
    </DropdownMenuSub>
  )
}

function AgentIdentityItems({
  sessionId,
  branchGit,
  changeReason,
}: {
  sessionId: string
  branchGit: boolean
  changeReason: MenuReasonHandle
}) {
  return (
    <>
      {branchGit ? (
        <DropdownMenuItem onClick={() => openForkAgent(sessionId)}>
          <GitFork />
          Fork agent…
        </DropdownMenuItem>
      ) : null}
      <DropdownMenuItem
        disabled={changeReason.text !== null}
        aria-describedby={changeReason.describedBy}
        onClick={() => openChangeProvider(sessionId)}
      >
        <Cpu />
        Change agent provider…
      </DropdownMenuItem>
      {/* Deliberately ungated by `gh` availability or row ownership: hiding and
          detaching PRs work offline and do not touch the agent's terminal. */}
      <DropdownMenuItem onClick={() => openPullRequests(sessionId)}>
        <GitPullRequest />
        Pull requests…
      </DropdownMenuItem>
      <DropdownMenuItem onClick={() => openAgentInfo(sessionId)}>
        <Info />
        Agent info…
      </DropdownMenuItem>
      <DropdownMenuItem onClick={() => openHeldBackVariables(sessionId)}>
        <EyeOff />
        Held-back variables…
      </DropdownMenuItem>
    </>
  )
}

// Separate group so standalone agents omit the group and heading together.
function AgentStartupItems({
  sessionId,
  changeReason,
}: {
  sessionId: string
  changeReason: MenuReasonHandle
}) {
  return (
    <DropdownMenuGroup>
      <DropdownMenuLabel>{MENU_GROUP_LABELS.startup}</DropdownMenuLabel>
      <DropdownMenuItem onClick={() => openAgentStartupCommand(sessionId)}>
        <SquareChevronRight />
        Configure startup command…
      </DropdownMenuItem>
      <DropdownMenuItem onClick={() => openAgentEnv(sessionId)}>
        <Variable />
        Configure environment variables…
      </DropdownMenuItem>
      {/* Runs a command in the agent's working copy, so it is a change. */}
      <DropdownMenuItem
        disabled={changeReason.text !== null}
        aria-describedby={changeReason.describedBy}
        onClick={() => rerunStartupCommand(sessionId)}
      >
        <Play />
        Rerun startup command
      </DropdownMenuItem>
      <DropdownMenuItem onClick={() => openStartupLogs(sessionId)}>
        <ScrollText />
        Startup command logs…
      </DropdownMenuItem>
    </DropdownMenuGroup>
  )
}
