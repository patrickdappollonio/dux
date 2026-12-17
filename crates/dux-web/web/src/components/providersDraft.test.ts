import { describe, expect, it } from "vitest"

import type { ProviderEntry, ProviderSettings, ProvidersSnapshot } from "@/lib/providersApi"
import { proseText } from "@/lib/prose"
import { KNOWN_CLIS } from "@/test/knownClis"

import {
  approvalHookLabel,
  cliLabel,
  cliOptionsFor,
  unknownCliNote,
  addProvider,
  buildSaveRequest,
  changeCount,
  differsFromShipped,
  droppedPathExample,
  duplicateProvider,
  effectiveDefaultName,
  fieldDiffersFromShipped,
  firstDraftProblem,
  forwardScrollOf,
  hookAskingCli,
  isEffectiveDefault,
  isModifiedFromBaseline,
  isValidProviderName,
  matchesProviderFilter,
  matchesProviderSearch,
  providerFieldErrors,
  providerRowMeta,
  providerRowSubtitle,
  removeProvider,
  resetToShipped,
  savedProvidersEdit,
  scrollModeOf,
  shippedFieldNote,
  updateProvider,
  visibleDraftProblem,
} from "./providersDraft"

const CLAUDE_SHIPPED: ProviderSettings = {
  command: "claude",
  args: [],
  resume_args: ["--continue"],
  resume_wait_timeout_ms: 0,
  install_hint: "curl -fsSL https://claude.ai/install.sh | bash",
  forward_scroll: null,
  web_dragdrop_paste: "bare",
  cli: null,
  track_conversations: true,
  track_status: true,
  approval_hook: true,
}

const CODEX_SHIPPED: ProviderSettings = {
  command: "codex",
  args: [],
  resume_args: ["resume", "--last"],
  resume_wait_timeout_ms: 0,
  install_hint: "brew install --cask codex",
  forward_scroll: null,
  web_dragdrop_paste: "single_quoted",
  cli: null,
  track_conversations: true,
  track_status: true,
  approval_hook: true,
}

const EMPTY_USAGE = { is_default: false, projects: [], agents: [], tabs: [] }

function makeSnapshot(overrides?: Partial<ProvidersSnapshot>): ProvidersSnapshot {
  const providers: ProviderEntry[] = [
    {
      name: "claude",
      built_in: true,
      settings: { ...CLAUDE_SHIPPED },
      shipped: { ...CLAUDE_SHIPPED },
      usage: { ...EMPTY_USAGE, is_default: true },
    },
    {
      name: "codex",
      built_in: true,
      settings: { ...CODEX_SHIPPED },
      shipped: { ...CODEX_SHIPPED },
      usage: { ...EMPTY_USAGE },
    },
    {
      name: "aider",
      built_in: false,
      settings: {
        command: "aider",
        args: ["--no-auto-commits", "--model", "my model"],
        resume_args: ["--restore-chat-history"],
        resume_wait_timeout_ms: 0,
        install_hint: "pip install aider-chat",
        forward_scroll: null,
        web_dragdrop_paste: "bare",
        cli: null,
        track_conversations: true,
        track_status: true,
        approval_hook: true,
      },
      shipped: null,
      usage: {
        is_default: false,
        projects: [{ id: "p1", name: "demo-api" }],
        agents: [{ id: "s1", name: "alpha", running: true }],
        tabs: [],
      },
    },
  ]
  return {
    default_provider: "claude",
    version: "v1",
    providers,
    clis: KNOWN_CLIS,
    ...overrides,
  }
}

