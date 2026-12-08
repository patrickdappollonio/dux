import { describe, expect, it } from "vitest"

import {
  discardLeftOutReason,
  discardOutcome,
  discardReport,
  plainDiscardOutcome,
  plainTargetsWords,
  sameProse,
  selectedFileCount,
  type DiscardEntryOutcome,
} from "./discardOutcome"
import { stageActsOn } from "./changedFiles"
import { MAX_NAMED_FILES } from "./fileDrop"
import { chip, proseText, quotedChip } from "./prose"
import type { ChangedFileView } from "./types"

function row(path: string, status: string, extra: Partial<ChangedFileView> = {}) {
  return {
    path,
    status,
    additions: 0,
    deletions: 0,
    binary: false,
    diff_excluded: false,
    ...extra,
  } as ChangedFileView
}

const folder = row("node_modules", "??", { kind: "directory", file_count: 28747 })
const nested = row("vendor/lib", "??", { kind: "nested_repository" })
const untracked = row("notes.md", "??")
const tracked = row("src/main.rs", "M")

describe("discardOutcome", () => {
  it("names a folder with its file count and what it kept", () => {
    expect(proseText(discardOutcome([folder]))).toBe(
      "Deleted the untracked files in node_modules/ (28,747 files); files the repository " +
        "ignores and repositories of their own inside it are kept.",
    )
  })

  it("says a repository of its own went with its history", () => {
    expect(proseText(discardOutcome([nested]))).toBe(
      "Deleted vendor/lib/, a repository of its own, with its history.",
    )
  })

  it("keeps the file wording for files", () => {
    expect(proseText(discardOutcome([untracked]))).toBe(
      "Deleted the untracked file notes.md.",
    )
    expect(proseText(discardOutcome([tracked]))).toBe(
      "Discarded the unstaged changes to src/main.rs. Staged changes, if any, are kept.",
    )
  })

  it("counts files, not rows, for a batch", () => {
    expect(proseText(discardOutcome([folder, untracked, nested]))).toBe(
      "Discarded the changes to 28,748 files, and deleted 1 repository of its own with " +
        "its history. Files the repository ignores and repositories of their own inside " +
        "the folders are kept.",
    )
  })

  it("chips the folder it names", () => {
    const names = discardOutcome([folder]).filter((segment) => typeof segment !== "string")
    expect(names).toEqual([{ name: "node_modules/", quoted: false }])
  })
})

describe("selectedFileCount", () => {
  it("counts the files inside a selected folder", () => {
    expect(
      selectedFileCount(new Set(["node_modules", "notes.md"]), [folder, untracked, tracked]),
    ).toBe(28748)
  })
})

// A toast reports what actually went, which the server counts: a folder that
// shrank while its dialog was open reports the smaller number.
describe("discardOutcome with the server's counts", () => {
  it("reports the files the server deleted for a folder", () => {
    expect(proseText(discardOutcome([folder], { node_modules: 3 }))).toContain(
      "node_modules/ (3 files)",
    )
    expect(
      proseText(discardOutcome([folder, row("a.txt", "??")], { node_modules: 3 })),
    ).toContain("Discarded the changes to 4 files")
  })
})

// A folder holding nothing but repositories is named by what it holds: a
// worktree of this repository is not a repository of its own, and a mix names
// both. Neither a delete nor a stage acts on it.
describe("folders holding only repositories", () => {
  const only = (path: string, nested: number, worktrees: number) =>
    row(path, "??", {
      kind: "directory",
      file_count: 0,
      nested_repositories: nested || undefined,
      linked_worktrees: worktrees || undefined,
    })

  it("words the left-out reason by what the folder holds", () => {
    const cases: [ChangedFileView, string][] = [
      [only("a", 2, 0), "a/ holds only repositories of their own, which a delete keeps"],
      [only("b", 0, 1), "b/ holds only worktrees of this repository, which a delete keeps"],
      [
        only("c", 1, 1),
        "c/ holds only repositories of their own and worktrees of this repository, which a delete keeps",
      ],
    ]
    for (const [file, text] of cases) {
      expect(proseText(discardLeftOutReason(file)!)).toBe(text)
    }
  })

  it("is not offered for a stage", () => {
    expect(stageActsOn(only("a", 2, 0))).toBe(false)
    expect(stageActsOn(only("b", 0, 1))).toBe(false)
    const withFiles = row("n", "??", {
      kind: "directory",
      file_count: 3,
      nested_repositories: 1,
    })
    expect(stageActsOn(withFiles)).toBe(true)
    expect(stageActsOn(nested)).toBe(true)
  })
})

