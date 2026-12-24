// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, render, screen } from "@testing-library/react"

import { EditorContentPane } from "./EditorBody"
import type { TabBuffer } from "@/lib/editorBuffers"
import type { EditorTab } from "@/lib/editorTabs"
import { agentRoot } from "@/lib/editorRoot"

vi.mock("./CodeEditor", () => ({
  default: ({ path }: { path: string }) => {
    if (path === "broken.ts") throw new Error("boom")
    return <div>editing {path}</div>
  },
}))

afterEach(cleanup)

const tab = (path: string): EditorTab => ({ id: "t1", path, mode: "file", preview: true, dirty: false })

function pane(path: string) {
  return (
    <EditorContentPane
      root={agentRoot("s1")}
      tab={tab(path)}
      buffer={{ path, draft: "", fileError: null } as unknown as TabBuffer}
      viewer={null}
      fileReady
      binary={false}
      diffReady
      preview={false}
      language={undefined}
      renderPreview={() => null}
      onRetryFile={() => {}}
      onRetryDiff={() => {}}
      onDraftChange={() => {}}
      onSave={() => {}}
      onMonacoReady={() => {}}
      onEditorChange={() => {}}
      onImageDims={() => {}}
      onMediaFacts={() => {}}
      writeBlocked={null}
    />
  )
}

describe("EditorContentPane", () => {
  it("drops an error card when the same tab moves to another file", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    const { rerender } = render(pane("broken.ts"))
    expect(await screen.findByText("This part of the editor hit an error")).toBeTruthy()
    rerender(pane("fine.ts"))
    expect(await screen.findByText("editing fine.ts")).toBeTruthy()
    expect(screen.queryByText("This part of the editor hit an error")).toBeNull()
  })

  it("renders chips when fileError or diffError carries structured prose", async () => {
    const { chip } = await import("@/lib/prose")
    const gone = [chip("src/gone.ts"), " is not in this folder; it may have been removed or moved."]
    render(
      <EditorContentPane
        root={agentRoot("s1")}
        tab={tab("src/gone.ts")}
        buffer={{ path: "src/gone.ts", draft: "", fileError: gone } as unknown as TabBuffer}
        viewer={null}
        fileReady={false}
        binary={false}
        diffReady={false}
        preview={false}
        language={undefined}
        renderPreview={() => null}
        onRetryFile={() => {}}
        onRetryDiff={() => {}}
        onDraftChange={() => {}}
        onSave={() => {}}
        onMonacoReady={() => {}}
        onEditorChange={() => {}}
        onImageDims={() => {}}
      onMediaFacts={() => {}}
        writeBlocked={null}
      />,
    )
    const alert = screen.getByRole("alert")
    expect(alert.textContent).toBe("src/gone.ts is not in this folder; it may have been removed or moved.")
    expect(alert.querySelector("code")?.textContent).toBe("src/gone.ts")
  })

  it("opens a video or a song in dux's player, never the editor or the binary refusal", () => {
    for (const [path, viewer] of [
      ["demo/clip.mp4", "video"],
      ["demo/song.flac", "audio"],
    ] as const) {
      const { container, unmount } = render(
        <EditorContentPane
          root={agentRoot("s1")}
          // A tab left in diff mode by stale state still gets the player.
          tab={{ ...tab(path), mode: "diff" }}
          buffer={{ path, draft: "", fileError: null, binary: true } as unknown as TabBuffer}
          viewer={viewer}
          fileReady
          binary
          diffReady
          preview={false}
          language={undefined}
          renderPreview={() => null}
          onRetryFile={() => {}}
          onRetryDiff={() => {}}
          onDraftChange={() => {}}
          onSave={() => {}}
          onMonacoReady={() => {}}
          onEditorChange={() => {}}
          onImageDims={() => {}}
          onMediaFacts={() => {}}
          writeBlocked={null}
        />,
      )
      const media = container.querySelector(viewer) as HTMLMediaElement
      expect(media.getAttribute("src"), path).toBe(
        `/api/v1/sessions/s1/files/raw?path=${encodeURIComponent(path)}`,
      )
      expect(media.hasAttribute("controls")).toBe(false)
      expect(screen.queryByText(/binary/)).toBeNull()
      expect(screen.queryByText(/editing/)).toBeNull()
      unmount()
    }
  })
})