describe("providersDraft seeding, edits, and baseline vs shipped diffing", () => {
  it("seeds draft items with quoted args and zero unsaved changes", () => {
    const edit = savedProvidersEdit(makeSnapshot())
    expect(edit.items).toHaveLength(3)
    expect(edit.items[2].argsText).toBe('--no-auto-commits --model "my model"')
    expect(changeCount(edit)).toBe(0)
    expect(edit.items.every((item) => !isModifiedFromBaseline(item, edit.baseline))).toBe(true)
    expect(providerRowMeta(edit.items[0])).toBe("Built in")
    expect(providerRowMeta(edit.items[2])).toBe("Yours")
    expect(providerRowSubtitle(edit.items[2])).toBe('aider --no-auto-commits --model "my model"')
  })

  it("counts and saves the CLI and conversation settings like any other", () => {
    const edit = savedProvidersEdit(makeSnapshot())
    const items = updateProvider(edit.items, edit.items[0].key, {
      cli: "claude",
      trackConversations: false,
    })
    const claude = items[0]
    expect(fieldDiffersFromShipped(claude, "cli")).toBe(true)
    expect(fieldDiffersFromShipped(claude, "track_conversations")).toBe(true)
    expect(proseText(shippedFieldNote(claude, "cli", KNOWN_CLIS)!)).toBe(
      "dux ships this provider with no CLI named, so the command's name decides.",
    )
    expect(changeCount({ ...edit, items })).toBe(1)
    const saved = buildSaveRequest({ ...edit, items }).providers[0].settings
    expect(saved.cli).toBe("claude")
    expect(saved.track_conversations).toBe(false)
    expect(resetToShipped(items, claude.key)[0]).toMatchObject({
      cli: null,
      trackConversations: true,
    })
  })

  it("counts, saves and resets the status setting for any provider, a custom one included", () => {
    const edit = savedProvidersEdit(makeSnapshot())
    const custom = edit.items.find((item) => !item.built_in)!
    const items = updateProvider(edit.items, custom.key, { trackStatus: false })
    expect(changeCount({ ...edit, items })).toBe(1)
    const saved = buildSaveRequest({ ...edit, items }).providers
    expect(saved.find((entry) => entry.name === custom.name)!.settings.track_status).toBe(false)
    expect(saved.filter((entry) => !entry.settings.track_status)).toHaveLength(1)

    const claude = updateProvider(edit.items, edit.items[0].key, { trackStatus: false })[0]
    expect(fieldDiffersFromShipped(claude, "track_status")).toBe(true)
    expect(proseText(shippedFieldNote(claude, "track_status", KNOWN_CLIS)!)).toBe(
      "dux ships As the CLI reports it for this provider.",
    )
    expect(resetToShipped([claude], claude.key)[0].trackStatus).toBe(true)
  })

  it("saves the Codex hook setting and offers it only for a provider that runs Codex", () => {
    const edit = savedProvidersEdit(makeSnapshot())
    const items = updateProvider(edit.items, edit.items[0].key, { approvalHook: false })
    expect(fieldDiffersFromShipped(items[0], "approval_hook")).toBe(true)
    expect(changeCount({ ...edit, items })).toBe(1)
    expect(buildSaveRequest({ ...edit, items }).providers[0].settings.approval_hook).toBe(false)
    expect(resetToShipped(items, items[0].key)[0].approvalHook).toBe(true)

    const asking = (item: { cli: string | null; command: string }) =>
      hookAskingCli(item, KNOWN_CLIS)?.name ?? null
    expect(asking({ cli: null, command: "/opt/bin/codex" })).toBe("codex")
    expect(asking({ cli: "codex", command: "work-ai" })).toBe("codex")
    expect(asking({ cli: "claude", command: "codex" })).toBeNull()
    expect(asking({ cli: null, command: "codex-wrapper" })).toBeNull()
  })

  it("distinguishes built-in changed from shipped versus modified since loaded", () => {
    // Claude was already customized in config.toml before the dialog opened.
    const snap = makeSnapshot()
    snap.providers[0].settings = { ...CLAUDE_SHIPPED, args: ["--model", "opus"] }
    const edit = savedProvidersEdit(snap)
    const claude = edit.items[0]

    expect(differsFromShipped(claude)).toBe(true)
    expect(fieldDiffersFromShipped(claude, "args")).toBe(true)
    expect(fieldDiffersFromShipped(claude, "command")).toBe(false)
    expect(providerRowMeta(claude)).toBe("Built in, changed")
    // Nothing changed since the dialog loaded it.
    expect(isModifiedFromBaseline(claude, edit.baseline)).toBe(false)
    expect(changeCount(edit)).toBe(0)
    expect(proseText(shippedFieldNote(claude, "args", KNOWN_CLIS)!)).toBe(
      "dux ships this provider with no arguments.",
    )

    // Putting back the shipped values clears the shipped diff AND marks it unsaved vs loaded.
    const resetItems = resetToShipped(edit.items, claude.key)
    const resetEdit = { ...edit, items: resetItems }
    expect(differsFromShipped(resetItems[0])).toBe(false)
    expect(providerRowMeta(resetItems[0])).toBe("Built in")
    expect(isModifiedFromBaseline(resetItems[0], edit.baseline)).toBe(true)
    expect(changeCount(resetEdit)).toBe(1)
  })

  it("adds a new empty custom provider, marks it modified, and returns empty subtitle", () => {
    const edit = savedProvidersEdit(makeSnapshot())
    const { items, key } = addProvider(edit.items)
    const added = items.find((i) => i.key === key)!

    expect(added.originName).toBeNull()
    expect(added.built_in).toBe(false)
    expect(added.name).toBe("")
    expect(added.command).toBe("")
    expect(added.resumeWaitTimeoutText).toBe("0")
    expect(added.forwardScroll).toBeNull()
    expect(added.webDragDropPaste).toBe("bare")
    expect(providerRowSubtitle(added)).toBe("")
    expect(isModifiedFromBaseline(added, edit.baseline)).toBe(true)
    expect(changeCount({ ...edit, items })).toBe(1)
  })

  it("tracks renames with renamed_from, and clears the change when renamed back", () => {
    const edit = savedProvidersEdit(makeSnapshot())
    const aiderKey = edit.items[2].key

    const renamed = updateProvider(edit.items, aiderKey, { name: "aider-v2" })
    expect(isModifiedFromBaseline(renamed[2], edit.baseline)).toBe(true)
    expect(changeCount({ ...edit, items: renamed })).toBe(1)

    const req = buildSaveRequest({ ...edit, items: renamed })
    expect(req.providers[2].name).toBe("aider-v2")
    expect(req.providers[2].renamed_from).toBe("aider")
    expect(req.providers[0].renamed_from).toBeUndefined()
    expect(req.default_provider).toBeUndefined()
    expect(req.version).toBe("v1")

    const back = updateProvider(renamed, aiderKey, { name: "aider" })
    expect(isModifiedFromBaseline(back[2], edit.baseline)).toBe(false)
    expect(changeCount({ ...edit, items: back })).toBe(0)
    const backReq = buildSaveRequest({ ...edit, items: back })
    expect(backReq.providers[2].renamed_from).toBeUndefined()
  })

  it("duplicates a provider as a custom provider under the first free valid name", () => {
    const edit = savedProvidersEdit(makeSnapshot())
    const claudeKey = edit.items[0].key

    const first = duplicateProvider(edit.items, claudeKey)!
    const copy1 = first.items.find((i) => i.key === first.key)!
    expect(copy1.name).toBe("claude-copy")
    expect(copy1.built_in).toBe(false)
    expect(copy1.shipped).toBeNull()
    expect(copy1.originName).toBeNull()
    expect(copy1.command).toBe("claude")
    expect(copy1.resumeArgsText).toBe("--continue")
    expect(copy1.usage.is_default).toBe(false)

    const second = duplicateProvider(first.items, claudeKey)!
    const copy2 = second.items.find((i) => i.key === second.key)!
    expect(copy2.name).toBe("claude-copy-2")

    // Duplicating an untitled provider keeps the copy untitled.
    const added = addProvider(second.items)
    const copyUntitled = duplicateProvider(added.items, added.key)!
    expect(copyUntitled.items.find((i) => i.key === copyUntitled.key)!.name).toBe("")
  })

  it("deletes a custom provider and handles deleting the default provider with a chosen replacement", () => {
    const snap = makeSnapshot({ default_provider: "aider" })
    snap.providers[0].usage.is_default = false
    snap.providers[2].usage.is_default = true
    const edit = savedProvidersEdit(snap)

    const aider = edit.items[2]
    const codex = edit.items[1]
    expect(isEffectiveDefault(edit, aider)).toBe(true)
    expect(effectiveDefaultName(edit)).toBe("aider")

    const afterDelete = removeProvider(edit, aider.key, codex.key)
    expect(afterDelete.items.map((i) => i.name)).toEqual(["claude", "codex"])
    expect(effectiveDefaultName(afterDelete)).toBe("codex")
    expect(isEffectiveDefault(afterDelete, afterDelete.items[1])).toBe(true)
    expect(changeCount(afterDelete)).toBe(1)

    const req = buildSaveRequest(afterDelete)
    expect(req.providers.map((p) => p.name)).toEqual(["claude", "codex"])
    expect(req.default_provider).toBe("codex")
    expect(req.version).toBe("v1")
  })

  it("follows a rename of the chosen replacement default provider", () => {
    const snap = makeSnapshot({ default_provider: "aider" })
    snap.providers[0].usage.is_default = false
    snap.providers[2].usage.is_default = true
    snap.providers.push({
      name: "custom2",
      built_in: false,
      settings: { ...CLAUDE_SHIPPED, command: "custom2" },
      shipped: null,
      usage: { ...EMPTY_USAGE },
    })
    const edit = savedProvidersEdit(snap)
    const custom2Key = edit.items[3].key

    const deleted = removeProvider(edit, edit.items[2].key, custom2Key)
    const renamed = {
      ...deleted,
      items: updateProvider(deleted.items, custom2Key, { name: "custom2-renamed" }),
    }
    expect(effectiveDefaultName(renamed)).toBe("custom2-renamed")
    const req = buildSaveRequest(renamed)
    expect(req.default_provider).toBe("custom2-renamed")
  })

  it("follows a rename of the baseline default provider without sending default_provider", () => {
    const snap = makeSnapshot({ default_provider: "aider" })
    snap.providers[0].usage.is_default = false
    snap.providers[2].usage.is_default = true
    const edit = savedProvidersEdit(snap)

    const renamed = {
      ...edit,
      items: updateProvider(edit.items, edit.items[2].key, { name: "aider-next" }),
    }
    expect(effectiveDefaultName(renamed)).toBe("aider-next")
    const req = buildSaveRequest(renamed)
    expect(req.default_provider).toBeUndefined()
    expect(req.providers[2].renamed_from).toBe("aider")
  })

  it("sends renamed_from without keeping the deleted baseline entry when deleting B and renaming A to B", () => {
    const snap = makeSnapshot({ default_provider: "provider-b" })
    snap.providers[0].usage.is_default = false
    snap.providers.push(
      {
        name: "provider-a",
        built_in: false,
        settings: { ...CLAUDE_SHIPPED, command: "cmd-a" },
        shipped: null,
        usage: { ...EMPTY_USAGE },
      },
      {
        name: "provider-b",
        built_in: false,
        settings: { ...CLAUDE_SHIPPED, command: "cmd-b" },
        shipped: null,
        usage: {
          is_default: true,
          projects: [{ id: "p2", name: "proj-b" }],
          agents: [{ id: "a2", name: "agent-b", running: false }],
          tabs: [],
        },
      },
    )
    const edit = savedProvidersEdit(snap)
    const claudeKey = edit.items[0].key
    const aKey = edit.items.find((i) => i.name === "provider-a")!.key
    const bKey = edit.items.find((i) => i.name === "provider-b")!.key

    // Delete B picking claude as new default, then rename A to B.
    const deleted = removeProvider(edit, bKey, claudeKey)
    const renamed = {
      ...deleted,
      items: updateProvider(deleted.items, aKey, { name: "provider-b" }),
    }
    expect(changeCount(renamed)).toBe(2)
    const req = buildSaveRequest(renamed)
    const bEntries = req.providers.filter((p) => p.name === "provider-b")
    expect(bEntries).toHaveLength(1)
    expect(bEntries[0].renamed_from).toBe("provider-a")
    expect(bEntries[0].settings.command).toBe("cmd-a")
    expect(req.default_provider).toBe("claude")

    // If A was chosen as the replacement default and then renamed to B, default_provider follows A's new name.
    const deletedToA = removeProvider(edit, bKey, aKey)
    const renamedDefault = {
      ...deletedToA,
      items: updateProvider(deletedToA.items, aKey, { name: "provider-b" }),
    }
    const reqToA = buildSaveRequest(renamedDefault)
    expect(reqToA.providers.find((p) => p.name === "provider-b")?.renamed_from).toBe("provider-a")
    expect(reqToA.default_provider).toBe("provider-b")
  })
})

