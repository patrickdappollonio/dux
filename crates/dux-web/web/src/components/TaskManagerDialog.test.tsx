// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import { setLayoutChoice } from "@/lib/shellLayout"
import { RESOURCE_POLL_INTERVAL_MS, STALE_STATS_THRESHOLD_MS } from "@/lib/resourcePoll"
import { ResourcesFetchError, type ProcessInfoView, type ResourceStatsView } from "@/lib/resourcesApi"
import { answerRead } from "@/lib/jsonRequest"
import type { AgentTabView, SessionView, TerminalView } from "@/lib/types"

// Spy on the store actions the dialog routes stops through, while `useDux` reads
// our seeded state. The stops MUST open existing confirmations rather than act,
// so these are the assertions that prove "every stop confirms".
const openCloseTab = vi.fn()
const openStopAgent = vi.fn()
const openForceStopAgent = vi.fn()
const closeStopAgent = vi.fn()
const killSessionPty = vi.fn()
const openDeleteTerminal = vi.fn()
const openStopAll = vi.fn()
const closeStopAll = vi.fn()
const stopAllRunning = vi.fn()
const closeTaskManager = vi.fn()

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    openCloseTab: (s: string, t: string) => openCloseTab(s, t),
    openStopAgent: (s: string) => openStopAgent(s),
    openForceStopAgent: (s: string) => openForceStopAgent(s),
    closeStopAgent: () => closeStopAgent(),
    killSessionPty: (s: string) => killSessionPty(s),
    openDeleteTerminal: (t: string) => openDeleteTerminal(t),
    openStopAll: () => openStopAll(),
    closeStopAll: () => closeStopAll(),
    stopAllRunning: (...args: unknown[]) => stopAllRunning(...args),
    closeTaskManager: () => closeTaskManager(),
  }
})

const getResources = vi.fn()
vi.mock("@/lib/resourcesApi", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/resourcesApi")>()
  return { ...actual, resourcesApi: { get: () => getResources() } }
})

function installBootStubs() {
  const mem = new Map<string, string>()
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => mem.get(k) ?? null,
    setItem: (k: string, v: string) => void mem.set(k, String(v)),
    removeItem: (k: string) => void mem.delete(k),
    clear: () => mem.clear(),
  })
  vi.stubGlobal(
    "fetch",
    vi.fn(() => Promise.reject(new Error("offline test"))),
  )
  // jsdom lacks matchMedia, which `useIsMobile` reads. `matches: false` puts
  // these tests on the desktop (table) layout.
  vi.stubGlobal(
    "matchMedia",
    vi.fn((query: string) => ({
      matches: false,
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    })),
  )
}
installBootStubs()
const { TaskManagerDialog } = await import("./TaskManagerDialog")

function tab(over: Partial<AgentTabView> & { id: string }): AgentTabView {
  return {
    provider: "claude",
    order: 0,
    working: false,
    needs_attention: false,
    has_output: false,
    has_live_process: true,
    ...over,
  }
}

function session(over: Partial<SessionView> & { id: string }): SessionView {
  return {
    workspace: {
      kind: "managed",
      project_id: "p1",
      branch_name: "feat",
      initial_branch: "feat",
      branch_provenance: "created",
      source_branch: "main",
      worktree_path: "/wt",
    },
    title: null,
    provider: "claude",
    status: "active",
    auto_reopen_enabled: false,
    tabs: [tab({ id: over.id })],
    has_output: false,
    working: false,
    needs_attention: false,
    slot_tab_id: over.id,
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    ...over,
  } as SessionView
}

function terminal(over: Partial<TerminalView> & { id: string }): TerminalView {
  return {
    owner: { kind: "session", session_id: "s1" },
    label: "Terminal 1",
    has_output: true,
    foreground_cmd: null,
    ...over,
  } as TerminalView
}

function projectTerminal(
  over: Partial<TerminalView> & { id: string; projectId: string },
): TerminalView {
  const { projectId, ...rest } = over
  return terminal({ ...rest, owner: { kind: "project", project_id: projectId } })
}

function stat(over: Partial<ResourceStatsView>): ResourceStatsView {
  const base = {
    id: null,
    kind: "agent" as const,
    label: "row",
    pid: 1,
    cpu_percent: 0,
    rss_bytes: 0,
    process_count: 1,
    children: [] as ResourceStatsView["children"],
    ...over,
  }
  // Mirror core's rule (`ResourceStats::has_breakdown`) rather than hardcoding
  // a boolean per fixture, so a fixture cannot claim a breakdown its children
  // do not support. Explicit overrides still win.
  return { has_breakdown: base.children.length > 1, ...base, ...over }
}

// A subprocess entry in a breakdown.
function proc(
  name: string,
  pid: number,
  over: Partial<ProcessInfoView> = {},
): ProcessInfoView {
  return {
    name,
    pid,
    cpu_percent: 1,
    rss_bytes: 1024,
    is_root: false,
    ...over,
  }
}

// The root entry every real breakdown carries: `aggregate_tree` always includes
// the root process, which is what makes the breakdown sum to the row's total.
// Fixtures must include it or they describe a tree the collector never emits.
function rootProc(name: string, pid: number, over: Partial<ProcessInfoView> = {}) {
  return proc(name, pid, { is_root: true, ...over })
}

const duxStat = stat({
  kind: "dux",
  label: "dux (this process)",
  cpu_percent: 1.2,
  rss_bytes: 50_648_678,
})
const totalStat = stat({ kind: "total", label: "TOTAL" })

