import type * as React from "react"

import { AddProjectDialog } from "@/components/AddProjectDialog"
import { CloneProjectDialog } from "@/components/CloneProjectDialog"
import { StandaloneAgentDialog } from "@/components/StandaloneAgentDialog"
import { AgentEnvDialog } from "@/components/AgentEnvDialog"
import { AgentInfoDialog } from "@/components/AgentInfoDialog"
import { HeldBackVariablesDialog } from "@/components/HeldBackVariablesDialog"
import { AgentStartupCommandDialog } from "@/components/AgentStartupCommandDialog"
import { AttachPullRequestDialog } from "@/components/AttachPullRequestDialog"
import { PullRequestsDialog } from "@/components/PullRequestsDialog"
import { WorktreesDialog } from "@/components/WorktreesDialog"
import { AppSidebar } from "@/components/Sidebar"
import { StartupLogsDialog } from "@/components/StartupLogsDialog"
import { ChangedFiles } from "@/components/ChangedFiles"
import { ChangeProviderDialog } from "@/components/ChangeProviderDialog"
import { CommitDialog } from "@/components/CommitDialog"
import { EditorOverlay } from "@/components/EditorOverlay"
import { FirstLoadDialog } from "@/components/FirstLoadDialog"
import { ConfigEditorDialog } from "@/components/ConfigEditorDialog"
import {
  ConfirmDeleteTerminalDialog,
  ConfirmDeleteTerminalRowDialog,
} from "@/components/ConfirmDeleteTerminalDialog"
import { StopProgramsDialog } from "@/components/StopProgramsDialog"
import { ConfirmCloseTabDialog } from "@/components/ConfirmCloseTabDialog"
import { ConfirmStopTabDialog } from "@/components/ConfirmStopTabDialog"
import { ConfirmDetachAgentDialog } from "@/components/ConfirmDetachAgentDialog"
import { ConfirmForceReconnectDialog } from "@/components/ConfirmForceReconnectDialog"
import { CopiedTextDialog } from "@/components/CopiedTextDialog"
import { ConfirmForceStopAgentDialog } from "@/components/ConfirmForceStopAgentDialog"
import { ConfirmForceStopClosingDialog } from "@/components/ConfirmForceStopClosingDialog"
import { ConfirmRecreateWorkingCopyDialog } from "@/components/ConfirmRecreateWorkingCopyDialog"
import { ConfirmUseExistingBranchDialog } from "@/components/ConfirmUseExistingBranchDialog"
import { TaskManagerDialog } from "@/components/TaskManagerDialog"
import { ConfirmDiscardFileDialog } from "@/components/ConfirmDiscardFileDialog"
import { ConfirmCloseEditorTabDialog } from "@/components/ConfirmCloseEditorTabDialog"
import { ConfirmVanishedEditorDialog } from "@/components/ConfirmVanishedEditorDialog"
import { CreateAgentDialog } from "@/components/CreateAgentDialog"
import { NewAgentPickerDialog } from "@/components/NewAgentPickerDialog"
import { NewLauncherDialog } from "@/components/NewLauncherDialog"
import { RenameSessionDialog } from "@/components/RenameSessionDialog"
import { ChangeBaseBranchDialog } from "@/components/ChangeBaseBranchDialog"
import { CheckoutDefaultBranchDialog } from "@/components/CheckoutDefaultBranchDialog"
import { DeleteProjectDialog } from "@/components/DeleteProjectDialog"
import { DeleteSessionDialog } from "@/components/DeleteSessionDialog"
import { GlobalEnvDialog } from "@/components/GlobalEnvDialog"
import { MacrosDialog } from "@/components/MacrosDialog"
import { ProvidersDialog } from "@/components/ProvidersDialog"
import { MobileShell } from "@/components/MobileShell"
import { ViewportDebug } from "@/components/ViewportDebug"
import { OfflineOverlay } from "@/components/OfflineOverlay"
import { StandaloneEditorShell } from "@/components/StandaloneEditor"
import { ProjectInfoDialog } from "@/components/ProjectInfoDialog"
import { ProjectSettingsDialog } from "@/components/ProjectSettingsDialog"
import { ProjectsDialog } from "@/components/ProjectsDialog"
import { RemoveProjectDialog } from "@/components/RemoveProjectDialog"
import { CustomizeWebappDialog } from "@/components/CustomizeWebappDialog"
import { InsetHeader } from "@/components/InsetHeader"
import { TheaterChrome } from "@/components/TheaterChrome"
import { TerminalArea } from "@/components/TerminalArea"
import { targetPtyId } from "@/components/terminalAreaModel"
import {
  ResizableHandle,
  ResizablePanel,
  ResizablePanelGroup,
} from "@/components/ui/resizable"
import {
  SidebarInset,
  SidebarProvider,
} from "@/components/ui/sidebar"
import { useIsMobile, useIsNarrowComputerLayout } from "@/hooks/use-mobile"
import { SHELL_HEIGHT_CLASS, SHELL_SAFE_TOP, shellHeight } from "@/lib/appViewport"
import {
  useChromeGesture,
  useTheaterEscape,
  useTheaterGesture,
} from "@/hooks/use-theater"
import { useVisualViewportHeight } from "@/hooks/use-visual-viewport"
import {
  useChangesPaneController,
  useNarrowChangesPaneReset,
} from "@/hooks/use-changes-pane-controller"
import {
  CHANGES_PANE_MIN_PERCENT,
  changesPaneShown,
  setSidebarOpen,
  TERMINAL_PANE_MIN_PERCENT,
  useDux,
} from "@/lib/store"
import { rowKeyOfTarget, usePaneCoverKnown, usePaneCoverOwned } from "@/lib/paneCover"
import { topChromeHidden } from "@/lib/theater"
import { keyboardLikelyOpen } from "@/lib/viewport"
import { viewportDebugEnabled } from "@/lib/viewportDebug"

