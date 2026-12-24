// @vitest-environment jsdom
import { readFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"

import { describe, expect, it, vi } from "vitest"
import { render } from "@testing-library/react"

import {
  branchWarningProse,
  HEURISTIC_BRANCH_NOTE_PROSE,
  worktreeBaseNoteProse,
} from "./addProjectWarning"
import { attachedEntryProse, attachedLeadProse } from "./attached"
import { branchCheckboxLabel } from "./branchWarning"
import { changeBaseBranchProse } from "./changeBaseBranch"
import { checkoutDefaultBranchProse } from "./checkoutDefaultBranch"
import {
  type BranchOrigin,
  type UncommittedAnswer,
  type UnpushedAnswer,
  branchesCheckFailedProse,
  branchesCheckedProse,
  currentBranchCheckFailedProse,
  branchesCheckingProse,
  currentBranchLabelProse,
  currentBranchWarningProse,
  folderBoxLabelProse,
  folderKeptForAgentProse,
  folderFilesProse,
  otherBranchesLabelProse,
  otherBranchesWarningProse,
  personsWorktreeStaysProse,
  protectedBranchesProse,
  branchLossProse,
  unpushedCountFailureProse,
  worktreeFilesCheckingProse,
  worktreeFilesProse,
} from "./deleteAgent"
import { detachConfirmProse } from "./detachAgent"
import {
  plainDiscardBody,
  plainDiscardDone,
  plainDiscardRefusal,
  plainDiscardTitle,
  type PlainDiscardTarget,
} from "./discardOutcome"
import {
  leftoverBranchFateProse,
  leftoverDeleteBodyProse,
  leftoverDeleteTitle,
  leftoverKeptBranchProse,
} from "./leftoverFolder"
import {
  deleteProjectAskingGitProse,
  deleteProjectDescriptionProse,
  deleteProjectPlanFailedProse,
  deleteProjectStillAskingProse,
  projectLostCommitsProse,
  removeProjectProse,
} from "./projectConfirm"
import {
  chip,
  type Prose,
  type ProseSegment,
  proseText,
  quotedChip,
  renderProse,
  endProse,
  joinProse,
  prose,
  wireProse,
  addExistingOfferProse,
  attachBodyProse,
  cloneOfferIncompleteProse,
  cloneOfferProse,
  closeTerminalProse,
  closingCardProse,
  forceStopTabProse,
  forceStopTabWarningProse,
  forceStopTerminalProse,
  forceStopTerminalWarningProse,
  rowClosingTabsProse,
  heldBackFromTabProse,
  heldBackNothingRunningProse,
  heldBackPassOneOnProse,
  closeTabConversationProse,
  copyUncommittedLabelProse,
  externalWorktreeNoteProse,
  terminalRunningProse,
  unknownMakerRemovalProse,
  type WorktreeDirt,
  worktreeUnavailableCaptionProse,
} from "./prose"
import {
  recreateConfirmProse,
  recreateRestartCheckboxProse,
} from "./recreateWorkingCopy"
import { renameBranchNoteProse } from "./renameAgent"
import { blockedProse, endingSentence } from "./tabVerdict"
import type { UndeletableBranchView, WorktreeUnavailableView } from "./types"

describe("a name's bidi controls", () => {
  it("are dropped by both chip builders", () => {
    expect(chip("a\u202Eb\u2066c\u2069")).toEqual({ name: "abc", quoted: false })
    expect(quotedChip("\u200Fx\u061C")).toEqual({ name: "x", quoted: true })
  })

  it("never reach the recreate confirm's text", () => {
    const text = proseText(
      recreateConfirmProse("~/wt", "feat\u202Etxt.exe", "main", true, {
        follows: ["claude"],
        restartable: [],
        left_running: [],
      }),
    )
    expect(text).toContain('"feattxt.exe"')
    expect(text).not.toMatch(/[\u202A-\u202E\u2066-\u2069\u200E\u200F\u061C]/)
  })
})

describe("a sentence built from prose and names", () => {
  it("renders every name as the shared chip and the rest as text", () => {
    const { container } = render(
      <p>{renderProse(["Delete ", chip("feat/x"), " from ", quotedChip("~/repo"), "?"])}</p>,
    )
    const codes = [...container.querySelectorAll("code")].map((c) => c.textContent)
    expect(codes).toEqual(["feat/x", "~/repo"])
    expect(container.querySelector("code")?.dataset.slot).toBe("inline-code")
    // No quotes on the web: the chip is the delimiter.
    expect(container.textContent).toBe("Delete feat/x from ~/repo?")
  })

  it("spells the plain-text form with quotes only where the name was quoted", () => {
    expect(
      proseText(["on branch ", chip("dev"), ", from ", quotedChip("main"), "."]),
    ).toBe('on branch dev, from "main".')
  })

  it("lets a name wrap after each slash, and only there, when asked to", () => {
    const sentence = ["The folder ", chip("/home/u/projects/repo"), " is not empty."]
    const { container } = render(<p>{renderProse(sentence, { breakAfterSlash: true })}</p>)
    expect(container.querySelector("code")?.innerHTML).toBe("/<wbr>home/<wbr>u/<wbr>projects/<wbr>repo")
    expect(container.textContent).toBe("The folder /home/u/projects/repo is not empty.")
    const plain = render(<p>{renderProse(sentence)}</p>)
    expect(plain.container.querySelector("code")?.innerHTML).toBe("/home/u/projects/repo")
  })

  it("renders an empty name as an empty chip rather than dropping it", () => {
    const { container } = render(<p>{renderProse(["a ", chip(""), " b"])}</p>)
    expect(container.querySelectorAll("code")).toHaveLength(1)
  })
})

describe("the sentences both surfaces print", () => {
  // The other half of the pin in dux-core's `prose.rs`: both read this same
  // file, so a sentence passes only when the terminal UI and the web say the
  // same words and mark the same names. Adjacent strings are merged first, so
  // either side may split its constant words however it likes.
  const fixture = JSON.parse(
    readFileSync(
      join(
        dirname(fileURLToPath(import.meta.url)),
        "../../../../dux-core/tests/fixtures/prose_cross_language.json",
      ),
      "utf8",
    ),
  ) as {
    cases: {
      what: string
      sentence: string
      args: Record<string, unknown>
      segments: Prose
      loses_commits?: boolean
    }[]
  }

  // The browser spells an apostrophe typographically where the fixture holds the
  // terminal UI's straight one; nothing else may differ.
  function foldApostrophes(prose: Prose): Prose {
    return prose.map((segment) =>
      typeof segment === "string" ? segment.replaceAll("\u2019", "'") : segment,
    )
  }

  function merged(prose: Prose): Prose {
    const out: ProseSegment[] = []
    for (const segment of prose) {
      const last = out[out.length - 1]
      if (typeof segment === "string" && typeof last === "string") {
        out[out.length - 1] = last + segment
      } else {
        out.push(segment)
      }
    }
    return out
  }

  function plainDiscardTarget(args: Record<string, unknown>): PlainDiscardTarget {
    if (typeof args.name === "string") return { kind: "one", name: args.name }
    return {
      kind: "many",
      files: args.files as number,
      folders: args.folders as number,
    }
  }

  function build(sentence: string, args: Record<string, unknown>): Prose {
    switch (sentence) {
      case "detach_confirm":
        return detachConfirmProse(
          args.label as string,
          args.grace_seconds as number,
          args.live_tabs as number,
        )
      case "recreate_confirm":
        return recreateConfirmProse(
          args.worktree_label as string,
          args.branch_name as string,
          args.source_branch as string,
          args.conversation_resumes as boolean,
          {
            follows: [],
            restartable: [],
            left_running: [],
            ...(args.running as Record<string, string[]>),
          },
        )
      case "recreate_restart_checkbox":
        return recreateRestartCheckboxProse(args.restartable as string[])
      case "checkout_default_branch_confirm":
        return checkoutDefaultBranchProse(
          args.project_name as string,
          args.stored_base as string | null,
        )
      case "change_base_branch_confirm":
        return changeBaseBranchProse(
          args.project_name as string,
          args.from as string | null,
          args.to as string,
        )
      case "add_project_branch_warning":
        return branchWarningProse(
          args.current_branch as string,
          args.default_branch as string | null,
        )
      case "add_project_worktree_base":
        return worktreeBaseNoteProse(args.branch as string)
      case "add_project_heuristic_note":
        return HEURISTIC_BRANCH_NOTE_PROSE
      case "delete_project_description": {
        const worktrees = args.worktrees as Record<string, string[] | undefined> | null
        return deleteProjectDescriptionProse(
          (args.project_name as string | null) ?? undefined,
          args.agent_count as number,
          worktrees === null
            ? null
            : {
                removed: worktrees.removed ?? [],
                holding: worktrees.holding ?? [],
                persons: worktrees.persons ?? [],
                holding_others: worktrees.holding_others ?? [],
              },
        )
      }
      case "delete_project_asking_git":
        return deleteProjectAskingGitProse()
      case "delete_project_still_asking":
        return deleteProjectStillAskingProse()
      case "delete_project_plan_failed":
        return deleteProjectPlanFailedProse()
      case "delete_project_lost_commits":
        return projectLostCommitsProse(args.agent as string, args.lost as UnpushedAnswer) ?? []
      case "unknown_maker_removal":
        return unknownMakerRemovalProse(
          args.path as string,
          args.branch as string | null,
          args.dirty as WorktreeDirt,
        )
      case "worktree_unavailable_caption":
        return worktreeUnavailableCaptionProse(args as unknown as WorktreeUnavailableView)
      case "persons_worktree_stays":
        return personsWorktreeStaysProse(args.worktree as string, args.branch as string)
      case "remove_project_confirm":
        return removeProjectProse(
          (args.project_name as string | null) ?? undefined,
          args.agent_count as number,
        )
      case "rename_branch_note":
        return renameBranchNoteProse(
          args.branch as string,
          args.open_pr as number | null,
          args.pushed as boolean,
        )
      case "unpushed_count_failure":
        return unpushedCountFailureProse(
          args.branches as string[],
          args.reason as string,
        )
      case "delete_current_branch_label":
        return currentBranchLabelProse(args.branch as string)
      case "delete_other_branches_label":
        return otherBranchesLabelProse(args.branches as string[])
      case "delete_current_branch_warning":
        return currentBranchWarningProse(args.origin as BranchOrigin) ?? []
      case "delete_other_branches_warning":
        return otherBranchesWarningProse(
          args.others as { name: string; origin: BranchOrigin }[],
          args.ticked as boolean,
        )
      case "delete_branch_loss":
        return (
          branchLossProse(
            args.branches as string[],
            args.lost as
              | { count: number; has_remote_refs: boolean }
              | { failed: string },
          ) ?? []
        )
      case "delete_branches_checking":
        return branchesCheckingProse()
      case "delete_worktree_files_checking":
        return worktreeFilesCheckingProse(args.agent as string)
      case "delete_folder_label":
        return folderBoxLabelProse(args.folder as string)
      case "delete_folder_kept_for_agent":
        return folderKeptForAgentProse(args.folder as string, args.agent as string)
      case "delete_folder_files":
        return (
          folderFilesProse(
            args.files as import("./sessionsApi").FolderFilesReply["files"],
          ) ?? []
        )
      case "delete_worktree_files":
        return (
          worktreeFilesProse(
            args.agent as string,
            args.files as UncommittedAnswer,
          ) ?? []
        )
      case "delete_branches_checked": {
        const answer = branchesCheckedProse(
          args.current as string | null,
          args.current_lost as UnpushedAnswer,
          args.others as string[],
          args.others_lost as UnpushedAnswer,
          args.both_lost as UnpushedAnswer,
        )
        return "ok" in answer ? (answer.ok?.prose ?? []) : answer.failed
      }
      case "delete_branches_check_failed":
        return branchesCheckFailedProse(args.reason as string)
      case "delete_current_branch_check_failed":
        return currentBranchCheckFailedProse(
          args.branch as string,
          args.reason as string,
        )
      case "delete_protected_branches":
        return protectedBranchesProse(args.branches as string[])
      case "held_back_nothing_running":
        return heldBackNothingRunningProse()
      case "held_back_from_tab":
        return heldBackFromTabProse(args.tab as string, args.held as string[])
      case "held_back_pass_one_on":
        return heldBackPassOneOnProse()
      case "copy_uncommitted_label":
        return copyUncommittedLabelProse(args.files as number | null)
      case "close_tab_conversation":
        return closeTabConversationProse(args.command_shown as boolean)
      case "close_terminal_confirm":
        return closeTerminalProse(args.label as string, args.tabs as number)
      case "terminal_running_confirm":
        return terminalRunningProse(args.command as string, args.tab as string | null)
      case "attached_lead":
        return attachedLeadProse()
      case "attached_entry":
        return attachedEntryProse({
          device: args.device as string | null,
          surface: args.surface as "browser" | "terminal_ui",
          address: args.address as string | null,
          verified: args.verified as boolean,
          driving: args.driving as boolean,
          targetKind: args.target_kind as "tab" | "terminal",
          targetLabel: args.target_label as string,
          agentLabel: args.agent_label as string | null,
        })
      case "pr_clone_offer":
        return cloneOfferProse(args.repository as string, args.number as string)
      case "pr_clone_offer_incomplete":
        return cloneOfferIncompleteProse(
          args.repository as string,
          args.number as string,
          args.summary as string,
        )
      case "pr_add_existing_offer":
        return addExistingOfferProse(
          args.folder as string,
          args.repository as string,
          args.number as string,
        )
      case "leftover_delete_body":
        return leftoverDeleteBodyProse(
          args.path as string,
          args.folder_present as boolean,
          args.left_by_agent as boolean,
        )
      case "leftover_branch_checkbox_label":
        return branchCheckboxLabel(args.branches as string[])
      case "leftover_branch_fate":
        return leftoverBranchFateProse(
          args.branches as string[],
          args.delete as boolean,
          args.folder_present as boolean,
        )
      case "leftover_delete_title":
        return [
          leftoverDeleteTitle(
            args.folder_present as boolean,
            args.branch_count as number,
          ),
        ]
      case "leftover_kept_branch":
        return leftoverKeptBranchProse({
          name: args.name as string,
          why: args.why as UndeletableBranchView["why"],
          path: args.path as string | undefined,
          reason: args.reason as string | undefined,
        })
      case "plain_discard_title":
        return plainDiscardTitle(plainDiscardTarget(args))
      case "plain_discard_body":
        return plainDiscardBody(plainDiscardTarget(args))
      case "plain_discard_done":
        return plainDiscardDone(plainDiscardTarget(args))
      case "plain_discard_refusal":
        return plainDiscardRefusal()
      case "external_worktree_note":
        return externalWorktreeNoteProse(
          args.path as string,
          args.branch as string,
          args.startup_command as string | null,
        )
      case "use_existing_branch_body":
        return attachBodyProse(
          args.branch as string,
          args.location as "remote" | "local",
        )
      case "tab_blocked":
        return foldApostrophes(
          blockedProse({
            reason: args.reason as "folder_has_another" | "open_in_another_tab",
            session_id: "session",
            tab_id: "tab",
            agent_label: args.agent_label as string,
          }),
        )
      case "tab_ending":
        return foldApostrophes([
          endingSentence(
            {
              ending: args.ending as string,
              status: args.status as number | undefined,
              error: args.error as string | undefined,
              wording: args.wording as "gone" | "open_elsewhere" | "did_not_open" | undefined,
              ended_at: 0,
              excerpt: [],
            },
            args.seconds_ago as number,
          ),
        ])
      default:
        throw new Error(`the fixture names a sentence this test cannot build: ${sentence}`)
    }
  }

  it("has not lost its cases", () => {
    expect(fixture.cases.length).toBeGreaterThanOrEqual(10)
  })

  it.each(fixture.cases.map((c) => [c.what, c] as const))(
    "agrees with the terminal UI about %s",
    (_what, c) => {
      expect(merged(build(c.sentence, c.args))).toEqual(merged(c.segments))
    },
  )

  // Whether the answer warns is read off the answer, never off its words, and
  // the terminal UI reads the same fact.
  it.each(
    fixture.cases
      .filter((c) => c.loses_commits !== undefined)
      .map((c) => [c.what, c] as const),
  )("agrees with the terminal UI about whether %s loses commits", (_what, c) => {
    const answer = branchesCheckedProse(
      c.args.current as string | null,
      c.args.current_lost as UnpushedAnswer,
      c.args.others as string[],
      c.args.others_lost as UnpushedAnswer,
      c.args.both_lost as UnpushedAnswer,
    )
    expect("ok" in answer ? answer.ok?.losesCommits : undefined).toBe(
      c.loses_commits,
    )
  })
})

describe("building a sentence in the browser", () => {
  it("turns a template's names into chips and everything else into words", () => {
    const built = prose`Saved ${chip("a b.txt")} to ${chip("~/up")} (${3} files).`
    expect(built).toEqual([
      "Saved ",
      chip("a b.txt"),
      " to ",
      chip("~/up"),
      " (3 files).",
    ])
  })

  it("splices a sentence built elsewhere, merging the words at the seams", () => {
    const inner = prose`${chip("x")} and more`
    expect(prose`Got ${inner}.`).toEqual(["Got ", chip("x"), " and more."])
  })

  it("joins sentences with a separator", () => {
    expect(joinProse([[chip("a")], [chip("b")], ["c"]], ", ")).toEqual([
      chip("a"),
      ", ",
      chip("b"),
      ", c",
    ])
    expect(joinProse([], ", ")).toEqual([])
  })

  it("ends a sentence with exactly one terminator, whatever it ends in", () => {
    expect(proseText(endProse(prose`Could not save ${chip("f")}`))).toBe(
      "Could not save f.",
    )
    expect(proseText(endProse(prose`Done.  `))).toBe("Done.")
    expect(proseText(endProse(prose`Ask ${chip("why?")}`))).toBe("Ask why?")
    expect(endProse([])).toEqual([])
  })
})

describe("a status sentence read off the wire", () => {
  const message = 'Checked out "main" in /src/app.'
  const segments = [
    "Checked out ",
    { name: "main", quoted: true },
    " in ",
    { name: "/src/app", quoted: false },
    ".",
  ]

  it("takes the parts when they spell the message exactly", () => {
    expect(wireProse(message, segments)).toEqual(segments)
  })

  it("keeps the plain message when the server sent no parts", () => {
    expect(wireProse(message, undefined)).toBe(message)
    expect(wireProse(message, null)).toBe(message)
  })

  it("keeps the plain message when the parts are malformed", () => {
    expect(wireProse(message, "Checked out")).toBe(message)
    expect(wireProse(message, [{ name: 3, quoted: true }])).toBe(message)
    expect(wireProse(message, [{ name: "main" }])).toBe(message)
    expect(wireProse(message, [7])).toBe(message)
  })

  // A chip is drawn as one unit inside dux's own words; an override inside a
  // name (a branch from somebody else's pull request) would reorder them. An
  // older server may still send one, so the wire path strips it too, from the
  // parts and the plain fallback alike.
  it("strips bidi controls from a name that arrives off the wire", () => {
    const crafted = "feat\u202Etxt.exe"
    const got = wireProse(`Deleted "${crafted}".`, [
      "Deleted ",
      { name: crafted, quoted: true },
      ".",
    ])
    expect(got).toEqual(["Deleted ", { name: "feattxt.exe", quoted: true }, "."])
    expect(wireProse(`Deleted "${crafted}".`, undefined)).toBe('Deleted "feattxt.exe".')
  })

  it("keeps the plain message when the parts spell a different sentence", () => {
    // The message is the terminal UI's words; parts that disagree with it must
    // never put different words on the web.
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {})
    try {
      expect(
        wireProse(message, ["Checked out ", { name: "dev", quoted: true }, " in /src/app."]),
      ).toBe(message)
      // The fallback hides a producer upstream that is wrong; the console is
      // where a developer can still find it.
      expect(warn).toHaveBeenCalledTimes(1)
    } finally {
      warn.mockRestore()
    }
  })
})