describe("a cli value dux does not know", () => {
  const unknown = () => {
    const snapshot = makeSnapshot()
    snapshot.providers[2].settings.cli = "gemini"
    return savedProvidersEdit(snapshot)
  }

  it("stays in the draft, is offered beside the known ones, and is not a change", () => {
    const edit = unknown()
    const aider = edit.items[2]
    expect(aider.cli).toBe("gemini")
    expect(cliOptionsFor(aider, KNOWN_CLIS).map((option) => option.value)).toContain("gemini")
    expect(
      cliOptionsFor(edit.items[0], KNOWN_CLIS).map((option) => option.value),
    ).not.toContain("gemini")
    expect(cliLabel("gemini", KNOWN_CLIS)).toBe("gemini (dux does not know it)")
    expect(proseText(unknownCliNote(aider, KNOWN_CLIS)!)).toContain(
      "dux does not know the CLI gemini",
    )
    expect(unknownCliNote(edit.items[0], KNOWN_CLIS)).toBeNull()
    expect(changeCount(edit)).toBe(0)
  })

  it("is not carried into a duplicate, which is a new provider", () => {
    const edit = unknown()
    const copy = duplicateProvider(edit.items, edit.items[2].key)!
    expect(copy.items[3].cli).toBeNull()
    expect(copy.items[3].savedUnknownCli).toBeNull()
  })
})