// Rendered above all shells (including the standalone editor) with no
// shell-specific providers; the toaster lives higher in `AuthGate`.
function GlobalOverlays() {
  return (
    <>
      <CommitDialog />
      <EditorOverlay />
      <CreateAgentDialog />
      <NewLauncherDialog />
      <NewAgentPickerDialog />
      {/* Before every project dialog, so one opened from a row's menu stacks
          over the list and closing it lands back on the list. */}
      <ProjectsDialog />
      <RenameSessionDialog />
      <AttachPullRequestDialog />
      <PullRequestsDialog />
      <ChangeProviderDialog />
      <DeleteSessionDialog />
      <ConfirmDeleteTerminalDialog />
      <ConfirmDeleteTerminalRowDialog />
      <StopProgramsDialog />
      <ConfirmCloseTabDialog />
      <ConfirmStopTabDialog />
      {/* Mounted here rather than inside TaskManagerDialog because the agent row
          menu opens detach while Task Manager is closed. */}
      <ConfirmDetachAgentDialog />
      <ConfirmForceStopAgentDialog />
      <ConfirmForceStopClosingDialog />
      <ConfirmForceReconnectDialog />
      <ConfirmRecreateWorkingCopyDialog />
      <ConfirmUseExistingBranchDialog />
      <TaskManagerDialog />
      <ConfigEditorDialog />
      <CustomizeWebappDialog />
      <FirstLoadDialog />
      <ConfirmDiscardFileDialog />
      <ConfirmCloseEditorTabDialog />
      <ConfirmVanishedEditorDialog />
      <GlobalEnvDialog />
      <MacrosDialog />
      <ProvidersDialog />
      <ProjectInfoDialog />
      <AgentInfoDialog />
      <HeldBackVariablesDialog />
      <ProjectSettingsDialog />
      <AgentStartupCommandDialog />
      <AgentEnvDialog />
      <StartupLogsDialog />
      <AddProjectDialog />
      <CloneProjectDialog />
      <StandaloneAgentDialog />
      <WorktreesDialog />
      <RemoveProjectDialog />
      <DeleteProjectDialog />
      <CheckoutDefaultBranchDialog />
      <ChangeBaseBranchDialog />
      <CopiedTextDialog />
      <OfflineOverlay />
    </>
  )
}

// Re-exported for the unit tests, which import it alongside `DesktopShell`.
export { CHANGES_PANE_HEAL_FRAMES } from "@/hooks/use-changes-pane-controller"

function keepSidebarAtRail(): void {}

