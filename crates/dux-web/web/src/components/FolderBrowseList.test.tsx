// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest"
import { cleanup, render, screen, within } from "@testing-library/react"
import { readFileSync } from "node:fs"
import { resolve } from "node:path"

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
})

/** The selector of the app-wide rule in index.css that gives the pointer. */
function pointerRuleSelector(): string {
  const css = readFileSync(resolve(process.cwd(), "src/index.css"), "utf8")
  const rule = /^(:is\(button[^{]*)\{\s*cursor:\s*pointer;\s*\}/m.exec(css)
  expect(rule, "index.css gives buttons the pointer").not.toBeNull()
  return rule![1].trim()
}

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