describe("plainDiscardOutcome", () => {
  const lazyDir = row("data", "?", { kind: "directory", fingerprint: "p1" })
  const note = row("notes.md", "?")

  it("chips a single file or folder and uses no git wording", () => {
    const fileMsg = plainDiscardOutcome([note])
    expect(proseText(fileMsg)).toBe("Deleted notes.md from disk.")
    expect(fileMsg.filter((s) => typeof s !== "string")).toEqual([{ name: "notes.md", quoted: false }])

    const dirMsg = plainDiscardOutcome([lazyDir])
    expect(proseText(dirMsg)).toBe("Deleted data/ from disk.")
    expect(dirMsg.filter((s) => typeof s !== "string")).toEqual([{ name: "data/", quoted: false }])
  })

  it("summarizes multi-entry discards by files and folders without git wording", () => {
    expect(plainTargetsWords(2, 0)).toBe("2 files")
    expect(plainTargetsWords(0, 1)).toBe("1 folder")
    expect(plainTargetsWords(1, 1)).toBe("1 file and 1 folder")
    expect(proseText(plainDiscardOutcome([note, lazyDir]))).toBe(
      "Deleted 1 file and 1 folder from disk.",
    )
    expect(discardLeftOutReason(lazyDir)).toBeNull()
  })
})

describe("sameProse", () => {
  it("compares prose segment for segment, not by plain text alone", () => {
    expect(sameProse(["Unstage ", chip("a.ts"), "."], ["Unstage ", chip("a.ts"), "."])).toBe(true)
    expect(sameProse(["Unstage ", "a.ts."], ["Unstage a.ts."])).toBe(true)
    expect(sameProse(["Unstage ", chip("a.ts"), "."], ["Unstage a.ts."])).toBe(false)
    expect(sameProse(["Unstage ", quotedChip("a.ts"), "."], ["Unstage ", chip("a.ts"), "."])).toBe(
      false,
    )
  })
})

describe("discardReport", () => {
  const file = (path: string) => row(path, "M")

  it("deduplicates refused reasons segment for segment and caps named files at MAX_NAMED_FILES", () => {
    const chippedReason = ["Cannot discard ", chip("foo"), " right now."] as const
    const plainReason = ["Cannot discard foo right now."] as const
    const entries: DiscardEntryOutcome[] = [
      ...Array.from({ length: MAX_NAMED_FILES + 2 }, (_, i) => ({
        kind: "refused" as const,
        path: `f${i + 1}.ts`,
        row: file(`f${i + 1}.ts`),
        reason: chippedReason,
        retryable: false,
      })),
      {
        kind: "refused",
        path: "plain.ts",
        row: file("plain.ts"),
        reason: plainReason,
        retryable: false,
      },
    ]
    const report = discardReport(entries, { plainFolder: false })
    expect(report.close).toBe(false)
    expect(report.tone).toBe("error")
    expect(report.untickPaths).toEqual([])
    expect(proseText(report.message)).toBe(
      `${MAX_NAMED_FILES + 3} files could not be discarded. f1.ts, f2.ts, f3.ts, f4.ts, f5.ts and 2 more: Cannot discard foo right now. plain.ts: Cannot discard foo right now.`,
    )
    expect(report.message).toContainEqual(chip("foo"))
    expect(report.message).toContainEqual(chip("f1.ts"))
    expect(report.message).toContainEqual(chip("plain.ts"))
  })

  it("orders all five groups canonically and uses the same group sentences in notice and confirmation", () => {
    const entries: DiscardEntryOutcome[] = [
      { kind: "unsent", path: "e.ts", row: file("e.ts"), reason: ["Driven by ", chip("Firefox"), "."] },
      { kind: "unknown", path: "d.ts", row: file("d.ts"), reason: ["No answer."] },
      { kind: "gone", path: "c.ts", row: file("c.ts"), target: "file", reason: ["Gone."] },
      { kind: "refused", path: "b.ts", row: file("b.ts"), reason: ["Unstage ", chip("b.ts"), "."], retryable: false },
      { kind: "discarded", path: "a.ts", row: file("a.ts") },
    ]
    const notice = discardReport(entries, { plainFolder: false })
    expect(notice.close).toBe(true)
    expect(notice.tone).toBe("warning")
    expect(notice.untickPaths).toEqual(["a.ts", "c.ts"])
    expect(proseText(notice.message)).toBe(
      "Discarded the unstaged changes to a.ts. Staged changes, if any, are kept. " +
        "1 file could not be discarded. b.ts: Unstage b.ts. " +
        "1 file was no longer there: c.ts. " +
        "dux did not answer for 1 file (d.ts), so it is not known whether it was discarded. Look before trying again. " +
        "1 file was not sent (e.ts): Driven by Firefox.",
    )

    const confirmOnly = discardReport(
      entries.filter((entry) => entry.kind !== "discarded" && entry.kind !== "gone"),
      { plainFolder: false },
    )
    expect(confirmOnly.close).toBe(false)
    expect(confirmOnly.tone).toBe("warning")
    expect(confirmOnly.untickPaths).toEqual([])
    expect(proseText(confirmOnly.message)).toBe(
      "1 file could not be discarded. b.ts: Unstage b.ts. " +
        "dux did not answer for 1 file (d.ts), so it is not known whether it was discarded. Look before trying again. " +
        "1 file was not sent (e.ts): Driven by Firefox.",
    )
  })
})