describe("the sentences that offer a pull request's repository", () => {
  it("offers the clone, naming the repository and the number", () => {
    expect(cloneOfferProse("github.com/acme/widget", "3")).toEqual([
      { name: "github.com/acme/widget", quoted: false },
      " isn't a dux project yet. dux will clone it, add it as a project, and create the agent from pull request ",
      { name: "#3", quoted: false },
      ".",
    ])
  })

  it("says when some projects could not be checked", () => {
    expect(
      cloneOfferIncompleteProse(
        "github.com/acme/widget",
        "3",
        "1 has an address dux could not read",
      ),
    ).toEqual([
      "dux could not find a checked project for ",
      { name: "github.com/acme/widget", quoted: false },
      ". dux could not check every project (1 has an address dux could not read), so one of them may already be a checkout of it. dux will clone it, add it as a project, and create the agent from pull request ",
      { name: "#3", quoted: false },
      ".",
    ])
  })

  it("offers to add a folder that already holds a checkout", () => {
    expect(
      addExistingOfferProse("/home/ada/src/widget", "github.com/acme/widget", "3"),
    ).toEqual([
      { name: "/home/ada/src/widget", quoted: false },
      " is already a checkout of ",
      { name: "github.com/acme/widget", quoted: false },
      ". dux will add it as a project and create the agent from pull request ",
      { name: "#3", quoted: false },
      ".",
    ])
  })
})