function seed(over: Partial<DuxState> = {}) {
  // The spine's collections all default to empty, so a test states only the one
  // it cares about. Terminals are one flat, owner-tagged collection now.
  const spine = {
    sessions: [],
    projects: [],
    terminals: [],
    ...((over.spine ?? {}) as object),
  }
  mockState = {
    taskManagerOpen: true,
    stopAllOpen: false,
    ...over,
    spine,
  } as unknown as DuxState
}

beforeEach(() => {
  installBootStubs()
  vi.clearAllMocks()
  getResources.mockResolvedValue({ rows: [duxStat, totalStat] })
})

afterEach(() => {
  cleanup()
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

describe("TaskManagerDialog", () => {
  it("renders_rows_with_cpu_memory_and_proc_count", async () => {
    getResources.mockResolvedValue({
      rows: [
        duxStat,
        stat({
          id: "s1",
          kind: "agent",
          label: "Agent (claude): fix-auth",
          cpu_percent: 3.4,
          rss_bytes: 402653184,
          process_count: 7,
        }),
        totalStat,
      ],
    })
    seed({ spine: { sessions: [session({ id: "s1", title: "fix-auth" })] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    await waitFor(() => expect(screen.getByText("3.4%")).toBeTruthy())
    expect(screen.getByText("384.0 MiB")).toBeTruthy()
    expect(screen.getByText("7")).toBeTruthy()
    expect(screen.getAllByText("fix-auth").length).toBeGreaterThan(0)
  })

  it("draws an agent row's tool mark from the agent it belongs to", async () => {
    seed({
      spine: { sessions: [session({ id: "s1", title: "fix-auth" })] },
      bootstrap: {
        provider_drop_paste: {
          claude: { form: "bare", command_name: "claude" },
        },
      },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    const row = await screen.findByTestId("task-row-tab:s1")
    expect(row.querySelector('[data-provider-mark="claude"]')).toBeTruthy()
    expect(row.querySelector('[data-provider-mark="robot"]')).toBeNull()
  })

  it("draws an extra tab row's mark from that tab's own provider", async () => {
    seed({
      spine: {
        sessions: [
          session({
            id: "s1",
            tabs: [tab({ id: "s1" }), tab({ id: "t2", order: 1, provider: "codex" })],
          }),
        ],
      },
      bootstrap: {
        provider_drop_paste: {
          claude: { form: "bare", command_name: "claude" },
          codex: { form: "bare", command_name: "codex" },
        },
      },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    const row = await screen.findByTestId("task-row-tab:t2")
    expect(row.querySelector('[data-provider-mark="codex"]')).toBeTruthy()
    expect(row.querySelector('[data-provider-mark="claude"]')).toBeNull()
  })

  it("dux_row_has_no_stop_control", async () => {
    seed({ spine: { sessions: [session({ id: "s1" })] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    await waitFor(() => expect(screen.getByText("dux")).toBeTruthy())
    expect(screen.queryByLabelText("Force stop dux")).toBeNull()
    expect(screen.queryByLabelText("Force stop TOTAL")).toBeNull()
  })

  // The row for an agent's FIRST tab FORCE-STOPS the agent. It must never route
  // through the close-tab confirmation: that tab is closable (the close promotes
  // the next tab into the slot), but closing it is not what a process monitor's
  // Force stop means, and routing there would leave no way to stop an agent from
  // the Task Manager at all. Nor may it route through the polite detach: this
  // surface is the panic button and does not wait out a shutdown grace.
  it("stop_agent_opens_the_force_confirmation_not_the_polite_or_close_tab_one", async () => {
    seed({ spine: { sessions: [session({ id: "s1", title: "fix-auth" })] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    const stop = await screen.findByLabelText("Force stop fix-auth")
    fireEvent.click(stop)
    expect(openForceStopAgent).toHaveBeenCalledWith("s1")
    expect(openStopAgent).not.toHaveBeenCalled()
    expect(openCloseTab).not.toHaveBeenCalled()
    // Still a confirmation, never an act on the click itself.
    expect(killSessionPty).not.toHaveBeenCalled()
  })

  // The confirmation itself lives at the app root
  // (ConfirmForceStopAgentDialog), beside the polite one the agent row menu
  // opens with this dialog closed. What it does on confirm is covered there;
  // what this dialog owes is the routing above.

  // An EXTRA tab's row keeps the close routing: that tab really is deleted.
  it("stop_on_an_extra_tab_row_still_opens_the_close_tab_confirmation", async () => {
    seed({
      spine: {
        sessions: [
          session({
            id: "s1",
            title: "fix-auth",
            tabs: [tab({ id: "s1" }), tab({ id: "b2", provider: "codex", order: 1 })],
          }),
        ],
      },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    const stop = await screen.findByLabelText("Force stop codex tab in fix-auth")
    fireEvent.click(stop)
    expect(openCloseTab).toHaveBeenCalledWith("s1", "b2")
    expect(openForceStopAgent).not.toHaveBeenCalled()
    expect(openStopAgent).not.toHaveBeenCalled()
  })

  it("stop_terminal_confirms_then_deletes", async () => {
    seed({
      spine: {
        sessions: [session({ id: "s1" })],
        terminals: [terminal({ id: "term-1", label: "Terminal 1" })],
      },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    const stop = await screen.findByLabelText("Force stop Terminal 1")
    fireEvent.click(stop)
    // Routes through the EXISTING terminal confirmation, not a direct delete.
    expect(openDeleteTerminal).toHaveBeenCalledWith("term-1")
  })

  it("project_terminal_row_renders_and_its_stop_opens_the_delete_confirm", async () => {
    // A project terminal must appear as a row at all (it lives on a project,
    // not a session), and its Stop button must work with a null sessionId.
    seed({
      spine: {
        sessions: [],
        projects: [{ id: "p1", name: "Repo" }],
        terminals: [
          projectTerminal({ id: "pt-1", projectId: "p1", label: "Terminal 2" }),
        ],
      },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    const stop = await screen.findByLabelText("Force stop Terminal 2")
    fireEvent.click(stop)
    expect(openDeleteTerminal).toHaveBeenCalledWith("pt-1")
    // The row's detail column names the owning project.
    expect(screen.getByText("Repo")).toBeTruthy()
  })

  it("does_not_say_nothing_is_running_while_a_project_terminal_lives", async () => {
    seed({
      spine: {
        sessions: [],
        projects: [{ id: "p1", name: "Repo" }],
        terminals: [
          projectTerminal({ id: "pt-1", projectId: "p1", label: "Terminal 2" }),
        ],
      },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    await screen.findByLabelText("Force stop Terminal 2")
    expect(screen.queryByText("Nothing is running.")).toBeNull()
    expect(closeTaskManager).not.toHaveBeenCalled()
  })

  it("stop_all_confirmation_counts_project_terminals", async () => {
    seed({
      stopAllOpen: true,
      spine: {
        sessions: [session({ id: "s1" })],
        projects: [{ id: "p1", name: "Repo" }],
        terminals: [
          terminal({ id: "term-1", label: "Terminal 1" }),
          projectTerminal({ id: "pt-1", projectId: "p1", label: "Terminal 2" }),
        ],
      },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    // "immediately" is load-bearing: unlike the per-agent detach beside it,
    // this one gives nothing a shutdown grace, and the dialog has to say so.
    expect(
      await screen.findByText(
        /This stops 1 agent and 2 terminals immediately, with no shutdown wait\./,
      ),
    ).toBeTruthy()
  })

  it("the stop-all confirm counts only what this page may stop and names what it leaves", () => {
    seed({
      stopAllOpen: true,
      ownPtyConnIds: {},
      spine: {
        sessions: [
          session({ id: "s1", title: "agentx", tabs: [{ id: "s1", input_owner: "conn-other" }] } as never),
          session({ id: "s2", title: "agenty" }),
        ],
        terminals: [
          { id: "t1", label: "Terminal 1", owner: { kind: "session", session_id: "s1" } },
          { id: "t2", label: "Terminal 2", owner: { kind: "project", project_id: "p1" } },
        ],
      },
    } as unknown as Partial<DuxState>)
    render(<TaskManagerDialog />)
    const body = screen.getByText(/This stops/)
    expect(body.textContent).toContain("This stops 1 agent and 1 terminal")
    const left = screen.getByText(/another device drives/)
    expect([...left.querySelectorAll("code")].map((c) => c.textContent)).toEqual(["agentx"])
  })

  it("offers no Force stop everything while every running row is another device's", async () => {
    const blocked = {
      ownPtyConnIds: {},
      spine: {
        sessions: [
          session({ id: "s1", title: "agentx", tabs: [tab({ id: "s1", input_owner: "conn-other" })] }),
        ],
        projects: [{ id: "p1", name: "Repo" }],
        terminals: [
          projectTerminal({ id: "t2", projectId: "p1", label: "Terminal 2", input_owner: "conn-other" }),
        ],
      },
    } as Partial<DuxState>
    seed(blocked)
    const { rerender } = render(<TaskManagerDialog />)
    const footer = (await screen.findByText("Force stop everything…")).closest("button")!
    expect(footer.disabled).toBe(true)
    fireEvent.click(footer.parentElement!)
    expect(await screen.findByText(/Nothing running can be stopped from this device/)).toBeTruthy()

    // A confirm already open when the last stoppable row went has nothing to press.
    seed({ ...blocked, stopAllOpen: true })
    rerender(<TaskManagerDialog />)
    const confirm = (await screen.findByText("Force stop everything")).closest("button")!
    expect(confirm.disabled).toBe(true)
  })

  it("counts what a go-ahead would stop once somebody attached refused the first press", async () => {
    seed({
      stopAllOpen: true,
      spine: {
        sessions: [session({ id: "s1" }), session({ id: "s2" })],
        projects: [{ id: "p1", name: "Repo" }],
        terminals: [projectTerminal({ id: "pt-1", projectId: "p1", label: "Terminal 2" })],
      },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    expect(screen.getByText(/This stops 2 agents and 1 terminal/)).toBeTruthy()
    stopAllRunning.mockResolvedValueOnce({
      agents: ["s1"],
      terminals: [],
      blockers: [
        {
          surface: "browser",
          device: null,
          address: "10.0.0.7",
          verified: false,
          driving: false,
          target: { kind: "tab", id: "s1", agent: "s1" },
          key: "k1",
        },
      ],
    })
    fireEvent.click(await screen.findByText("Force stop everything"))
    await screen.findByText("Force stop everything anyway")
    expect(screen.getByText(/This stops 1 agent and 0 terminals/)).toBeTruthy()
  })

  it("disables the per-row stop on what another device drives, and says why", async () => {
    seed({
      ownPtyConnIds: {},
      spine: {
        sessions: [
          session({ id: "s1", title: "agentx", tabs: [tab({ id: "s1", input_owner: "conn-other" })] }),
          session({ id: "s2", title: "agenty" }),
        ],
        projects: [{ id: "p1", name: "Repo" }],
        terminals: [
          terminal({ id: "t1", label: "Terminal 1" }),
          projectTerminal({ id: "t2", projectId: "p1", label: "Terminal 2", input_owner: "conn-other" }),
          projectTerminal({ id: "t3", projectId: "p1", label: "Terminal 3" }),
        ],
      },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    const stop = (label: string) => screen.getByLabelText(label) as HTMLButtonElement
    await screen.findByLabelText("Force stop agentx")
    expect(stop("Force stop agentx").disabled).toBe(true)
    expect(stop("Force stop Terminal 1").disabled).toBe(true)
    expect(stop("Force stop Terminal 2").disabled).toBe(true)
    expect(stop("Force stop agenty").disabled).toBe(false)
    expect(stop("Force stop Terminal 3").disabled).toBe(false)
    fireEvent.click(stop("Force stop Terminal 2").parentElement!)
    expect(
      await screen.findByText(/This terminal is active on another device/),
    ).toBeTruthy()
  })

  it("stop_all_confirms_before_killing", async () => {
    seed({ spine: { sessions: [session({ id: "s1" })] } } as Partial<DuxState>)
    const { rerender } = render(<TaskManagerDialog />)

    fireEvent.click(await screen.findByText("Force stop everything…"))
    expect(openStopAll).toHaveBeenCalledOnce()
    // Nothing is stopped by opening the confirmation.
    expect(stopAllRunning).not.toHaveBeenCalled()

    // With the confirmation up, the confirm button is what actually stops.
    seed({
      stopAllOpen: true,
      spine: { sessions: [session({ id: "s1" })] },
    } as Partial<DuxState>)
    // Refused for what somebody else is attached to: the confirmation stays,
    // names them, and going ahead retries only what was refused, over exactly
    // who it showed.
    const refusal = {
      agents: ["s1"],
      terminals: [],
      blockers: [
        {
          surface: "browser",
          device: "Mozilla/5.0 (X11; Linux x86_64; rv:126.0) Gecko/20100101 Firefox/126.0",
          address: "10.0.0.7",
          verified: false,
          driving: false,
          target: { kind: "tab", id: "s1-slot", agent: "s1" },
          key: "k1",
        },
      ],
    }
    stopAllRunning.mockResolvedValueOnce(refusal)
    rerender(<TaskManagerDialog />)
    fireEvent.click(await screen.findByText("Force stop everything"))
    expect(stopAllRunning).toHaveBeenCalledOnce()
    expect(stopAllRunning).toHaveBeenLastCalledWith(null, null)
    const override = await screen.findByRole("button", {
      name: "Force stop everything anyway",
    })
    expect(screen.getByText("Firefox on Linux").tagName).toBe("CODE")
    expect(closeStopAll).not.toHaveBeenCalled()

    stopAllRunning.mockResolvedValueOnce(null)
    fireEvent.click(override)
    expect(stopAllRunning).toHaveBeenLastCalledWith(refusal, ["k1"])
    await vi.waitFor(() => expect(closeStopAll).toHaveBeenCalled())
  })

  it("auto_closes_when_last_runtime_stops", async () => {
    seed({ spine: { sessions: [session({ id: "s1" })] } } as Partial<DuxState>)
    const { rerender } = render(<TaskManagerDialog />)
    await screen.findByLabelText("Force stop feat")
    expect(closeTaskManager).not.toHaveBeenCalled()

    // The last runtime went away while the dialog was open.
    seed({ spine: { sessions: [] } } as Partial<DuxState>)
    rerender(<TaskManagerDialog />)
    await waitFor(() => expect(closeTaskManager).toHaveBeenCalledOnce())
  })

  it("does_not_auto_close_when_opened_already_empty", async () => {
    // Opening with nothing running must show "Nothing is running.", not flash
    // shut before it can be read.
    seed({ spine: { sessions: [] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    await waitFor(() => expect(screen.getByText("Nothing is running.")).toBeTruthy())
    expect(closeTaskManager).not.toHaveBeenCalled()
  })

  it("shows_nothing_is_running_when_empty", async () => {
    seed({ spine: { sessions: [] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    await waitFor(() => expect(screen.getByText("Nothing is running.")).toBeTruthy())
    // The bulk stop is pointless with nothing to stop.
    expect(screen.queryByText("Force stop everything…")).toBeNull()
  })

  it("renders_a_row_without_stats_as_dashes_but_still_stoppable", async () => {
    // A tab born since the last poll has no sample. It must still render and
    // still be stoppable.
    seed({
      spine: {
        sessions: [
          session({
            id: "s1",
            tabs: [
              tab({ id: "s1" }),
              tab({ id: "t2", order: 1, provider: "codex" }),
            ],
          }),
        ],
      },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    const row = await screen.findByTestId("task-row-tab:t2")
    expect(row.textContent).toContain("-")
    // The extra tab's Stop label carries the owning agent, not just the tab's
    // name: "Stop codex" alone would collide with any other agent's codex tab.
    expect(screen.getByLabelText("Force stop codex tab in feat")).toBeTruthy()
  })

  it("expands_child_processes_for_a_terminal", async () => {
    getResources.mockResolvedValue({
      rows: [
        duxStat,
        stat({
          id: "term-1",
          kind: "terminal",
          label: "Terminal (npm): dev server",
          cpu_percent: 12.1,
          rss_bytes: 201_700_000,
          process_count: 4,
          children: [
            rootProc("npm", 1, { cpu_percent: 1.1, rss_bytes: 21_700_000 }),
            proc("node", 4242, { cpu_percent: 11.0, rss_bytes: 180_000_000 }),
          ],
        }),
        totalStat,
      ],
    })
    seed({
      spine: {
        sessions: [session({ id: "s1" })],
        terminals: [terminal({ id: "term-1", label: "Terminal 1" })],
      },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    const toggle = await screen.findByLabelText("Show Terminal 1 child processes")
    expect(screen.queryByText("node")).toBeNull()
    fireEvent.click(toggle)
    expect(screen.getAllByText("node").length).toBeGreaterThan(0)
  })

  it("offers_no_expand_toggle_for_a_leaf_row", async () => {
    // The display defect: `children` ALWAYS contains the row's own root
    // process, so a leaf (a provider that spawned nothing, the common case)
    // arrives with exactly one entry. Gating on `children.length === 0` left
    // every row expandable, and expanding a leaf revealed a single child that
    // was a duplicate of the row just expanded.
    getResources.mockResolvedValue({
      rows: [
        duxStat,
        stat({
          id: "s1",
          kind: "agent",
          label: "Agent (claude): fix-auth",
          pid: 500,
          process_count: 1,
          children: [rootProc("claude", 500)],
        }),
        totalStat,
      ],
    })
    seed({ spine: { sessions: [session({ id: "s1", title: "fix-auth" })] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    // The row itself renders; only the affordance is suppressed.
    await screen.findByTestId("task-row-tab:s1")
    expect(screen.queryByLabelText("Show fix-auth child processes")).toBeNull()
  })

  it("offers_an_expand_toggle_for_a_row_with_a_real_breakdown", async () => {
    // The other half of the gate: suppressing the leaf case must not suppress
    // rows that do have something to show.
    getResources.mockResolvedValue({
      rows: [
        duxStat,
        stat({
          id: "s1",
          kind: "agent",
          label: "Agent (claude): fix-auth",
          pid: 500,
          process_count: 2,
          children: [rootProc("claude", 500), proc("node", 4242)],
        }),
        totalStat,
      ],
    })
    seed({ spine: { sessions: [session({ id: "s1", title: "fix-auth" })] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    const toggle = await screen.findByLabelText("Show fix-auth child processes")
    expect(screen.queryByText("node")).toBeNull()
    fireEvent.click(toggle)
    expect(screen.getAllByText("node").length).toBeGreaterThan(0)
  })

  it("reads_has_breakdown_from_the_server_rather_than_counting_children", async () => {
    // Core owns the rule and ships the verdict on the wire. Honouring
    // `has_breakdown` (rather than re-deriving `children.length > 1` here) is
    // what keeps this surface and the TUI from drifting on the off-by-one, so
    // a row whose flag says "no breakdown" offers no toggle even though it
    // carries several entries.
    getResources.mockResolvedValue({
      rows: [
        duxStat,
        stat({
          id: "s1",
          kind: "agent",
          label: "Agent (claude): fix-auth",
          pid: 500,
          children: [rootProc("claude", 500), proc("node", 4242)],
          has_breakdown: false,
        }),
        totalStat,
      ],
    })
    seed({ spine: { sessions: [session({ id: "s1", title: "fix-auth" })] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    await screen.findByTestId("task-row-tab:s1")
    expect(screen.queryByLabelText("Show fix-auth child processes")).toBeNull()
  })

  it("labels_the_root_entry_in_the_breakdown", async () => {
    // The root is part of its own breakdown on purpose: that is what makes the
    // child rows sum to the parent's total. Marking it is what stops it from
    // reading as a phantom duplicate of the row above.
    getResources.mockResolvedValue({
      rows: [
        duxStat,
        stat({
          id: "s1",
          kind: "agent",
          label: "Agent (claude): fix-auth",
          pid: 500,
          process_count: 2,
          children: [rootProc("claude", 500), proc("node", 4242)],
        }),
        totalStat,
      ],
    })
    seed({ spine: { sessions: [session({ id: "s1", title: "fix-auth" })] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    fireEvent.click(await screen.findByLabelText("Show fix-auth child processes"))

    const rootRow = await screen.findByTestId("child-row-500")
    expect(rootRow.textContent).toContain("(this process)")
    const childRow = await screen.findByTestId("child-row-4242")
    expect(childRow.textContent).not.toContain("(this process)")
  })

  it("does_not_poll_while_closed", async () => {
    // A closed dialog costs the server nothing: that backpressure is the reason
    // stats are a REST read rather than a pushed event.
    seed({ taskManagerOpen: false, spine: { sessions: [session({ id: "s1" })] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    await new Promise((r) => setTimeout(r, 20))
    expect(getResources).not.toHaveBeenCalled()
  })

  it("mobile_expand_toggle_meets_the_touch_target_floor_beside_stop", async () => {
    // The chevron sits directly beside the Stop button in the mobile row; a
    // sub-40px target there is a misclick hazard on the one control a
    // misclick would be worst on.
    vi.stubGlobal(
      "matchMedia",
      vi.fn((query: string) => ({
        matches: true,
        media: query,
        onchange: null,
        addEventListener: () => {},
        removeEventListener: () => {},
        addListener: () => {},
        removeListener: () => {},
        dispatchEvent: () => false,
      })),
    )
    getResources.mockResolvedValue({
      rows: [
        duxStat,
        stat({
          id: "s1",
          kind: "agent",
          label: "Agent (claude): fix-auth",
          children: [rootProc("claude", 1), proc("node", 4242)],
        }),
        totalStat,
      ],
    })
    seed({ spine: { sessions: [session({ id: "s1", title: "fix-auth" })] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    const toggle = await screen.findByLabelText("Show fix-auth child processes")
    // Both halves: phone width, and a finger at any width (a touch tablet).
    expect(Array.from(toggle.classList)).toEqual(
      expect.arrayContaining(["max-md:size-10", "pointer-coarse:size-10"]),
    )
    for (const stop of screen.getAllByLabelText("Force stop fix-auth")) {
      expect(
        Array.from(stop.classList),
        "Force stop is 28px under a finger without both halves",
      ).toEqual(
        expect.arrayContaining(["max-md:min-h-10", "pointer-coarse:min-h-10"]),
      )
    }
  })

  it("shows_a_stale_indicator_after_repeated_poll_failures_and_stops_after_a_recovery", async () => {
    // The poll's catch is empty by design: a single dropped sample renders the
    // last good numbers, unremarked. But a run of failures must not render
    // those numbers as fresh forever.
    vi.useFakeTimers({ shouldAdvanceTime: true })
    seed({ spine: { sessions: [session({ id: "s1", title: "fix-auth" })] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    // First sample succeeds, so the numbers land and the indicator is absent.
    await vi.waitFor(() => expect(getResources).toHaveBeenCalledTimes(1))
    expect(screen.queryByText(/stalled/i)).toBeNull()

    // Every poll after that fails. Advance past the staleness threshold.
    getResources.mockRejectedValue(new Error("offline"))
    await vi.advanceTimersByTimeAsync(STALE_STATS_THRESHOLD_MS + 2000)

    expect(screen.getByText(/stalled/i)).toBeTruthy()

    // A later success clears the indicator: the numbers are fresh again.
    getResources.mockResolvedValue({ rows: [duxStat, totalStat] })
    await vi.advanceTimersByTimeAsync(2000)
    expect(screen.queryByText(/stalled/i)).toBeNull()

    vi.useRealTimers()
  })

  it("stops presenting old numbers as current right away on 503 not-sent and never shows empty on initial 503", async () => {
    const engineDown = new ResourcesFetchError("dux's engine is not running.", 503, {
      ...answerRead(null),
      kind: "no-answer",
      reason: "not-sent",
      said: "dux's engine is not running.",
    })
    getResources.mockRejectedValueOnce(engineDown)
    seed({ spine: { sessions: [] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    expect(await screen.findByText(/dux's engine is not running\./)).toBeTruthy()
    expect(screen.queryByText(/Updating every/)).toBeNull()
    expect(screen.queryByText("Nothing is running.")).toBeNull()
    cleanup()

    vi.useFakeTimers({ shouldAdvanceTime: true })
    getResources.mockResolvedValueOnce({
      rows: [
        duxStat,
        stat({ id: "s1", kind: "agent", cpu_percent: 3.4, rss_bytes: 402653184, process_count: 7 }),
        totalStat,
      ],
    })
    seed({ spine: { sessions: [session({ id: "s1", title: "fix-auth" })] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    await vi.waitFor(() => expect(screen.getByText("3.4%")).toBeTruthy())
    expect(screen.getByText(/Updating every/)).toBeTruthy()

    getResources.mockRejectedValue(engineDown)
    await vi.advanceTimersByTimeAsync(RESOURCE_POLL_INTERVAL_MS + 100)
    await vi.waitFor(() => expect(screen.getByText(/dux's engine is not running\./)).toBeTruthy())
    expect(screen.getByText(/not live numbers/)).toBeTruthy()
    expect(screen.queryByText(/Updating every/)).toBeNull()
    // Old sample rows stay on screen rather than vanishing.
    expect(screen.getByText("3.4%")).toBeTruthy()

    getResources.mockResolvedValue({ rows: [duxStat, totalStat] })
    await vi.advanceTimersByTimeAsync(RESOURCE_POLL_INTERVAL_MS + 100)
    await vi.waitFor(() => expect(screen.getByText(/Updating every/)).toBeTruthy())
    vi.useRealTimers()
  })

  it("treats any server no-answer reply (including 503 at-capacity) as an immediate poll error, but not a transport drop", async () => {
    const atCapacity = new ResourcesFetchError("dux is busy right now. Try again in a moment.", 503, {
      ...answerRead(null),
      kind: "no-answer",
      reason: "at-capacity",
      said: "dux is busy right now. Try again in a moment.",
    })
    getResources.mockRejectedValueOnce(atCapacity)
    seed({ spine: { sessions: [] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    expect(await screen.findByText(/dux is busy right now\. Try again in a moment\./)).toBeTruthy()
    expect(screen.queryByText(/Updating every/)).toBeNull()
    expect(screen.queryByText("Nothing is running.")).toBeNull()
    cleanup()

    const networkDrop = new ResourcesFetchError("Could not reach the server.", 0, {
      ...answerRead(null),
      kind: "no-answer",
      reason: "network",
      said: null,
    })
    getResources.mockRejectedValueOnce(networkDrop)
    seed({ spine: { sessions: [] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    await vi.waitFor(() => expect(getResources).toHaveBeenCalledTimes(2))
    expect(screen.queryByText(/Could not reach the server\./)).toBeNull()
    expect(screen.getByText(/Updating every/)).toBeTruthy()
  })

  it("does_not_clamp_cpu_above_one_hundred_percent", async () => {
    // A busy tree across cores legitimately exceeds 100%; the Task Manager must
    // show the runaway, not hide it behind a clamp.
    getResources.mockResolvedValue({
      rows: [
        duxStat,
        stat({ id: "s1", kind: "agent", cpu_percent: 129.5, process_count: 3 }),
        totalStat,
      ],
    })
    seed({ spine: { sessions: [session({ id: "s1", title: "hot" })] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    await waitFor(() => expect(screen.getByText("129.5%")).toBeTruthy())
  })

  it("bulk_confirmation_names_the_force", async () => {
    // The Task Manager is the panic surface, so every one of its stops is
    // immediate. The title has to say "Force" or the dialog reads like the
    // polite detach that lives in the agent's own menu.
    seed({
      stopAllOpen: true,
      spine: { sessions: [session({ id: "s1" })] },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    expect(await screen.findByText("Force stop everything?")).toBeTruthy()
  })

  it("every_row_control_reads_force_stop", async () => {
    // The visible word, not just the accessible name: the control acts at once
    // on every kind of row, and a bare "Stop" would promise a graceful one.
    seed({
      spine: {
        sessions: [session({ id: "s1", title: "fix-auth" })],
        terminals: [terminal({ id: "term-1", label: "Terminal 1" })],
      },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    await screen.findByLabelText("Force stop fix-auth")
    expect(screen.getAllByText("Force stop").length).toBe(2)
  })

  it("stop_all_trigger_is_destructive", async () => {
    // The bulk trigger is red. Unlike
    // a `⋯` menu's neutral destructive items, a dialog footer button is where
    // `variant="destructive"` belongs.
    seed({ spine: { sessions: [session({ id: "s1" })] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    const trigger = await screen.findByText("Force stop everything…")
    expect(trigger.className).toContain("destructive")
  })

  it("each_stoppable_rows_stop_button_renders_an_icon", async () => {
    seed({ spine: { sessions: [session({ id: "s1", title: "fix-auth" })] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    const stop = await screen.findByLabelText("Force stop fix-auth")
    expect(stop.querySelector("svg")).toBeTruthy()
  })

  it("dux_row_renders_its_badge_and_still_has_no_stop_control", async () => {
    seed({ spine: { sessions: [session({ id: "s1" })] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    await screen.findByText("dux")
    expect(screen.getByText("this process")).toBeTruthy()
    expect(screen.queryByLabelText("Force stop dux")).toBeNull()
  })

  it("header_shows_the_live_interval_derived_from_the_poll_constant", async () => {
    // Never a hand-typed number: the pill's text must trace back to the real
    // poll cadence, so it cannot silently drift from `resourcePoll.ts`.
    seed({ spine: { sessions: [] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    expect(
      await screen.findByText(`Updating every ${RESOURCE_POLL_INTERVAL_MS / 1000}s`),
    ).toBeTruthy()
  })

  it("the_live_pills_dot_reuses_the_already_reduced_motion_safe_status_dot", async () => {
    // Rather than a fresh, unguarded animation, the blinking dot reuses
    // the `.agent-status-dot`/`--on` mechanism, whose
    // `prefers-reduced-motion` handling (index.css) already applies here for
    // free.
    seed({ spine: { sessions: [] } } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    const pill = await screen.findByText(/Updating every/)
    const dot = pill.querySelector("svg")
    expect(dot?.getAttribute("class")).toContain("agent-status-dot")
    expect(dot?.getAttribute("class")).toContain("agent-status-dot--on")
  })

  it("child_row_renders_its_pid_under_pid_and_an_empty_procs_cell", async () => {
    // A child process has no process count of its own; its pid under Procs
    // reads as "over 2 million subprocesses".
    getResources.mockResolvedValue({
      rows: [
        duxStat,
        stat({
          id: "term-1",
          kind: "terminal",
          label: "Terminal (npm): dev server",
          process_count: 4,
          children: [
            rootProc("npm", 1, { cpu_percent: 1.1, rss_bytes: 21_700_000 }),
            proc("node", 4242, { cpu_percent: 11.0, rss_bytes: 180_000_000 }),
          ],
        }),
        totalStat,
      ],
    })
    seed({
      spine: {
        sessions: [session({ id: "s1" })],
        terminals: [terminal({ id: "term-1", label: "Terminal 1" })],
      },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    const toggle = await screen.findByLabelText("Show Terminal 1 child processes")
    fireEvent.click(toggle)

    const childRow = await screen.findByTestId("child-row-4242")
    const cells = within(childRow).getAllByRole("cell")
    // Name, PID, Procs, CPU, Memory, (action).
    expect(cells[1].textContent).toBe("4242")
    expect(cells[2].textContent).toBe("")
  })

  it("child_rows_procs_cell_never_contains_the_pid_value", async () => {
    getResources.mockResolvedValue({
      rows: [
        duxStat,
        stat({
          id: "term-1",
          kind: "terminal",
          label: "Terminal (npm): dev server",
          process_count: 4,
          children: [
            rootProc("npm", 1, { cpu_percent: 1.1, rss_bytes: 21_700_000 }),
            proc("node", 4242, { cpu_percent: 11.0, rss_bytes: 180_000_000 }),
          ],
        }),
        totalStat,
      ],
    })
    seed({
      spine: {
        sessions: [session({ id: "s1" })],
        terminals: [terminal({ id: "term-1", label: "Terminal 1" })],
      },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)

    const toggle = await screen.findByLabelText("Show Terminal 1 child processes")
    fireEvent.click(toggle)

    const childRow = await screen.findByTestId("child-row-4242")
    const cells = within(childRow).getAllByRole("cell")
    expect(cells[2].textContent).not.toContain("4242")
  })

})

describe("TaskManagerDialog long names", () => {
  const LONG = "feature/a-very-long-branch-name-that-no-row-has-room-for"
  let cut = true
  let watched: { callback: (entries: unknown[]) => void; el: Element }[] = []

  // jsdom lays nothing out, so the long name is the one that reports itself
  // cut, for as long as `cut` says, and a resize is played by hand.
  function cutTheLongName() {
    cut = true
    watched = []
    vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockImplementation(function (
      this: HTMLElement,
    ) {
      return cut && this.textContent === LONG ? 500 : 100
    })
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(100)
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(private readonly callback: (entries: unknown[]) => void) {}
        observe(el: Element) {
          watched.push({ callback: this.callback, el })
        }
        unobserve() {}
        disconnect() {}
      },
    )
  }
  // The long name's own box changing size, as a stat column beside it would
  // make it in a browser.
  function resize() {
    act(() => {
      for (const { callback, el } of watched) if (el.textContent === LONG) callback([{ target: el }])
    })
  }

  afterEach(() => vi.restoreAllMocks())

  async function renderLong() {
    cutTheLongName()
    seed({
      spine: { sessions: [session({ id: "s1", title: LONG }), session({ id: "s2", title: "short" })] },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    return screen.findByText(LONG)
  }

  it("shortens a name its row has no room for, and gives the whole of it on a tap or on focus", async () => {
    const name = await renderLong()
    // A tab stop only while it is cut, so a keyboard reaches the hint.
    expect(name.getAttribute("tabindex")).toBe("0")
    expect(screen.getByText("short").hasAttribute("tabindex")).toBe(false)
    expect(screen.getAllByText(LONG)).toHaveLength(1)
    fireEvent.click(name)
    await waitFor(() => expect(screen.getAllByText(LONG)).toHaveLength(2))
  })

  it("puts the tapped hint away on a press anywhere else", async () => {
    const name = await renderLong()
    fireEvent.click(name)
    await waitFor(() => expect(screen.getAllByText(LONG)).toHaveLength(2))
    fireEvent.pointerDown(screen.getByText("short"))
    await waitFor(() => expect(screen.getAllByText(LONG)).toHaveLength(1))
  })

  it("does not bring a tapped hint back by itself once the name was whole again", async () => {
    const name = await renderLong()
    fireEvent.click(name)
    await waitFor(() => expect(screen.getAllByText(LONG)).toHaveLength(2))
    cut = false
    resize()
    await waitFor(() => expect(screen.getAllByText(LONG)).toHaveLength(1))
    cut = true
    resize()
    expect(name.getAttribute("tabindex")).toBe("0")
    await new Promise((r) => setTimeout(r, 50))
    expect(screen.getAllByText(LONG)).toHaveLength(1)
  })

  // A table needs the width of its number columns and its Force stop beside
  // the name, which a narrow window does not have, so the rows stack there as
  // they do on a phone and nothing scrolls sideways.
  it("stacks its rows in a computer layout narrower than the breakpoint", async () => {
    vi.stubGlobal("innerWidth", 600)
    setLayoutChoice("computer")
    try {
      seed({ spine: { sessions: [session({ id: "s1", title: LONG })] } } as Partial<DuxState>)
      render(<TaskManagerDialog />)
      await screen.findByText(LONG)
      expect(screen.queryByRole("table")).toBeNull()
      expect(screen.getByLabelText(`Force stop ${LONG}`)).toBeTruthy()
    } finally {
      setLayoutChoice(null)
    }
  })

  it("counts one process in the singular on a stacked row", async () => {
    vi.stubGlobal("innerWidth", 600)
    setLayoutChoice("computer")
    try {
      seed()
      render(<TaskManagerDialog />)
      await screen.findByText("1.2% · 48.3 MiB · 1 proc")
    } finally {
      setLayoutChoice(null)
    }
  })
})

describe("TaskManagerDialog stop-all confirm", () => {
  it("names the device that is driving, and offers no way past it", async () => {
    seed({
      stopAllOpen: true,
      spine: { sessions: [session({ id: "s1" })] },
    } as Partial<DuxState>)
    render(<TaskManagerDialog />)
    stopAllRunning.mockResolvedValueOnce({
      agents: ["s1"],
      terminals: [],
      blockers: [
        {
          surface: "terminal_ui",
          device: null,
          address: null,
          verified: true,
          driving: true,
          target: { kind: "tab", id: "s1", agent: "s1" },
          key: "k1",
        },
      ],
    })
    fireEvent.click(await screen.findByText("Force stop everything"))
    await waitFor(() =>
      expect(
        (screen.getByText("Force stop everything").closest("button") as HTMLButtonElement).disabled,
      ).toBe(true),
    )
    expect(screen.queryByText("Force stop everything anyway")).toBeNull()
    fireEvent.click(screen.getByText("Force stop everything").closest("button")!.parentElement!)
    expect(
      await screen.findByText("The dux TUI is driving this right now. Take it over on this device first."),
    ).toBeTruthy()
  })
})