describe("the CLIs the server lists", () => {
  it("are the choices, and the one that asks to approve the hook names its setting", () => {
    const acme = { name: "acme", display_name: "Acme", hook_needs_approval: true }
    const edit = savedProvidersEdit(makeSnapshot({ clis: [acme] }))
    expect(cliOptionsFor(edit.items[0], edit.baseline.clis).map((option) => option.label)).toEqual(
      ["By the command's name", "Acme"],
    )
    expect(hookAskingCli({ cli: null, command: "/bin/acme" }, edit.baseline.clis)).toEqual(acme)
    expect(approvalHookLabel(true, acme)).toBe("Passed to Acme")
  })
})

describe("providersDraft validation and error sentences", () => {
  it("validates provider names as ASCII letters, digits, hyphens, and underscores, case-sensitive", () => {
    expect(isValidProviderName("claude")).toBe(true)
    expect(isValidProviderName("My_Agent-2")).toBe(true)
    expect(isValidProviderName("")).toBe(false)
    expect(isValidProviderName("my agent")).toBe(false)
    expect(isValidProviderName("my.agent")).toBe(false)
    expect(isValidProviderName("café")).toBe(false)
  })

  it("reports field errors for invalid names, duplicates (case-sensitive), empty command, unclosed quotes, and bad timeout", () => {
    const edit = savedProvidersEdit(makeSnapshot())
    const { items: withNew, key } = addProvider(edit.items)

    // Space in name + empty command
    let items = updateProvider(withNew, key, { name: "my agent" })
    let errors = providerFieldErrors(items.find((i) => i.key === key)!, items)
    expect(proseText(errors.name!)).toBe(
      "my agent has a space in it. A name can use only ASCII letters, digits, - and _.",
    )
    expect(proseText(errors.command!)).toBe("Type the program dux should run for this provider.")

    // Case-sensitive duplicate check: "Aider" is allowed alongside "aider"; "aider" is a duplicate.
    items = updateProvider(withNew, key, { name: "Aider", command: "aider" })
    expect(providerFieldErrors(items.find((i) => i.key === key)!, items)).toEqual({})

    items = updateProvider(withNew, key, { name: "aider", command: "aider" })
    errors = providerFieldErrors(items.find((i) => i.key === key)!, items)
    expect(proseText(errors.name!)).toBe(
      "Another provider is already named aider. Choose a different name.",
    )

    // Unclosed quotes in args and resume_args
    items = updateProvider(withNew, key, {
      name: "tool",
      command: "tool",
      argsText: '--model "unclosed',
      resumeArgsText: "--flag 'unclosed",
    })
    errors = providerFieldErrors(items.find((i) => i.key === key)!, items)
    expect(proseText(errors.args!)).toBe("Close the opening double quote in these arguments.")
    expect(proseText(errors.resumeArgs!)).toBe(
      "Close the opening single quote in these arguments.",
    )

    // Invalid timeout (negative, decimal, partial)
    for (const bad of ["-50", "-", "1.5", "1e"]) {
      items = updateProvider(withNew, key, {
        name: "tool",
        command: "tool",
        resumeWaitTimeoutText: bad,
      })
      errors = providerFieldErrors(items.find((i) => i.key === key)!, items)
      expect(proseText(errors.resumeWaitTimeout!), bad).toBe(
        "Enter 0 or a whole number of milliseconds.",
      )
    }

    // Safe integer upper bound vs overflow (whole number larger than JS safe integer)
    items = updateProvider(withNew, key, {
      name: "tool",
      command: "tool",
      resumeWaitTimeoutText: String(Number.MAX_SAFE_INTEGER),
    })
    expect(providerFieldErrors(items.find((i) => i.key === key)!, items)).toEqual({})

    items = updateProvider(withNew, key, {
      name: "tool",
      command: "tool",
      resumeWaitTimeoutText: "9007199254740992",
    })
    errors = providerFieldErrors(items.find((i) => i.key === key)!, items)
    expect(proseText(errors.resumeWaitTimeout!)).toBe(
      "That wait time is too large. Enter 0 for no limit, or a smaller number of milliseconds.",
    )
  })

  it("hides errors for an untouched newly added provider while selected, but blocks Save and reports once switched away or touched", () => {
    const edit = savedProvidersEdit(makeSnapshot())
    const { items, key } = addProvider(edit.items)
    const untouched = new Set<number>()

    // Save is always blocked.
    expect(firstDraftProblem(items)?.key).toBe(key)
    // Quiet while newly added and selected.
    expect(visibleDraftProblem(items, untouched, key)).toBeNull()
    // Shown once another provider is selected (or on phone list with null).
    expect(visibleDraftProblem(items, untouched, edit.items[0].key)?.key).toBe(key)
    expect(visibleDraftProblem(items, untouched, null)?.key).toBe(key)
    // Shown once touched.
    expect(visibleDraftProblem(items, new Set([key]), key)?.key).toBe(key)
    // Prefers the active row's own problem when its duplicate name collides with an earlier row.
    const dupItems = updateProvider(items, key, { name: "aider", command: "aider" })
    expect(visibleDraftProblem(dupItems, new Set([key]), key)?.key).toBe(key)
    // A new provider that already has typed or duplicated content shows its problem even when untouched (e.g. after Restore or Duplicate).
    const typedInvalid = updateProvider(items, key, { name: "my agent" })
    expect(visibleDraftProblem(typedInvalid, untouched, key)?.key).toBe(key)
    const invalidAider = updateProvider(edit.items, edit.items[2].key, { command: "" })
    const dupInvalid = duplicateProvider(invalidAider, edit.items[2].key)!
    expect(visibleDraftProblem(dupInvalid.items, untouched, dupInvalid.key)?.key).toBe(
      dupInvalid.key,
    )
  })
})

