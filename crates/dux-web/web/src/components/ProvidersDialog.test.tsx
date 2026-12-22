// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"

import { savedProvidersEdit, type ProvidersEdit } from "@/components/providersDraft"
import type { ProvidersSnapshot } from "@/lib/providersApi"
import type { DuxState } from "@/lib/store"
import { KNOWN_CLIS } from "@/test/knownClis"

function installDomStubs() {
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
  const proto = Element.prototype as unknown as {
    hasPointerCapture?: () => boolean
    setPointerCapture?: () => void
    releasePointerCapture?: () => void
    scrollIntoView?: () => void
  }
  proto.hasPointerCapture ??= () => false
  proto.setPointerCapture ??= () => {}
  proto.releasePointerCapture ??= () => {}
  proto.scrollIntoView ??= () => {}
}
installDomStubs()

let phone = false
vi.mock("@/hooks/use-mobile", () => ({
  MOBILE_BREAKPOINT: 768,
  isMobileViewport: () => phone,
  useIsMobile: () => phone,
}))

let mockState: Partial<DuxState>
const closeProvidersDialogMock = vi.fn<() => void>()
const retryLoadProvidersMock = vi.fn<() => void>()
const saveProvidersMock = vi.fn<(edit: ProvidersEdit) => Promise<void>>(() => Promise.resolve())
const reloadProvidersDraftMock = vi.fn<() => Promise<void>>(() => Promise.resolve())
const dismissProvidersConflictMock = vi.fn<() => void>()
const dismissProvidersDrivenRefusalMock = vi.fn<() => void>()
const setAsideProvidersDraftMock = vi.fn<(edit: ProvidersEdit, changes: number) => void>()
const leaveProvidersWhileSavingMock = vi.fn<() => void>()

vi.mock("@/lib/store", () => ({
  useDux: () => mockState,
  closeProvidersDialog: () => closeProvidersDialogMock(),
  retryLoadProviders: () => retryLoadProvidersMock(),
  providersDialogReturnFocus: () => null,
  saveProviders: (edit: ProvidersEdit) => saveProvidersMock(edit),
  reloadProvidersDraft: () => reloadProvidersDraftMock(),
  dismissProvidersConflict: () => dismissProvidersConflictMock(),
  dismissProvidersDrivenRefusal: () => dismissProvidersDrivenRefusalMock(),
  setAsideProvidersDraft: (edit: ProvidersEdit, changes: number) =>
    setAsideProvidersDraftMock(edit, changes),
  leaveProvidersWhileSaving: () => leaveProvidersWhileSavingMock(),
}))

const { ProvidersDialog } = await import("./ProvidersDialog")
const { buildSaveRequest } = await import("./providersDraft")
const { openModals } = await import("@/lib/modalHistory")

function makeSnapshot(overrides: Partial<ProvidersSnapshot> = {}): ProvidersSnapshot {
  return {
    default_provider: "claude",
    version: "v1",
    clis: KNOWN_CLIS,
    providers: [
      {
        name: "claude",
        built_in: true,
        settings: {
          command: "claude",
          args: [],
          resume_args: ["--continue"],
          resume_wait_timeout_ms: 0,
          install_hint: "npm install -g @anthropic-ai/claude-code",
          forward_scroll: false,
          web_dragdrop_paste: "single_quoted",
          cli: null,
          track_conversations: true,
          track_status: true,
          approval_hook: true,
        },
        shipped: {
          command: "claude",
          args: [],
          resume_args: ["--continue"],
          resume_wait_timeout_ms: 0,
          install_hint: "npm install -g @anthropic-ai/claude-code",
          forward_scroll: false,
          web_dragdrop_paste: "single_quoted",
          cli: null,
          track_conversations: true,
          track_status: true,
          approval_hook: true,
        },
        usage: { is_default: true, projects: [], agents: [], tabs: [] },
      },
      {
        name: "codex",
        built_in: true,
        settings: {
          command: "/usr/local/bin/codex",
          args: ["--model", "o3 mini"],
          resume_args: ["resume", "--last"],
          resume_wait_timeout_ms: 5000,
          install_hint: "npm install -g @openai/codex",
          forward_scroll: true,
          web_dragdrop_paste: "double_quoted",
          cli: null,
          track_conversations: true,
          track_status: true,
          approval_hook: true,
        },
        shipped: {
          command: "codex",
          args: [],
          resume_args: ["resume", "--last"],
          resume_wait_timeout_ms: 5000,
          install_hint: "npm install -g @openai/codex",
          forward_scroll: false,
          web_dragdrop_paste: "double_quoted",
          cli: null,
          track_conversations: true,
          track_status: true,
          approval_hook: true,
        },
        usage: { is_default: false, projects: [], agents: [], tabs: [] },
      },
      {
        name: "aider",
        built_in: false,
        settings: {
          command: "aider",
          args: ["--watch-files"],
          resume_args: [],
          resume_wait_timeout_ms: 0,
          install_hint: "pip install aider-chat",
          forward_scroll: false,
          web_dragdrop_paste: "backslash_escaped",
          cli: null,
          track_conversations: true,
          track_status: true,
          approval_hook: true,
        },
        shipped: null,
        usage: {
          is_default: false,
          projects: [{ id: "p1", name: "dux" }],
          agents: [{ id: "a1", name: "refactor", running: true }],
          tabs: [{ id: "t1", session_id: "a2", agent_name: "docs", running: false }],
        },
      },
      {
        name: "scratch",
        built_in: false,
        settings: {
          command: "my-cli",
          args: [],
          resume_args: [],
          resume_wait_timeout_ms: 0,
          install_hint: null,
          forward_scroll: false,
          web_dragdrop_paste: "bare",
          cli: null,
          track_conversations: true,
          track_status: true,
          approval_hook: true,
        },
        shipped: null,
        usage: { is_default: false, projects: [], agents: [], tabs: [] },
      },
    ],
    ...overrides,
  }
}

function seed(state: Partial<DuxState> = {}, snapshot: ProvidersSnapshot = makeSnapshot()) {
  mockState = {
    providersDialogOpen: true,
    providersLoading: false,
    providersReloading: false,
    providersLoadError: null,
    providersSaving: false,
    providersDraft: savedProvidersEdit(snapshot),
    providersConflict: null,
    providersDrivenRefusal: null,
    providersDraftEpoch: 1,
    ...state,
  }
}

function listedNames(): string[] {
  return screen
    .getAllByRole("row")
    .map((r) => r.querySelector(".font-medium")?.textContent ?? "(missing)")
}

function row(name: string): HTMLElement {
  const found = screen
    .getAllByRole("row")
    .find((r) => r.querySelector(".font-medium")?.textContent === name)
  if (!found) throw new Error(`no row ${name}`)
  return found
}

// The row's cell that names the entry: where a click or a drag lands.
function entry(name: string): HTMLElement {
  return row(name).querySelector<HTMLElement>('[role="gridcell"]')!
}

async function click(el: HTMLElement) {
  await act(async () => {
    fireEvent.click(el)
  })
}

async function pickOption(el: HTMLElement) {
  await act(async () => {
    fireEvent.pointerDown(el, { pointerType: "mouse" })
    fireEvent.click(el)
  })
}

async function change(el: HTMLElement, value: string) {
  await act(async () => {
    fireEvent.change(el, { target: { value } })
  })
}

async function settle() {
  await act(() => new Promise((resolve) => setTimeout(resolve, 25)))
}

