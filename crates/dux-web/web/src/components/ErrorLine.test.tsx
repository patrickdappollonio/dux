// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react"
import { CircleAlert } from "lucide-react"
import { afterEach, describe, expect, it } from "vitest"

import { ErrorLine } from "@/components/ErrorLine"
import { Notice } from "@/components/Notice"

afterEach(cleanup)

describe("ErrorLine", () => {
  it("is an alert by default and no live region when silent", () => {
    const { rerender } = render(<ErrorLine>It failed.</ErrorLine>)
    expect(screen.getByRole("alert").textContent).toBe("It failed.")
    rerender(
      <ErrorLine announce="silent" id="name-error">
        Not a valid name.
      </ErrorLine>,
    )
    expect(screen.queryByRole("alert")).toBeNull()
    expect(screen.queryByRole("status")).toBeNull()
    expect(document.getElementById("name-error")?.textContent).toBe("Not a valid name.")
  })

  it("is read with its field: aria-describedby resolves to the silent line", () => {
    render(
      <>
        <input aria-label="Name" aria-invalid aria-describedby="name-error" />
        <ErrorLine announce="silent" id="name-error">
          Not a valid name.
        </ErrorLine>
      </>,
    )
    const input = screen.getByLabelText("Name")
    expect(input.getAttribute("aria-invalid")).toBe("true")
    const described = document.getElementById(input.getAttribute("aria-describedby") ?? "")
    expect(described?.textContent).toBe("Not a valid name.")
  })

  it("keeps a parser's lines in the log shape, and takes a named size", () => {
    render(
      <>
        <ErrorLine shape="log" size="xs" data-testid="log">
          {"line 1\nline 2"}
        </ErrorLine>
        <ErrorLine size="xs" data-testid="small">
          Small.
        </ErrorLine>
      </>,
    )
    const log = screen.getByTestId("log")
    expect(log.className).toContain("font-mono")
    expect(log.className).toContain("whitespace-pre-wrap")
    expect(log.className).toContain("overflow-y-auto")
    expect(log.className).toContain("text-xs")
    expect(screen.getByTestId("small").className).toContain("text-xs")
  })

  it("draws a block with a hidden icon before its words, announced as the sentence is", () => {
    const { rerender } = render(<ErrorLine shape="block">It was refused.</ErrorLine>)
    const alert = screen.getByRole("alert")
    expect(alert.textContent).toBe("It was refused.")
    const icon = alert.querySelector("svg")
    expect(icon?.getAttribute("aria-hidden")).toBe("true")
    expect(icon?.compareDocumentPosition(screen.getByText("It was refused.")) ?? 0).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    )
    rerender(
      <ErrorLine shape="block" announce="silent" id="refusal">
        It was refused.
      </ErrorLine>,
    )
    expect(screen.queryByRole("alert")).toBeNull()
    expect(document.getElementById("refusal")?.textContent).toBe("It was refused.")
    expect(document.getElementById("refusal")?.hasAttribute("role")).toBe(false)
  })

  it("draws the block as the app's danger box, with its alert icon", () => {
    render(
      <>
        <ErrorLine shape="block" data-testid="block">
          It was refused.
        </ErrorLine>
        <Notice shape="box" tone="danger" icon={CircleAlert} data-testid="danger">
          It was refused.
        </Notice>
      </>,
    )
    const block = screen.getByTestId("block")
    const danger = screen.getByTestId("danger")
    expect(block.className).toBe(danger.className)
    expect(block.querySelector("svg")?.outerHTML).toBe(danger.querySelector("svg")?.outerHTML)
  })

  it("renders nothing, and so announces nothing, without words", () => {
    for (const empty of [null, undefined, false, "", [], [null, false, ""]]) {
      for (const announce of ["alert", "silent"] as const) {
        for (const shape of ["sentence", "block"] as const) {
          const { container, unmount } = render(
            <ErrorLine announce={announce} shape={shape}>
              {empty}
            </ErrorLine>,
          )
          expect(container.innerHTML).toBe("")
          unmount()
        }
      }
    }
  })

  it("shows a plain string exactly as it arrives, backticks included, in both shapes", () => {
    const { rerender } = render(<ErrorLine>refusing to rename: a`b`c.txt exists</ErrorLine>)
    expect(screen.getByRole("alert").textContent).toBe("refusing to rename: a`b`c.txt exists")
    expect(screen.getByRole("alert").querySelector("code")).toBeNull()
    rerender(<ErrorLine shape="log">missing field `name`</ErrorLine>)
    expect(screen.getByRole("alert").textContent).toBe("missing field `name`")
  })
})