// Word for word what the terminal UI says about a closing terminal or tab
// today (crates/dux-tui/src/app/closing.rs and render.rs), until both read
// one shared fixture.
describe("the sentences about a closing terminal or tab", () => {
  it("says on the card what it waits for", () => {
    expect(proseText(closingCardProse({ kind: "terminal", label: "Terminal 2" }))).toBe(
      "Terminal Terminal 2 is closing: dux is waiting for its shell to exit.",
    )
    expect(proseText(closingCardProse({ kind: "tab", label: "Claude 2" }))).toBe(
      "The Claude 2 tab is closing: dux is waiting for its program to exit.",
    )
  })

  it("asks to force-stop a terminal, and the other tabs of its row", () => {
    expect(proseText(forceStopTerminalProse("Terminal 1", 1))).toBe("Force-stop terminal Terminal 1?")
    expect(proseText(forceStopTerminalProse("Terminal 1", 2))).toBe(
      "Force-stop terminal Terminal 1 and its other tab?",
    )
    expect(proseText(forceStopTerminalProse("Terminal 1", 4))).toBe(
      "Force-stop terminal Terminal 1 and its other 3 tabs?",
    )
    expect(proseText(forceStopTerminalWarningProse())).toBe(
      "It is already closing. dux stops it now instead of waiting for it to exit, and anything still running in it is gone.",
    )
  })

  it("asks to force-stop a tab", () => {
    expect(proseText(forceStopTabProse("Claude 2", "login-flow"))).toBe(
      "Force-stop the Claude 2 tab on login-flow?",
    )
    expect(proseText(forceStopTabWarningProse())).toBe(
      "It is already closing. dux stops its program now instead of waiting for it to exit.",
    )
  })

  it("counts a row's tabs already closing when the whole row closes", () => {
    expect(proseText(rowClosingTabsProse(1))).toBe(
      "One of them is already closing; closing the row force-stops it.",
    )
    expect(proseText(rowClosingTabsProse(3))).toBe(
      "3 of them are already closing; closing the row force-stops them.",
    )
  })
})