beforeEach(() => {
  installDomStubs()
  phone = false
  closeProvidersDialogMock.mockReset()
  retryLoadProvidersMock.mockReset()
  saveProvidersMock.mockReset().mockResolvedValue(undefined)
  reloadProvidersDraftMock.mockReset().mockResolvedValue(undefined)
  dismissProvidersConflictMock.mockReset()
  dismissProvidersDrivenRefusalMock.mockReset()
  setAsideProvidersDraftMock.mockReset()
  seed()
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("ProvidersDialog framing, loading and list", () => {
  it("renders title, desktop description with config.toml chip, rows with live ProviderIcon, subtitle, meta and counts", async () => {
    render(<ProvidersDialog />)
    await settle()

    const dialog = screen.getByRole("dialog", { name: "Providers" })
    expect(dialog.textContent).toContain("The programs dux runs in a terminal for each agent.")
    expect(screen.getByText("config.toml").getAttribute("data-slot")).toBe("inline-code")

    const filter = screen.getByRole("radiogroup", { name: "Show providers" })
    expect(within(filter).getAllByRole("radio").map((r) => r.textContent)).toEqual([
      "All4",
      "Built in2",
      "Yours2",
    ])

    const claudeRow = row("claude")
    expect(claudeRow.querySelector('[data-provider-mark="claude"]')).toBeTruthy()
    expect(within(claudeRow).getByText("Built in")).toBeTruthy()
    expect(claudeRow.querySelector(".font-mono")?.textContent).toBe("claude")

    const codexRow = row("codex")
    expect(codexRow.querySelector('[data-provider-mark="codex"]')).toBeTruthy()
    expect(within(codexRow).getByText("Built in, changed")).toBeTruthy()
    expect(codexRow.querySelector(".font-mono")?.textContent).toBe(
      '/usr/local/bin/codex --model "o3 mini"',
    )

    const aiderRow = row("aider")
    expect(aiderRow.querySelector('[data-provider-mark="robot"]')).toBeTruthy()
    expect(within(aiderRow).getByText("Yours")).toBeTruthy()

    // Editing aider's command live-updates its row icon and unsaved dot.
    await click(entry("aider"))
    await change(screen.getByLabelText("Command"), "/opt/bin/claude")
    expect(row("aider").querySelector('[data-provider-mark="claude"]')).toBeTruthy()
    expect(within(row("aider")).getByText("Unsaved changes:")).toBeTruthy()

    // Clearing command shows italic "No command yet" (non-monospace).
    await change(screen.getByLabelText("Command"), "")
    const noCmd = within(row("aider")).getByText("No command yet")
    expect(noCmd.className).toContain("italic")
    expect(noCmd.className).not.toContain("font-mono")
  })

  it("marks a saved provider whose command was not found on its row, and says why under its Command field for a keyboard", async () => {
    seed({
      bootstrap: {
        provider_warnings: {
          aider: ["The command ", { name: "aider" }, " is not installed or was not detected."],
        },
      } as unknown as DuxState["bootstrap"],
    })
    render(<ProvidersDialog />)
    await settle()

    const mark = row("aider").querySelector('[role="img"]') as HTMLElement
    expect(mark.getAttribute("aria-label")).toBe("The command aider is not installed or was not detected.")
    expect(mark.hasAttribute("tabindex")).toBe(false)
    expect(row("claude").querySelector('[role="img"]')).toBeNull()

    await click(entry("aider"))
    const command = await screen.findByRole("textbox", { name: "Command" })
    const described = (command.getAttribute("aria-describedby") ?? "")
      .split(" ")
      .map((id) => document.getElementById(id)?.textContent ?? "")
      .join(" ")
    expect(described).toContain("The command aider is not installed or was not detected.")
  })

  it("shows a cli value dux does not know as written, says dux does not know it, and saves it unchanged", async () => {
    const snapshot = makeSnapshot()
    snapshot.providers.find((p) => p.name === "aider")!.settings.cli = "gemini"
    seed({}, snapshot)
    render(<ProvidersDialog />)
    await settle()

    await click(entry("aider"))
    const trigger = await screen.findByRole("combobox", { name: "CLI" })
    expect(trigger.textContent).toContain("gemini (dux does not know it)")
    const described = (trigger.getAttribute("aria-describedby") ?? "")
      .split(" ")
      .map((id) => document.getElementById(id)?.textContent ?? "")
      .join(" ")
    expect(described).toContain("dux does not know the CLI gemini")

    const saved = buildSaveRequest(mockState.providersDraft!)
    expect(saved.providers.find((p) => p.name === "aider")!.settings.cli).toBe("gemini")
  })

  it("says under Conversations that a CLI is too old to track, as a note and not a warning", async () => {
    seed({
      bootstrap: {
        provider_notes: { aider: ["The command ", { name: "aider" }, " is Claude 2.1.300, older than 2.1.348."] },
      } as unknown as DuxState["bootstrap"],
    })
    render(<ProvidersDialog />)
    await settle()

    expect(row("aider").querySelector('[role="img"]')).toBeNull()
    await click(entry("aider"))
    expect(document.body.textContent).toContain("The command aider is Claude 2.1.300, older than 2.1.348.")
  })

  it("offers the status choice for a provider dux does not know and saves it", async () => {
    render(<ProvidersDialog />)
    await settle()

    await click(entry("aider"))
    const group = await screen.findByRole("radiogroup", { name: "Status" })
    expect(document.body.textContent).toContain("A change applies to a tab at its next start.")
    await click(within(group).getByRole("radio", { name: "From the screen" }))
    expect(document.body.textContent).toContain("dux shows only the status it works out from the screen.")

    await click(screen.getByRole("button", { name: "Save" }))
    expect(saveProvidersMock).toHaveBeenCalledTimes(1)
    const saved = buildSaveRequest(saveProvidersMock.mock.calls[0][0])
    expect(saved.providers.find((p) => p.name === "aider")!.settings.track_status).toBe(false)
  })

  it("filters by Built in / Yours and searches by name, command or args", async () => {
    render(<ProvidersDialog />)
    await settle()

    const filter = screen.getByRole("radiogroup", { name: "Show providers" })
    await click(within(filter).getByRole("radio", { name: /Built in/ }))
    expect(listedNames()).toEqual(["claude", "codex"])

    await click(within(filter).getByRole("radio", { name: /Yours/ }))
    expect(listedNames()).toEqual(["aider", "scratch"])

    await click(within(filter).getByRole("radio", { name: /All/ }))
    await change(screen.getByLabelText("Search providers"), "watch-files")
    expect(listedNames()).toEqual(["aider"])
  })

  it("shows loading and failed-load states with Retry", async () => {
    seed({ providersLoading: true, providersDraft: null })
    const { rerender } = render(<ProvidersDialog />)
    expect(screen.getByText("Loading the providers…")).toBeTruthy()
    expect(screen.getByRole("button", { name: "Save" })).toHaveProperty("disabled", true)

    seed({
      providersLoading: false,
      providersDraft: null,
      providersLoadError: "Could not read config.toml.",
    })
    rerender(<ProvidersDialog />)
    expect(screen.getByText("Could not read config.toml.")).toBeTruthy()
    await click(screen.getByRole("button", { name: "Retry" }))
    expect(retryLoadProvidersMock).toHaveBeenCalledTimes(1)
  })

  it("offers Close while saving once the save has been out for five seconds, and it leaves the save to the store", () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] })
    try {
      seed({ providersSaving: true })
      render(<ProvidersDialog />)
      act(() => vi.advanceTimersByTime(4900))
      expect(screen.queryByRole("button", { name: "Close while saving" })).toBeNull()
      act(() => vi.advanceTimersByTime(100))
      fireEvent.click(screen.getByRole("button", { name: "Close while saving" }))
      expect(leaveProvidersWhileSavingMock).toHaveBeenCalledTimes(1)
      expect(closeProvidersDialogMock).not.toHaveBeenCalled()
      expect(setAsideProvidersDraftMock).not.toHaveBeenCalled()
    } finally {
      vi.useRealTimers()
    }
  })
})

