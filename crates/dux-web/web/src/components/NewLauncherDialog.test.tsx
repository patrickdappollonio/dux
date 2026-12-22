// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react"

// Every store action a row can reach, as spies: the rows must run the shared
// creation lists' own actions, never a copy of them.
const { calls, spy, state } = vi.hoisted(() => {
  const calls: string[] = []
  const spy =
    (name: string) =>
    (...args: unknown[]) =>
      void calls.push(
        args.length ? `${name}(${args.map(String).join(", ")})` : name,
      )
  return { calls, spy, state: { current: {} as Record<string, unknown> } }
})
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    sessionActiveElsewhere: actual.sessionActiveElsewhere,
    rowDriverLabel: actual.rowDriverLabel,
    isWorkspaceUnreachable: actual.isWorkspaceUnreachable,
    WORKSPACE_UNREACHABLE_REASON: actual.WORKSPACE_UNREACHABLE_REASON,
    useDux: () => state.current,
    useDuxSelector: <T,>(select: (s: unknown) => T): T => select(state.current),
    closeNewLauncher: spy("closeNewLauncher"),
    createTerminal: spy("createTerminal"),
    createStandaloneTerminal: spy("createStandaloneTerminal"),
    openNewAgentPicker: spy("openNewAgentPicker"),
    openCreateAgentFromPr: spy("openCreateAgentFromPr"),
    openStandaloneAgentPicker: spy("openStandaloneAgentPicker"),
    openAddProject: spy("openAddProject"),
    openAddProjectForInit: spy("openAddProjectForInit"),
    openCloneProject: spy("openCloneProject"),
  }
})

import { NewLauncherDialog } from "@/components/NewLauncherDialog"
import { agentRowKey, registerPaneCover } from "@/lib/paneCover"

const managed = (id: string, title: string, project: string) => ({
  id,
  title,
  status: "active",
  working: false,
  workspace: {
    kind: "managed",
    project_id: project,
    branch_name: title,
    worktree_path: `/home/me/wt/${title}`,
    worktree_label: `~/wt/${title}`,
  },
})

function seed({
  projects = [{ id: "p1", name: "demo-api" }],
  sessions = [managed("s1", "polish-onboarding", "p1")] as unknown[],
} = {}) {
  state.current = {
    newLauncherOpen: true,
    newLauncherStep: "list",
    bootstrap: { gh_available: true },
    spine: {
      projects,
      sessions,
      sidebar: {
        groups: projects.map((p) => ({
          project_id: p.id,
          name: p.name,
          orphaned: false,
          path_missing: false,
          session_ids: [],
        })),
        agentless_start: null,
      },
    },
  }
}

const row = (title: string) =>
  screen
    .getAllByRole("button")
    .find((b) => b.querySelector("span span")?.textContent === title)!

beforeEach(() => {
  calls.length = 0
  seed()
})
afterEach(() => cleanup())

