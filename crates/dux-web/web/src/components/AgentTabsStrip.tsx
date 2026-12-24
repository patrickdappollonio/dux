import {
  Check,
  ChevronDown,
  CircleAlert,
  CircleStop,
  Pin,
  Plus,
  Replace,
  SquarePen,
  X,
} from "lucide-react"

import type { Prose } from "@/lib/prose"
import { ExplainedWhenDisabled } from "@/components/ExplainedWhenDisabled"
import { MenuItemReason, MenuReasonsHead } from "@/components/MenuReason"
import { useMenuReason } from "@/hooks/use-menu-reason"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { SortableStrip } from "@/components/SortableStrip"
import {
  TAB_STRIP_BUTTON_DISABLED_TAP_AREA,
  TabPill,
  TabStrip,
  TabStripButton,
} from "@/components/TabStrip"
import { AttentionDot } from "@/components/AttentionDot"
import { ProviderIcon } from "@/components/ProviderIcon"
import { ProviderName, ProviderRowTip } from "@/components/ProviderWarningIcon"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import {
  ADDING_TAB_HINT,
  ONLY_TAB_CLOSE_REFUSAL,
  agentTabNames,
  defaultProviderForSession,
  isFirstTab,
  sessionAsShown,
  tabLimitHint,
} from "@/lib/agentTabs"
import { closingTabsOf, drawnAgentTabs } from "@/lib/closing"
import { ClosingTabPill } from "@/components/ClosingTabPill"
import {
  addToAgentBlockHint,
  agentChangeBlockReason,
  useRowDriverLabel,
  useAgentChangeBlock,
} from "@/hooks/use-agent-active-elsewhere"
import { useKeepCueClocks } from "@/hooks/use-keep-cue-clocks"
import { usePillSort } from "@/hooks/use-pill-sort"
import {
  addTab,
  clickTab,
  makeTabFirst,
  openCloseTab,
  openForceStopClosing,
  openStopTab,
  reorderTabs,
  retargetTab,
  selectTab,
  startNewConversation,
  useDux,
} from "@/lib/store"
import { DEFAULT_AGENT_TABS_MAX } from "@/lib/bootstrapApi"
import type { ConfiguredDropPaste } from "@/lib/fileDrop"
import { providerMarkForProvider, providerMarkForTab } from "@/lib/providerMark"
import type { RowBlock } from "@/lib/paneCover"
import { WorkingGlyph } from "@/components/WorkingGlyph"
import type { AgentTabView, SessionView } from "@/lib/types"

const FIRST_TAB_HINT =
  "The agent's first tab: opening a stopped agent starts it only when it was the tab last on screen."

// Provider-tab strip for an agent; stays interactive for tab selection above
// the take-over card while gating all mutations on row ownership.
export function AgentTabsStrip({
  session,
  activeTabId,
  maxTabs,
}: {
  session: SessionView
  activeTabId: string
  maxTabs?: number
}) {
  const { bootstrap, spine, createTabInFlight, pendingTabOrder, pendingSlotTab } =
    useDux()
  const providers = bootstrap?.available_providers ?? []
  const configured = bootstrap?.provider_drop_paste
  const shown = sessionAsShown(
    session,
    pendingTabOrder[session.id],
    pendingSlotTab[session.id],
  )
  const tabs = shown.tabs
  const closing = closingTabsOf(session)
  const labels = agentTabNames(tabs, closing)
  const drawn = drawnAgentTabs(tabs, closing)
  const attachStrip = useKeepCueClocks(drawn.map((d) => d.item.id).join("\n"))
  const cap = maxTabs ?? DEFAULT_AGENT_TABS_MAX
  const atCap = tabs.length >= cap
  const creating = createTabInFlight.includes(session.id)
  const defaultProvider = defaultProviderForSession(spine, session)
  const block = useAgentChangeBlock(session)
  const device = useRowDriverLabel({ sessionId: session.id })
  const disabled = atCap || creating || block !== null
  const newTabHint =
    block !== null
      ? addToAgentBlockHint(block, device)
      : atCap
        ? tabLimitHint(cap)
        : creating
          ? ADDING_TAB_HINT
          : `New ${defaultProvider} agent tab`

  return (
    <TabStrip
      label="Agent tabs"
      besidePaneDivider
      stripRef={attachStrip}
      trailing={
        <AddTabControls
          disabled={disabled}
          adding={creating}
          newTabHint={newTabHint}
          providers={providers}
          configured={configured}
          defaultProvider={defaultProvider}
          defaultWarning={bootstrap?.provider_warnings?.[defaultProvider]}
          sessionId={session.id}
        />
      }
    >
      <SortableStrip
        ids={tabs.map((t) => t.id)}
        onReorder={(next) => reorderTabs(session.id, next)}
        disabled={block !== null}
      >
        {drawn.map((entry) =>
          entry.kind === "closing" ? (
            <ClosingTabPill
              key={entry.item.id}
              id={entry.item.id}
              label={labels.closing[closing.indexOf(entry.item)]}
              active={entry.item.id === activeTabId}
              // Not persisted: the server keeps no focus on a tab it is closing.
              onSelect={() => selectTab(session.id, entry.item.id, { persist: false })}
              menuLabel="Tab actions"
              changeReason={block === null ? null : agentChangeBlockReason(block, device)}
              onForceStop={() =>
                openForceStopClosing({ kind: "tab", sessionId: session.id, tabId: entry.item.id })
              }
            />
          ) : (
            <AgentTabPill
              key={entry.item.id}
              session={session}
              tab={entry.item}
              label={labels.open[tabs.indexOf(entry.item)]}
              active={entry.item.id === activeTabId}
              providers={providers}
              configured={configured}
              pinned={tabs.length >= 2 && isFirstTab(shown, entry.item.id)}
              first={isFirstTab(shown, entry.item.id)}
              block={block}
            />
          ),
        )}
      </SortableStrip>
    </TabStrip>
  )
}