describe("providersDraft filters, search, scroll mapping, and paste example", () => {
  it("filters by All, Built in, and Yours and searches across name, command, args, and install hint", () => {
    const edit = savedProvidersEdit(makeSnapshot())
    expect(edit.items.filter((i) => matchesProviderFilter(i, "all"))).toHaveLength(3)
    expect(edit.items.filter((i) => matchesProviderFilter(i, "built-in"))).toHaveLength(2)
    expect(edit.items.filter((i) => matchesProviderFilter(i, "yours"))).toHaveLength(1)

    expect(matchesProviderSearch(edit.items[2], "aider")).toBe(true)
    expect(matchesProviderSearch(edit.items[2], "auto-commits")).toBe(true)
    expect(matchesProviderSearch(edit.items[2], "restore-chat")).toBe(true)
    expect(matchesProviderSearch(edit.items[2], "pip install")).toBe(true)
    expect(matchesProviderSearch(edit.items[2], "nonexistent")).toBe(false)
  })

  it("maps scroll modes to forward_scroll null, true, false", () => {
    expect(scrollModeOf(null)).toBe("auto")
    expect(scrollModeOf(true)).toBe("forward")
    expect(scrollModeOf(false)).toBe("scrollback")
    expect(forwardScrollOf("auto")).toBeNull()
    expect(forwardScrollOf("forward")).toBe(true)
    expect(forwardScrollOf("scrollback")).toBe(false)
  })

  it("formats live dropped-file examples via fileDrop.pastePayload", () => {
    expect(droppedPathExample("bare")).toBe("/home/you/My Project/it's here.png")
    expect(droppedPathExample("single_quoted")).toBe(
      "'/home/you/My Project/it'\\''s here.png'",
    )
    expect(droppedPathExample("double_quoted")).toBe('"/home/you/My Project/it\'s here.png"')
    expect(droppedPathExample("backslash_escaped")).toBe(
      "/home/you/My\\ Project/it\\'s\\ here.png",
    )
  })

  it("marks a new or duplicated provider as new, so reusing a deleted name does not continue it", () => {
    const snap = makeSnapshot()
    snap.providers.push({
      name: "provider-b",
      built_in: false,
      settings: { ...CLAUDE_SHIPPED, command: "cmd-b" },
      shipped: null,
      usage: { ...EMPTY_USAGE, agents: [{ id: "a2", name: "agent-b", running: false }] },
    })
    const edit = savedProvidersEdit(snap)
    const bKey = edit.items.find((i) => i.name === "provider-b")!.key

    const kept = buildSaveRequest(edit).providers.find((p) => p.name === "provider-b")!
    expect(kept.is_new).toBeUndefined()

    // Delete B, then add a new provider named B.
    const deleted = removeProvider(edit, bKey, null)
    const added = addProvider(deleted.items)
    const withNewB = {
      ...deleted,
      items: updateProvider(added.items, added.key, { name: "provider-b", command: "new-b" }),
    }
    const newB = buildSaveRequest(withNewB).providers.find((p) => p.name === "provider-b")!
    expect(newB.is_new).toBe(true)
    expect(newB.renamed_from).toBeUndefined()

    // Duplicate B, delete B, rename the copy to B.
    const copied = duplicateProvider(edit.items, bKey)!
    const withoutB = removeProvider({ ...edit, items: copied.items }, bKey, null)
    const copyRenamed = {
      ...withoutB,
      items: updateProvider(withoutB.items, copied.key, { name: "provider-b" }),
    }
    const copyB = buildSaveRequest(copyRenamed).providers.find((p) => p.name === "provider-b")!
    expect(copyB.is_new).toBe(true)
    expect(copyB.settings.command).toBe("cmd-b")
  })
})