describe("NewLauncherDialog", () => {
  it.each([
    ["New agent", "openNewAgentPicker(new)"],
    ["New agent from PR", "openCreateAgentFromPr(null)"],
    ["New agent from existing worktree", "openNewAgentPicker(from_worktree)"],
    ["New standalone agent", "openStandaloneAgentPicker"],
    ["New standalone terminal", "createStandaloneTerminal"],
    ["Add project", "openAddProject"],
    ["Clone a repository", "openCloneProject"],
    ["Initialize a repository", "openAddProjectForInit"],
  ])("%s closes the dialog and runs the shared action", (title, action) => {
    render(<NewLauncherDialog />)
    fireEvent.click(row(title))
    expect(calls).toEqual(["closeNewLauncher", action])
  })

  // The dropdown beside the New agent button leaves this row out, so the
  // dialog is the one place its sentence shows.
  it("says under New agent where the agent works and that your checkout is safe", () => {
    render(<NewLauncherDialog />)
    expect(row("New agent").textContent).toBe(
      "New agent" +
        "Start an AI coding tool on one of your projects, on a new branch in its own copy of the code. Your own checkout stays untouched.",
    )
  })

  it("puts Projects first on a confirmed-empty workspace and disables what needs one", () => {
    seed({ projects: [], sessions: [] })
    render(<NewLauncherDialog />)
    expect(
      screen.getAllByRole("group").map((g) => g.getAttribute("aria-labelledby")),
    ).toEqual([
      "new-launcher-projects",
      "new-launcher-agents",
      "new-launcher-terminals",
    ])
    expect(
      screen.getByText("Add a project first, then start agents on it."),
    ).toBeTruthy()
    const disabled = (title: string) => (row(title) as HTMLButtonElement).disabled
    expect(disabled("New agent")).toBe(true)
    expect(disabled("New agent from PR")).toBe(true)
    expect(disabled("New agent from existing worktree")).toBe(true)
    expect(disabled("New terminal for an agent")).toBe(true)
    expect(disabled("New standalone agent")).toBe(false)
    expect(disabled("New standalone terminal")).toBe(false)
    expect(disabled("Add project")).toBe(false)
  })

  it("moves focus between rows with the arrow keys, skipping disabled ones", () => {
    seed({ projects: [], sessions: [] })
    render(<NewLauncherDialog />)
    row("Initialize a repository").focus()
    fireEvent.keyDown(document.activeElement!, { key: "ArrowDown" })
    // The three disabled agent rows are stepped over.
    expect(document.activeElement).toBe(row("New standalone agent"))
    fireEvent.keyDown(document.activeElement!, { key: "ArrowUp" })
    expect(document.activeElement).toBe(row("Initialize a repository"))
  })

  it("disables every create row with the shared reason when the workspace read fails while open", async () => {
    const { WORKSPACE_UNREACHABLE_REASON } = await import("@/lib/store")
    state.current = {
      newLauncherOpen: true,
      newLauncherStep: "list",
      bootstrap: { gh_available: true },
      spine: null,
      workspaceError: null,
    }
    const { rerender } = render(<NewLauncherDialog />)
    const launcherRows = () =>
      Array.from(document.querySelectorAll<HTMLButtonElement>("button[data-launcher-row]"))
    expect(launcherRows().length).toBeGreaterThan(0)
    expect(launcherRows().every((button) => !button.disabled)).toBe(true)

    state.current = {
      ...state.current,
      workspaceError: "dux's engine is not running.",
    }
    rerender(<NewLauncherDialog />)

    const rowsAfter = launcherRows()
    expect(rowsAfter.length).toBeGreaterThan(0)
    for (const button of rowsAfter) {
      expect(button.disabled).toBe(true)
      expect(button.textContent).toContain(WORKSPACE_UNREACHABLE_REASON)
    }
    fireEvent.click(rowsAfter[0]!)
    expect(calls).toEqual([])
  })
})