describe("ProvidersDialog form fields, shell quoting and validation", () => {
  it("renders all 8 fields in exact order with help lines, scrolling descriptions and live dropped-path example", async () => {
    render(<ProvidersDialog />)
    await settle()

    const dialog = screen.getByRole("dialog", { name: "Providers" })
    const nameInput = screen.getByLabelText("Name")
    const commandInput = screen.getByLabelText("Command")
    const argsInput = screen.getByLabelText("Arguments (optional)")
    const resumeArgsInput = screen.getByLabelText("Arguments to reopen a session (optional)")
    const waitInput = screen.getByLabelText("Wait for a reopened session")
    const installHintInput = screen.getByLabelText("Install hint (optional)")
    const scrollingGroup = screen.getByRole("radiogroup", { name: "Scrolling" })
    const pasteTrigger = screen.getByRole("combobox", { name: "Dropped file paths" })

    const order = [
      nameInput,
      commandInput,
      argsInput,
      resumeArgsInput,
      waitInput,
      installHintInput,
      scrollingGroup,
      pasteTrigger,
    ]
    for (let i = 0; i < order.length - 1; i++) {
      expect(
        order[i].compareDocumentPosition(order[i + 1]) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy()
    }

    expect(dialog.textContent).toContain(
      "The program dux runs for this provider: a name it finds on your PATH, or a full path.",
    )
    expect(dialog.textContent).toContain(
      "Added after the command when dux starts a new session. Separate them with spaces; put quotes around one that contains a space.",
    )
    expect(dialog.textContent).toContain(
      "Used instead of the arguments above when dux reopens an agent's earlier session. Leave it empty if the program cannot pick up a session in the same folder.",
    )
    expect(dialog.textContent).toContain(
      "If a reopened session shows nothing for this long, dux stops it and starts a new one.",
    )
    expect(dialog.textContent).toContain("0 means no limit.")
    expect(dialog.textContent).toContain("milliseconds")
    expect(dialog.textContent).toContain(
      "Shown when dux cannot find the command, so you know how to install it.",
    )

    // Scrolling offers dux deciding or always the program, and no third choice.
    expect(
      within(scrollingGroup)
        .getAllByRole("radio")
        .map((radio) => radio.getAttribute("aria-label") ?? radio.textContent),
    ).toEqual(["Automatic", "Send to the program"])
    // Scrolling choices update the explanation line underneath.
    expect(dialog.textContent).toContain("when the program asks for the mouse")
    await click(within(scrollingGroup).getByRole("radio", { name: "Send to the program" }))
    expect(dialog.textContent).toContain("Always send scrolling to the program")

    // Dropped file paths live example uses fileDrop.pastePayload on the sample path and updates live.
    expect(pasteTrigger.textContent).toContain("In single quotes")
    expect(dialog.textContent).toContain("'/home/you/My Project/it'\\''s here.png'")

    await click(pasteTrigger)
    await pickOption(await screen.findByRole("option", { name: "In double quotes" }))
    expect(dialog.textContent).toContain('"/home/you/My Project/it\'s here.png"')

    await click(entry("aider"))
    const aiderPaste = screen.getByRole("combobox", { name: "Dropped file paths" })
    expect(aiderPaste.textContent).toContain("With backslashes")
    expect(dialog.textContent).toContain("/home/you/My\\ Project/it\\'s\\ here.png")
  })

  it("parses quoted argument lines, flags unclosed quotes, and jumps from off-screen validation errors", async () => {
    render(<ProvidersDialog />)
    await settle()

    // Click New while on Built in filter -> switches to All, does not flash errors immediately.
    const filter = screen.getByRole("radiogroup", { name: "Show providers" })
    await click(within(filter).getByRole("radio", { name: /Built in/ }))
    await click(screen.getByRole("button", { name: "New" }))
    await settle()

    expect(within(filter).getByRole("radio", { name: /All/ }).getAttribute("aria-checked")).toBe(
      "true",
    )
    expect(document.activeElement).toBe(screen.getByLabelText("Name"))
    expect(screen.getByRole("button", { name: "Save" })).toHaveProperty("disabled", true)

    // Type an invalid name with space -> inline error under Name and Save still disabled.
    await change(screen.getByLabelText("Name"), "my aider")
    expect(screen.getByLabelText("Name").getAttribute("aria-invalid")).toBe("true")
    expect(screen.getByText(/has a space in it/)).toBeTruthy()

    // Duplicate case-sensitive name -> error; different case is allowed.
    await change(screen.getByLabelText("Name"), "aider")
    expect(screen.getByText(/already named/)).toBeTruthy()
    await change(screen.getByLabelText("Name"), "Aider")
    expect(screen.getByLabelText("Name").getAttribute("aria-invalid")).toBeNull()

    // Command required, quoted args parsed, unclosed quote errors.
    await change(screen.getByLabelText("Command"), "aider")
    await change(screen.getByLabelText("Arguments (optional)"), '--model "unclosed')
    expect(screen.getByLabelText("Arguments (optional)").getAttribute("aria-invalid")).toBe("true")
    expect(screen.getByText(/Close the opening double quote/)).toBeTruthy()

    // Switch to another provider: off-screen error line appears with "Show the provider".
    await click(entry("claude"))
    expect(screen.getByText(/invalid arguments line/)).toBeTruthy()
    await click(screen.getByRole("button", { name: "Show the provider" }))
    await settle()

    expect(row("Aider").getAttribute("aria-selected")).toBe("true")
    expect(document.activeElement).toBe(screen.getByLabelText("Arguments (optional)"))

    // Fix the quote -> Save enables and sends parsed args array.
    await change(screen.getByLabelText("Arguments (optional)"), '--model "my model"')
    const saveBtn = screen.getByRole("button", { name: "Save" })
    expect(saveBtn).toHaveProperty("disabled", false)
    await click(saveBtn)

    expect(saveProvidersMock).toHaveBeenCalledTimes(1)
    const req = buildSaveRequest(saveProvidersMock.mock.calls[0][0])
    expect(req.providers.find((p) => p.name === "Aider")?.settings.args).toEqual([
      "--model",
      "my model",
    ])
  })

  it("uses a numeric text input for Wait for a reopened session and validates partial, negative, decimal, overflow and empty input", async () => {
    render(<ProvidersDialog />)
    await settle()

    await click(entry("aider"))
    const waitInput = screen.getByLabelText("Wait for a reopened session") as HTMLInputElement
    // Plain text + inputMode="numeric" avoids real browsers turning `-`, `1.` or `1e` into empty badInput values.
    expect(waitInput.type).toBe("text")
    expect(waitInput.inputMode).toBe("numeric")
    // Screen readers hear the unit ("milliseconds") through aria-describedby.
    const describedText = (waitInput.getAttribute("aria-describedby") ?? "")
      .split(/\s+/)
      .filter(Boolean)
      .map((id) => document.getElementById(id)?.textContent ?? "")
      .join(" ")
    expect(describedText).toContain("milliseconds")

    for (const bad of ["-", "-50", "1.5", "1e"]) {
      await change(waitInput, bad)
      expect(waitInput.value).toBe(bad)
      expect(waitInput.getAttribute("aria-invalid")).toBe("true")
      expect(screen.getByText("Enter 0 or a whole number of milliseconds.")).toBeTruthy()
      expect(screen.getByRole("button", { name: "Save" })).toHaveProperty("disabled", true)
    }

    await change(waitInput, "9007199254740992")
    expect(waitInput.getAttribute("aria-invalid")).toBe("true")
    expect(
      screen.getByText(
        "That wait time is too large. Enter 0 for no limit, or a smaller number of milliseconds.",
      ),
    ).toBeTruthy()
    expect(screen.getByRole("button", { name: "Save" })).toHaveProperty("disabled", true)

    await change(waitInput, "4500")
    expect(waitInput.getAttribute("aria-invalid")).toBeNull()
    await click(screen.getByRole("button", { name: "Save" }))
    expect(saveProvidersMock).toHaveBeenCalledTimes(1)
    expect(
      buildSaveRequest(saveProvidersMock.mock.calls[0][0]).providers.find((p) => p.name === "aider")
        ?.settings.resume_wait_timeout_ms,
    ).toBe(4500)
  })

  it("validates Arguments to reopen a session, jumps to it from another provider, and lets built-in optional fields be cleared", async () => {
    render(<ProvidersDialog />)
    await settle()

    // Invalid quote in "Arguments to reopen a session" flags that field and focuses it on "Show the provider".
    await click(entry("aider"))
    await change(screen.getByLabelText("Arguments to reopen a session (optional)"), "--resume 'open")
    expect(
      screen.getByLabelText("Arguments to reopen a session (optional)").getAttribute("aria-invalid"),
    ).toBe("true")
    expect(screen.getByText("Close the opening single quote in these arguments.")).toBeTruthy()
    expect(screen.getByRole("button", { name: "Save" })).toHaveProperty("disabled", true)

    await click(entry("codex"))
    expect(screen.getByText(/invalid arguments line for reopening a session/)).toBeTruthy()
    await click(screen.getByRole("button", { name: "Show the provider" }))
    await settle()
    expect(row("aider").getAttribute("aria-selected")).toBe("true")
    expect(document.activeElement).toBe(
      screen.getByLabelText("Arguments to reopen a session (optional)"),
    )
    await change(screen.getByLabelText("Arguments to reopen a session (optional)"), "")

    // Clear optional fields on built-in codex: shipped diff notes appear and Save sends explicit empty/0/null values.
    await click(entry("codex"))
    await change(screen.getByLabelText("Arguments to reopen a session (optional)"), "")
    await change(screen.getByLabelText("Wait for a reopened session"), "0")
    await change(screen.getByLabelText("Install hint (optional)"), "")
    const dialog = screen.getByRole("dialog", { name: "Providers" })
    expect(dialog.textContent).toContain("dux ships resume --last for this provider.")
    expect(dialog.textContent).toContain("dux ships 5000 milliseconds for this provider.")
    expect(dialog.textContent).toContain(
      "dux ships npm install -g @openai/codex for this provider.",
    )
    expect(screen.getByText("resume --last").getAttribute("data-slot")).toBe("inline-code")

    await click(screen.getByRole("button", { name: "Save" }))
    expect(saveProvidersMock).toHaveBeenCalledTimes(1)
    const codex = buildSaveRequest(saveProvidersMock.mock.calls[0][0]).providers.find(
      (p) => p.name === "codex",
    )
    expect(codex?.settings.resume_args).toEqual([])
    expect(codex?.settings.resume_wait_timeout_ms).toBe(0)
    expect(codex?.settings.install_hint).toBeNull()
  })

  it("does not flash errors on New after deleting a new provider or reloading, and shows errors after restoring or duplicating an invalid provider", async () => {
    const { rerender } = render(<ProvidersDialog />)
    await settle()

    // 1. Click New, delete it, click New again -> fresh new provider must not flash red errors.
    await click(screen.getByRole("button", { name: "New" }))
    await settle()
    expect(screen.getByLabelText("Name").getAttribute("aria-invalid")).toBeNull()
    expect(screen.getByLabelText("Command").getAttribute("aria-invalid")).toBeNull()

    await click(screen.getByRole("button", { name: /^Actions for untitled provider / }))
    await click(await screen.findByRole("menuitem", { name: "Delete…" }))
    const confirmDelete = await screen.findByRole("dialog", { name: "Delete this provider?" })
    await click(within(confirmDelete).getByRole("button", { name: "Delete" }))
    await settle()

    await click(screen.getByRole("button", { name: "New" }))
    await settle()
    expect(screen.getByLabelText("Name").getAttribute("aria-invalid")).toBeNull()
    expect(screen.getByLabelText("Command").getAttribute("aria-invalid")).toBeNull()

    // 2. While focused on that new provider, reload (new draft epoch), then click New -> must not flash red errors.
    seed({ providersDraftEpoch: 2 })
    rerender(<ProvidersDialog />)
    await settle()

    await click(screen.getByRole("button", { name: "New" }))
    await settle()
    expect(screen.getByLabelText("Name").getAttribute("aria-invalid")).toBeNull()
    expect(screen.getByLabelText("Command").getAttribute("aria-invalid")).toBeNull()

    // 3a. Set aside while focused on a newly added provider with an invalid name, then restore -> inline error shows immediately.
    await change(screen.getByLabelText("Name"), "my agent")
    expect(screen.getByLabelText("Name").getAttribute("aria-invalid")).toBe("true")
    await act(async () => {
      openModals().at(-1)!.close()
    })
    expect(setAsideProvidersDraftMock).toHaveBeenCalledTimes(1)
    const setAsideEdit = setAsideProvidersDraftMock.mock.calls[0][0]

    seed({ providersDraft: setAsideEdit, providersDraftEpoch: 3 })
    rerender(<ProvidersDialog />)
    await settle()
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "my agent")
    expect(screen.getByLabelText("Name").getAttribute("aria-invalid")).toBe("true")
    expect(screen.getByText(/has a space in it/)).toBeTruthy()

    // 3b. Duplicating a provider with an empty command shows the Command error on the duplicate immediately.
    await click(entry("aider"))
    await change(screen.getByLabelText("Command"), "")
    await click(screen.getByRole("button", { name: "Actions for aider" }))
    await click(await screen.findByRole("menuitem", { name: "Duplicate" }))
    await settle()
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "aider-copy")
    expect(screen.getByLabelText("Command").getAttribute("aria-invalid")).toBe("true")
    expect(screen.getByText("Type the program dux should run for this provider.")).toBeTruthy()
  })
})

