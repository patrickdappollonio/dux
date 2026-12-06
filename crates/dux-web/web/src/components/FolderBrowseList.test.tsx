// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest"
import { cleanup, render, screen } from "@testing-library/react"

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
})