describe("NewLauncherDialog agent step", () => {
  beforeEach(() =>
    seed({
      projects: [{ id: "p1", name: "demo-api" }],
      sessions: [
        managed("s1", "polish-onboarding", "p1"),
        managed("s2", "fix-login-redirect", "p1"),
        {
          id: "s3",
          title: "design-notes",
          status: "detached",
          working: false,
          workspace: {
            kind: "folder",
            folder_path: "/home/me/notes",
            folder_label: "~/notes",
          },
        },
      ],
    }),
  )

  it("lists every agent under its project, then the standalone ones, and narrows by name", () => {
    render(<NewLauncherDialog />)
    fireEvent.click(row("New terminal for an agent"))
    expect(screen.getByText("New terminal for an agent")).toBeTruthy()
    expect(
      screen.getAllByRole("group").map((g) => [
        g.getAttribute("aria-label"),
        Array.from(g.querySelectorAll("button")).map(
          (b) => b.querySelector(".truncate")?.textContent,
        ),
      ]),
    ).toEqual([
      ["demo-api", ["polish-onboarding", "fix-login-redirect"]],
      ["Standalone", ["design-notes"]],
    ])
    fireEvent.change(screen.getByLabelText("Search agents"), {
      target: { value: "LOGIN" },
    })
    expect(
      screen.getAllByRole("group").map((g) => g.getAttribute("aria-label")),
    ).toEqual(["demo-api"])
    expect(screen.getByText("login").tagName).toBe("MARK")
  })

  // Every modal search is the same plain field (see the New agent picker's
  // test of it).
  it("searches agents in a plain text field", () => {
    render(<NewLauncherDialog />)
    fireEvent.click(row("New terminal for an agent"))
    expect((screen.getByLabelText("Search agents") as HTMLInputElement).type).toBe("text")
  })

  it("marks the row Enter would pick only while the search field has focus", () => {
    render(<NewLauncherDialog />)
    fireEvent.click(row("New terminal for an agent"))
    const search = screen.getByLabelText("Search agents")
    act(() => search.focus())
    fireEvent.change(search, { target: { value: "login" } })
    const marked = () => document.querySelectorAll("[data-active]").length
    expect(marked()).toBe(1)
    act(() => screen.getByRole("button", { name: "New…" }).focus())
    expect(marked()).toBe(0)
  })

  // The busy word is the working cue wherever it is shown, not a static label.
  it("gives a busy agent's state word the working cue and an idle one none", () => {
    ;(state.current.spine as { sessions: Record<string, unknown>[] }).sessions[0]!
      .working = true
    render(<NewLauncherDialog />)
    fireEvent.click(row("New terminal for an agent"))
    const busy = screen.getByText("Working")
    expect(busy.querySelector(".working-dots")).toBeTruthy()
    expect(busy.className).toContain("animate-working-pulse")
    const idle = screen.getAllByText("Idle")[0]!
    expect(idle.querySelector(".working-dots")).toBeNull()
  })

  it("opens the terminal for the picked agent, and Back returns to the list", () => {
    render(<NewLauncherDialog />)
    fireEvent.click(row("New terminal for an agent"))
    fireEvent.click(screen.getByRole("button", { name: "New…" }))
    expect(screen.getByText("Start something new")).toBeTruthy()
    fireEvent.click(row("New terminal for an agent"))
    fireEvent.click(screen.getByText("design-notes").closest("button")!)
    expect(calls).toEqual(["closeNewLauncher", "createTerminal(s3)"])
  })

  it("covers a phone's screen, and its Back says so and returns focus to the row it left", () => {
    vi.stubGlobal("innerWidth", 390)
    try {
      render(<NewLauncherDialog />)
      const popup = document.querySelector<HTMLElement>('[data-slot="dialog-content"]')!
      expect(popup.dataset.presentation).toBe("cover")
      fireEvent.click(row("New terminal for an agent"))
      const back = screen.getByRole("button", { name: "Back to New…" })
      expect(back.closest('[data-slot="modal-header"]')).not.toBeNull()
      fireEvent.click(back)
      expect(document.activeElement).toBe(row("New terminal for an agent"))
    } finally {
      vi.unstubAllGlobals()
    }
  })

  // The launcher corner's menu opens this step as a dialog of its own.
  it("opens straight on the agent step with no list behind it to go back to", () => {
    state.current = { ...state.current, newLauncherStep: "pick-agent" }
    render(<NewLauncherDialog />)
    expect(screen.getByText("New terminal for an agent")).toBeTruthy()
    expect(screen.queryByText("Start something new")).toBeNull()
    expect(screen.queryByRole("button", { name: /Back/ })).toBeNull()
    fireEvent.click(screen.getByText("design-notes").closest("button")!)
    expect(calls).toEqual(["closeNewLauncher", "createTerminal(s3)"])
  })

  describe("an agent another device drives", () => {
    const drivenBy = (owner: string) => [{ id: "t", input_owner: owner }]
    const reason =
      "This agent is active on another device, so actions that modify it are disabled. Take over the agent to use them here."
    const agentRow = (title: string) =>
      screen.getByText(title).closest("button") as HTMLButtonElement
    let retire: (() => void) | null = null
    afterEach(() => {
      retire?.()
      retire = null
    })

    it("cannot be picked and says who drives it, while this page's and nobody's can", () => {
      const sessions = (state.current.spine as { sessions: Record<string, unknown>[] })
        .sessions
      sessions[0]!.tabs = drivenBy("conn-other")
      sessions[1]!.tabs = drivenBy("conn-mine")
      state.current = { ...state.current, ownPtyConnIds: { "conn-mine": true } }
      render(<NewLauncherDialog />)
      fireEvent.click(row("New terminal for an agent"))
      expect(agentRow("polish-onboarding").disabled).toBe(true)
      expect(agentRow("polish-onboarding").textContent).toContain(reason)
      expect(agentRow("fix-login-redirect").disabled).toBe(false)
      expect(agentRow("design-notes").disabled).toBe(false)
      // Enter on a search that leaves only the driven agent picks nothing.
      const search = screen.getByLabelText("Search agents")
      fireEvent.change(search, { target: { value: "polish" } })
      fireEvent.keyDown(search, { key: "Enter" })
      expect(calls).toEqual([])
    })

    // A pane of the row on this page hears a take-over before the spine does.
    it("cannot be picked once a pane of its row hears another device drive it", () => {
      retire = registerPaneCover("pty-1", "card", {
        row: agentRowKey("s3"),
        driver: "other",
      })
      render(<NewLauncherDialog />)
      fireEvent.click(row("New terminal for an agent"))
      expect(agentRow("design-notes").disabled).toBe(true)
    })

    // Its own New terminal stays disabled until Take over, so this one does too.
    it("cannot be picked while a pane of its row on this page says nobody drives it", () => {
      retire = registerPaneCover("pty-1", "card", {
        row: agentRowKey("s3"),
        driver: "nobody",
      })
      render(<NewLauncherDialog />)
      fireEvent.click(row("New terminal for an agent"))
      expect(agentRow("design-notes").disabled).toBe(true)
      expect(agentRow("design-notes").textContent).toContain("Nobody is driving this agent")
      expect(agentRow("fix-login-redirect").disabled).toBe(false)
    })

    it("still opens the step when no agent can be picked, and says why", () => {
      for (const session of (state.current.spine as { sessions: Record<string, unknown>[] })
        .sessions)
        session.tabs = drivenBy("conn-other")
      state.current = { ...state.current, newLauncherStep: "pick-agent" }
      render(<NewLauncherDialog />)
      expect(
        screen.getByText(
          "None of these agents can get a terminal from this device right now; each one says why.",
        ),
      ).toBeTruthy()
    })
  })
})

describe("NewLauncherDialog agent row provider mark", () => {
  it("draws the agent's tool mark rather than the robot on its launcher row", () => {
    seed({
      projects: [{ id: "p1", name: "demo-api" }],
      sessions: [
        { ...managed("s1", "polish-onboarding", "p1"), provider: "claude" },
      ],
    })
    state.current.bootstrap = {
      gh_available: true,
      provider_drop_paste: {
        claude: { form: "bare", command_name: "claude" },
      },
    }
    render(<NewLauncherDialog />)
    fireEvent.click(row("New terminal for an agent"))
    const agent = screen.getByText("polish-onboarding").closest("button")
    expect(agent).toBeTruthy()
    expect(agent!.querySelector('[data-provider-mark="claude"]')).toBeTruthy()
    expect(agent!.querySelector('[data-provider-mark="robot"]')).toBeNull()
  })
})