describe("ProvidersDialog built-in and custom actions", () => {
  it("disables built-in Name, shows shipped diff notes, resets with confirm, and offers no Delete", async () => {
    render(<ProvidersDialog />)
    await settle()

    expect(screen.getByLabelText("Name")).toHaveProperty("disabled", true)
    expect(screen.getByText("Built in: it keeps this name and cannot be deleted.")).toBeTruthy()

    // Unmodified built-in under Built in filter: Put back the shipped values… is disabled,
    // no Delete… item, and Duplicate switches back to All so the custom copy stays visible.
    const filter = screen.getByRole("radiogroup", { name: "Show providers" })
    await click(within(filter).getByRole("radio", { name: /Built in/ }))
    await click(screen.getByRole("button", { name: "Actions for claude" }))
    expect(
      [...document.querySelectorAll('[data-slot="dropdown-menu-label"]')].map(
        (label) => label.textContent,
      ),
    ).toEqual(["Provider", "Shipped values"])
    const resetDisabled = await screen.findByRole("menuitem", {
      name: "Put back the shipped values…",
    })
    expect(resetDisabled.getAttribute("aria-disabled")).toBe("true")
    expect(screen.queryByRole("menuitem", { name: "Delete…" })).toBeNull()

    await click(screen.getByRole("menuitem", { name: "Duplicate" }))
    await settle()
    expect(within(filter).getByRole("radio", { name: /All/ }).getAttribute("aria-checked")).toBe(
      "true",
    )
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "claude-copy")
    expect(screen.getByLabelText("Name")).toHaveProperty("disabled", false)

    // Switch to changed built-in codex: shows changed dot + shipped notes, reset enabled and confirms.
    await click(entry("codex"))
    expect(screen.getByText(/dux ships this provider with no arguments\./)).toBeTruthy()
    expect(screen.getAllByText("Changed from what dux ships:").length).toBeGreaterThan(0)

    await click(screen.getByRole("button", { name: "Actions for codex" }))
    await click(await screen.findByRole("menuitem", { name: "Put back the shipped values…" }))

    const confirm = await screen.findByRole("dialog", { name: "Put back the shipped values?" })
    const cancel = within(confirm).getByRole("button", { name: "Cancel" })
    await waitFor(() => expect(document.activeElement).toBe(cancel))
    await click(within(confirm).getByRole("button", { name: "Put back shipped values" }))
    await settle()

    expect(screen.getByLabelText("Command")).toHaveProperty("value", "codex")
    expect(screen.getByLabelText("Arguments (optional)")).toHaveProperty("value", "")
    expect(within(row("codex")).getByText("Built in")).toBeTruthy()
  })

  it("shows rename note for in-use custom provider only and sends renamed_from on Save", async () => {
    render(<ProvidersDialog />)
    await settle()

    // Unused custom provider does not show the in-use follow note when renamed.
    await click(entry("scratch"))
    await change(screen.getByLabelText("Name"), "scratch-2")
    expect(screen.queryByText(/everything using it follows the new name/)).toBeNull()

    // In-use custom provider does show the note.
    await click(entry("aider"))
    await change(screen.getByLabelText("Name"), "aider-pro")
    expect(screen.getByText(/everything using it follows the new name/)).toBeTruthy()

    await click(screen.getByRole("button", { name: "Save" }))
    expect(saveProvidersMock).toHaveBeenCalledTimes(1)
    const req = buildSaveRequest(saveProvidersMock.mock.calls[0][0])
    expect(req.providers.find((p) => p.name === "aider-pro")?.renamed_from).toBe("aider")
  })

  it("shows short confirm for unused custom provider and full usage confirm for in-use provider", async () => {
    render(<ProvidersDialog />)
    await settle()

    // Unused custom provider ("scratch") gets short confirm.
    await click(entry("scratch"))
    await click(screen.getByRole("button", { name: "Actions for scratch" }))
    await click(await screen.findByRole("menuitem", { name: "Delete…" }))
    const shortConfirm = await screen.findByRole("dialog", { name: "Delete this provider?" })
    expect(shortConfirm.textContent).toContain("Nothing uses scratch.")
    await waitFor(() =>
      expect(document.activeElement).toBe(within(shortConfirm).getByRole("button", { name: "Cancel" })),
    )
    await click(within(shortConfirm).getByRole("button", { name: "Delete" }))
    await settle()
    expect(listedNames()).not.toContain("scratch")

    // In-use provider ("aider") lists project, agent and tab chips + move/running/new-conversation copy.
    await click(entry("aider"))
    await click(screen.getByRole("button", { name: "Actions for aider" }))
    await click(await screen.findByRole("menuitem", { name: "Delete…" }))
    const fullConfirm = await screen.findByRole("dialog", { name: "Delete this provider?" })
    expect(within(fullConfirm).getByText("dux").getAttribute("data-slot")).toBe("inline-code")
    expect(within(fullConfirm).getByText("refactor").getAttribute("data-slot")).toBe("inline-code")
    expect(within(fullConfirm).getByText("docs").getAttribute("data-slot")).toBe("inline-code")
    expect(fullConfirm.textContent).toContain("moves to claude")
    expect(fullConfirm.textContent).toContain("Running agents keep running what they started")
    expect(fullConfirm.textContent).toContain("starts a new conversation there")

    await click(within(fullConfirm).getByRole("button", { name: "Delete" }))
    await settle()
    expect(listedNames()).not.toContain("aider")
  })

  it("puts each provider's menu on its row without selecting it, and deletes that row", async () => {
    render(<ProvidersDialog />)
    await settle()

    // claude is selected when the dialog opens.
    await click(screen.getByRole("button", { name: "Actions for scratch" }))
    const items = screen.getAllByRole("menuitem").map((item) => item.textContent)
    expect(items).toEqual(["Duplicate", "Delete…"])
    expect(row("scratch").getAttribute("aria-selected")).toBe("false")
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "claude")

    await click(screen.getByRole("menuitem", { name: "Delete…" }))
    const confirm = await screen.findByRole("dialog", { name: "Delete this provider?" })
    expect(confirm.textContent).toContain("Nothing uses scratch.")
    await click(within(confirm).getByRole("button", { name: "Delete" }))
    await settle()

    expect(listedNames()).not.toContain("scratch")
    expect(row("claude").getAttribute("aria-selected")).toBe("true")
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "claude")
  })

  it("names each row's menu for its own provider, even when several are untitled", async () => {
    render(<ProvidersDialog />)
    await settle()
    await click(screen.getByRole("button", { name: "New" }))
    await settle()
    await click(screen.getByRole("button", { name: "New" }))
    await settle()

    const labels = screen
      .getAllByRole("button", { name: /^Actions for untitled provider / })
      .map((button) => button.getAttribute("aria-label"))
    expect(labels).toHaveLength(2)
    expect(new Set(labels).size).toBe(2)

    // The number is the row's place on screen, here under the filter.
    const filter = screen.getByRole("radiogroup", { name: "Show providers" })
    await click(within(filter).getByRole("radio", { name: /Yours/ }))
    const places = screen
      .getAllByRole("row")
      .flatMap((r, index) =>
        within(r).queryByRole("button", { name: /^Actions for untitled provider / })
          ? [index + 1]
          : [],
      )
    expect(places).toHaveLength(2)
    for (const place of places) {
      expect(
        screen.getByRole("button", { name: `Actions for untitled provider ${place}` }),
      ).toBeTruthy()
    }
  })

  it("offers a visible Delete… button for the selected provider that confirms and deletes it", async () => {
    render(<ProvidersDialog />)
    await settle()
    await click(entry("scratch"))

    const footer = document.querySelector('[data-slot="modal-footer"]') as HTMLElement
    await click(within(footer).getByRole("button", { name: "Delete…" }))
    const confirm = await screen.findByRole("dialog", { name: "Delete this provider?" })
    expect(confirm.textContent).toContain("Nothing uses scratch.")
    await click(within(confirm).getByRole("button", { name: "Delete" }))
    await settle()

    expect(listedNames()).not.toContain("scratch")
  })

  it("omits the visible Delete… button for a provider dux ships and shows it for a custom one", async () => {
    render(<ProvidersDialog />)
    await settle()
    const footer = document.querySelector('[data-slot="modal-footer"]') as HTMLElement

    expect(within(footer).queryByRole("button", { name: "Delete…" })).toBeNull()
    await click(entry("aider"))
    expect(within(footer).getByRole("button", { name: "Delete…" })).toBeTruthy()
  })

  it("leaves no actions menu beside the Name field", async () => {
    render(<ProvidersDialog />)
    await settle()

    const nameGroup = screen.getByLabelText("Name").closest("[data-form-layout]")
    expect(nameGroup?.querySelector("button")).toBeNull()
    expect(screen.getByRole("button", { name: "Actions for claude" })).toBeTruthy()
  })

  it("restores focus to the actions trigger after ConfirmResetProvider (Cancel and Confirm) and cancelling ConfirmDeleteProvider", async () => {
    // Real browsers run a 100ms CSS exit animation on the closing dropdown menu,
    // so the clicked menuitem is still mounted and focused when the confirm modal
    // opens, then unmounts before the confirm closes.
    const origGetAnimations = Element.prototype.getAnimations
    let finishMenuExit: (() => void) | null = null
    Element.prototype.getAnimations = function (this: Element) {
      if (this.getAttribute("data-slot") === "dropdown-menu-content") {
        return [
          {
            finished: new Promise<void>((resolve) => {
              finishMenuExit = resolve
            }),
          } as unknown as Animation,
        ]
      }
      return []
    }
    try {
      render(<ProvidersDialog />)
      await settle()

      // Reset confirm -> Cancel restores focus to "Actions for codex", not document.body or an earlier field.
      await click(entry("codex"))
      const commandInput = screen.getByLabelText("Command")
      commandInput.focus()
      const codexMenu = screen.getByRole("button", { name: "Actions for codex" })
      await click(codexMenu)
      const resetItem = await screen.findByRole("menuitem", { name: "Put back the shipped values…" })
      await act(async () => {
        fireEvent.pointerMove(resetItem)
        resetItem.focus()
      })
      expect(document.activeElement).toBe(resetItem)
      await click(resetItem)
      let resetConfirm = await screen.findByRole("dialog", { name: "Put back the shipped values?" })
      await waitFor(() =>
        expect(document.activeElement).toBe(
          within(resetConfirm).getByRole("button", { name: "Cancel" }),
        ),
      )
      await act(async () => {
        finishMenuExit?.()
        finishMenuExit = null
      })
      await click(within(resetConfirm).getByRole("button", { name: "Cancel" }))
      await settle()
      expect(document.activeElement).toBe(codexMenu)

      // Reset confirm -> Confirm restores focus to "Actions for codex", not document.body.
      codexMenu.focus()
      await click(codexMenu)
      const resetItem2 = await screen.findByRole("menuitem", {
        name: "Put back the shipped values…",
      })
      await act(async () => {
        fireEvent.pointerMove(resetItem2)
        resetItem2.focus()
      })
      await click(resetItem2)
      resetConfirm = await screen.findByRole("dialog", { name: "Put back the shipped values?" })
      await act(async () => {
        finishMenuExit?.()
        finishMenuExit = null
      })
      await click(within(resetConfirm).getByRole("button", { name: "Put back shipped values" }))
      await settle()
      expect(document.activeElement).toBe(codexMenu)

      // Delete confirm -> Cancel restores focus to "Actions for aider", not document.body.
      await click(entry("aider"))
      const aiderMenu = screen.getByRole("button", { name: "Actions for aider" })
      aiderMenu.focus()
      await click(aiderMenu)
      const deleteItem = await screen.findByRole("menuitem", { name: "Delete…" })
      await act(async () => {
        fireEvent.pointerMove(deleteItem)
        deleteItem.focus()
      })
      await click(deleteItem)
      const deleteConfirm = await screen.findByRole("dialog", { name: "Delete this provider?" })
      await act(async () => {
        finishMenuExit?.()
        finishMenuExit = null
      })
      await click(within(deleteConfirm).getByRole("button", { name: "Cancel" }))
      await settle()
      expect(document.activeElement).toBe(aiderMenu)
    } finally {
      Element.prototype.getAnimations = origGetAnimations
    }
  })

  it("restores focus inside the dialog after dismissing or reloading from conflict and driven-refusal notices", async () => {
    seed({ providersConflict: "The provider list changed." })
    const { rerender } = render(<ProvidersDialog />)
    await settle()

    // Dismissing StaleSaveNotice via Keep editing must not drop focus onto document.body.
    const staleKeep = screen.getByRole("button", { name: "Keep editing" })
    staleKeep.focus()
    expect(document.activeElement).toBe(staleKeep)
    seed({ providersConflict: null })
    rerender(<ProvidersDialog />)
    await settle()
    expect(document.activeElement).not.toBe(document.body)
    expect(document.activeElement).toBe(screen.getByLabelText("Command"))

    // Reloading via StaleSaveNotice (new draft epoch) must focus Search providers, not document.body.
    seed({ providersConflict: "The provider list changed." })
    rerender(<ProvidersDialog />)
    const reloadBtn = screen.getByRole("button", { name: "Reload providers" })
    reloadBtn.focus()
    expect(document.activeElement).toBe(reloadBtn)
    seed({ providersConflict: null, providersDraftEpoch: 2 })
    rerender(<ProvidersDialog />)
    await settle()
    expect(document.activeElement).toBe(screen.getByLabelText("Search providers"))

    // Dismissing drivenNotice via Keep editing must not drop focus onto document.body.
    seed({ providersDrivenRefusal: "Another device is driving refactor.", providersDraftEpoch: 2 })
    rerender(<ProvidersDialog />)
    const drivenKeep = screen.getByRole("button", { name: "Keep editing" })
    drivenKeep.focus()
    expect(document.activeElement).toBe(drivenKeep)
    seed({ providersDrivenRefusal: null, providersDraftEpoch: 2 })
    rerender(<ProvidersDialog />)
    await settle()
    expect(document.activeElement).not.toBe(document.body)
    expect(document.activeElement).toBe(screen.getByLabelText("Command"))
  })

  it("requires picking a new default before deleting the default provider for new agents", async () => {
    const snap = makeSnapshot({ default_provider: "aider" })
    snap.providers[0].usage.is_default = false
    snap.providers[2].usage.is_default = true
    seed({}, snap)

    render(<ProvidersDialog />)
    await settle()

    await click(entry("aider"))
    await click(screen.getByRole("button", { name: "Actions for aider" }))
    await click(await screen.findByRole("menuitem", { name: "Delete…" }))

    const confirm = await screen.findByRole("dialog", { name: "Delete this provider?" })
    expect(confirm.textContent).toContain("Default provider for new agents")
    const deleteBtn = within(confirm).getByRole("button", { name: "Delete" }) as HTMLButtonElement
    expect(deleteBtn.disabled).toBe(true)

    // Pick "codex" as the replacement default.
    await click(within(confirm).getByRole("combobox", { name: "New default provider" }))
    await pickOption(await screen.findByRole("option", { name: "codex" }))
    expect(deleteBtn.disabled).toBe(false)
    expect(confirm.textContent).toContain("moves to codex")

    await click(deleteBtn)
    await settle()
    expect(listedNames()).not.toContain("aider")

    await click(screen.getByRole("button", { name: "Save" }))
    const req = buildSaveRequest(saveProvidersMock.mock.calls[0][0])
    expect(req.default_provider).toBe("codex")
  })

  it("avoids an empty chip when deleting an untitled replacement default and holds the picked default while closing", async () => {
    const snap = makeSnapshot({ default_provider: "aider" })
    snap.providers[0].usage.is_default = false
    snap.providers[2].usage.is_default = true
    seed({}, snap)

    render(<ProvidersDialog />)
    await settle()

    // Create a new provider "temp", delete aider picking "temp" as replacement default, then clear "temp"'s name.
    await click(screen.getByRole("button", { name: "New" }))
    await settle()
    await change(screen.getByLabelText("Name"), "temp")
    await change(screen.getByLabelText("Command"), "temp-cli")

    await click(entry("aider"))
    await click(screen.getByRole("button", { name: "Actions for aider" }))
    await click(await screen.findByRole("menuitem", { name: "Delete…" }))
    const aiderConfirm = await screen.findByRole("dialog", { name: "Delete this provider?" })
    await click(within(aiderConfirm).getByRole("combobox", { name: "New default provider" }))
    await pickOption(await screen.findByRole("option", { name: "temp" }))
    await click(within(aiderConfirm).getByRole("button", { name: "Delete" }))
    await settle()

    await click(entry("temp"))
    await change(screen.getByLabelText("Name"), "")
    await click(screen.getByRole("button", { name: /^Actions for untitled provider / }))
    await click(await screen.findByRole("menuitem", { name: "Delete…" }))
    const untitledConfirm = await screen.findByRole("dialog", { name: "Delete this provider?" })
    expect(untitledConfirm.textContent).toContain("This untitled provider is currently in use:")
    const emptyChips = Array.from(
      untitledConfirm.querySelectorAll('[data-slot="inline-code"]'),
    ).filter((el) => (el.textContent ?? "").trim() === "")
    expect(emptyChips).toHaveLength(0)

    // Pick "codex" as the next default and confirm while simulating a CSS close animation:
    // the dialog must hold "codex" and "moves to codex." instead of flickering back to the placeholder.
    await click(within(untitledConfirm).getByRole("combobox", { name: "New default provider" }))
    await pickOption(await screen.findByRole("option", { name: "codex" }))
    expect(untitledConfirm.textContent).toContain("moves to codex.")

    const origGetAnimations = Element.prototype.getAnimations
    Element.prototype.getAnimations = () => [{ finished: new Promise(() => {}) } as Animation]
    try {
      await click(within(untitledConfirm).getByRole("button", { name: "Delete" }))
      const closingConfirm = screen.getByRole("dialog", {
        name: "Delete this provider?",
        hidden: true,
      })
      expect(closingConfirm.textContent).toContain("moves to codex.")
      expect(closingConfirm.textContent).not.toContain("Choose a provider…")
      expect(closingConfirm.textContent).not.toContain("new default provider you pick here")
    } finally {
      Element.prototype.getAnimations = origGetAnimations
    }
  })
})