// Exported for unit tests; `App` is the only production caller.
export function DesktopShell() {
  const dux = useDux()
  const { sidebarWidth, sidebarOpen, theater, selectedTarget } = dux
  const narrow = useIsNarrowComputerLayout()
  // A full-pane cover restores the top bar in theater so keyboardless
  // tablets in computer layout still have the Theater toggle.
  const selectedPtyId = selectedTarget ? targetPtyId(selectedTarget) : null
  const coverOwnsPane = usePaneCoverOwned(
    selectedPtyId,
    selectedTarget ? rowKeyOfTarget(selectedTarget) : null,
  )
  const topChrome = topChromeHidden({ theater, coverOwnsPane })
  // The header moving changes the terminal's height, and the mode never moved,
  // so this is the only gesture that pays for that refit.
  useChromeGesture(topChrome, usePaneCoverKnown(selectedPtyId))
  const showChanges = changesPaneShown(dux, narrow)

  const { mountPercent, panelRef, onLayoutChange, onResize } =
    useChangesPaneController(showChanges)

  return (
    <SidebarProvider
      // Controlled so theater unmounting does not mutate stored state; narrow
      // windows stay at the rail unpersisted so the header keeps room for the menu.
      open={sidebarOpen && !narrow}
      onOpenChange={narrow ? keepSidebarAtRail : setSidebarOpen}
      // Side safe-area insets clear the notch/cutout when a phone runs sideways.
      style={
        {
          "--sidebar-width": sidebarWidth,
          paddingLeft: "env(safe-area-inset-left)",
          paddingRight: "env(safe-area-inset-right)",
        } as React.CSSProperties
      }
    >
      {/* Unmounted (not collapsed to the icon rail) and un-animated so the
          terminal refits once with the theater gesture instead of per frame. */}
      {theater ? null : <AppSidebar />}
      <SidebarInset
        className={`flex ${SHELL_HEIGHT_CLASS} min-h-0 flex-col overflow-hidden`}
        style={{ paddingTop: SHELL_SAFE_TOP, paddingBottom: "env(safe-area-inset-bottom)" }}
      >
        <TheaterChrome hidden={topChrome}>
          <InsetHeader />
        </TheaterChrome>
        <div className="min-h-0 flex-1">
          <ResizablePanelGroup
            orientation="horizontal"
            className="size-full"
            // `onLayoutChange` (not `onLayoutChanged`) fires during drag so
            // `InsetHeader`'s spacer tracks the divider live.
            onLayoutChange={onLayoutChange}
          >
            {/* String percentages, not bare numbers: react-resizable-panels v4
                interprets bare numbers as pixels rather than percentages. */}
            <ResizablePanel
              id="terminal-pane"
              defaultSize={
                showChanges ? `${100 - mountPercent}%` : "100%"
              }
              minSize={`${TERMINAL_PANE_MIN_PERCENT}%`}
            >
              <TerminalArea />
            </ResizablePanel>
            {showChanges ? (
              <>
                <ResizableHandle />
                <ResizablePanel
                  id="changes-pane"
                  panelRef={panelRef}
                  defaultSize={`${mountPercent}%`}
                  minSize={`${CHANGES_PANE_MIN_PERCENT}%`}
                  // Collapsing writes the hide preference at gesture end so the reopen button appears.
                  collapsible
                  onResize={onResize}
                >
                  <ChangedFiles />
                </ResizablePanel>
              </>
            ) : null}
          </ResizablePanelGroup>
        </div>
      </SidebarInset>
    </SidebarProvider>
  )
}

// Separate component so mobile store and viewport hooks do not run on desktop.
export function MobileApp() {
  const { mobileScreen } = useDux()
  // `h-svh` ignores the soft keyboard, so the terminal screen pins to the
  // visual viewport height while other screens keep the default class height.
  const viewportHeight = useVisualViewportHeight()
  const constrainToKeyboard =
    mobileScreen === "terminal" && viewportHeight !== null
  // iOS keeps env(safe-area-inset-bottom) non-zero while the soft keyboard
  // is open, which would leave a dead strip above the keyboard.
  const dropBottomInset =
    constrainToKeyboard &&
    viewportHeight !== null &&
    keyboardLikelyOpen(viewportHeight, window.innerHeight)
  const viewportDebug = viewportDebugEnabled(window.location.search)

  return (
    <div
      data-debug-box="shell"
      className="flex min-h-0 flex-col overflow-hidden"
      style={{
        height: shellHeight(
          constrainToKeyboard && viewportHeight !== null ? viewportHeight : null,
        ),
        paddingTop: SHELL_SAFE_TOP,
        paddingBottom: dropBottomInset ? 0 : "env(safe-area-inset-bottom)",
        paddingLeft: "env(safe-area-inset-left)",
        paddingRight: "env(safe-area-inset-right)",
      }}
    >
      <div data-debug-box="shell-inner" className="min-h-0 flex-1">
        <MobileShell />
      </div>
      {viewportDebug ? (
        <ViewportDebug
          hookHeight={viewportHeight}
          constrained={constrainToKeyboard}
          keyboardOpen={dropBottomInset}
        />
      ) : null}
    </div>
  )
}

function App() {
  const { standaloneEditor } = useDux()
  const isMobile = useIsMobile()
  useNarrowChangesPaneReset()
  // Above the shell switch, so a rotation that swaps shells neither restarts the
  // gesture nor leaves two Escape listeners exiting twice.
  useTheaterGesture()
  useTheaterEscape()
  // Checked before the mobile branch so phones can open the standalone editor.
  const shell = standaloneEditor ? (
    <StandaloneEditorShell />
  ) : isMobile ? (
    <MobileApp />
  ) : (
    <DesktopShell />
  )
  return (
    <>
      {shell}
      <GlobalOverlays />
    </>
  )
}

export default App
