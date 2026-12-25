// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest"
import { cleanup, render, screen, within } from "@testing-library/react"
import { computeAccessibleName } from "dom-accessibility-api"

import { pointerRuleSelector } from "@/test/pointerRule"
import { FolderBrowseList } from "./FolderBrowseList"

afterEach(cleanup)

describe("FolderBrowseList", () => {
  // The dialogs that hold the list make its rows unavailable with a disabled
  // fieldset around it while dux has their request.
  it("draws every row as unavailable when it cannot be pressed: dimmed, the not-allowed cursor and no hover highlight", () => {
    render(
      <fieldset disabled>
        <FolderBrowseList
          path="/home/u/code"
          entries={[
            { path: "/home/u", label: "..", is_parent: true, is_git_repo: false },
            { path: "/home/u/code/site", label: "site", is_parent: false, is_git_repo: true },
            { path: "/home/u/code/notes", label: "notes", is_parent: false, is_git_repo: false },
          ]}
          loading={false}
          commitLabel="Use this folder"
          committed={false}
          onCommit={() => {}}
          onOpen={() => {}}
        />
      </fieldset>,
    )
    const rows = screen.getAllByRole("button")
    expect(rows).toHaveLength(4)
    for (const row of rows) {
      expect(row.matches(":disabled")).toBe(true)
      const classes = row.className.split(" ")
      expect(classes).toEqual(
        expect.arrayContaining(["disabled:opacity-50", "disabled:cursor-not-allowed"]),
      )
      expect(classes.filter((c) => c.startsWith("hover:"))).toEqual([])
    }
  })

  // The app-wide pointer rule is unlayered and outranks every utility, so a
  // row it claims shows the pointer whatever its own classes ask for.
  it("leaves a disabled row's cursor to its own classes, and gives an enabled one the pointer", () => {
    const claims = pointerRuleSelector()
    render(
      <>
        <fieldset disabled data-testid="off">
          <FolderBrowseList {...listProps} />
        </fieldset>
        <div data-testid="on">
          <FolderBrowseList {...listProps} />
        </div>
      </>,
    )
    const off = within(screen.getByTestId("off")).getAllByRole("button")
    const on = within(screen.getByTestId("on")).getAllByRole("button")
    for (const row of off) expect(row.matches(claims)).toBe(false)
    for (const row of on) expect(row.matches(claims)).toBe(true)
  })

  // A screen reader hears the folder's name, then that it is a repository, and
  // "Up to" then the folder, each as separate words.
  it("names a folder button and the up button as separate words", () => {
    render(
      <FolderBrowseList
        {...listProps}
        path="/home/u/repos/np-a"
        entries={[
          { path: "/home/u/repos", label: "..", is_parent: true, is_git_repo: false },
          { path: "/home/u/repos/np-a/np-a", label: "np-a", is_parent: false, is_git_repo: true },
          { path: "/home/u/repos/np-a/notes", label: "notes", is_parent: false, is_git_repo: false },
        ]}
      />,
    )
    const names = screen.getAllByRole("button").map((button) => computeAccessibleName(button))
    expect(names).toEqual(["Use this folder np-a", "Up to repos", "np-a, git repository", "notes"])
  })
})

const listProps = {
  path: "/home/u/code",
  entries: [
    { path: "/home/u", label: "..", is_parent: true, is_git_repo: false },
    { path: "/home/u/code/site", label: "site", is_parent: false, is_git_repo: true },
  ],
  loading: false,
  commitLabel: "Use this folder",
  committed: false,
  onCommit: () => {},
  onOpen: () => {},
}