describe("ProvidersDialog conflict, driven refusal, close and phone layout", () => {
  it("shows stale notice with Reload providers and Keep editing, and driven-row refusal with Set edits aside", async () => {
    seed({
      providersConflict:
        "The provider list changed after this dialog read it, so nothing was saved. Reload providers shows the list as it is now and drops your edits.",
    })
    const { rerender } = render(<ProvidersDialog />)
    await settle()

    await click(screen.getByRole("button", { name: "Reload providers" }))
    expect(reloadProvidersDraftMock).toHaveBeenCalledTimes(1)
    await click(screen.getByRole("button", { name: "Keep editing" }))
    expect(dismissProvidersConflictMock).toHaveBeenCalledTimes(1)

    const drivenSentence =
      "This would also change the agent \"refactor\", which is being driven from Chrome on macOS right now, and only the device driving it can change it, so dux did not make the change. Take that agent over on this device first, then try again."
    seed({ providersConflict: null, providersDrivenRefusal: drivenSentence })
    rerender(<ProvidersDialog />)
    // Make an edit so "Set edits aside" is offered.
    await click(entry("aider"))
    await change(screen.getByLabelText("Command"), "aider-next")

    expect(screen.getByRole("alert").textContent).toContain("being driven from Chrome on macOS")
    const icon = screen.getByRole("alert").querySelector("svg")
    expect(icon?.getAttribute("class")).toContain("lucide-circle-alert")
    expect(icon?.getAttribute("aria-hidden")).toBe("true")
    // It stands alone in the dialog, so it is an outlined button like the others.
    expect(screen.getByRole("button", { name: "Set edits aside" }).className.split(/\s+/)).toContain("border-border")
    await click(screen.getByRole("button", { name: "Set edits aside" }))
    expect(setAsideProvidersDraftMock).toHaveBeenCalledTimes(1)
    expect(setAsideProvidersDraftMock.mock.calls[0][1]).toBe(1)
  })

  it("draws the driving device and the agent of a driven refusal as chips", async () => {
    seed({
      providersDrivenRefusal: [
        "This would also change the agent ",
        { name: "refactor", quoted: true },
        ", which is being driven from ",
        { name: "Chrome on macOS", quoted: false },
        " right now, and only the device driving it can change it, so dux did not make the change. Take that agent over on this device first, then try again.",
      ],
    })
    render(<ProvidersDialog />)
    await settle()

    const alert = screen.getByRole("alert")
    expect(alert.textContent).toContain("being driven from Chrome on macOS")
    expect(screen.getByText("refactor").getAttribute("data-slot")).toBe("inline-code")
    expect(screen.getByText("Chrome on macOS").getAttribute("data-slot")).toBe("inline-code")
  })

  it("disables form fields, list controls, menu, and notice buttons while saving or reloading", async () => {
    seed({
      providersSaving: true,
      providersConflict: "The provider list changed.",
      providersDrivenRefusal: "Another device is driving refactor.",
    })
    const { rerender } = render(<ProvidersDialog />)
    await settle()

    expect(screen.getByLabelText("Command")).toHaveProperty("disabled", true)
    expect(screen.getByLabelText("Arguments (optional)")).toHaveProperty("disabled", true)
    expect(screen.getByLabelText("Wait for a reopened session")).toHaveProperty("disabled", true)
    expect(screen.getByRole("combobox", { name: "Dropped file paths" })).toHaveProperty(
      "disabled",
      true,
    )
    expect(screen.getByRole("button", { name: "New" })).toHaveProperty("disabled", true)
    expect(screen.getByRole("button", { name: "Actions for claude" })).toHaveProperty(
      "disabled",
      true,
    )
    const reloadBtn = screen.getByRole("button", { name: "Reload providers" })
    expect(reloadBtn.matches(":disabled")).toBe(true)
    await click(reloadBtn)
    expect(reloadProvidersDraftMock).not.toHaveBeenCalled()
    for (const btn of screen.getAllByRole("button", { name: "Keep editing" })) {
      expect(btn.matches(":disabled")).toBe(true)
      await click(btn)
    }
    expect(dismissProvidersConflictMock).not.toHaveBeenCalled()
    expect(dismissProvidersDrivenRefusalMock).not.toHaveBeenCalled()

    // While reloading, Save and notice actions are also disabled.
    seed({
      providersSaving: false,
      providersReloading: true,
      providersConflict: "The provider list changed.",
    })
    rerender(<ProvidersDialog />)
    expect(screen.getByRole("button", { name: "Save" })).toHaveProperty("disabled", true)
    const reloadWhileReloading = screen.getByRole("button", { name: "Reload providers" })
    expect(reloadWhileReloading.matches(":disabled")).toBe(true)
    await click(reloadWhileReloading)
    expect(reloadProvidersDraftMock).not.toHaveBeenCalled()
    expect(screen.getByLabelText("Command")).toHaveProperty("disabled", true)
  })

  it("asks before discarding unsaved edits on Cancel and sets edits aside on browser Back", async () => {
    render(<ProvidersDialog />)
    await settle()

    await click(entry("aider"))
    await change(screen.getByLabelText("Command"), "aider-next")

    await click(screen.getByRole("button", { name: "Cancel" }))
    const ask = await screen.findByRole("dialog", { name: "Discard unsaved changes?" })
    await click(within(ask).getByRole("button", { name: "Keep editing" }))
    expect(closeProvidersDialogMock).not.toHaveBeenCalled()

    await act(async () => {
      openModals().at(-1)!.close()
    })
    expect(setAsideProvidersDraftMock).toHaveBeenCalledTimes(1)
  })

  it("uses the phone two-step layout: list first without description, edit step with Back to all providers", async () => {
    phone = true
    render(<ProvidersDialog />)
    await settle()

    expect(screen.queryByLabelText("Command")).toBeNull()
    expect(screen.queryByText(/Saved to/)).toBeNull()

    await click(entry("aider"))
    await settle()
    expect(screen.getByRole("dialog", { name: "Edit provider" })).toBeTruthy()
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "aider")

    await change(screen.getByLabelText("Command"), "aider-phone")
    expect(screen.getByRole("button", { name: "Save 1 change" })).toBeTruthy()

    await click(screen.getByRole("button", { name: "Back to all providers" }))
    await settle()
    expect(screen.getByRole("treegrid")).toBeTruthy()
    expect(document.activeElement).toBe(row("aider"))
  })

  it("heads each group of the row menu with its own name", async () => {
    phone = true
    render(<ProvidersDialog />)
    await settle()
    await click(screen.getByRole("button", { name: "Actions for aider" }))
    await screen.findByRole("menuitem", { name: "Duplicate" })
    expect(
      [...document.querySelectorAll('[data-slot="dropdown-menu-label"]')].map(
        (label) => label.textContent,
      ),
    ).toEqual(["Provider", "Remove"])
  })

  it("lets Scrolling choices wrap cleanly without overflow and sizes Dropped file paths from phone layout rather than sm:", async () => {
    const { unmount } = render(<ProvidersDialog />)
    await settle()

    const desktopScroll = screen.getByRole("radiogroup", { name: "Scrolling" })
    expect(desktopScroll.className).toContain("max-w-full")
    for (const radio of within(desktopScroll).getAllByRole("radio")) {
      expect(radio.className).not.toContain("whitespace-nowrap")
      expect(radio.className).not.toContain("flex-1")
      expect(radio.className).toContain("flex-initial")
      expect(radio.className).toContain("min-w-0")
    }
    const desktopPaste = screen.getByRole("combobox", { name: "Dropped file paths" })
    expect(desktopPaste.className).toContain("w-56")
    expect(desktopPaste.className).not.toContain("sm:w-56")
    expect(desktopPaste.className).not.toContain("w-full")
    unmount()

    phone = true
    render(<ProvidersDialog />)
    await settle()
    await click(entry("aider"))
    await settle()

    const phoneScroll = screen.getByRole("radiogroup", { name: "Scrolling" })
    expect(phoneScroll.className).toContain("w-full")
    expect(phoneScroll.className).toContain("max-md:min-h-10")
    for (const radio of within(phoneScroll).getAllByRole("radio")) {
      expect(radio.className).not.toContain("whitespace-nowrap")
      expect(radio.className).not.toContain("flex-1")
      expect(radio.className).toContain("flex-auto")
      expect(radio.className).toContain("min-w-0")
    }
    const phonePaste = screen.getByRole("combobox", { name: "Dropped file paths" })
    expect(phonePaste.className).toContain("w-full")
    expect(phonePaste.className).not.toContain("sm:w-56")
    expect(phonePaste.className).not.toContain("w-56")
  })

  it("keeps Delete… off the list step and in the edit step", async () => {
    phone = true
    render(<ProvidersDialog />)
    await settle()

    expect(screen.getByRole("treegrid")).toBeTruthy()
    expect(screen.queryByRole("button", { name: "Delete…" })).toBeNull()

    await click(entry("aider"))
    await settle()
    expect(screen.getByRole("dialog", { name: "Edit provider" })).toBeTruthy()
    expect(screen.getByRole("button", { name: "Delete…" })).toBeTruthy()

    await click(screen.getByRole("button", { name: "Delete…" }))
    const confirm = await screen.findByRole("dialog", { name: "Delete this provider?" })
    await click(within(confirm).getByRole("button", { name: "Delete" }))
    await settle()
    expect(screen.getByRole("treegrid")).toBeTruthy()
    expect(screen.queryByRole("button", { name: "Delete…" })).toBeNull()
    expect(listedNames()).not.toContain("aider")
  })

  it("supports New, Show the provider, Reset, and Delete flows on phone", async () => {
    phone = true
    render(<ProvidersDialog />)
    await settle()

    // New opens the edit step directly on Name, then Back returns to the list with the problem banner.
    await click(screen.getByRole("button", { name: "New" }))
    await settle()
    expect(screen.getByRole("dialog", { name: "Edit provider" })).toBeTruthy()
    await change(screen.getByLabelText("Name"), "phone-tool")
    await click(screen.getByRole("button", { name: "Back to all providers" }))
    await settle()

    expect(screen.getByText(/needs a command/)).toBeTruthy()
    await click(screen.getByRole("button", { name: "Show the provider" }))
    await settle()
    expect(screen.getByRole("dialog", { name: "Edit provider" })).toBeTruthy()
    expect(document.activeElement).toBe(screen.getByLabelText("Command"))

    // The footer's Delete… on the edit step returns to the list without the deleted provider.
    await click(screen.getByRole("button", { name: "Delete…" }))
    const deleteConfirm = await screen.findByRole("dialog", { name: "Delete this provider?" })
    await click(within(deleteConfirm).getByRole("button", { name: "Delete" }))
    await settle()
    expect(screen.getByRole("treegrid")).toBeTruthy()
    expect(listedNames()).not.toContain("phone-tool")

    // Resetting a changed built-in (codex) from its row menu restores its shipped values.
    await click(screen.getByRole("button", { name: "Actions for codex" }))
    await click(await screen.findByRole("menuitem", { name: "Put back the shipped values…" }))
    const resetConfirm = await screen.findByRole("dialog", { name: "Put back the shipped values?" })
    await click(within(resetConfirm).getByRole("button", { name: "Put back shipped values" }))
    await settle()
    await click(entry("codex"))
    await settle()
    expect(screen.getByLabelText("Command")).toHaveProperty("value", "codex")
    expect(screen.getByLabelText("Arguments (optional)")).toHaveProperty("value", "")
  })
})