function AddTabControls({
  disabled,
  adding,
  newTabHint,
  providers,
  configured,
  defaultProvider,
  defaultWarning,
  sessionId,
}: {
  disabled: boolean
  /** A tab is being added: the + loads until dux answers. */
  adding: boolean
  newTabHint: string
  providers: string[]
  configured: ConfiguredDropPaste
  defaultProvider: string
  /** Why the default provider's command is not usable, when dux could not find it. */
  defaultWarning?: Prose
  sessionId: string
}) {
  return (
    <>
      {/* Tablet 40px tap areas extend 8px per side on these 24px controls: gap-4
          separates + from the caret, and ml-0.5 clears the last pill's ⋯ tap area. */}
      <div className="flex shrink-0 items-center gap-0.5 md:pointer-coarse:ml-0.5 md:pointer-coarse:gap-4">
        <ExplainedWhenDisabled
          disabled={disabled}
          hint={defaultWarning && !disabled ? [`${newTabHint}. `, ...defaultWarning] : newTabHint}
          disabledClassName={TAB_STRIP_BUTTON_DISABLED_TAP_AREA}
        >
          <TabStripButton
            aria-label="New agent tab"
            disabled={disabled}
            loading={adding}
            onClick={() => addTab(sessionId)}
          >
            <span className="relative inline-flex">
              <Plus className="size-4" />
              {defaultWarning && !disabled ? (
                <CircleAlert
                  aria-hidden="true"
                  className="absolute -top-1 -right-1.5 size-2.5 text-dux-warning"
                />
              ) : null}
            </span>
          </TabStripButton>
        </ExplainedWhenDisabled>
        <ExplainedWhenDisabled
          disabled={disabled}
          hint={disabled ? newTabHint : null}
          disabledClassName={TAB_STRIP_BUTTON_DISABLED_TAP_AREA}
        >
          <DropdownMenu>
            <DropdownMenuTrigger
              render={
                <TabStripButton aria-label="Choose provider for the new agent tab" disabled={disabled} />
              }
            >
              <ChevronDown className="size-3.5" />
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              {providers.map((p) => {
                const isDefault = p === defaultProvider
                return (
                  <ProviderRowTip key={p} provider={p}>
                    <DropdownMenuItem onClick={() => addTab(sessionId, p)}>
                      {isDefault ? (
                        <Check />
                      ) : (
                        <ProviderIcon mark={providerMarkForProvider(configured, p)} />
                      )}
                      <ProviderName provider={p} within />
                      {isDefault ? (
                        <span className="ml-auto text-xs text-muted-foreground">
                          default
                        </span>
                      ) : null}
                    </DropdownMenuItem>
                  </ProviderRowTip>
                )
              })}
            </DropdownMenuContent>
          </DropdownMenu>
        </ExplainedWhenDisabled>
      </div>
    </>
  )
}

function AgentTabPill({
  session,
  tab,
  label,
  active,
  providers,
  configured,
  pinned,
  first,
  block,
}: {
  session: SessionView
  tab: AgentTabView
  label: string
  active: boolean
  providers: string[]
  configured: ConfiguredDropPaste
  pinned: boolean
  first: boolean
  block: RowBlock | null
}) {
  const changesBlocked = block !== null
  const device = useRowDriverLabel({ sessionId: session.id })
  const changeReason = useMenuReason(
    block === null ? null : agentChangeBlockReason(block, device),
  )
  const sort = usePillSort(tab.id)
  // Closing is refused only on the sole tab (no successor for the slot),
  // not on the first tab when others exist.
  const soleTab = session.tabs.length <= 1
  const soleTabReason = useMenuReason(soleTab ? ONLY_TAB_CLOSE_REFUSAL : null)

  function select() {
    clickTab(session.id, tab.id)
  }

  return (
    <TabPill
      data-cue-key={tab.id}
      active={active}
      sort={sort}
      onSelect={select}
      // Middle-down preventDefault suppresses autoscroll/paste; contains() filters
      // out middle clicks bubbling from the portaled ⋯ menu.
      onMouseDown={(e) => {
        if (e.button === 1) e.preventDefault()
      }}
      onAuxClick={(e) => {
        if (e.button !== 1 || !e.currentTarget.contains(e.target as Node)) return
        if (soleTab || changesBlocked) return
        openCloseTab(session.id, tab.id)
      }}
      icon={
        <WorkingGlyph
          mark={providerMarkForTab(configured, tab)}
          working={
            tab.working && !tab.typing && !tab.needs_attention && !tab.turn_failed_unseen
          }
          className="size-3.5"
        />
      }
      badge={
        tab.needs_attention ? (
          <AttentionDot />
        ) : tab.turn_failed_unseen ? (
          <AttentionDot call="failed" />
        ) : null
      }
      label={label}
      marker={
        pinned ? (
          <SimpleTooltip content={FIRST_TAB_HINT}>
            <span role="img" aria-label={FIRST_TAB_HINT} className="shrink-0 text-muted-foreground">
              <Pin className="size-3" aria-hidden />
            </span>
          </SimpleTooltip>
        ) : null
      }
      menu={{
        label: "Tab actions",
        content: (
          <DropdownMenuContent align="start" onClick={(e) => e.stopPropagation()}>
            <MenuReasonsHead reasons={[changeReason]} />
            <DropdownMenuSub>
              <DropdownMenuSubTrigger
                disabled={changesBlocked}
                aria-describedby={changeReason.describedBy}
              >
                <Replace />
                Change provider…
              </DropdownMenuSubTrigger>
              <DropdownMenuSubContent>
                {providers.map((p) => {
                  const current = p === tab.provider
                  return (
                    <ProviderRowTip key={p} provider={p}>
                      <DropdownMenuItem
                        disabled={current}
                        onClick={() => void retargetTab(session.id, tab.id, p)}
                      >
                        {current ? (
                          <Check />
                        ) : (
                          <ProviderIcon mark={providerMarkForProvider(configured, p)} />
                        )}
                        <ProviderName provider={p} within />
                      </DropdownMenuItem>
                    </ProviderRowTip>
                  )
                })}
              </DropdownMenuSubContent>
            </DropdownMenuSub>
            {first ? null : (
              <DropdownMenuItem
                disabled={changesBlocked}
                aria-describedby={changeReason.describedBy}
                onClick={() => makeTabFirst(session.id, tab.id)}
              >
                <Pin />
                Make first tab
              </DropdownMenuItem>
            )}
            {!tab.has_live_process && tab.conversation_tracked === true ? (
              <DropdownMenuItem
                disabled={changesBlocked}
                aria-describedby={changeReason.describedBy}
                onClick={() => void startNewConversation(session.id, tab.id)}
              >
                <SquarePen />
                Start a new conversation
              </DropdownMenuItem>
            ) : null}
            <DropdownMenuSeparator />
            {/* Unlike Close below, the sole tab can still stop because the tab stays. */}
            {tab.has_live_process ? (
              <DropdownMenuItem
                disabled={changesBlocked}
                aria-describedby={changeReason.describedBy}
                onClick={() => openStopTab(session.id, tab.id)}
              >
                <CircleStop />
                Stop tab…
              </DropdownMenuItem>
            ) : null}
            {/* Refused inline before the confirm dialog (reachable under
                ui.always_show_tab_strip) so the user is not walked into a server 400. */}
            {soleTab ? (
              <>
                <DropdownMenuItem disabled aria-describedby={soleTabReason.describedBy}>
                  <X />
                  Close tab…
                </DropdownMenuItem>
                <MenuItemReason reason={soleTabReason} />
              </>
            ) : (
              <DropdownMenuItem
                disabled={changesBlocked}
                aria-describedby={changeReason.describedBy}
                onClick={() => openCloseTab(session.id, tab.id)}
              >
                <X />
                Close tab…
              </DropdownMenuItem>
            )}
          </DropdownMenuContent>
        ),
      }}
    />
  )
}
