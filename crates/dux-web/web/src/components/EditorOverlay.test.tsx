// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import {
  act,
  cleanup,
  configure,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import {
  EXPLORER_DEFAULT_SIZE_PX,
  EXPLORER_LAYOUT_KEY,
  EXPLORER_MIN_SIZE_PX,
} from "@/lib/editorLayout"
import { type ReactNode, useEffect } from "react"
import { agentRoot, rootKey } from "@/lib/editorRoot"
import { OPEN_IN_EDITORS } from "@/lib/editors"
import { openModals } from "@/lib/modalHistory"

// These cases render the whole editor shell and then wait on `waitFor` polls, so
// a busy machine can push a perfectly healthy run past the default per-test
// window and fail on the clock rather than on the assertion. The larger window
// is scoped to this file: it buys nothing anywhere else, and a global raise
// would hide a genuinely hung test in every other file.
vi.setConfig({ testTimeout: 20_000, hookTimeout: 20_000 })
// `vi.setConfig` raises the per-TEST clock, which is not the clock the waits
// below actually run on: every `waitFor` and `findBy*` runs on Testing
// Library's own `asyncUtilTimeout`, which defaults to 1000ms and is what these
// cases intermittently fail on. Measured by lowering it here: at 300ms this
// file fails three cases on an idle machine while the assertions themselves are
// satisfied. Scoped to this file for the same reason the test window is.
configure({ asyncUtilTimeout: 10_000 })

// What this file exists for, and it is one property.
//
// `website/docs/web-editor.md` promises that a save refused for being too large
// KEEPS your text: the tab stays dirty with everything you typed still in it, so
// you can trim it down and save again or copy it out. The code delivers that by
// doing nothing in the write's `.catch` (it touches neither the buffers nor the
// dirty flag), and until now that was asserted only by a comment sitting next to
// the code, which is exactly the kind of thing a later cleanup pass "tidies" by
// resetting the buffer. Nothing else in the suite mounted this component at all.
//
// So the test drives the real save path and asserts the draft survives the
// refusal. Monaco, the file API and the store are stubbed, because none of them
// is the subject: the subject is what EditorBody does with a rejected write.

// base-ui's ScrollArea viewport probes `getAnimations` on a timer and jsdom does
// not implement it. Same shim the FileTree suite installs.
if (!Element.prototype.getAnimations) {
  Element.prototype.getAnimations = () => []
}

const SESSION = "s1"
const TAB_ID = "tab-1"
const PATH = "src/big.txt"
const ON_DISK = "original contents\n"
const TYPED = "original contents\nplus a great deal more that the server refuses\n"

let mockState: DuxState
const editorSetTabDirtyMock = vi.fn()
const editorSetTabModeMock = vi.fn()
const closeEditorMock = vi.fn()
// The two ways a tab can be closed, spied so the deleted-file banner's "Close
// tab" can be checked for taking the SAME route the tab strip's own close
// takes: straight through when there is nothing to lose, and through the
// dirty-tab confirm when there is.
const editorCloseTabMock = vi.fn()
const openEditorCloseTabMock = vi.fn()
const editorSyncViewMock = vi.fn()
const editorConsumeArrivalMock = vi.fn()
// On for the cases that run the REAL store loop: the editor's reports land in
// the store, and what the store then holds is what the editor renders from.
let realStore = false
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => (realStore ? actual.useDux() : mockState),
    editorSetTabDirty: editorSetTabDirtyMock,
    editorSetTabMode: (...a: unknown[]) => editorSetTabModeMock(...a),
    closeEditor: (...a: unknown[]) => closeEditorMock(...a),
    editorCloseTab: (...a: unknown[]) => editorCloseTabMock(...a),
    openEditorCloseTab: (...a: unknown[]) => openEditorCloseTabMock(...a),
    editorSyncView: (...a: Parameters<typeof actual.editorSyncView>) =>
      realStore ? actual.editorSyncView(...a) : editorSyncViewMock(...a),
    editorConsumeArrival: (...a: Parameters<typeof actual.editorConsumeArrival>) =>
      realStore ? actual.editorConsumeArrival(...a) : editorConsumeArrivalMock(...a),
  }
})

// Whether the page counts as opened locally. jsdom's own host is localhost, so
// this is on unless a case turns it off.
let localAccess = true
vi.mock("@/lib/localAccess", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/localAccess")>()
  return { ...actual, isLocalAccessHost: () => localAccess }
})

// Resolves with the save route's real success body (the file's fresh stamp),
// which the editor adopts as its new baseline. Tests that care override it.
const writeMock = vi.fn(async (..._a: unknown[]) => ({
  modified: "2026-01-01T00:00:00+00:00",
  size: 0,
}))
const readMock = vi.fn(async (..._a: unknown[]) => ({
  path: PATH,
  content: ON_DISK,
  binary: false,
  read_only: false,
}))
// The freshness check's endpoint. The default answer is deliberately shaped
// like a file whose stamp the buffer does NOT have (the unstamped `readMock`
// above): with no baseline there is nothing to compare, so no check runs and
// the pre-existing suites see no extra requests. The disk-freshness suite at
// the bottom of this file installs a real mock disk behind both.
const infoMock = vi.fn(async (..._a: unknown[]) => ({
  path: PATH,
  kind: "file" as const,
  size: ON_DISK.length,
  modified: "2026-01-01T00:00:00+00:00",
  mode: "644",
  permissions: "rw-r--r--",
  symlink_target: null,
  git: { state: "clean" as const },
}))
// The real endpoint's FileDiffContents shape; per-test overrides set the sides
// the diff-mode preview tests assert against.
const diffMock = vi.fn(async () => ({
  path: PATH,
  original: "",
  modified: "",
  binary: false,
}))

function pending<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((resolvePromise) => {
    resolve = resolvePromise
  })
  return { promise, resolve }
}

type MockDiff = Awaited<ReturnType<typeof diffMock>>
// The mutation calls, captured so the toast tests can resolve or reject them
// and read what the editor said afterwards. `vi.clearAllMocks` clears calls
// and keeps implementations, so these keep resolving across tests.
const treeMock = vi.fn(async () => ({
  dir: "",
  entries: [] as unknown[],
}))
// The flat walk behind "Search files…", which follows the tree's own refresh
// triggers: per-test overrides stand in for what the agent has just written.
const listMock = vi.fn(async () => ({
  files: [PATH] as string[],
  truncated: false,
}))
const createFileMock = vi.fn(async (..._a: unknown[]) => {})
const createDirMock = vi.fn(async (..._a: unknown[]) => {})
const renameMock = vi.fn(async (..._a: unknown[]) => {})
const removeMock = vi.fn(async (..._a: unknown[]) => {})
// Only `fileApi` is replaced: the module also exports the error CLASSES the
// editor routes on (`FileApiError`, `FileConflictError`), and a factory that
// dropped them would make an `instanceof` check throw at runtime instead of
// failing a test honestly.
vi.mock("@/lib/fileApi", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/fileApi")>()),
  fileApi: {
    list: (...a: unknown[]) =>
      (listMock as unknown as (...x: unknown[]) => unknown)(...a),
    info: (...a: unknown[]) => infoMock(...a),
    tree: (...a: unknown[]) => (treeMock as unknown as (...x: unknown[]) => unknown)(...a),
    read: (...a: unknown[]) => readMock(...a),
    // The real builder's shape, duplicated here because the module is fully
    // mocked: the image-pane test asserts the exact URL the <img> gets.
    rawUrl: (_root: unknown, path: string) =>
      `/api/v1/sessions/s1/files/raw?path=${encodeURIComponent(path)}`,
    diff: (...a: unknown[]) =>
      (diffMock as unknown as (...x: unknown[]) => unknown)(...a),
    write: (...args: unknown[]) => writeMock(...args),
    openInEditor: vi.fn(),
    createFile: (...a: unknown[]) => createFileMock(...a),
    createDir: (...a: unknown[]) => createDirMock(...a),
    rename: (...a: unknown[]) => renameMock(...a),
    remove: (...a: unknown[]) => removeMock(...a),
  },
}))

// Monaco cannot run in jsdom and is not what is under test. A textarea carrying
// the same value/onChange contract stands in, which also makes the buffer's
// contents directly readable from the DOM: that IS the "your text is kept"
// assertion.
//
// EditorOverlay lazy-imports it by RELATIVE path, so that specifier is what has
// to be mocked; the alias is mocked too, so a later import-style change cannot
// silently unmock it and drag real Monaco into jsdom.
// Whether the stand-in editor should report a non-empty selection. Monaco is
// the only thing that knows in production, so the stub hands `onReady` a fake
// instance shaped like the one narrow read `EditorBody` makes of it.
let selectionActive = false
// Called with the stand-in editor's value whenever React commits it, for a test
// that needs something to happen after the commit and before passive effects.
let onStubCommit: ((value: string) => void) | null = null
// The live editor the stand-in hands the status bar: a cursor parked at a known
// place in a known model, with events that never fire.
// The file the stand-in editor's model is for, and where the person is in it.
let stubModelPath = PATH
const STATUS_EDITOR = {
  getModel: () => ({
    uri: { toString: () => stubModelPath },
    getLineCount: () => 42,
    getEOL: () => "\n",
    getOptions: () => ({ insertSpaces: true, tabSize: 4, indentSize: 4 }),
    getValueLengthInRange: () => 0,
  }),
  getPosition: () => ({ lineNumber: 4, column: 2 }),
  getVisibleRanges: () => [{ startLineNumber: 2 }],
  getLayoutInfo: () => ({ height: 400 }),
  onDidLayoutChange: () => ({ dispose() {} }),
  setPosition: vi.fn(),
  setScrollTop: vi.fn(),
  revealLineInCenter: vi.fn(),
  getTopForLineNumber: (line: number) => line * 20,
  getSelection: () => ({ isEmpty: () => true }),
  onDidChangeCursorSelection: () => ({ dispose() {} }),
  onDidChangeModelContent: () => ({ dispose() {} }),
  onDidChangeModel: () => ({ dispose() {} }),
  onDidChangeModelOptions: () => ({ dispose() {} }),
}
function StubEditorLifecycle({
  onEditorChange,
}: {
  onEditorChange?: (ed: unknown) => void
}) {
  useEffect(() => {
    onEditorChange?.(STATUS_EDITOR)
    return () => onEditorChange?.(null)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])
  return null
}
function codeEditorStub() {
  return {
    default: ({
      value,
      path,
      onChange,
      language,
      onReady,
      onEditorChange,
      readOnly,
    }: {
      value: string
      onChange: (v: string, path: string) => void
      path: string
      language?: string
      onReady?: (mon: unknown) => void
      onEditorChange?: (ed: unknown) => void
      readOnly?: boolean
    }) => (
      <>
      <StubEditorLifecycle onEditorChange={onEditorChange} />
      <textarea
        ref={() => {
          onStubCommit?.(value)
          // The whole surface `EditorBody` touches on the instance: the
          // selection read the freshness check makes, and the model lookup
          // its disposal effect makes.
          onReady?.({
            Uri: { parse: (p: string) => p },
            editor: {
              getEditors: () => [
                { getSelection: () => ({ isEmpty: () => !selectionActive }) },
              ],
              getModel: () => null,
            },
          })
        }}
        data-testid="code-editor"
        // The language override the header's picker resolved, surfaced so the
        // picker tests can read what was actually handed to Monaco. Empty
        // means no override, which is "let Monaco infer from the URI".
        data-language={language ?? ""}
        data-read-only={String(readOnly ?? false)}
        value={value}
        onChange={(e) => onChange(e.target.value, path)}
      />
      </>
    ),
  }
}
vi.mock("@/components/CodeEditor", codeEditorStub)
vi.mock("./CodeEditor", codeEditorStub)

// DiffViewer is Monaco's diff editor and cannot run in jsdom either. The stub
// exposes both sides as data attributes so the diff-mode preview tests can
// assert the diff view is what the tab returns to when Preview toggles off.
function diffViewerStub() {
  return {
    default: ({
      original,
      modified,
      allDelete,
      language,
    }: {
      original: string
      modified: string
      allDelete?: boolean
      language?: string
    }) => (
      <div
        data-testid="diff-viewer"
        data-original={original}
        data-modified={modified}
        data-all-delete={String(allDelete ?? false)}
        data-language={language ?? ""}
      />
    ),
  }
}
vi.mock("@/components/DiffViewer", diffViewerStub)
vi.mock("./DiffViewer", diffViewerStub)

// DiffHeadViewer mounts a plain Monaco editor, so it needs the same treatment.
// The stub keeps the real component's banner element (that IS what the
// past-the-ceiling test asserts) and exposes the patch text as an attribute.
function diffHeadViewerStub() {
  return {
    default: ({ text, banner }: { text: string; banner: string }) => (
      <div data-testid="diff-head-viewer" data-text={text}>
        {banner !== "" && <p data-testid="diff-head-banner">{banner}</p>}
      </div>
    ),
  }
}
vi.mock("@/components/DiffHeadViewer", diffHeadViewerStub)
vi.mock("./DiffHeadViewer", diffHeadViewerStub)

// Panel props recorded at render time, so the panel-unit tests can assert the
// sizes the editor hands react-resizable-panels: pixels for the explorer (so
// the modal and the standalone tab render the same tree) and a percentage for
// the content pane, every one with its unit spelled out. The real Panel still
// renders (spread actual), keeping every other test on the genuine library.
const recordedPanelProps: Array<Record<string, unknown>> = []
vi.mock("react-resizable-panels", async (importOriginal) => {
  const actual =
    await importOriginal<typeof import("react-resizable-panels")>()
  const Panel = (props: Parameters<typeof actual.Panel>[0]) => {
    recordedPanelProps.push(props as unknown as Record<string, unknown>)
    return <actual.Panel {...props} />
  }
  return { ...actual, Panel }
})

// The language registry the picker reads at runtime. The real module pulls
// the multi-MB Monaco bundle and cannot load under vitest at all (see
// lib/pathExt.ts), and EditorBody reaches it through a DYNAMIC import, which
// vi.mock intercepts just the same.
const LANGUAGES = [
  { id: "plaintext", aliases: ["Plain Text", "text"], extensions: [".txt"] },
  { id: "typescript", aliases: ["TypeScript"], extensions: [".ts"] },
  { id: "toml", aliases: ["TOML"], extensions: [".toml"] },
  { id: "yaml", aliases: ["YAML", "yaml"], extensions: [".yaml", ".yml"] },
]
vi.mock("@/lib/monacoSetup", () => ({
  monaco: { languages: { getLanguages: () => LANGUAGES } },
  monacoLanguageForPath: () => undefined,
}))
// The picker's registry read, mocked statically: a mock of the dynamically
// imported `monacoSetup` alone was now and then not applied, and real Monaco
// loaded under jsdom (see `loadRegisteredLanguages`).
vi.mock("@/lib/monacoLanguages", () => ({
  loadRegisteredLanguages: async () => LANGUAGES,
}))

const toastError = vi.fn()
const toastSuccess = vi.fn()
const toastInfo = vi.fn()
vi.mock("sonner", () => ({
  toast: Object.assign(vi.fn(), {
    info: (...a: unknown[]) => toastInfo(...a),
    success: (...a: unknown[]) => toastSuccess(...a),
    error: (...a: unknown[]) => toastError(...a),
    warning: vi.fn(),
    loading: vi.fn(),
    dismiss: vi.fn(),
  }),
}))

function installBootStubs() {
  // jsdom has no ResizeObserver; FileTree's viewport-height probe constructs one
  // on mount. Same stub the FileTree suite uses.
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  )
  const mem = new Map<string, string>()
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => mem.get(k) ?? null,
    setItem: (k: string, v: string) => void mem.set(k, String(v)),
    removeItem: (k: string) => void mem.delete(k),
    clear: () => mem.clear(),
  })
  vi.stubGlobal(
    "fetch",
    vi.fn(() => Promise.reject(new Error("offline test"))),
  )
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
}

async function mountWithDirtyTab() {
  const { EditorOverlay } = await import("@/components/EditorOverlay")
  const { getSnapshot } = await import("@/lib/store")
  // The real store's own state, with only the editor slice replaced. Taking the
  // baseline from the store itself means a new required field cannot make this
  // file silently stale.
  mockState = {
    ...getSnapshot(),
    editorTarget: { root: agentRoot(SESSION), initialPath: PATH },
    editorTabs: {
      [rootKey(agentRoot(SESSION))]: {
        tabs: [
          {
            id: TAB_ID,
            path: PATH,
            // Already dirty: `save()` early-returns on a clean tab, so this is
            // the state a user is in when they press Save.
            dirty: true,
            preview: false,
            mode: "file",
          },
        ],
        activeId: TAB_ID,
      },
    },
  } as DuxState

  render(<EditorOverlay />)
  const box = await screen.findByTestId("code-editor")
  await waitFor(() => expect((box as HTMLTextAreaElement).value).toBe(ON_DISK))
  fireEvent.change(box, { target: { value: TYPED } })
  await waitFor(() => expect((box as HTMLTextAreaElement).value).toBe(TYPED))
  return box as HTMLTextAreaElement
}

// Loaded at collection, where no test timeout applies: the first load of the
// editor and the store behind it is the slowest step in the file, and inside a
// test it is charged to whichever case happens to run first.
await import("@/components/EditorOverlay")

describe("a save the server refuses", () => {
  beforeEach(async () => {
    vi.clearAllMocks()
    installBootStubs()
    // The draft cache is module-level and would otherwise carry one test's
    // typed text into the next mount of the same session.
    const { clearRootDrafts } = await import("@/lib/editorDrafts")
    clearRootDrafts(rootKey(agentRoot(SESSION)))
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  it("keeps the text the user typed and leaves the tab dirty", async () => {
    writeMock.mockRejectedValue(
      new Error(
        "This file is too large for the editor to save: the request body is over the 10 MB limit. Edit it outside dux instead.",
      ),
    )
    const box = await mountWithDirtyTab()

    fireEvent.click(screen.getByRole("button", { name: /save/i }))
    await waitFor(() => expect(writeMock).toHaveBeenCalled())
    await waitFor(() => expect(toastError).toHaveBeenCalled())

    expect(box.value).toBe(TYPED)
    // And the tab is never marked clean, so the unsaved-changes guard still
    // protects it on close.
    expect(editorSetTabDirtyMock).not.toHaveBeenCalledWith(agentRoot(SESSION),
      TAB_ID,
      false,
    )
    expect(String(toastError.mock.calls[0][0])).toContain("too large")
  })

  // The companion, so the negative assertion above cannot pass because nothing
  // ever happened: an ACCEPTED save on the very same setup does clear the tab's
  // dirty flag. If this stops firing, the test above has stopped proving
  // anything and both fail together.
  it("is distinguishable from an accepted save, which does clear the flag", async () => {
    writeMock.mockResolvedValue({
      modified: "2026-01-01T00:00:00+00:00",
      size: TYPED.length,
    })
    await mountWithDirtyTab()

    fireEvent.click(screen.getByRole("button", { name: /save/i }))
    await waitFor(() =>
      expect(editorSetTabDirtyMock).toHaveBeenCalledWith(agentRoot(SESSION),
        TAB_ID,
        false,
      ),
    )
    expect(toastError).not.toHaveBeenCalled()
  })
})

// Closing the editor is non-destructive: drafts move to the module-level
// cache (lib/editorDrafts.ts), so the overlay-close discard dialog is retired
// (Close/Esc/Back close immediately) and reopening restores the typed text
// without another /read.
describe("drafts survive the editor closing", () => {
  beforeEach(async () => {
    vi.clearAllMocks()
    installBootStubs()
    const { clearRootDrafts } = await import("@/lib/editorDrafts")
    clearRootDrafts(rootKey(agentRoot(SESSION)))
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  it("takes no history entry of a dialog's, and closing with a dirty tab does not prompt, it just closes", async () => {
    await mountWithDirtyTab()
    // The open editor is a position in the URL, which Back already leaves
    // through the router; a dialog's own entry on top would make that Back
    // close it by pushing the closed position instead.
    expect(openModals()).toEqual([])
    fireEvent.click(screen.getByRole("button", { name: /^close$/i }))
    expect(screen.queryByText(/discard unsaved changes/i)).toBeNull()
    expect(closeEditorMock).toHaveBeenCalledTimes(1)
  })

  it("reopening restores the typed draft without refetching the file", async () => {
    const { unmount } = await (async () => {
      const { EditorOverlay } = await import("@/components/EditorOverlay")
      const { getSnapshot } = await import("@/lib/store")
      mockState = {
        ...getSnapshot(),
        editorTarget: { root: agentRoot(SESSION), initialPath: PATH },
        editorTabs: {
          [rootKey(agentRoot(SESSION))]: {
            tabs: [
              { id: TAB_ID, path: PATH, dirty: true, preview: false, mode: "file" },
            ],
            activeId: TAB_ID,
          },
        },
      } as DuxState
      return render(<EditorOverlay />)
    })()
    const box = (await screen.findByTestId("code-editor")) as HTMLTextAreaElement
    await waitFor(() => expect(box.value).toBe(ON_DISK))
    fireEvent.change(box, { target: { value: TYPED } })
    await waitFor(() => expect(box.value).toBe(TYPED))
    expect(readMock).toHaveBeenCalledTimes(1)

    // Close (unmount the body entirely), then reopen the same session.
    unmount()
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    render(<EditorOverlay />)
    const again = (await screen.findByTestId(
      "code-editor",
    )) as HTMLTextAreaElement
    // The draft is back, from the cache: no second /read was needed (a
    // re-read could silently clobber the unsaved edit).
    await waitFor(() => expect(again.value).toBe(TYPED))
    expect(readMock).toHaveBeenCalledTimes(1)
  })
})

// Image + SVG preview. An image tab must never fetch /read: the server
// refuses anything over the 5 MiB editable cap BEFORE the binary flag exists,
// so a buffer-gated image tab would park on a spinner forever. Instead the
// pane renders straight from /raw. SVG stays a TEXT tab (Monaco) whose
// Preview toggle renders the current draft through a Blob URL.
function changesSlice(paths: string[]) {
  return {
    sessionId: SESSION,
    phase: "loaded" as const,
    rev: 1,
    staged: [],
    unstaged: paths.map((path) => ({
      path,
      status: "M",
      additions: 1,
      deletions: 0,
      staged: false,
    })),
    error: null,
  }
}

async function mountWithTab(
  path: string,
  mode: "file" | "diff" = "file",
  changed: string[] = [],
) {
  const { EditorOverlay } = await import("@/components/EditorOverlay")
  const { getSnapshot } = await import("@/lib/store")
  mockState = {
    ...getSnapshot(),
    changes: changesSlice(changed),
    editorTarget: { root: agentRoot(SESSION), initialPath: path },
    editorTabs: {
      [rootKey(agentRoot(SESSION))]: {
        tabs: [{ id: TAB_ID, path, dirty: false, preview: false, mode }],
        activeId: TAB_ID,
      },
    },
  } as DuxState
  return render(<EditorOverlay />)
}

const TERMINAL_ROOT = {
  kind: "terminal" as const,
  terminalId: "t1",
  owner: { kind: "standalone" as const },
}

async function mountTerminalRootedTab(path = "notes.md") {
  // `clearAllMocks` clears calls and KEEPS implementations, and earlier
  // describes leave `readMock` and `infoMock` answering their own scenarios.
  // Set both explicitly so this describe is order-independent (the same trap
  // the language-picker describe documents).
  readMock.mockResolvedValue({
    path,
    content: ON_DISK,
    binary: false,
    read_only: false,
  })
  infoMock.mockResolvedValue({
    path,
    kind: "file" as const,
    size: ON_DISK.length,
    modified: "2026-01-01T00:00:00+00:00",
    mode: "644",
    permissions: "rw-r--r--",
    symlink_target: null,
    git: { state: "clean" as const },
  })
  const { EditorOverlay } = await import("@/components/EditorOverlay")
  const { getSnapshot } = await import("@/lib/store")
  mockState = {
    ...getSnapshot(),
    // Lists the open path, so only the root can be what hides the switch.
    changes: { ...changesSlice([path]), sessionId: null },
    editorTarget: { root: TERMINAL_ROOT, initialPath: path },
    editorTabs: {
      [rootKey(TERMINAL_ROOT)]: {
        tabs: [{ id: TAB_ID, path, dirty: false, preview: false, mode: "file" }],
        activeId: TAB_ID,
      },
    },
  } as DuxState
  return render(<EditorOverlay />)
}

describe("a terminal-rooted editor has no diff view at all", () => {
  beforeEach(() => {
    vi.clearAllMocks()
    installBootStubs()
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  it("offers no File/Diff switch, on either the desktop bar or the phone fold", async () => {
    // Absent, not disabled: there is no HEAD behind a terminal's directory and
    // no diff route registered for it, so a disabled control would be
    // promising something that does not exist.
    await mountTerminalRootedTab()
    await screen.findByTestId("code-editor")
    expect(screen.queryByRole("group", { name: "View mode" })).toBeNull()
    fireEvent.click(screen.getByLabelText("More editor actions"))
    await screen.findByRole("menu")
    expect(screen.queryByText("Diff view")).toBeNull()
    expect(screen.queryByText("File view")).toBeNull()
  })

  it("still keeps the switch for an agent root, so the absence above is the root's", async () => {
    await mountWithTab("src/a.ts", "file", ["src/a.ts"])
    await screen.findByTestId("code-editor")
    expect(screen.queryByRole("group", { name: "View mode" })).not.toBeNull()
  })
})

describe("the File/Diff switch follows the active file's changes", () => {
  beforeEach(() => {
    vi.clearAllMocks()
    installBootStubs()
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  const switchGroup = () => screen.queryByRole("group", { name: "View mode" })

  async function setChanges(
    view: ReturnType<typeof render>,
    changes: unknown,
  ) {
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    mockState = { ...mockState, changes } as unknown as DuxState
    view.rerender(<EditorOverlay />)
  }

  it("offers no switch on a file the changes slice does not list, on the bar or the phone fold", async () => {
    await mountWithTab("src/a.ts", "file", ["src/other.ts"])
    await screen.findByTestId("code-editor")
    expect(switchGroup()).toBeNull()
    fireEvent.click(screen.getByLabelText("More editor actions"))
    await screen.findByRole("menu")
    expect(screen.queryByText("Diff view")).toBeNull()
  })

  it("offers it on a changed file", async () => {
    await mountWithTab("src/a.ts", "file", ["src/a.ts"])
    await screen.findByTestId("code-editor")
    expect(switchGroup()).not.toBeNull()
    fireEvent.click(screen.getByLabelText("More editor actions"))
    await screen.findByRole("menu")
    expect(screen.queryByText("Diff view")).not.toBeNull()
  })

  it("keeps the switch through a reload of the changes, and through one that errors", async () => {
    const view = await mountWithTab("src/a.ts", "file", ["src/a.ts"])
    await screen.findByTestId("code-editor")
    const reloading = { ...changesSlice([]), phase: "loading" as const, rev: 0 }
    await setChanges(view, reloading)
    expect(switchGroup()).not.toBeNull()
    await setChanges(view, { ...reloading, phase: "error", error: "boom" })
    expect(switchGroup()).not.toBeNull()
  })

  it("offers it on the old path of a renamed file", async () => {
    const view = await mountWithTab("src/old.ts", "file")
    await screen.findByTestId("code-editor")
    expect(switchGroup()).toBeNull()
    const renamed = changesSlice(["src/new.ts"])
    renamed.unstaged[0] = Object.assign(renamed.unstaged[0], {
      renamed_from: "src/old.ts",
    })
    await setChanges(view, renamed)
    expect(switchGroup()).not.toBeNull()
  })

  it("keeps it for a file in Diff that stops being changed until File is chosen, then moves focus off the vanishing button", async () => {
    const view = await mountWithTab("src/a.ts", "diff", ["src/a.ts"])
    await setChanges(view, changesSlice([]))
    expect(switchGroup()).not.toBeNull()
    const fileButton = within(switchGroup()!).getByRole("button", { name: /file/i })
    fileButton.focus()
    fireEvent.click(fileButton)
    expect(editorSetTabModeMock).toHaveBeenCalledWith(
      agentRoot(SESSION),
      TAB_ID,
      "file",
    )
    expect(document.activeElement).not.toBe(fileButton)
    expect(document.activeElement).not.toBe(document.body)
  })
})

// The createObjectURL pair jsdom does not implement, installed onto the REAL
// URL class (never a `{ ...URL }` spread global, which would destroy the URL
// constructor for everything else in the render). Created Blobs are captured
// so the SVG draft-accuracy test can read back what was actually rendered.
const createdBlobs: Blob[] = []
let objectUrlCounter = 0
const createObjectURLMock = vi.fn((blob: Blob) => {
  createdBlobs.push(blob)
  objectUrlCounter += 1
  return `blob:test-${objectUrlCounter}`
})
const revokeObjectURLMock = vi.fn()
function installObjectUrlMocks() {
  createdBlobs.length = 0
  objectUrlCounter = 0
  Object.assign(URL, {
    createObjectURL: createObjectURLMock,
    revokeObjectURL: revokeObjectURLMock,
  })
}
function removeObjectUrlMocks() {
  const u = URL as { createObjectURL?: unknown; revokeObjectURL?: unknown }
  delete u.createObjectURL
  delete u.revokeObjectURL
}

describe("image and svg preview", () => {
  beforeEach(() => {
    vi.clearAllMocks()
    installBootStubs()
    installObjectUrlMocks()
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
    removeObjectUrlMocks()
  })

  it("an image tab renders from /raw, never calls /read, and hides Save", async () => {
    await mountWithTab("assets/logo.png")
    const img = await screen.findByAltText("assets/logo.png")
    expect(img.getAttribute("src")).toBe(
      "/api/v1/sessions/s1/files/raw?path=assets%2Flogo.png",
    )
    expect(readMock).not.toHaveBeenCalled()
    // Buffer-derived controls have no buffer to act on.
    expect(screen.queryByRole("button", { name: /save/i })).toBeNull()
    expect(screen.queryByRole("button", { name: /preview/i })).toBeNull()
    // And the File/Diff segmented toggle is hidden: an image has no text to
    // diff, so offering the switch would only lead to the binary-diff dead
    // end the store-side mode coercion exists to prevent.
    expect(screen.queryByRole("group", { name: "View mode" })).toBeNull()
  })

  it("an image tab stuck in diff mode still shows the picture (defense in depth)", async () => {
    // The store coerces image opens to file mode; if a diff-mode image tab
    // reaches the render anyway, the image arm sits ABOVE the diff arm so
    // the picture wins over the binary-diff refusal.
    await mountWithTab("assets/logo.png", "diff")
    await screen.findByAltText("assets/logo.png")
    expect(screen.queryByText(/diffed here/i)).toBeNull()
  })

  it("a failed image load offers Retry, which re-fires the request", async () => {
    await mountWithTab("assets/logo.png")
    const img = await screen.findByAltText("assets/logo.png")
    fireEvent.error(img)
    // Softened copy: the cap is one possibility, not the diagnosed cause.
    expect(screen.getByText(/could not be loaded/i)).toBeTruthy()
    fireEvent.click(screen.getByRole("button", { name: /retry/i }))
    // A fresh <img> element (nonce-keyed) re-fires the request; same URL, no
    // cache-busting param (/raw already sends no-cache).
    const again = await screen.findByAltText("assets/logo.png")
    expect(again).not.toBe(img)
    expect(again.getAttribute("src")).toBe(
      "/api/v1/sessions/s1/files/raw?path=assets%2Flogo.png",
    )
  })

  it("the status bar shows the pixel dimensions once the image loads", async () => {
    await mountWithTab("assets/logo.png")
    const img = (await screen.findByAltText("assets/logo.png")) as HTMLImageElement
    // jsdom never decodes images; stamp the natural size and fire load.
    Object.defineProperty(img, "naturalWidth", { value: 640 })
    Object.defineProperty(img, "naturalHeight", { value: 480 })
    fireEvent.load(img)
    expect(screen.getByText(/640\s*×\s*480/)).toBeTruthy()
  })

  it("forgets the pixel size when a reload of the image fails, and on Retry", async () => {
    await mountWithTab("assets/logo.png")
    const img = (await screen.findByAltText("assets/logo.png")) as HTMLImageElement
    Object.defineProperty(img, "naturalWidth", { value: 640 })
    Object.defineProperty(img, "naturalHeight", { value: 480 })
    fireEvent.load(img)
    expect(screen.getByText(/640\s*×\s*480/)).toBeTruthy()
    fireEvent.error(img)
    expect(screen.queryByText(/640\s*×\s*480/)).toBeNull()
    fireEvent.click(screen.getByRole("button", { name: /retry/i }))
    await screen.findByAltText("assets/logo.png")
    expect(screen.queryByText(/640\s*×\s*480/)).toBeNull()
  })

  it("an svg tab opens as text and its Preview renders the draft as an image", async () => {
    await mountWithTab("icons/logo.svg")
    const box = await screen.findByTestId("code-editor")
    await waitFor(() =>
      expect((box as HTMLTextAreaElement).value).toBe(ON_DISK),
    )
    expect(readMock).toHaveBeenCalled()
    fireEvent.click(screen.getByRole("button", { name: /preview/i }))
    const img = await screen.findByAltText("icons/logo.svg")
    expect(img.getAttribute("src")).toMatch(/^blob:/)
  })

  it("the svg preview renders the EDITED draft, not the loaded file", async () => {
    // Preview parity with markdown means the Blob is built from the current
    // draft, unsaved edits included; this pins against a draft-to-loaded
    // regression.
    const EDITED = '<svg xmlns="http://www.w3.org/2000/svg"><g/></svg>'
    await mountWithTab("icons/logo.svg")
    const box = await screen.findByTestId("code-editor")
    await waitFor(() =>
      expect((box as HTMLTextAreaElement).value).toBe(ON_DISK),
    )
    fireEvent.change(box, { target: { value: EDITED } })
    fireEvent.click(screen.getByRole("button", { name: /preview/i }))
    await screen.findByAltText("icons/logo.svg")
    const lastBlob = createdBlobs[createdBlobs.length - 1]
    expect(lastBlob.type).toBe("image/svg+xml")
    expect(await lastBlob.text()).toBe(EDITED)
  })

  it("preview-replacing an image tab back to text refetches (no stale buffer)", async () => {
    // README -> logo.png -> README on the SAME tab id: the image early-return
    // must also drop the tab's stale buffer, or the return trip would render
    // the old buffer without a refetch.
    const { rerender } = await mountWithTab(PATH)
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    await screen.findByTestId("code-editor")
    await waitFor(() => expect(readMock).toHaveBeenCalledTimes(1))

    mockState = {
      ...mockState,
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: {
          tabs: [
            {
              id: TAB_ID,
              path: "assets/logo.png",
              dirty: false,
              preview: true,
              mode: "file",
            },
          ],
          activeId: TAB_ID,
        },
      },
    } as DuxState
    rerender(<EditorOverlay />)
    await screen.findByAltText("assets/logo.png")

    mockState = {
      ...mockState,
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: {
          tabs: [
            { id: TAB_ID, path: PATH, dirty: false, preview: true, mode: "file" },
          ],
          activeId: TAB_ID,
        },
      },
    } as DuxState
    rerender(<EditorOverlay />)
    await screen.findByTestId("code-editor")
    await waitFor(() => expect(readMock).toHaveBeenCalledTimes(2))
  })
})

// Preview in DIFF mode: a previewable file (markdown, SVG) opened straight
// into diff mode (e.g. clicking a changed file in the Changes pane) offers
// the same Preview toggle as file mode, rendering the END STATE of the file:
// the unsaved draft when the tab has one, else the diff's MODIFIED side (the
// file as on disk). Toggling off returns to the diff; the tab's mode never
// changes. A diff tab may have NO file buffer at all (diff mode never calls
// /read), so the toggle gates on the diff being loaded, not on fileReady.
describe("preview in diff mode", () => {
  beforeEach(async () => {
    vi.clearAllMocks()
    installBootStubs()
    installObjectUrlMocks()
    const { clearRootDrafts } = await import("@/lib/editorDrafts")
    clearRootDrafts(rootKey(agentRoot(SESSION)))
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
    removeObjectUrlMocks()
  })

  it("a markdown diff tab offers Preview immediately and renders the MODIFIED side", async () => {
    diffMock.mockResolvedValue({
      path: "README.md",
      original: "# The old heading\n",
      modified: "# From the modified side\n",
      binary: false,
    })
    await mountWithTab("README.md", "diff")
    await screen.findByTestId("diff-viewer")
    // Diff mode never loads a file buffer; the toggle must not wait on one.
    expect(readMock).not.toHaveBeenCalled()
    fireEvent.click(screen.getByRole("button", { name: /preview/i }))
    await screen.findByText("From the modified side")
    expect(screen.queryByText("The old heading")).toBeNull()
  })

  it("an svg diff tab renders a blob URL built from the MODIFIED side", async () => {
    const MODIFIED = '<svg xmlns="http://www.w3.org/2000/svg"><rect/></svg>'
    diffMock.mockResolvedValue({
      path: "icons/logo.svg",
      original: "<svg/>",
      modified: MODIFIED,
      binary: false,
    })
    await mountWithTab("icons/logo.svg", "diff")
    await screen.findByTestId("diff-viewer")
    fireEvent.click(screen.getByRole("button", { name: /preview/i }))
    const img = await screen.findByAltText("icons/logo.svg")
    expect(img.getAttribute("src")).toMatch(/^blob:/)
    const lastBlob = createdBlobs[createdBlobs.length - 1]
    expect(lastBlob.type).toBe("image/svg+xml")
    expect(await lastBlob.text()).toBe(MODIFIED)
  })

  it("a dirty draft wins over the modified side", async () => {
    diffMock.mockResolvedValue({
      path: "README.md",
      original: "# The old heading\n",
      modified: "# From the modified side\n",
      binary: false,
    })
    // Edit in file mode first (diff mode never loads the buffer the draft
    // lives in), then flip the tab to diff mode as the store would.
    const { rerender } = await mountWithTab("README.md", "file")
    const box = (await screen.findByTestId(
      "code-editor",
    )) as HTMLTextAreaElement
    await waitFor(() => expect(box.value).toBe(ON_DISK))
    fireEvent.change(box, { target: { value: "# The unsaved draft\n" } })
    await waitFor(() => expect(box.value).toBe("# The unsaved draft\n"))

    mockState = {
      ...mockState,
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: {
          tabs: [
            {
              id: TAB_ID,
              path: "README.md",
              dirty: true,
              preview: false,
              mode: "diff",
            },
          ],
          activeId: TAB_ID,
        },
      },
    } as DuxState
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    rerender(<EditorOverlay />)
    await screen.findByTestId("diff-viewer")

    fireEvent.click(screen.getByRole("button", { name: /preview/i }))
    await screen.findByText("The unsaved draft")
    expect(screen.queryByText("From the modified side")).toBeNull()
  })

  it("toggling Preview off returns to the diff view, not the editor", async () => {
    diffMock.mockResolvedValue({
      path: "README.md",
      original: "",
      modified: "# The rendered body\n",
      binary: false,
    })
    await mountWithTab("README.md", "diff")
    await screen.findByTestId("diff-viewer")
    const toggle = screen.getByRole("button", { name: /preview/i })
    fireEvent.click(toggle)
    await screen.findByText("The rendered body")
    expect(screen.queryByTestId("diff-viewer")).toBeNull()
    // Off again: back to the diff, never the Monaco editor (the tab's mode
    // was never changed by previewing).
    fireEvent.click(toggle)
    await screen.findByTestId("diff-viewer")
    expect(screen.queryByTestId("code-editor")).toBeNull()
  })

  it("a non-previewable file in diff mode still has no Preview toggle", async () => {
    diffMock.mockResolvedValue({
      path: PATH,
      original: "a\n",
      modified: "b\n",
      binary: false,
    })
    await mountWithTab(PATH, "diff")
    await screen.findByTestId("diff-viewer")
    expect(screen.queryByRole("button", { name: /preview/i })).toBeNull()
  })
})

// A DELETED file clicked in the Changes pane opens the editor in diff mode.
// The diff must render as a deletion (HEAD content vs an empty modified side),
// and every way the load can fail must SETTLE into a visible state with a
// Retry action, never a permanent spinner. File mode on the same path keeps
// the existing fileError + Retry arm.
describe("a deleted file in the editor", () => {
  beforeEach(async () => {
    vi.clearAllMocks()
    installBootStubs()
    const { clearRootDrafts } = await import("@/lib/editorDrafts")
    clearRootDrafts(rootKey(agentRoot(SESSION)))
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  it("a deleted file's diff renders the DiffViewer as an all-delete diff", async () => {
    diffMock.mockResolvedValue({
      path: "src/gone.txt",
      original: "the content at HEAD\n",
      modified: "",
      binary: false,
    })
    await mountWithTab("src/gone.txt", "diff")
    const viewer = await screen.findByTestId("diff-viewer")
    expect(viewer.getAttribute("data-original")).toBe("the content at HEAD\n")
    expect(viewer.getAttribute("data-modified")).toBe("")
    // Diff mode never fetches /read, so a missing working copy can't error it.
    expect(readMock).not.toHaveBeenCalled()
    // The phantom-inserted-line suppression is armed: the wrapper carries the
    // CSS marker class and the viewer gets the option-level flag.
    expect(viewer.closest(".dux-diff-all-delete")).not.toBeNull()
    expect(viewer.getAttribute("data-all-delete")).toBe("true")
  })

  it("a file past the size ceiling renders the diff head and its banner", async () => {
    diffMock.mockResolvedValue({
      path: "src/huge.txt",
      head: {
        text: "diff --git a/src/huge.txt b/src/huge.txt\n@@ -1 +1 @@\n-old\n+new\n",
        shown_lines: 4000,
        total_lines: 90210,
        truncated: true,
        total_is_at_least: false,
        binary: false,
      },
    } as unknown as MockDiff)
    await mountWithTab("src/huge.txt", "diff")

    const viewer = await screen.findByTestId("diff-head-viewer")
    expect(viewer.getAttribute("data-text")).toContain("+new")
    expect(screen.getByTestId("diff-head-banner").textContent).toBe(
      "Diff cut here: showing the first 4,000 of 90,210 lines. Open the file in " +
        "your editor or run git diff to see the rest.",
    )
    // The head is an ANSWER, not a failure: no error pane and nothing to retry.
    expect(screen.queryByTestId("diff-viewer")).toBeNull()
    expect(screen.queryByRole("button", { name: /retry/i })).toBeNull()
  })

  it("a normal modified file's diff arms no all-delete suppression", async () => {
    diffMock.mockResolvedValue({
      path: "src/kept.txt",
      original: "old\n",
      modified: "new\n",
      binary: false,
    })
    await mountWithTab("src/kept.txt", "diff")
    const viewer = await screen.findByTestId("diff-viewer")
    expect(viewer.closest(".dux-diff-all-delete")).toBeNull()
    expect(viewer.getAttribute("data-all-delete")).toBe("false")
  })

  it("a rejecting diff fetch settles into an error with a Retry action", async () => {
    diffMock.mockRejectedValue(
      new Error("file not found in the worktree or at HEAD: src/gone.txt"),
    )
    await mountWithTab("src/gone.txt", "diff")
    await screen.findByText(/file not found in the worktree or at HEAD/i)
    const callsAfterSettle = diffMock.mock.calls.length

    diffMock.mockResolvedValue({
      path: "src/gone.txt",
      original: "the content at HEAD\n",
      modified: "",
      binary: false,
    })
    fireEvent.click(screen.getByRole("button", { name: /retry/i }))
    await screen.findByTestId("diff-viewer")
    expect(diffMock.mock.calls.length).toBeGreaterThan(callsAfterSettle)
  })

  it("does not duplicate an unresolved diff request on an unrelated rerender", async () => {
    const request = pending<MockDiff>()
    diffMock.mockReturnValue(request.promise)
    const { rerender } = await mountWithTab("src/pending.txt", "diff")
    await waitFor(() => expect(diffMock).toHaveBeenCalledTimes(1))

    const { EditorOverlay } = await import("@/components/EditorOverlay")
    mockState = { ...mockState, offline: !mockState.offline }
    rerender(<EditorOverlay />)
    expect(diffMock).toHaveBeenCalledTimes(1)

    request.resolve({
      path: "src/pending.txt",
      original: "pending at HEAD\n",
      modified: "pending on disk\n",
      binary: false,
    })
    await screen.findByTestId("diff-viewer")
  })

  it("ignores a late diff result after the tab moves to another path", async () => {
    const first = pending<MockDiff>()
    const second = pending<MockDiff>()
    diffMock
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise)
    const { rerender } = await mountWithTab("src/a.txt", "diff")
    await waitFor(() => expect(diffMock).toHaveBeenCalledTimes(1))

    mockState = {
      ...mockState,
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: {
          tabs: [
            {
              id: TAB_ID,
              path: "src/b.txt",
              dirty: false,
              preview: true,
              mode: "diff",
            },
          ],
          activeId: TAB_ID,
        },
      },
    } as DuxState
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    rerender(<EditorOverlay />)
    await waitFor(() => expect(diffMock).toHaveBeenCalledTimes(2))

    second.resolve({
      path: "src/b.txt",
      original: "b at HEAD\n",
      modified: "b on disk\n",
      binary: false,
    })
    await waitFor(() =>
      expect(screen.getByTestId("diff-viewer").getAttribute("data-original")).toBe(
        "b at HEAD\n",
      ),
    )

    first.resolve({
      path: "src/a.txt",
      original: "late a at HEAD\n",
      modified: "late a on disk\n",
      binary: false,
    })
    await waitFor(() =>
      expect(screen.getByTestId("diff-viewer").getAttribute("data-original")).toBe(
        "b at HEAD\n",
      ),
    )
  })

  it("preview-replacing a diff tab onto another path loads the new diff", async () => {
    // The Changes-pane flow that reuses a tab id: open file A in diff mode,
    // then the store preview-replaces the SAME tab onto path B (rule 2 in
    // lib/editorTabs.ts). The tab's cached buffer still carries A's path, and
    // the diff fetch for B must not be dropped on that stale buffer; that
    // drop is a permanent spinner (nothing re-triggers the load effect).
    diffMock.mockResolvedValue({
      path: "src/a.txt",
      original: "a at HEAD\n",
      modified: "a on disk\n",
      binary: false,
    })
    const { rerender } = await mountWithTab("src/a.txt", "diff")
    const viewer = await screen.findByTestId("diff-viewer")
    expect(viewer.getAttribute("data-original")).toBe("a at HEAD\n")

    diffMock.mockResolvedValue({
      path: "src/gone.txt",
      original: "b at HEAD\n",
      modified: "",
      binary: false,
    })
    mockState = {
      ...mockState,
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: {
          tabs: [
            {
              id: TAB_ID,
              path: "src/gone.txt",
              dirty: false,
              preview: true,
              mode: "diff",
            },
          ],
          activeId: TAB_ID,
        },
      },
    } as DuxState
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    rerender(<EditorOverlay />)
    await waitFor(() => {
      const v = screen.getByTestId("diff-viewer")
      expect(v.getAttribute("data-original")).toBe("b at HEAD\n")
      expect(v.getAttribute("data-modified")).toBe("")
    })
  })

  it("file mode on a deleted path settles into the fileError arm with Retry", async () => {
    readMock.mockRejectedValue(
      new Error("file not found: src/gone.txt") as never,
    )
    await mountWithTab("src/gone.txt", "file")
    await screen.findByText(/file not found: src\/gone\.txt/i)
    expect(screen.getByRole("button", { name: /retry/i })).toBeTruthy()
  })
})

// The editor's explorer is sized in PIXELS and the content pane in percent,
// each with its unit spelled out, so the modal (capped at min(80rem,
// 100%-2rem)) and the standalone tab (uncapped) render the SAME tree: 22% was
// ~281px in one and ~563px in the other. The matching assertion for the other
// shell lives in StandaloneEditor.test.tsx, against the same constants.
//
// And each panel's inner wrapper (the div the library gives `overflow: auto`)
// must be clipped to `hidden` so the only scroll surface in the content pane
// is Monaco's own (and each preview pane's own); the wrapper's auto scrollbars
// are what stacked nested scrollbars around the diff view. The pixel truth of
// both is the preview-env screenshot pass; what is pinned here is the contract
// the components hand the library.
describe("editor panel units and scroll surfaces", () => {
  beforeEach(() => {
    vi.clearAllMocks()
    recordedPanelProps.length = 0
    installBootStubs()
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  it("sizes the explorer in pixels and the content pane in percent", async () => {
    await mountWithTab(PATH)
    const explorer = recordedPanelProps.find((p) => p.id === "editor-explorer")
    const content = recordedPanelProps.find((p) => p.id === "editor-content")
    expect(explorer).toBeTruthy()
    expect(content).toBeTruthy()
    expect(explorer!.defaultSize).toBe(`${EXPLORER_DEFAULT_SIZE_PX}px`)
    expect(explorer!.minSize).toBe(`${EXPLORER_MIN_SIZE_PX}px`)
    expect(content!.minSize).toBe("30%")
    // A percentage here is the bug: it is a different width in each shell.
    expect(String(explorer!.defaultSize)).not.toContain("%")
    // And the width must not rescale when the group does, or it would be
    // container-relative again by another route.
    expect(explorer!.groupResizeBehavior).toBe("preserve-pixel-size")
  })

  it("restores a persisted pixel width, so a resize in either shell carries over", async () => {
    localStorage.setItem(
      EXPLORER_LAYOUT_KEY,
      JSON.stringify({ px: 420, collapsed: false }),
    )
    await mountWithTab(PATH)
    const explorer = recordedPanelProps.find((p) => p.id === "editor-explorer")
    expect(explorer!.defaultSize).toBe("420px")
  })

  it("ignores a layout left behind by the percentage era instead of exploding", async () => {
    localStorage.setItem(
      EXPLORER_LAYOUT_KEY,
      JSON.stringify({ "editor-explorer": 22, "editor-content": 78 }),
    )
    await mountWithTab(PATH)
    const explorer = recordedPanelProps.find((p) => p.id === "editor-explorer")
    expect(explorer!.defaultSize).toBe(`${EXPLORER_DEFAULT_SIZE_PX}px`)
  })

  it("mounts collapsed when that is what was persisted, keeping the width to reopen at", async () => {
    localStorage.setItem(
      EXPLORER_LAYOUT_KEY,
      JSON.stringify({ px: 420, collapsed: true }),
    )
    await mountWithTab(PATH)
    const explorer = recordedPanelProps.find((p) => p.id === "editor-explorer")
    // The width survives the collapse (it is what reopening restores); the
    // collapse itself is carried by the group's mount layout, which the
    // toggle's accessible name reflects from the first frame.
    expect(explorer!.defaultSize).toBe("420px")
    expect(
      await screen.findByRole("button", { name: /show the file explorer/i }),
    ).toBeTruthy()
  })

  // A browser check on a phone at 390px: open the standalone editor, press Tab
  // from the header and watch focus skip the folded explorer's controls; open
  // the explorer and Tab reaches them again.
  it("takes a folded explorer out of the tab order and the accessibility tree, and puts it back when open", async () => {
    localStorage.setItem(
      EXPLORER_LAYOUT_KEY,
      JSON.stringify({ px: 420, collapsed: true }),
    )
    await mountWithTab(PATH)
    await screen.findByRole("button", { name: /show the file explorer/i })
    const folded = document.querySelector('[aria-label="Explorer actions"]')!
    expect(folded.closest("[inert]")).not.toBeNull()
    cleanup()
    localStorage.clear()
    await mountWithTab(PATH)
    await screen.findByRole("button", { name: /hide the file explorer/i })
    const open = document.querySelector('[aria-label="Explorer actions"]')!
    expect(open.closest("[inert]")).toBeNull()
  })

  it("clips both panel wrappers so panes own their scrolling", async () => {
    await mountWithTab(PATH)
    // The overlay Dialog portals to document.body, so query the document.
    const panels = document.querySelectorAll("[data-panel]")
    expect(panels.length).toBe(2)
    for (const panel of panels) {
      const wrapper = panel.firstElementChild as HTMLElement
      expect(wrapper.style.overflow).toBe("hidden")
    }
  })
})

// The two "open" controls in the header sit next to each other and do
// completely different things: one spawns a GUI editor on the machine dux
// runs on, the other opens a link in a new browser tab. Both carried the
// external-link arrow, so the pair read as one control accidentally
// duplicated. The link keeps the arrow, which is what the arrow means on the
// web; the local spawn takes a laptop.
describe("the overlay's header names the root, and the status bar names the file", () => {
  beforeEach(async () => {
    vi.clearAllMocks()
    installBootStubs()
    // An earlier describe's settled buffer would be seeded straight back in.
    const { clearRootDrafts } = await import("@/lib/editorDrafts")
    clearRootDrafts(rootKey(agentRoot(SESSION)))
    readMock.mockResolvedValue({
      path: PATH,
      content: ON_DISK,
      binary: false,
      read_only: false,
      size: 2048,
    })
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  it("says Editor for the agent, as a chip, and keeps its own two ways out", async () => {
    await mountWithTab(PATH)
    await screen.findByTestId("code-editor")
    const header = screen
      .getByRole("button", { name: /the file explorer/i })
      .closest("div.border-b") as HTMLElement
    expect(within(header).getByText("Editor for")).toBeTruthy()
    // No spine in this harness, so the name falls back to the session id,
    // which is poor but truthful.
    const chip = within(header).getByText(SESSION)
    expect(chip.getAttribute("data-slot")).toBe("inline-code")
    expect(within(header).queryByText(PATH)).toBeNull()
    // The overlay is desktop-only and keeps Open in new tab and Close; the
    // phone's Back is the standalone tab's alone.
    expect(within(header).getByRole("link", { name: /open in new tab/i })).toBeTruthy()
    expect(within(header).getByRole("button", { name: /^close$/i })).toBeTruthy()
    expect(within(header).queryByRole("button", { name: "Back" })).toBeNull()
  })

  it("follows the live editor's cursor and model while it is on screen, and drops them in diff mode", async () => {
    await mountWithTab(PATH)
    await screen.findByTestId("code-editor")
    expect(await screen.findByText("Ln 4, Col 2")).toBeTruthy()
    expect(screen.getByText("42 lines")).toBeTruthy()
    expect(screen.getByText("Spaces: 4")).toBeTruthy()
    expect(screen.getByText("LF")).toBeTruthy()
    cleanup()
    diffMock.mockResolvedValue({
      path: PATH,
      original: "a\n",
      modified: "b\n",
      binary: false,
    })
    await mountWithTab(PATH, "diff")
    await screen.findByTestId("diff-viewer")
    expect(screen.getByText(PATH).closest("div.border-t")).toBeTruthy()
    expect(screen.queryByText("Ln 4, Col 2")).toBeNull()
    expect(screen.queryByText("42 lines")).toBeNull()
    // The diff editor highlights by the picked language, so the picker stays.
    expect(
      screen.getByRole("button", { name: /^syntax language:/i }),
    ).toBeTruthy()
  })

  it("puts the path, the dirty dot and the size on disk in the status bar", async () => {
    await mountWithDirtyTab()
    const path = screen.getByText(PATH)
    const bar = path.closest("div.border-t") as HTMLElement
    expect(bar).toBeTruthy()
    expect(within(bar).getByText("unsaved changes")).toBeTruthy()
    expect(within(bar).getByText("2.0 KiB")).toBeTruthy()
  })
})

describe("Open local editor sits in the status bar, on a local instance only", () => {
  beforeEach(() => {
    vi.clearAllMocks()
    installBootStubs()
    localAccess = true
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
    localAccess = true
  })

  it("puts it in the status bar, not the header, and lists the editors", async () => {
    await mountWithTab(PATH)
    const local = screen.getByRole("button", { name: /open local editor/i })
    expect(local.closest("div.border-t")).toBeTruthy()
    expect(local.closest("div.border-b")).toBeNull()
    // Desktop only: a phone reaches it through the header's fold instead.
    expect(local.closest(".max-md\\:hidden")).toBeTruthy()
    fireEvent.click(local)
    for (const editor of OPEN_IN_EDITORS) {
      expect(await screen.findByRole("menuitem", { name: editor.label })).toBeTruthy()
    }
  })

  it("is absent from the status bar, the header and the phone fold over a remote URL", async () => {
    localAccess = false
    await mountWithTab(PATH)
    await screen.findByTestId("code-editor")
    expect(screen.queryByRole("button", { name: /open local editor/i })).toBeNull()
    fireEvent.click(screen.getByRole("button", { name: "More editor actions" }))
    await screen.findByRole("menu")
    expect(screen.queryByRole("menuitem", { name: /open local editor/i })).toBeNull()
  })

  it("gives it and Open in new tab different icons, and the arrow to the link", async () => {
    await mountWithTab(PATH)
    const local = screen.getByRole("button", { name: /open local editor/i })
    const newTab = screen.getByText("Open in new tab").closest("a")!
    // Exact class match, not a substring: lucide names are prefixes of each
    // other ("lucide-laptop" of "lucide-laptop-minimal").
    expect(local.querySelector("svg.lucide-laptop")).toBeTruthy()
    expect(local.querySelector("svg.lucide-external-link")).toBeNull()
    expect(newTab.querySelector("svg.lucide-external-link")).toBeTruthy()
    expect(newTab.querySelector("svg.lucide-laptop")).toBeNull()
  })

  it("offers the same local editors in the status bar and the phone fold", async () => {
    await mountWithTab(PATH)

    fireEvent.click(screen.getByRole("button", { name: /open local editor/i }))
    for (const editor of OPEN_IN_EDITORS) {
      expect(await screen.findByRole("menuitem", { name: editor.label })).toBeTruthy()
    }

    fireEvent.keyDown(document, { key: "Escape" })
    fireEvent.click(screen.getByRole("button", { name: "More editor actions" }))
    fireEvent.click(
      await screen.findByRole("menuitem", { name: "Open local editor" }),
    )
    for (const editor of OPEN_IN_EDITORS) {
      expect(await screen.findByRole("menuitem", { name: editor.label })).toBeTruthy()
    }
  })
})

// Every control across the editor's header is one of a cluster: the shared
// Button's outline variant at the one h-8 height token, with the 40px floor on a
// phone wherever the control is painted there. The File/Diff switch is the same
// outline buttons joined as the shared ButtonGroup, its current mode marked by
// the variant's pressed state rather than a filled button. jsdom cannot paint,
// so the variant and size classes are what is pinned; the pixel truth is the
// screenshot pass.
describe("editor header controls share one outline look", () => {
  beforeEach(() => {
    vi.clearAllMocks()
    installBootStubs()
    // `clearAllMocks` keeps implementations, and earlier describes leave
    // `readMock` refusing; answer with a plain file so this is order-independent.
    readMock.mockResolvedValue({
      path: "README.md",
      content: ON_DISK,
      binary: false,
      read_only: false,
    })
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  function expectOutline(control: HTMLElement, phoneFloor: boolean) {
    expect(control.getAttribute("data-slot")).not.toBeNull()
    expect(control.className).toContain("border-border")
    expect(control.className).not.toMatch(/(^|\s)bg-primary(\s|$)/)
    expect(control.className).toMatch(/(^|\s)(h-8|size-8)(\s|$)/)
    // A finger at desktop width (a tablet) gets the 40px floor too, and the
    // whole row moves together, so the one-height rule holds there as well.
    expect(control.className).toMatch(/pointer-coarse:(h-10|size-10)/)
    if (phoneFloor) {
      expect(control.className).toMatch(/max-md:(h-10|size-10)/)
    } else {
      // Hidden on a phone by itself or by the wrapper it sits in.
      expect(control.closest(".max-md\\:hidden")).not.toBeNull()
    }
  }

  it("draws every acting control as an outline button at one height", async () => {
    await mountWithTab("README.md")
    await screen.findByTestId("code-editor")

    // Painted on a phone too, so each keeps the touch floor there.
    expectOutline(
      screen.getByRole("button", { name: /hide the file explorer/i }),
      true,
    )
    expectOutline(screen.getByLabelText("More editor actions"), true)
    expectOutline(screen.getByRole("link", { name: /open in new tab/i }), true)
    expectOutline(screen.getByRole("button", { name: /^close$/i }), true)

    // Desktop only: the phone reaches these through the fold.
    expectOutline(screen.getByRole("button", { name: /preview/i }), false)
  })

  // Save is the cluster's one filled primary action, because it commits the
  // user's work; it keeps the one height, and nothing else in the header is
  // filled.
  it("fills Save alone, at the header's one height", async () => {
    await mountWithTab("README.md")
    await screen.findByTestId("code-editor")
    const save = screen.getByRole("button", { name: /save/i })
    expect(save.className).toMatch(/(^|\s)bg-primary(\s|$)/)
    expect(save.className).not.toContain("border-border")
    expect(save.className).toMatch(/(^|\s)h-8(\s|$)/)
    expect(save.className).toContain("pointer-coarse:h-10")
    expect(save.className).toContain("max-md:h-10")

    const row = save.closest("div.border-b") as HTMLElement
    const filled = [...row.querySelectorAll<HTMLElement>("button, a")].filter(
      (control) => /(^|\s)bg-primary(\s|$)/.test(control.className),
    )
    expect(filled).toEqual([save])
    for (const control of row.querySelectorAll<HTMLElement>("button, a")) {
      if (control === save) continue
      expect(control.className, control.textContent ?? "").toContain("border-border")
    }
  })

  // The header must fit from the md breakpoint up, where its labelled controls
  // did not: below xl each drops its words to a screen-reader-only label (so its
  // accessible name is unchanged) and becomes an icon square, named on hover and
  // focus by the shared tooltip. jsdom cannot lay out, so the responsive classes
  // are pinned; the pixel truth is the screenshot pass.
  it("drops the labelled controls to icons below xl, each named by the shared tooltip", async () => {
    await mountWithTab("README.md", "file", ["README.md"])
    await screen.findByTestId("code-editor")
    const controls: [HTMLElement, string][] = [
      [screen.getByRole("button", { name: /^file$/i }), "File"],
      [screen.getByRole("button", { name: /^diff$/i }), "Diff"],
      [screen.getByRole("button", { name: /preview/i }), "Preview"],
      [screen.getByRole("link", { name: /open in new tab/i }), "Open in new tab"],
      [screen.getByRole("button", { name: /^close$/i }), "Close"],
    ]
    for (const [control, label] of controls) {
      const words = within(control).getByText(label)
      expect(words.className, label).toContain("max-xl:sr-only")
      // Square below xl: the `⋯`'s width, with no padding to push the icon
      // off the middle (HeaderButton.test.tsx reads the sizes from the box).
      expect(control.className, label).toContain("max-xl:w-8")
      expect(control.className, label).toContain("max-xl:px-0")
    }
    for (const [control, label] of controls) {
      fireEvent.focus(control)
      await waitFor(() =>
        expect(
          [...document.querySelectorAll("[data-slot=tooltip-content]")].some(
            (node) => node.textContent === label,
          ),
          label,
        ).toBe(true),
      )
      fireEvent.blur(control)
    }
  })

  it("floors the header row for a finger at desktop width", async () => {
    await mountWithTab("README.md")
    const btn = await screen.findByRole("button", { name: /the file explorer/i })
    const row = btn.closest("div.border-b") as HTMLElement
    // 40px controls + py-2 + border-b = 57px.
    expect(row.className).toContain("pointer-coarse:min-h-14.25")
  })

  it("joins File and Diff as one outline button group, the current mode pressed", async () => {
    await mountWithTab("README.md", "file", ["README.md"])
    await screen.findByTestId("code-editor")
    const group = screen.getByRole("group", { name: "View mode" })
    expect(group.getAttribute("data-slot")).toBe("button-group")
    expect(group.className).toContain("max-md:hidden")

    const file = within(group).getByRole("button", { name: /file/i })
    const diff = within(group).getByRole("button", { name: /diff/i })
    for (const control of [file, diff]) {
      expect(control.className).toContain("border-border")
      expect(control.className).not.toMatch(/(^|\s)bg-primary(\s|$)/)
      expect(control.className).toMatch(/(^|\s)h-8(\s|$)/)
      // The variant marks the pressed one, so a mode is visible at a glance.
      expect(control.className).toContain("aria-pressed:bg-primary")
    }
    expect(file.getAttribute("aria-pressed")).toBe("true")
    expect(diff.getAttribute("aria-pressed")).toBe("false")
    // Preview is the header's other toggle, so it wears the same pressed look.
    expect(
      screen.getByRole("button", { name: /preview/i }).className,
    ).toContain("aria-pressed:bg-primary")
  })
})

// The header row must not change height as its controls come and go. Every
// control is the one h-8 (32px) token, and without a floor the row would still
// shrink to the path's line box when no file is open. jsdom cannot measure
// pixels, so what is pinned is the min-h floor class; the pixel truth is the
// screenshot pass.
describe("editor header keeps a stable height", () => {
  beforeEach(() => {
    vi.clearAllMocks()
    installBootStubs()
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  async function headerRow(): Promise<HTMLElement> {
    const btn = await screen.findByRole("button", {
      name: /the file explorer/i,
    })
    const row = btn.closest("div.border-b") as HTMLElement
    expect(row).toBeTruthy()
    return row
  }

  it("carries the min-h floor with a file open (Save present)", async () => {
    await mountWithTab(PATH)
    await screen.findByRole("button", { name: /save/i })
    const row = await headerRow()
    expect(row.className).toContain("min-h-12.25")
  })

  it("carries the same floor with no file open (Save absent)", async () => {
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    const { getSnapshot } = await import("@/lib/store")
    mockState = {
      ...getSnapshot(),
      editorTarget: { root: agentRoot(SESSION), initialPath: null },
      editorTabs: { [rootKey(agentRoot(SESSION))]: { tabs: [], activeId: null } },
    } as DuxState
    render(<EditorOverlay />)
    expect(screen.queryByRole("button", { name: /save/i })).toBeNull()
    const row = await headerRow()
    expect(row.className).toContain("min-h-12.25")
  })
})

// The explorer is a collapsible resizable panel with an explicit header
// toggle. Layout drag behavior belongs to the preview-env visual pass; what
// is pinned here is that the toggle exists, meets the touch floor, and the
// overlay starts expanded when nothing is stored.
describe("file explorer collapse toggle", () => {
  beforeEach(() => {
    vi.clearAllMocks()
    installBootStubs()
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  it("offers Open in new tab as a labeled anchor to the standalone address", async () => {
    await mountWithTab(PATH)
    // A visible label, not an icon-only button: the accessible name IS the
    // on-screen text, and the control is a real anchor so middle-click and
    // ctrl/cmd-click keep their native semantics.
    const link = await screen.findByRole("link", { name: /open in new tab/i })
    expect(link.getAttribute("href")).toContain("#/editor/agent/")
    expect(link.getAttribute("target")).toBe("_blank")
    // The opener is kept on purpose: the new tab writes as this page.
    expect(link.getAttribute("rel")).toBe("opener")
  })

  it("renders in the header, starts expanded, and meets the touch floor", async () => {
    await mountWithTab(PATH)
    const btn = await screen.findByRole("button", {
      name: /hide the file explorer/i,
    })
    expect(btn.className).toContain("max-md:size-10")
    // The control's state is carried by its CHANGING accessible name
    // (Hide/Show); aria-pressed on top of a changing name would contradict
    // it, so it must not be present.
    expect(btn.getAttribute("aria-pressed")).toBeNull()
    // Expanded means the explorer's search box is on screen.
    expect(screen.getByPlaceholderText("Search files…")).toBeTruthy()
  })

  // The divider is a Tab stop wherever it can be dragged, so a screen reader
  // must hear what it resizes.
  it("names the divider between the file list and the editor", async () => {
    await mountWithTab(PATH)
    await screen.findByRole("button", { name: /hide the file explorer/i })
    expect(screen.getByRole("separator", { name: "Resize file list" })).toBeTruthy()
  })
})

// A file drop that MISSES the file tree must not navigate the tab away.
//
// The browser's default action for a dropped file is to open it, which
// discards the whole SPA and every unsaved in-memory buffer with it. The
// editor now invites exactly this drag (the tree takes file drops), so a drop
// landing on Monaco, the tab strip or the panel chrome is an ordinary
// near-miss rather than an exotic one. `lib/editorDrafts.ts` puts a
// `beforeunload` prompt in the way, so the work is not lost silently, but a
// prompt the user has to answer is not the feature.
describe("a file drop that misses the tree", () => {
  beforeEach(() => {
    vi.clearAllMocks()
    installBootStubs()
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  // What the browser reads to decide whether to handle the drop itself:
  // whether anything called preventDefault.
  function fileDrag() {
    return { dataTransfer: { types: ["Files"], files: [], items: [] } }
  }

  it("is cancelled by the overlay, so the browser never opens the file", async () => {
    await mountWithTab(PATH)
    // The overlay's own surface. Anything inside it that does not claim the
    // drop itself bubbles here.
    const surface = await screen.findByRole("dialog")

    const over = fireEvent.dragOver(surface, fileDrag())
    const dropped = fireEvent.drop(surface, fileDrag())
    // `fireEvent` returns false when a handler called preventDefault, which is
    // the whole signal: with no handler the browser takes the drop and
    // navigates.
    expect(over).toBe(false)
    expect(dropped).toBe(false)
  })

  it("leaves an in-app drag alone, so nothing else is disturbed", async () => {
    await mountWithTab(PATH)
    const surface = await screen.findByRole("dialog")
    const textDrag = {
      dataTransfer: { types: ["text/plain"], files: [], items: [] },
    }
    expect(fireEvent.dragOver(surface, textDrag)).toBe(true)
    expect(fireEvent.drop(surface, textDrag)).toBe(true)
  })
})

// A file mutation confirms itself only when its outcome is not already on
// screen. Delete is the sharp one: its dialog closes the moment it is
// confirmed rather than when the request settles, so a silent success would
// leave no trace at all. A create and an in-place rename are the opposite: the
// tree row and the open tab carry the result, so they say nothing.
describe("file mutations confirm themselves when nothing else does", () => {
  const ENTRY = {
    name: "notes.md",
    path: "notes.md",
    is_dir: false,
    is_symlink: false,
    expandable: false,
  }

  beforeEach(() => {
    vi.clearAllMocks()
    installBootStubs()
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
    // The tree mock's implementation survives clearAllMocks, so put the
    // default back for the rest of the file.
    treeMock.mockImplementation(async () => ({ dir: "", entries: [] }))
  })

  async function rowMenu(item: RegExp): Promise<void> {
    treeMock.mockImplementation(async () => ({ dir: "", entries: [ENTRY] }))
    await mountWithTab(PATH)
    const row = await screen.findByText("notes.md")
    fireEvent.contextMenu(row)
    fireEvent.click(await screen.findByText(item))
  }

  it("creates without a word, because the new entry is in the tree", async () => {
    await mountWithTab(PATH)
    fireEvent.click(screen.getByRole("button", { name: /new file/i }))
    fireEvent.change(await screen.findByPlaceholderText("example.ts"), {
      target: { value: "new.ts" },
    })
    fireEvent.click(screen.getByRole("button", { name: /^create$/i }))
    await waitFor(() => expect(createFileMock).toHaveBeenCalled())
    expect(toastSuccess).not.toHaveBeenCalled()
    expect(toastError).not.toHaveBeenCalled()
  })

  it("says what it renamed, because the re-sorted row can leave the part of the tree in view", async () => {
    await rowMenu(/^Rename…$/)
    const field = await screen.findByDisplayValue("notes.md")
    fireEvent.change(field, { target: { value: "notes.txt" } })
    fireEvent.click(screen.getByRole("button", { name: /^rename$/i }))
    await waitFor(() => expect(renameMock).toHaveBeenCalled())
    await waitFor(() => expect(toastSuccess).toHaveBeenCalledTimes(1))
    const said = render(<>{toastSuccess.mock.calls[0][0] as ReactNode}</>)
    expect(said.container.textContent).toBe("Renamed notes.md to notes.txt.")
    // Both names are chips, not quotations.
    expect(said.container.querySelectorAll("code")).toHaveLength(2)
    expect(toastError).not.toHaveBeenCalled()
  })

  it("still reports a refused create, which the tree cannot show", async () => {
    createFileMock.mockRejectedValueOnce(new Error("permission denied"))
    await mountWithTab(PATH)
    fireEvent.click(screen.getByRole("button", { name: /new file/i }))
    fireEvent.change(await screen.findByPlaceholderText("example.ts"), {
      target: { value: "new.ts" },
    })
    fireEvent.click(screen.getByRole("button", { name: /^create$/i }))
    await waitFor(() => expect(toastError).toHaveBeenCalled())
    expect(String(toastError.mock.calls[0][0])).toContain("permission denied")
    expect(toastSuccess).not.toHaveBeenCalled()
  })

  it("says what it deleted, even though the dialog is already gone", async () => {
    await rowMenu(/^Delete…$/)
    fireEvent.click(await screen.findByRole("button", { name: /^delete$/i }))
    await waitFor(() => expect(removeMock).toHaveBeenCalled())
    await waitFor(() =>
      expect(toastSuccess).toHaveBeenCalledWith(
        "Deleted file notes.md",
        expect.anything(),
      ),
    )
    expect(toastSuccess).toHaveBeenCalledTimes(1)
    expect(toastError).not.toHaveBeenCalled()
  })

  it("a refused delete still reports the failure, and never claims success", async () => {
    removeMock.mockRejectedValueOnce(new Error("permission denied"))
    await rowMenu(/^Delete…$/)
    fireEvent.click(await screen.findByRole("button", { name: /^delete$/i }))
    await waitFor(() => expect(toastError).toHaveBeenCalled())
    expect(String(toastError.mock.calls[0][0])).toContain("permission denied")
    expect(toastSuccess).not.toHaveBeenCalled()
  })
})

// The language picker. Monaco's inference from the file's URI is unchanged
// and remains the default; this is the per-file escape hatch for the file it
// guesses wrong, which for a ".lock" or an extensionless script is every
// time. The override is session-lived and keyed by path.
describe("the status bar's language picker", () => {
  beforeEach(async () => {
    vi.clearAllMocks()
    installBootStubs()
    // The draft cache is module-level and outlives a render, so an earlier
    // describe's settled fileError for this session would be seeded straight
    // back in and the pane would never reach the editor arm at all.
    const { clearRootDrafts } = await import("@/lib/editorDrafts")
    clearRootDrafts(rootKey(agentRoot(SESSION)))
    // `clearAllMocks` clears calls and KEEPS implementations, and earlier
    // describes in this file leave `readMock` rejecting and `diffMock`
    // returning their own sides. Put both back, or the panes never reach the
    // arm that renders an editor at all.
    readMock.mockResolvedValue({
      path: PATH,
      content: ON_DISK,
      binary: false,
      read_only: false,
    })
    diffMock.mockResolvedValue({
      path: PATH,
      original: "a\n",
      modified: "b\n",
      binary: false,
    })
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  async function picker(): Promise<HTMLElement> {
    return await screen.findByRole("button", { name: /^syntax language:/i })
  }

  it("names the language Monaco would infer, with no override in force", async () => {
    // src/big.txt: the registry claims ".txt" as plaintext.
    await mountWithTab(PATH)
    await screen.findByTestId("code-editor")
    expect((await picker()).textContent).toContain("Plain text")
    // And nothing is forced on the editor: the prop is absent, so Monaco's
    // own URI inference is what decides.
    expect(
      screen.getByTestId("code-editor").getAttribute("data-language"),
    ).toBe("")
  })

  it("applies a pick to the open editor, and says so on the trigger", async () => {
    await mountWithTab(PATH)
    await screen.findByTestId("code-editor")
    fireEvent.click(await picker())
    fireEvent.click(await screen.findByRole("option", { name: /^TOML$/ }))
    await waitFor(() =>
      expect(
        screen.getByTestId("code-editor").getAttribute("data-language"),
      ).toBe("toml"),
    )
    expect((await picker()).textContent).toContain("TOML")
  })

  it("Auto clears the override and hands the file back to Monaco", async () => {
    await mountWithTab(PATH)
    await screen.findByTestId("code-editor")
    fireEvent.click(await picker())
    fireEvent.click(await screen.findByRole("option", { name: /^TOML$/ }))
    await waitFor(() =>
      expect(
        screen.getByTestId("code-editor").getAttribute("data-language"),
      ).toBe("toml"),
    )
    fireEvent.click(await picker())
    fireEvent.click(await screen.findByRole("option", { name: /^Auto$/ }))
    await waitFor(() =>
      expect(
        screen.getByTestId("code-editor").getAttribute("data-language"),
      ).toBe(""),
    )
    expect((await picker()).textContent).toContain("Plain text")
  })

  // The stub above cannot see what the real transition does to a Monaco model
  // (Monaco does not load under vitest at all), and the wrapper's own effect
  // SKIPS an undefined language. The decision that covers it
  // is `autoRevertLanguageId`, tested un-stubbed in lib/editorLanguage.test.ts;
  // this asserts only that the picker clears the prop, which is its half.
  it("follows a rename, so a correction is not silently reverted", async () => {
    treeMock.mockImplementation(async () => ({
      dir: "",
      entries: [
        {
          name: "big.txt",
          path: PATH,
          is_dir: false,
          is_symlink: false,
          expandable: false,
        },
      ],
    }))
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    const view = await mountWithTab(PATH)
    await screen.findByTestId("code-editor")
    fireEvent.click(await picker())
    fireEvent.click(await screen.findByRole("option", { name: /^TOML$/ }))
    await waitFor(() =>
      expect(
        screen.getByTestId("code-editor").getAttribute("data-language"),
      ).toBe("toml"),
    )

    // The name appears twice, on the tab pill and on the tree row; the tree is
    // the one with the context menu, so scope the query to the drop surface.
    const tree = await screen.findByTestId("file-tree-drop-surface")
    fireEvent.contextMenu(await within(tree).findByText("big.txt"))
    fireEvent.click(await screen.findByText(/^Rename…$/))
    fireEvent.change(await screen.findByDisplayValue("big.txt"), {
      target: { value: "big.toml" },
    })
    fireEvent.click(screen.getByRole("button", { name: /^rename$/i }))
    await waitFor(() => expect(renameMock).toHaveBeenCalled())

    // The store retargets the TAB; `useDux` is stubbed in this file, so the
    // new path is mirrored in by hand. The override has to have followed, or
    // the file the user just corrected reverts under them.
    mockState = {
      ...mockState,
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: {
          tabs: [
            {
              id: TAB_ID,
              path: "src/big.toml",
              dirty: false,
              preview: false,
              mode: "file" as const,
            },
          ],
          activeId: TAB_ID,
        },
      },
    } as DuxState
    view.rerender(<EditorOverlay />)
    await waitFor(() =>
      expect(
        screen.getByTestId("code-editor").getAttribute("data-language"),
      ).toBe("toml"),
    )
    treeMock.mockImplementation(async () => ({ dir: "", entries: [] }))
  })

  // The override is documented to last until the file is CLOSED. It was keyed
  // by path and never pruned, so closing the tab and opening the same path
  // again silently re-applied it, and a different file that later took that
  // path inherited it.
  it("dies with the tab, so reopening the path re-infers", async () => {
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    const other = {
      id: "tab-2",
      path: "src/other.txt",
      dirty: false,
      preview: false,
      mode: "file" as const,
    }
    const view = await mountWithTab(PATH)
    // A sibling tab stays open throughout, so the body is never unmounted and
    // the assertion is about PRUNING rather than about losing the whole map.
    mockState = {
      ...mockState,
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: {
          tabs: [
            {
              id: TAB_ID,
              path: PATH,
              dirty: false,
              preview: false,
              mode: "file" as const,
            },
            other,
          ],
          activeId: TAB_ID,
        },
      },
    } as DuxState
    view.rerender(<EditorOverlay />)
    await screen.findByTestId("code-editor")
    fireEvent.click(await picker())
    fireEvent.click(await screen.findByRole("option", { name: /^TOML$/ }))
    await waitFor(() =>
      expect(
        screen.getByTestId("code-editor").getAttribute("data-language"),
      ).toBe("toml"),
    )

    // Close the corrected tab.
    mockState = {
      ...mockState,
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: { tabs: [other], activeId: other.id },
      },
    } as DuxState
    view.rerender(<EditorOverlay />)
    // Reopen the same path as a NEW tab.
    mockState = {
      ...mockState,
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: {
          tabs: [
            other,
            {
              id: "tab-3",
              path: PATH,
              dirty: false,
              preview: false,
              mode: "file" as const,
            },
          ],
          activeId: "tab-3",
        },
      },
    } as DuxState
    view.rerender(<EditorOverlay />)
    await waitFor(() =>
      expect(
        screen.getByTestId("code-editor").getAttribute("data-language"),
      ).toBe(""),
    )
    expect((await picker()).textContent).toContain("Plain text")
  })

  it("applies to the diff view too, which is just as wrong about the file", async () => {
    await mountWithTab(PATH, "diff")
    await screen.findByTestId("diff-viewer")
    fireEvent.click(await picker())
    fireEvent.click(await screen.findByRole("option", { name: /^TOML$/ }))
    await waitFor(() =>
      expect(
        screen.getByTestId("diff-viewer").getAttribute("data-language"),
      ).toBe("toml"),
    )
  })

  it("sits in the status bar and the phone's fold, never in the header", async () => {
    await mountWithTab(PATH)
    await screen.findByTestId("code-editor")
    const trigger = await picker()
    expect(trigger.closest("div.border-t")).toBeTruthy()
    expect(trigger.closest("div.border-b")).toBeNull()
    // The phone reaches it through the header's one fold, as before.
    fireEvent.click(screen.getByRole("button", { name: /more editor actions/i }))
    expect(
      await screen.findByRole("menuitem", { name: /plain text/i }),
    ).toBeTruthy()
  })

  function search(): HTMLElement {
    return screen.getByRole("combobox", { name: "Search languages" })
  }
  function shownLanguages(): string[] {
    return screen.getAllByRole("option").map((o) => o.textContent ?? "")
  }

  it("opens on a focused search that filters by extension as you type, Auto pinned above", async () => {
    await mountWithTab(PATH)
    await screen.findByTestId("code-editor")
    fireEvent.click(await picker())
    await waitFor(() => expect(document.activeElement).toBe(search()))
    fireEvent.change(search(), { target: { value: "yml" } })
    expect(shownLanguages()).toEqual(["Auto", "YAML"])
    fireEvent.change(search(), { target: { value: "" } })
    expect(shownLanguages()).toEqual(["Auto", "Plain text", "TOML", "TypeScript", "YAML"])
  })

  it("picks the best match on Enter, and checks it the next time it opens", async () => {
    await mountWithTab(PATH)
    await screen.findByTestId("code-editor")
    fireEvent.click(await picker())
    fireEvent.change(search(), { target: { value: "yml" } })
    fireEvent.keyDown(search(), { key: "Enter" })
    await waitFor(() =>
      expect(
        screen.getByTestId("code-editor").getAttribute("data-language"),
      ).toBe("yaml"),
    )
    await waitFor(() => expect(screen.queryByRole("listbox")).toBeNull())
    fireEvent.click(await picker())
    expect(
      (await screen.findByRole("option", { name: /^YAML$/ })).getAttribute("data-checked"),
    ).toBe("true")
    expect(
      screen.getByRole("option", { name: /^Auto$/ }).getAttribute("data-checked"),
    ).toBe("false")
  })

  it("moves the highlight through the matches with the arrow keys", async () => {
    await mountWithTab(PATH)
    await screen.findByTestId("code-editor")
    fireEvent.click(await picker())
    // "t" leads with Plain text (its "text" alias), then TOML.
    fireEvent.change(search(), { target: { value: "t" } })
    fireEvent.keyDown(search(), { key: "ArrowDown" })
    fireEvent.keyDown(search(), { key: "Enter" })
    await waitFor(() =>
      expect(
        screen.getByTestId("code-editor").getAttribute("data-language"),
      ).toBe("toml"),
    )
  })

  it("closes on Escape without changing the language", async () => {
    await mountWithTab(PATH)
    await screen.findByTestId("code-editor")
    fireEvent.click(await picker())
    fireEvent.change(search(), { target: { value: "toml" } })
    fireEvent.keyDown(search(), { key: "Escape" })
    await waitFor(() => expect(screen.queryByRole("listbox")).toBeNull())
    expect(
      screen.getByTestId("code-editor").getAttribute("data-language"),
    ).toBe("")
  })

  it("says so when nothing matches, and still offers Auto", async () => {
    await mountWithTab(PATH)
    await screen.findByTestId("code-editor")
    fireEvent.click(await picker())
    fireEvent.change(search(), { target: { value: "cobol" } })
    expect(screen.getByText("No language matches that search.")).toBeTruthy()
    expect(shownLanguages()).toEqual(["Auto"])
  })

  it("does not render for an image tab, which has no language to pick", async () => {
    await mountWithTab("assets/logo.png")
    await screen.findByRole("img")
    expect(
      screen.queryByRole("button", { name: /^syntax language:/i }),
    ).toBeNull()
  })
})

// --- The file changes on disk underneath the editor -------------------------
//
// The bug, reported and reproduced: an agent edits a file the web editor has
// open, and the editor keeps showing the old text forever. Three mechanisms
// stacked to guarantee it (the load effect never re-reads a loaded path, the
// draft cache restores the stale buffer across remounts, and Monaco reattaches
// the retained model), and the save on top of that was unconditional, so
// saving the stale buffer destroyed the agent's work.
//
// These drive the whole journey through the real component with a mock disk
// behind /read and /info, because the interesting part is not any one helper:
// it is which of the three triggers fires, what it does to a clean versus a
// dirty buffer, and what the user is offered when the editor cannot decide.
describe("when the file changes on disk underneath the editor", () => {
  const OTHER = "src/other.txt"
  const AGENT_TEXT = "the agent rewrote this\n"
  const TAB_B = "tab-b"

  // The mock disk: one record per path, mutated mid-test to stand in for the
  // agent's edit. Both /read and /info answer from it, which is what makes the
  // metadata check meaningful (a check that could not disagree with the read
  // would prove nothing).
  let disk: Map<string, { content: string; modified: string; size: number }>

  function put(path: string, content: string, modified: string) {
    disk.set(path, { content, modified, size: content.length })
  }

  function slice(additions: number, deletions: number) {
    return {
      sessionId: SESSION,
      phase: "loaded" as const,
      rev: 1,
      staged: [],
      unstaged: [
        { path: PATH, status: "M", additions, deletions, staged: false },
      ],
      error: null,
    }
  }

  function tab(id: string, path: string, dirty = false) {
    return { id, path, dirty, preview: false, mode: "file" as const }
  }

  function setTabs(
    tabs: ReturnType<typeof tab>[],
    activeId: string,
    changes?: unknown,
  ) {
    mockState = {
      ...mockState,
      ...(changes === undefined ? {} : { changes }),
      editorTabs: { [rootKey(agentRoot(SESSION))]: { tabs, activeId } },
    } as DuxState
  }

  // The component under test, imported once per test so `rerender` has
  // something to hand back in (the suite mocks modules, so it cannot be a
  // top-level import).
  let Overlay: () => React.ReactElement

  async function mountOne(dirty = false) {
    const { getSnapshot } = await import("@/lib/store")
    mockState = {
      ...getSnapshot(),
      editorTarget: { root: agentRoot(SESSION), initialPath: PATH },
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: { tabs: [tab(TAB_ID, PATH, dirty)], activeId: TAB_ID },
      },
    } as DuxState
    const view = render(<Overlay />)
    const box = (await screen.findByTestId("code-editor")) as HTMLTextAreaElement
    await waitFor(() => expect(box.value).toBe(ON_DISK))
    return view
  }

  function editor() {
    return screen.getByTestId("code-editor") as HTMLTextAreaElement
  }

  beforeEach(async () => {
    vi.clearAllMocks()
    installBootStubs()
    const { clearRootDrafts } = await import("@/lib/editorDrafts")
    clearRootDrafts(rootKey(agentRoot(SESSION)))
    Overlay = (await import("@/components/EditorOverlay")).EditorOverlay
    selectionActive = false
    disk = new Map()
    put(PATH, ON_DISK, "2026-01-01T00:00:00+00:00")
    put(OTHER, "other file\n", "2026-01-01T00:00:00+00:00")
    readMock.mockImplementation(async (_sessionId?: unknown, path?: unknown) => {
      const entry = disk.get(String(path))
      if (!entry) throw new Error("no such file")
      return {
        path: String(path),
        content: entry.content,
        binary: false,
        read_only: false,
        modified: entry.modified,
        size: entry.size,
      }
    })
    infoMock.mockImplementation(async (_sessionId?: unknown, path?: unknown) => {
      const entry = disk.get(String(path))
      if (!entry) {
        const { FileApiError } = await import("@/lib/fileApi")
        const { answerRead } = await import("@/lib/jsonRequest")
        throw new FileApiError(404, "no such entry in the worktree", {
          ...answerRead(null),
          kind: "wrong",
          reason: "unknown",
          subject: "file",
          said: "no such entry in the worktree",
        })
      }
      return {
        path: String(path),
        kind: "file" as const,
        size: entry.size,
        modified: entry.modified,
        mode: "644",
        permissions: "rw-r--r--",
        symlink_target: null,
        git: { state: "clean" as const },
      }
    })
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  // The reported journey, end to end.
  it("shows the new content after switching away and back", async () => {
    const view = await mountOne()
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    setTabs([tab(TAB_ID, PATH), tab(TAB_B, OTHER)], TAB_B, slice(9, 1))
    view.rerender(<Overlay />)
    await waitFor(() => expect(editor().value).toBe("other file\n"))

    setTabs([tab(TAB_ID, PATH), tab(TAB_B, OTHER)], TAB_ID)
    view.rerender(<Overlay />)
    await waitFor(() => expect(editor().value).toBe(AGENT_TEXT))
  })

  it("reloads a clean buffer in place as soon as the change signal moves", async () => {
    const view = await mountOne()
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    setTabs([tab(TAB_ID, PATH)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)
    await waitFor(() => expect(editor().value).toBe(AGENT_TEXT))
    // Silently: a buffer with nothing to lose is exactly what the user asked
    // to be kept current, so there is no banner to dismiss.
    expect(screen.queryByRole("status")).toBeNull()
  })

  it("raises the deleted banner when a background re-read finds the file gone", async () => {
    const view = await mountOne()
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    const { FileApiError } = await import("@/lib/fileApi")
    const { answerRead } = await import("@/lib/jsonRequest")
    readMock.mockRejectedValueOnce(
      new FileApiError(404, `${PATH} is not there.`, {
        ...answerRead(null),
        kind: "wrong",
        reason: "unknown",
        subject: "file",
        said: `${PATH} is not there.`,
      }),
    )
    setTabs([tab(TAB_ID, PATH)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)

    const banner = await screen.findByRole("status")
    expect(banner.textContent).toContain("deleted on disk")
    expect(editor().value).toBe(ON_DISK)
  })

  // The no-op movers. The user's own save moves the signal too, and so does
  // the changes slice merely refetching; neither may cost anything.
  it("checks but does not re-read when the signal moved and the file did not", async () => {
    const view = await mountOne()
    setTabs([tab(TAB_ID, PATH)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)
    await waitFor(() => expect(infoMock).toHaveBeenCalled())
    expect(readMock).toHaveBeenCalledTimes(1)
    expect(editor().value).toBe(ON_DISK)
  })

  it("does not check at all while the changes slice is still loading", async () => {
    const view = await mountOne()
    setTabs([tab(TAB_ID, PATH)], TAB_ID, {
      sessionId: SESSION,
      phase: "loading",
      rev: 1,
      staged: [],
      unstaged: [],
      error: null,
    })
    view.rerender(<Overlay />)
    await waitFor(() => expect(editor().value).toBe(ON_DISK))
    expect(infoMock).not.toHaveBeenCalled()
  })

  // Focus catches what the signal is blind to: a git-ignored file, or an edit
  // that happens to keep the same +/- counts.
  it("catches a change on window focus even when the signal never moves", async () => {
    await mountOne()
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(editor().value).toBe(AGENT_TEXT))
  })

  // The same revisit, arriving as the page becoming visible again: on a phone
  // returning to the browser is a visibility change and not always a focus.
  it("catches a change when the page becomes visible again", async () => {
    await mountOne()
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    fireEvent(document, new Event("visibilitychange"))
    await waitFor(() => expect(editor().value).toBe(AGENT_TEXT))
  })

  it("deduplicates freshness triggers while one check is in flight", async () => {
    const view = await mountOne()
    let releaseInfo: (() => void) | null = null
    const held = new Promise<void>((resolve) => {
      releaseInfo = resolve
    })
    infoMock.mockImplementationOnce(async () => {
      await held
      const entry = disk.get(PATH)!
      return {
        path: PATH,
        kind: "file" as const,
        size: entry.size,
        modified: entry.modified,
        mode: "644",
        permissions: "rw-r--r--",
        symlink_target: null,
        git: { state: "clean" as const },
      }
    })

    fireEvent(window, new Event("focus"))
    fireEvent(window, new Event("focus"))
    setTabs([tab(TAB_ID, PATH)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)
    await waitFor(() => expect(infoMock).toHaveBeenCalledTimes(1))

    releaseInfo!()
    await waitFor(() => expect(editor().value).toBe(ON_DISK))
  })

  it("ignores a late freshness result after the tab moves to another path", async () => {
    const view = await mountOne()
    let releaseInfo: (() => void) | null = null
    const held = new Promise<void>((resolve) => {
      releaseInfo = resolve
    })
    infoMock.mockImplementationOnce(async () => {
      await held
      return {
        path: PATH,
        kind: "file" as const,
        size: AGENT_TEXT.length,
        modified: "2026-02-02T00:00:00+00:00",
        mode: "644",
        permissions: "rw-r--r--",
        symlink_target: null,
        git: { state: "clean" as const },
      }
    })

    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(infoMock).toHaveBeenCalledTimes(1))
    setTabs([tab(TAB_ID, OTHER)], TAB_ID)
    view.rerender(<Overlay />)
    await waitFor(() => expect(editor().value).toBe("other file\n"))

    releaseInfo!()
    await waitFor(() => expect(screen.queryByRole("status")).toBeNull())
    expect(editor().value).toBe("other file\n")
    expect(readMock).toHaveBeenCalledTimes(2)
  })

  // The terminal-root case, measured rather than assumed: it gets no
  // changed-files broadcast at all, so if the other two triggers depended on
  // the slice, a terminal editor would never notice a file moving under it.
  it("still catches a change on a TERMINAL root, which has no broadcast", async () => {
    const { getSnapshot } = await import("@/lib/store")
    const terminalRoot = {
      kind: "terminal" as const,
      terminalId: "t1",
      owner: { kind: "standalone" as const },
    }
    mockState = {
      ...getSnapshot(),
      editorTarget: { root: terminalRoot, initialPath: PATH },
      editorTabs: {
        [rootKey(terminalRoot)]: {
          tabs: [tab(TAB_ID, PATH)],
          activeId: TAB_ID,
        },
      },
    } as DuxState
    render(<Overlay />)
    await waitFor(() => expect(editor().value).toBe(ON_DISK))

    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(editor().value).toBe(AGENT_TEXT))
  })

  // React runs passive effects in a later task than the commit that put the
  // loaded text on screen, so a focus can land between the two; a microtask
  // queued from the commit lands there too. The first mount only loads the
  // lazy editor, so the second one commits its read the way a page does.
  it("does not drop a focus that lands between the load's commit and its effects", async () => {
    await mountOne()
    cleanup()
    const { clearRootDrafts } = await import("@/lib/editorDrafts")
    clearRootDrafts(rootKey(agentRoot(SESSION)))
    onStubCommit = (value) => {
      if (value !== ON_DISK) return
      onStubCommit = null
      put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
      queueMicrotask(() => window.dispatchEvent(new Event("focus")))
    }
    try {
      const { getSnapshot } = await import("@/lib/store")
      mockState = {
        ...getSnapshot(),
        editorTarget: { root: agentRoot(SESSION), initialPath: PATH },
        editorTabs: {
          [rootKey(agentRoot(SESSION))]: { tabs: [tab(TAB_ID, PATH)], activeId: TAB_ID },
        },
      } as DuxState
      render(<Overlay />)
      await waitFor(() => expect(editor().value).toBe(AGENT_TEXT), { timeout: 2000 })
    } finally {
      onStubCommit = null
    }
  })

  it("never silently replaces a buffer with unsaved edits", async () => {
    const view = await mountOne(true)
    fireEvent.change(editor(), { target: { value: TYPED } })
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    setTabs([tab(TAB_ID, PATH, true)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)

    const banner = await screen.findByRole("status")
    expect(banner.textContent).toContain("changed on disk")
    expect(editor().value).toBe(TYPED)
    expect(readMock).toHaveBeenCalledTimes(1)
  })

  it("reloads a dirty buffer only after the destructive confirm", async () => {
    const view = await mountOne(true)
    fireEvent.change(editor(), { target: { value: TYPED } })
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    setTabs([tab(TAB_ID, PATH, true)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)
    await screen.findByRole("status")

    fireEvent.click(screen.getByRole("button", { name: /reload from disk/i }))
    // Cancel first: the escape hatch must actually leave the text alone.
    fireEvent.click(await screen.findByRole("button", { name: /keep my edits/i }))
    expect(editor().value).toBe(TYPED)

    fireEvent.click(screen.getByRole("button", { name: /reload from disk/i }))
    fireEvent.click(await screen.findByRole("button", { name: /discard & reload/i }))
    await waitFor(() => expect(editor().value).toBe(AGENT_TEXT))
  })

  it("lets the user keep their version and dismiss the banner", async () => {
    const view = await mountOne(true)
    fireEvent.change(editor(), { target: { value: TYPED } })
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    setTabs([tab(TAB_ID, PATH, true)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)
    await screen.findByRole("status")

    fireEvent.click(screen.getByRole("button", { name: /keep mine/i }))
    await waitFor(() => expect(screen.queryByRole("status")).toBeNull())
    expect(editor().value).toBe(TYPED)
  })

  // "Keep mine" has to MEAN something. Every window focus runs another check,
  // so without remembering what was dismissed the banner would come straight
  // back and the button would be decoration.
  it("does not raise the same change again once it is dismissed", async () => {
    const view = await mountOne(true)
    fireEvent.change(editor(), { target: { value: TYPED } })
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    setTabs([tab(TAB_ID, PATH, true)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)
    await screen.findByRole("status")
    fireEvent.click(screen.getByRole("button", { name: /keep mine/i }))
    await waitFor(() => expect(screen.queryByRole("status")).toBeNull())

    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(infoMock.mock.calls.length).toBeGreaterThan(1))
    expect(screen.queryByRole("status")).toBeNull()
    expect(editor().value).toBe(TYPED)
  })

  it("raises it again when the file changes a SECOND time", async () => {
    const view = await mountOne(true)
    fireEvent.change(editor(), { target: { value: TYPED } })
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    setTabs([tab(TAB_ID, PATH, true)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)
    await screen.findByRole("status")
    fireEvent.click(screen.getByRole("button", { name: /keep mine/i }))
    await waitFor(() => expect(screen.queryByRole("status")).toBeNull())

    put(PATH, AGENT_TEXT + "and again\n", "2026-03-03T00:00:00+00:00")
    fireEvent(window, new Event("focus"))
    expect(await screen.findByRole("status")).toBeInstanceOf(HTMLElement)
  })

  it("says so when the file was deleted, and offers to close the tab", async () => {
    const view = await mountOne(true)
    fireEvent.change(editor(), { target: { value: TYPED } })
    disk.delete(PATH)
    setTabs([tab(TAB_ID, PATH, true)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)

    const banner = await screen.findByRole("status")
    expect(banner.textContent).toContain("deleted on disk")
    expect(editor().value).toBe(TYPED)
    expect(
      screen.getByRole("button", { name: /close tab/i }),
    ).toBeInstanceOf(HTMLElement)
  })

  // The data-loss half.
  it("sends the freshness token with a save and re-baselines on the answer", async () => {
    writeMock.mockResolvedValue({
      modified: "2026-03-03T00:00:00+00:00",
      size: TYPED.length,
    })
    const view = await mountOne(true)
    fireEvent.change(editor(), { target: { value: TYPED } })
    fireEvent.click(screen.getByRole("button", { name: /save/i }))
    await waitFor(() => expect(writeMock).toHaveBeenCalled())
    expect(writeMock.mock.calls[0][3]).toEqual({
      modified: "2026-01-01T00:00:00+00:00",
      size: ON_DISK.length,
    })

    // The save moved the changed-files signal, as the user's own save always
    // does. That must not send the editor chasing its own work: the buffer
    // re-baselined on the write's answer, so the check that follows finds
    // nothing and nothing is re-read.
    put(PATH, TYPED, "2026-03-03T00:00:00+00:00")
    setTabs([tab(TAB_ID, PATH, false)], TAB_ID, slice(12, 1))
    view.rerender(<Overlay />)
    await waitFor(() => expect(infoMock).toHaveBeenCalled())
    expect(readMock).toHaveBeenCalledTimes(1)
    expect(editor().value).toBe(TYPED)
  })

  it("routes a refused save to the conflict dialog, not to an error toast", async () => {
    const { FileConflictError } = await import("@/lib/fileApi")
    writeMock.mockRejectedValueOnce(
      new FileConflictError({
        modified: "2026-02-02T00:00:00+00:00",
        size: AGENT_TEXT.length,
        deleted: false,
      }),
    )
    await mountOne(true)
    fireEvent.change(editor(), { target: { value: TYPED } })
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    fireEvent.click(screen.getByRole("button", { name: /save/i }))

    expect(
      await screen.findByText(/changed after you opened it/i),
    ).toBeInstanceOf(HTMLElement)
    expect(toastError).not.toHaveBeenCalled()
    // The draft is untouched by a refused save, exactly as for every other
    // refusal.
    expect(editor().value).toBe(TYPED)

    // Overwrite re-sends the same body with NO token, which is the only way
    // to mean "yes, I know, do it anyway".
    writeMock.mockResolvedValueOnce({
      modified: "2026-04-04T00:00:00+00:00",
      size: TYPED.length,
    })
    fireEvent.click(screen.getByRole("button", { name: /^overwrite$/i }))
    await waitFor(() => expect(writeMock).toHaveBeenCalledTimes(2))
    expect(writeMock.mock.calls[1][2]).toBe(TYPED)
    expect(writeMock.mock.calls[1][3]).toBeUndefined()
  })

  it("says nothing was written, with no overwrite offer, when the tab moved on during a refused save", async () => {
    const { FileConflictError } = await import("@/lib/fileApi")
    let fail!: (e: Error) => void
    writeMock.mockReturnValueOnce(
      new Promise((_resolve, reject) => {
        fail = reject
      }),
    )
    const view = await mountOne(true)
    fireEvent.change(editor(), { target: { value: TYPED } })
    fireEvent.click(screen.getByRole("button", { name: /save/i }))
    await waitFor(() => expect(writeMock).toHaveBeenCalled())

    setTabs([tab(TAB_B, OTHER)], TAB_B)
    view.rerender(<Overlay />)
    fail(
      new FileConflictError({
        modified: "2026-02-02T00:00:00+00:00",
        size: AGENT_TEXT.length,
        deleted: false,
      }),
    )

    await waitFor(() => expect(toastError).toHaveBeenCalled())
    const notice = render(<>{toastError.mock.calls.at(-1)![0] as ReactNode}</>)
    expect(notice.container.textContent).toBe(
      `The file ${PATH} changed on disk after you opened it, so nothing was written.`,
    )
    expect(notice.container.textContent).not.toContain("overwrite")
    notice.unmount()
    expect(screen.queryByText(/changed after you opened it/i)).toBeNull()
  })

  // The gap between deciding "this buffer is clean, reload it" and the bytes
  // arriving is a whole network round trip, and the user is typing through it.
  // Deciding once, at request time, throws those keystrokes away and leaves
  // the tab reading clean, so the loss is invisible. The decision has to be
  // taken again when the answer lands.
  it("keeps text typed while an in-place reload was in flight", async () => {
    await mountOne()
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")

    // Hold the reload's read open so the keystrokes can land inside it.
    let releaseRead: (() => void) | null = null
    const held = new Promise<void>((resolve) => {
      releaseRead = resolve
    })
    const answer = {
      path: PATH,
      content: AGENT_TEXT,
      binary: false,
      read_only: false,
      modified: "2026-02-02T00:00:00+00:00",
      size: AGENT_TEXT.length,
    }
    readMock.mockImplementationOnce(async () => {
      await held
      return answer
    })

    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(readMock).toHaveBeenCalledTimes(2))

    fireEvent.change(editor(), { target: { value: TYPED } })
    releaseRead!()

    const banner = await screen.findByRole("status")
    expect(banner.textContent).toContain("changed on disk")
    expect(editor().value).toBe(TYPED)
  })

  // The file is GONE, so the buffer is the last copy of the text in existence.
  // Closing the tab from the banner therefore has to ask exactly the way the
  // tab strip's own close does.
  it("asks before closing a deleted file's tab that still holds edits", async () => {
    const view = await mountOne(true)
    fireEvent.change(editor(), { target: { value: TYPED } })
    disk.delete(PATH)
    setTabs([tab(TAB_ID, PATH, true)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)
    await screen.findByRole("status")

    fireEvent.click(screen.getByRole("button", { name: /close tab/i }))
    expect(openEditorCloseTabMock).toHaveBeenCalledWith(agentRoot(SESSION), TAB_ID)
    expect(editorCloseTabMock).not.toHaveBeenCalled()
  })

  it("closes a deleted file's clean tab straight away", async () => {
    const view = await mountOne()
    disk.delete(PATH)
    setTabs([tab(TAB_ID, PATH)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)
    await screen.findByRole("status")

    fireEvent.click(screen.getByRole("button", { name: /close tab/i }))
    expect(editorCloseTabMock).toHaveBeenCalledWith(agentRoot(SESSION), TAB_ID)
    expect(openEditorCloseTabMock).not.toHaveBeenCalled()
  })

  // A clean buffer with a live selection gets the banner too, but for a
  // completely different reason, and telling the user they have unsaved edits
  // when they have none is the kind of wrong that makes people distrust the
  // next warning.
  it("says the reload is paused, not that there are unsaved edits, when a selection is active", async () => {
    const view = await mountOne()
    selectionActive = true
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    setTabs([tab(TAB_ID, PATH)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)

    const banner = await screen.findByRole("status")
    expect(banner.textContent).toContain("changed on disk")
    expect(banner.textContent).toContain("selection")
    expect(banner.textContent).not.toContain("unsaved edits")
    expect(editor().value).toBe(ON_DISK)

    // And the offer still works: nothing is dirty, so it reloads with no
    // destructive confirm in the way.
    fireEvent.click(screen.getByRole("button", { name: /reload from disk/i }))
    await waitFor(() => expect(editor().value).toBe(AGENT_TEXT))
  })

  /// Reload from disk replaces the text whatever it holds when the read lands,
  /// so while that read is out the editor takes no typing: anything typed
  /// meanwhile would be thrown away and the tab marked saved, with no confirm.
  /// Every ending gives the typing back.
  it("takes no typing while an asked reload is out, and gives it back however it ends", async () => {
    const view = await mountOne()
    selectionActive = true
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    setTabs([tab(TAB_ID, PATH)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)
    await screen.findByRole("status")

    const answer = pending<{ path: string; content: string; binary: boolean }>()
    readMock.mockReturnValueOnce(answer.promise)
    fireEvent.click(screen.getByRole("button", { name: /reload from disk/i }))
    await waitFor(() => expect(editor().getAttribute("data-read-only")).toBe("true"))
    // A keystroke that got through anyway is the editor's echo, never an edit.
    fireEvent.change(editor(), { target: { value: TYPED } })
    expect(editor().value).toBe(ON_DISK)
    answer.resolve({ path: PATH, content: AGENT_TEXT, binary: false })
    await waitFor(() => expect(editor().value).toBe(AGENT_TEXT))
    expect(editor().getAttribute("data-read-only")).toBe("false")

  })

  it("gives the typing back when an asked reload fails", async () => {
    const view = await mountOne()
    selectionActive = true
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    setTabs([tab(TAB_ID, PATH)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)
    await screen.findByRole("status")

    let fail!: (e: Error) => void
    readMock.mockReturnValueOnce(
      new Promise((_resolve, reject) => {
        fail = reject
      }),
    )
    fireEvent.click(screen.getByRole("button", { name: /reload from disk/i }))
    await waitFor(() => expect(editor().getAttribute("data-read-only")).toBe("true"))
    fail(new Error("the disk went away"))
    await waitFor(() => expect(editor().getAttribute("data-read-only")).toBe("false"))
    expect(editor().value).toBe(ON_DISK)
    const notice = render(<>{toastError.mock.calls.at(-1)![0] as ReactNode}</>)
    expect(notice.container.textContent).toBe(
      `Could not reload ${PATH} from disk: the disk went away.`,
    )
    notice.unmount()
  })

  // The interleaving: a check goes out against the pre-save stamp, the save
  // lands and re-baselines, and the check's answer arrives describing the
  // file the buffer now holds. Adopting the signal without clearing the state
  // pins a banner about a change that is the user's own save.
  it("clears a banner when a later check finds the buffer and the disk agree", async () => {
    await mountOne(true)
    fireEvent.change(editor(), { target: { value: TYPED } })

    // A check goes out against the pre-save baseline and is held open.
    let releaseInfo: (() => void) | null = null
    const held = new Promise<void>((resolve) => {
      releaseInfo = resolve
    })
    const preSave = {
      path: PATH,
      kind: "file" as const,
      size: ON_DISK.length,
      modified: "2026-01-01T00:00:00+00:00",
      mode: "644",
      permissions: "rw-r--r--",
      symlink_target: null,
      git: { state: "clean" as const },
    }
    infoMock.mockImplementationOnce(async () => {
      await held
      return preSave
    })
    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(infoMock).toHaveBeenCalledTimes(1))

    // The save lands underneath it and re-baselines the buffer on the bytes
    // now on disk.
    writeMock.mockResolvedValueOnce({
      modified: "2026-03-03T00:00:00+00:00",
      size: TYPED.length,
    })
    put(PATH, TYPED, "2026-03-03T00:00:00+00:00")
    fireEvent.click(screen.getByRole("button", { name: /save/i }))
    // Wait for the save to have LANDED in the buffer, not merely to have been
    // sent: the re-baseline is what the stale check then disagrees with.
    await waitFor(() =>
      expect(editorSetTabDirtyMock).toHaveBeenCalledWith(agentRoot(SESSION), TAB_ID, false),
    )

    // Now the stale check answers, describing the file as it was BEFORE the
    // save. It disagrees with the new baseline, so a banner goes up about a
    // change that is the user's own save.
    releaseInfo!()
    await screen.findByRole("status")

    // The next check compares the buffer against a disk that matches it
    // exactly. That is the moment the banner has to come down.
    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(screen.queryByRole("status")).toBeNull())
  })

  // A revisit that lands while a check is still out is not dropped: the check
  // in flight may have been asked before the change the user came back for,
  // so its answer cannot stand in for the revisit. One more check follows it.
  it("runs one more check when a revisit arrives while a check is out", async () => {
    await mountOne(true)
    let releaseInfo: (() => void) | null = null
    const held = new Promise<void>((resolve) => {
      releaseInfo = resolve
    })
    const entry = disk.get(PATH)!
    infoMock.mockImplementationOnce(async () => {
      await held
      return {
        path: PATH,
        kind: "file" as const,
        size: entry.content.length,
        modified: entry.modified,
        mode: "644",
        permissions: "rw-r--r--",
        symlink_target: null,
        git: { state: "clean" as const },
      }
    })
    const before = infoMock.mock.calls.length
    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(infoMock).toHaveBeenCalledTimes(before + 1))

    // Two revisits while the first check is held: they fold into ONE more.
    fireEvent(window, new Event("focus"))
    fireEvent(window, new Event("focus"))
    expect(infoMock).toHaveBeenCalledTimes(before + 1)

    releaseInfo!()
    await waitFor(() => expect(infoMock).toHaveBeenCalledTimes(before + 2))
    await new Promise((resolve) => setTimeout(resolve, 50))
    expect(infoMock).toHaveBeenCalledTimes(before + 2)
  })

  // A symlinked file. The read followed the link and stamped the file it
  // actually read; the info route stats the LINK, on purpose, because the info
  // panel describes the link. Comparing the buffer's stamp against the link's
  // finds a difference every single time, which made every symlinked open file
  // read as permanently stale.
  it("compares a symlinked file against its target, not against the link", async () => {
    await mountOne(true)
    fireEvent.change(editor(), { target: { value: TYPED } })
    const entry = disk.get(PATH)!
    infoMock.mockImplementation(async () => ({
      path: PATH,
      kind: "symlink" as const,
      // The link's own stat: the length of the stored target path, and the
      // moment the link was made. Nothing to do with the bytes on screen.
      size: 20,
      modified: "1999-09-09T00:00:00+00:00",
      mode: "777",
      permissions: "rwxrwxrwx",
      symlink_target: "../elsewhere/big.txt",
      target_modified: entry.modified,
      target_size: entry.size,
      git: { state: "clean" as const },
    }))

    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(infoMock).toHaveBeenCalled())
    await waitFor(() => expect(editor().value).toBe(TYPED))
    expect(screen.queryByRole("status")).toBeNull()
    expect(readMock).toHaveBeenCalledTimes(1)
  })

  // The draft cache hands a buffer back across a remount with its disk state
  // still on it. That is deliberate (see `loadRootDrafts`), and it only
  // stays honest because the mount trigger re-checks: a file put back the way
  // the buffer has it must lose the banner.
  it("re-checks a buffer restored from the draft cache on mount", async () => {
    const view = await mountOne(true)
    fireEvent.change(editor(), { target: { value: TYPED } })
    put(PATH, AGENT_TEXT, "2026-02-02T00:00:00+00:00")
    setTabs([tab(TAB_ID, PATH, true)], TAB_ID, slice(9, 1))
    view.rerender(<Overlay />)
    await screen.findByRole("status")
    cleanup()

    // Remount onto the same session: the cached buffer comes back with its
    // banner, and the mount check is the only thing that can question it.
    put(PATH, ON_DISK, "2026-01-01T00:00:00+00:00")
    setTabs([tab(TAB_ID, PATH, true)], TAB_ID, slice(9, 1))
    render(<Overlay />)
    await screen.findByTestId("code-editor")
    await waitFor(() => expect(screen.queryByRole("status")).toBeNull())
    expect(editor().value).toBe(TYPED)
  })
})

// The explorer bar puts two icon squares side by side: 28px with a mouse, with
// the spacing between them as the misclick margin, and 40px under a finger.
describe("the explorer bar's controls", () => {
  beforeEach(async () => {
    vi.clearAllMocks()
    installBootStubs()
    const { getSnapshot } = await import("@/lib/store")
    mockState = {
      ...getSnapshot(),
      editorTarget: { root: agentRoot(SESSION), initialPath: null },
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: { tabs: [], activeId: null },
      },
    } as unknown as DuxState
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  it("keeps misclick spacing between New file and the explorer menu", async () => {
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    render(<EditorOverlay />)

    // New file sits in the wrapper that explains it while it is disabled.
    const newFile = await screen.findByRole("button", { name: "New file" })
    const menu = screen.getByRole("button", { name: "Explorer actions" })
    expect(newFile.parentElement!.parentElement).toBe(menu.parentElement)
    expect(menu.parentElement!.className).toContain("gap-2")
  })

  // jsdom cannot evaluate media queries, so the classes are what can be pinned.
  it("grows both buttons to the family's touch floor under a coarse pointer and at phone width", async () => {
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    render(<EditorOverlay />)

    for (const name of ["New file", "Explorer actions"]) {
      const button = await screen.findByRole("button", { name })
      for (const floor of ["pointer-coarse:min-h-10", "pointer-coarse:min-w-10", "max-md:min-h-10", "max-md:min-w-10"]) {
        expect(button.className, name).toContain(floor)
      }
    }
    // Clear of the explorer divider's 10px touch band on its right.
    const bar = screen.getByRole("button", { name: "Explorer actions" }).parentElement!
    expect(bar.className).toContain("pointer-coarse:pr-2.5")
  })

  it("makes a search result row 32px tall under a coarse pointer and at phone width, like a tree row", async () => {
    listMock.mockResolvedValueOnce({ files: ["src/notes.md"], truncated: false })
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    render(<EditorOverlay />)

    fireEvent.change(await screen.findByPlaceholderText("Search files…"), {
      target: { value: "notes" },
    })
    const mark = await screen.findByText("notes", { selector: "mark" })
    const row = mark.closest("button")!
    expect(row.className).toContain("pointer-coarse:min-h-8")
    expect(row.className).toContain("max-md:min-h-8")
  })
})

// The same three triggers, one layer out: the TREE. A folder the agent creates
// at the worktree root cannot be revealed by collapsing and re-expanding (the
// root has no toggle), so before this the only way to see it was a page reload.
describe("the file tree follows what the agent writes", () => {
  let Overlay: () => React.ReactElement
  // The root listing the server would answer with right now, mutated mid-test
  // to stand in for the agent creating something.
  let rootEntries: Array<Record<string, unknown>>

  function entry(path: string, isDir: boolean) {
    return {
      name: path.replace(/\/$/, "").split("/").pop() ?? path,
      path: path.replace(/\/$/, ""),
      is_dir: isDir,
      is_symlink: false,
      expandable: isDir,
    }
  }

  function changes(paths: string[]) {
    return {
      sessionId: SESSION,
      phase: "loaded" as const,
      rev: 1,
      staged: [],
      unstaged: paths.map((path) => ({
        path,
        status: "??",
        additions: 0,
        deletions: 0,
        staged: false,
      })),
      error: null,
    }
  }

  function tab(id: string, path: string) {
    return { id, path, mode: "file" as const, preview: false, dirty: false }
  }

  function tabsState(open: Array<{ id: string; path: string }>, activeId: string | null) {
    return {
      [rootKey(agentRoot(SESSION))]: {
        tabs: open.map((t) => tab(t.id, t.path)),
        activeId,
      },
    }
  }

  async function mountTree(
    initialChanges: string[] = [],
    tabs: ReturnType<typeof tabsState> = tabsState([], null),
  ) {
    const { getSnapshot } = await import("@/lib/store")
    mockState = {
      ...getSnapshot(),
      changes: changes(initialChanges),
      editorTarget: { root: agentRoot(SESSION), initialPath: null },
      editorTabs: tabs,
    } as unknown as DuxState
    const view = render(<Overlay />)
    await screen.findByText("notes.md")
    return view
  }

  type Listing = { dir: string; entries: unknown[] }

  function listingFor(dir: string): Listing {
    return {
      dir: "",
      entries: dir === "" ? rootEntries : [],
    } as unknown as Listing
  }

  function serveRootListing() {
    treeMock.mockImplementation(async (..._a: unknown[]) =>
      listingFor(String(_a[1] ?? "")),
    )
  }

  beforeEach(async () => {
    vi.clearAllMocks()
    installBootStubs()
    Overlay = (await import("@/components/EditorOverlay")).EditorOverlay
    rootEntries = [entry("notes.md", false)]
    serveRootListing()
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
    treeMock.mockImplementation(async () => ({ dir: "", entries: [] }))
  })

  it("shows a directory the agent created once the changed-files slice reports it", async () => {
    const view = await mountTree()
    // The agent writes newdir/file.ts; git reports the untracked DIRECTORY.
    rootEntries = [entry("newdir", true), entry("notes.md", false)]
    mockState = { ...mockState, changes: changes(["newdir/"]) } as DuxState
    view.rerender(<Overlay />)

    expect(await screen.findByText("newdir")).toBeTruthy()
    // In place: the row that was already there did not go anywhere.
    expect(screen.getByText("notes.md")).toBeTruthy()
  })

  it("refetches the loaded dirs when the window comes back, once per return", async () => {
    await mountTree()
    const afterMount = treeMock.mock.calls.length
    rootEntries = [entry("notes.md", false), entry("ignored.log", false)]

    // Two triggers in the same breath are one refetch: the second finds the
    // first still in flight.
    fireEvent(window, new Event("focus"))
    fireEvent(window, new Event("focus"))
    expect(await screen.findByText("ignored.log")).toBeTruthy()
    expect(treeMock.mock.calls.length).toBe(afterMount + 1)

    // And a later return refetches again, so the gate is not a latch.
    rootEntries = [entry("notes.md", false)]
    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(screen.queryByText("ignored.log")).toBeNull())
  })

  // An entry dialog is about a path; when a refetch finds that path gone, or a
  // folder it lies in, the dialog closes itself rather than act on nothing. A
  // sibling that merely shares a prefix leaving is not its folder leaving.
  it("closes an entry's delete confirm when a refetch finds the folder it is in gone", async () => {
    rootEntries = [entry("src", true), entry("src-old", true), entry("notes.md", false)]
    treeMock.mockImplementation(async (..._a: unknown[]) => {
      const dir = String(_a[1] ?? "")
      const inside = dir === "src-old" ? [entry("src-old/b.ts", false)] : []
      return { dir, entries: dir === "" ? rootEntries : inside }
    })
    await mountTree()
    fireEvent.click(screen.getByText("src-old"))
    fireEvent.contextMenu(await screen.findByText("b.ts"))
    fireEvent.click(await screen.findByText(/^Delete…$/))
    await screen.findByRole("button", { name: /^delete$/i })

    rootEntries = [entry("src-old", true), entry("notes.md", false)]
    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(screen.queryByText("src")).toBeNull())
    // A close lands well within this wait, so the confirm must outlast it.
    await expect(
      waitFor(
        () => expect(screen.queryByRole("button", { name: /^delete$/i })).toBeNull(),
        { timeout: 300 },
      ),
    ).rejects.toThrow()

    rootEntries = [entry("notes.md", false)]
    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(screen.queryByRole("button", { name: /^delete$/i })).toBeNull())
  })

  it("refetches on demand from the explorer menu's Refresh files", async () => {
    await mountTree()
    rootEntries = [entry("notes.md", false), entry("fresh.ts", false)]
    fireEvent.click(
      screen.getByRole("button", { name: "Explorer actions" }),
    )
    fireEvent.click(await screen.findByText("Refresh files"))
    expect(await screen.findByText("fresh.ts")).toBeTruthy()
  })

  // The tree and "Search files…" read two different endpoints, so a file the
  // tree has picked up is still unfindable until the flat walk runs again.
  it("re-indexes the search list when the broadcast reports a new file", async () => {
    const view = await mountTree()
    listMock.mockResolvedValue({
      files: ["notes.md", "newdir/one.txt"],
      truncated: false,
    })

    mockState = {
      ...mockState,
      changes: changes(["newdir/one.txt"]),
    } as DuxState
    view.rerender(<Overlay />)
    await waitFor(() => expect(listMock.mock.calls.length).toBe(2))

    fireEvent.change(screen.getByPlaceholderText("Search files…"), {
      target: { value: "one.txt" },
    })
    const mark = await screen.findByText("one.txt", { selector: "mark" })
    expect(mark.parentElement?.textContent).toBe("newdir/one.txt")
  })

  // A revisit can arrive the moment the tree's listing is on screen: the user
  // comes back to the window as the root renders. The directories the tree
  // has loaded must already be known then, or the revisit finds none to
  // refetch and is dropped without a trace. Fired from a MutationObserver,
  // which runs as soon as the listing is in the DOM and before any work React
  // defers past the commit, so this is the exact moment rather than a timing
  // a slow machine happens to hit.
  it("a revisit the moment the listing renders still refetches it", async () => {
    const { getSnapshot } = await import("@/lib/store")
    mockState = {
      ...getSnapshot(),
      changes: changes([]),
      editorTarget: { root: agentRoot(SESSION), initialPath: null },
      editorTabs: tabsState([], null),
    } as unknown as DuxState
    let fired = false
    const observer = new MutationObserver(() => {
      if (fired || !document.body.textContent?.includes("notes.md")) return
      fired = true
      rootEntries = [entry("notes.md", false), entry("later.ts", false)]
      fireEvent(window, new Event("focus"))
    })
    observer.observe(document.body, {
      childList: true,
      subtree: true,
      characterData: true,
    })
    try {
      render(<Overlay />)
      expect(await screen.findByText("later.ts")).toBeTruthy()
    } finally {
      observer.disconnect()
    }
  })

  it("walks the search index once for a revisit, however many events it fires", async () => {
    await mountTree()
    expect(listMock.mock.calls.length).toBe(1)

    fireEvent(window, new Event("focus"))
    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(treeMock.mock.calls.length).toBeGreaterThan(1))
    expect(listMock.mock.calls.length).toBe(2)
  })

  it("refetches the loaded directories when another editor tab is activated", async () => {
    const open = [
      { id: "tab-a", path: "alpha.md" },
      { id: "tab-b", path: "beta.md" },
    ]
    // Both tab paths are in the listing already, so activating one is the only
    // thing that can provoke a refetch: revealing a file the tree does not
    // have would refetch its parent on its own.
    const present = [
      entry("notes.md", false),
      entry("alpha.md", false),
      entry("beta.md", false),
    ]
    rootEntries = present
    const view = await mountTree([], tabsState(open, "tab-a"))

    rootEntries = [...present, entry("later.ts", false)]
    mockState = {
      ...mockState,
      editorTabs: tabsState(open, "tab-b"),
    } as unknown as DuxState
    view.rerender(<Overlay />)

    expect(await screen.findByText("later.ts")).toBeTruthy()
  })

  // Typing in the search box swaps the tree out for the flat results, so a
  // revisit fired while it is open has nobody to report back. These two cases
  // are the gate wedging: the revisit it was holding is superseded before the
  // tree ever sees it, and the settle that arrives names the newer batch.
  it("keeps revisiting when the broadcast supersedes an unheard revisit", async () => {
    const view = await mountTree()
    const box = screen.getByPlaceholderText("Search files…")
    fireEvent.change(box, { target: { value: "notes" } })
    fireEvent(window, new Event("focus"))

    mockState = {
      ...mockState,
      changes: changes(["newdir/one.txt"]),
    } as DuxState
    view.rerender(<Overlay />)
    fireEvent.change(box, { target: { value: "" } })
    expect(await screen.findByText("notes.md")).toBeTruthy()

    rootEntries = [entry("notes.md", false), entry("later.ts", false)]
    fireEvent(window, new Event("focus"))
    expect(await screen.findByText("later.ts")).toBeTruthy()
  })

  it("keeps revisiting when Refresh files supersedes an unheard revisit", async () => {
    await mountTree()
    const box = screen.getByPlaceholderText("Search files…")
    fireEvent.change(box, { target: { value: "notes" } })
    fireEvent(window, new Event("focus"))

    fireEvent.click(screen.getByRole("button", { name: /explorer actions/i }))
    fireEvent.click(await screen.findByText("Refresh files"))
    fireEvent.change(box, { target: { value: "" } })
    expect(await screen.findByText("notes.md")).toBeTruthy()

    rootEntries = [entry("notes.md", false), entry("later.ts", false)]
    fireEvent(window, new Event("focus"))
    expect(await screen.findByText("later.ts")).toBeTruthy()
  })
})

describe("a file that is not plain UTF-8", () => {
  const LATIN1 = {
    path: PATH,
    content: "café\n",
    binary: false,
    read_only: false,
    encoding: "windows-1252",
    bom: false,
    encoding_fallback: true,
  }

  beforeEach(async () => {
    vi.clearAllMocks()
    installBootStubs()
    const { clearRootDrafts } = await import("@/lib/editorDrafts")
    clearRootDrafts(rootKey(agentRoot(SESSION)))
    const { resetEncodingNotices } = await import("@/lib/editorEncoding")
    resetEncodingNotices()
    // A test that leaves a request pending leaves its file's lane held.
    const { resetLanes } = await import("@/lib/editorLane")
    resetLanes()
    readMock.mockResolvedValue(LATIN1)
    writeMock.mockResolvedValue({
      modified: "2026-01-01T00:00:00+00:00",
      size: 5,
    })
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  async function encodingButton(): Promise<HTMLElement> {
    return await screen.findByRole("button", { name: /^file encoding:/i })
  }

  async function pick(submenu: RegExp, row: RegExp): Promise<void> {
    fireEvent.click(await encodingButton())
    fireEvent.click(await screen.findByRole("menuitem", { name: submenu }))
    fireEvent.click(await screen.findByRole("menuitem", { name: row }))
  }

  async function mountDirty(onDisk = "café\n", typed = "thé\n"): Promise<HTMLTextAreaElement> {
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    const { getSnapshot } = await import("@/lib/store")
    mockState = {
      ...getSnapshot(),
      editorTarget: { root: agentRoot(SESSION), initialPath: PATH },
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: {
          tabs: [{ id: TAB_ID, path: PATH, dirty: true, preview: false, mode: "file" }],
          activeId: TAB_ID,
        },
      },
    } as DuxState
    render(<EditorOverlay />)
    const box = await loaded(onDisk)
    fireEvent.change(box, { target: { value: typed } })
    await waitFor(() => expect(box.value).toBe(typed))
    return box
  }

  async function loaded(text: string): Promise<HTMLTextAreaElement> {
    const box = (await screen.findByTestId("code-editor")) as HTMLTextAreaElement
    await waitFor(() => expect(box.value).toBe(text))
    return box
  }

  it("says it opened as the fallback, names the file as a chip, and points at the status bar", async () => {
    await mountWithTab(PATH)
    await loaded("café\n")
    const notice = (await screen.findByText(/isn.t valid UTF-8/)).closest(
      "[role=status]",
    ) as HTMLElement
    expect(within(notice).getByText(PATH).getAttribute("data-slot")).toBe(
      "inline-code",
    )
    expect(notice.textContent).toContain("opened as Windows-1252")
    expect(notice.textContent).toContain("the status bar")
    expect((await encodingButton()).textContent).toContain("Windows-1252")
  })

  it("stays dismissed for that file for the rest of the session", async () => {
    await mountWithTab(PATH)
    await screen.findByText(/isn.t valid UTF-8/)
    fireEvent.click(
      screen.getByRole("button", { name: /dismiss this notice/i }),
    )
    expect(screen.queryByText(/isn.t valid UTF-8/)).toBeNull()
    cleanup()
    const { clearRootDrafts } = await import("@/lib/editorDrafts")
    clearRootDrafts(rootKey(agentRoot(SESSION)))
    await mountWithTab(PATH)
    await loaded("café\n")
    await encodingButton()
    expect(screen.queryByText(/isn.t valid UTF-8/)).toBeNull()
  })

  it("names plain UTF-8 in the status bar too, with no notice, and reopens it in any encoding", async () => {
    readMock.mockResolvedValue({
      ...LATIN1,
      content: "plain\n",
      encoding: "UTF-8",
      encoding_fallback: false,
    })
    await mountWithTab(PATH)
    await loaded("plain\n")
    expect((await encodingButton()).textContent).toContain("UTF-8")
    expect(screen.queryByText(/isn.t valid UTF-8/)).toBeNull()
    // Garbled is the person's call: a lossless decode in another encoding
    // is asked for and shown, and the server alone refuses a lossy one.
    readMock.mockResolvedValue({
      ...LATIN1,
      content: "plain\n",
      encoding: "windows-1252",
      encoding_fallback: false,
    })
    await pick(/reopen with encoding/i, /^Windows-1252/)
    await waitFor(() => expect(readMock.mock.calls.at(-1)?.[2]).toBe("windows-1252"))
    await waitFor(async () =>
      expect((await encodingButton()).textContent).toContain("Windows-1252"),
    )
    expect(screen.queryByText(/isn.t valid UTF-8/)).toBeNull()
  })

  it("keeps the encoding rows out of the phone's ⋯ menu, since the bar carries them", async () => {
    await mountWithTab(PATH)
    await loaded("café\n")
    fireEvent.click(screen.getByRole("button", { name: "More editor actions" }))
    expect(await screen.findByRole("menuitem", { name: /open local editor/i })).toBeTruthy()
    expect(screen.queryByText(/^Encoding:/)).toBeNull()
    expect(screen.queryByRole("menuitem", { name: /reopen with encoding/i })).toBeNull()
    expect(screen.queryByRole("menuitem", { name: /save with encoding/i })).toBeNull()
  })

  it("offers no Save with encoding for a read-only file", async () => {
    readMock.mockResolvedValue({ ...LATIN1, read_only: true })
    await mountWithTab(PATH)
    await loaded("café\n")
    fireEvent.click(await encodingButton())
    expect(
      await screen.findByRole("menuitem", { name: /reopen with encoding/i }),
    ).toBeTruthy()
    expect(screen.queryByRole("menuitem", { name: /save with encoding/i })).toBeNull()
  })

  it("opens text its encoding cannot write back read-only, says why, and still converts it", async () => {
    readMock.mockResolvedValue({
      ...LATIN1,
      content: "\u2252\n",
      encoding: "Shift_JIS",
      encoding_fallback: false,
      read_only: true,
      unwritable: "round_trip",
    })
    await mountWithTab(PATH)
    await loaded("\u2252\n")
    const notice = (await screen.findByText(/opened read-only/)).closest(
      "[role=status]",
    ) as HTMLElement
    expect(notice.textContent).toContain("Shift_JIS can\u2019t write it back")
    expect(within(notice).getByText(PATH).getAttribute("data-slot")).toBe("inline-code")
    // The editor itself refuses typing, which would otherwise be kept nowhere.
    expect(screen.getByTestId("code-editor").getAttribute("data-read-only")).toBe("true")
    // Not binary: it is text, and the status bar still offers the way out.
    expect(screen.queryByText(/binary/)).toBeNull()
    fireEvent.click(await encodingButton())
    fireEvent.click(await screen.findByRole("menuitem", { name: /save with encoding/i }))
    // Saving back in the same encoding is the one thing it cannot do.
    expect(
      (await screen.findByRole("menuitem", { name: /^Shift_JIS/ })).getAttribute("aria-disabled"),
    ).toBe("true")
    fireEvent.click(await screen.findByRole("menuitem", { name: /^UTF-8$/ }))
    await waitFor(() => expect(writeMock).toHaveBeenCalled())
    expect(writeMock.mock.calls[0][4]).toEqual({ encoding: "UTF-8", bom: false })
  })

  it("never promises a save when a reopen lands read-only", async () => {
    await mountWithTab(PATH)
    await loaded("café\n")
    readMock.mockResolvedValue({
      ...LATIN1,
      content: "≒\n",
      encoding: "Shift_JIS",
      encoding_fallback: false,
      read_only: true,
      unwritable: "round_trip",
    })
    await pick(/reopen with encoding/i, /^Shift_JIS/)
    await waitFor(() => expect(toastSuccess).toHaveBeenCalled())
    const said = render(<>{toastSuccess.mock.calls.at(-1)?.[0]}</>).container.textContent
    expect(said).toContain("read-only")
    expect(said).not.toContain("A save now writes")
  })

  it("offers no conversion for a file that is read-only for where it is, whatever its encoding", async () => {
    readMock.mockResolvedValue({
      ...LATIN1,
      content: "\u2252\n",
      encoding: "Shift_JIS",
      encoding_fallback: false,
      read_only: true,
      unwritable: "round_trip",
      path_read_only: true,
    })
    await mountWithTab(PATH)
    await loaded("\u2252\n")
    fireEvent.click(await encodingButton())
    expect(
      await screen.findByRole("menuitem", { name: /reopen with encoding/i }),
    ).toBeTruthy()
    expect(screen.queryByRole("menuitem", { name: /save with encoding/i })).toBeNull()
  })

  it("holds the text still while a save is out: no reopen, no reload underneath it", async () => {
    // A stamp, so the freshness check has something to compare.
    readMock.mockResolvedValue({
      ...LATIN1,
      modified: "2026-01-01T00:00:00+00:00",
      size: 5,
    } as typeof LATIN1)
    await mountWithTab(PATH)
    await loaded("café\n")
    const write = pending<{ modified: string; size: number }>()
    writeMock.mockReturnValueOnce(write.promise)
    await pick(/save with encoding/i, /^UTF-8$/)
    await waitFor(() => expect(writeMock).toHaveBeenCalled())
    const reads = readMock.mock.calls.length
    // The disk now says something else, and the window comes back: with a
    // save out, nothing replaces the text it is about.
    infoMock.mockResolvedValue({
      path: PATH,
      kind: "file" as const,
      size: 99,
      modified: "2027-01-01T00:00:00+00:00",
      mode: "644",
      permissions: "rw-r--r--",
      symlink_target: null,
      git: { state: "clean" as const },
    })
    fireEvent(window, new Event("focus"))
    fireEvent.click(await encodingButton())
    expect(
      (await screen.findByRole("menuitem", { name: /reopen with encoding/i })).getAttribute(
        "aria-disabled",
      ),
    ).toBe("true")
    await new Promise((r) => setTimeout(r, 300))
    expect(readMock.mock.calls.length).toBe(reads)
    write.resolve({ modified: "2027-01-01T00:00:00+00:00", size: 99 })
    await waitFor(() =>
      expect((screen.getByRole("button", { name: /^file encoding:/i })).getAttribute("aria-label")).toBe(
        "File encoding: UTF-8",
      ),
    )
  })

  /// A preview tab reuses its id for the next file. A save of the first file
  /// answering late must not touch the second: not its text, and above all
  /// not its unsaved mark, or its edits close without a confirm.
  it("never lets a late save's answer clear another file's unsaved mark", async () => {
    const view = await mountWithTab(PATH)
    await loaded("café\n")
    const write = pending<{ modified: string; size: number }>()
    writeMock.mockReturnValueOnce(write.promise)
    await pick(/save with encoding/i, /^UTF-8$/)
    await waitFor(() => expect(writeMock).toHaveBeenCalled())

    readMock.mockResolvedValue({ ...LATIN1, path: "src/other.txt", content: "other\n" })
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    mockState = {
      ...mockState,
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: {
          tabs: [
            { id: TAB_ID, path: "src/other.txt", dirty: true, preview: true, mode: "file" as const },
          ],
          activeId: TAB_ID,
        },
      },
    } as DuxState
    view.rerender(<EditorOverlay />)
    await loaded("other\n")
    editorSetTabDirtyMock.mockClear()

    write.resolve({ modified: "2027-01-01T00:00:00+00:00", size: 5 })
    await new Promise((r) => setTimeout(r, 300))
    expect(
      editorSetTabDirtyMock.mock.calls.filter((c) => c[1] === TAB_ID && c[2] === false),
    ).toEqual([])
    expect(
      (screen.getByTestId("code-editor") as HTMLTextAreaElement).value,
    ).toBe("other\n")
  })

  /// The save took the text as it was when Save was pressed; anything typed
  /// while it was out is still unsaved, and closing must still ask.
  for (const kind of ["ordinary", "conversion"] as const) {
    it(`keeps the tab unsaved when typing went on during a pending ${kind} save`, async () => {
      const box = await mountDirty()
      const write = pending<{ modified: string; size: number }>()
      writeMock.mockReturnValueOnce(write.promise)
      if (kind === "ordinary") {
        fireEvent.click(screen.getByRole("button", { name: /^save/i }))
      } else {
        await pick(/save with encoding/i, /^UTF-8$/)
      }
      await waitFor(() => expect(writeMock).toHaveBeenCalled())
      expect(writeMock.mock.calls[0][2]).toBe("th\u00e9\n")
      fireEvent.change(box, { target: { value: "th\u00e9 and more\n" } })
      await waitFor(() => expect(box.value).toBe("th\u00e9 and more\n"))
      editorSetTabDirtyMock.mockClear()
      write.resolve({ modified: "2027-01-01T00:00:00+00:00", size: 5 })
      await new Promise((r) => setTimeout(r, 300))
      expect(
        editorSetTabDirtyMock.mock.calls.filter((c) => c[1] === TAB_ID && c[2] === false),
      ).toEqual([])
      expect(box.value).toBe("th\u00e9 and more\n")
    })
  }

  it("converts a mixed file without an edit in the one style the notice named", async () => {
    readMock.mockResolvedValue({
      ...LATIN1,
      content: "a\r\nb\nc\n",
      mixed_line_endings: true,
      eol: "LF",
    } as typeof LATIN1)
    await mountWithTab(PATH)
    await loaded("a\nb\nc\n")
    await pick(/save with encoding/i, /^UTF-8$/)
    await waitFor(() => expect(writeMock).toHaveBeenCalled())
    expect(writeMock.mock.calls[0][2]).toBe("a\nb\nc\n")
  })

  it("warns before a save rewrites mixed line endings, and the bar says Mixed", async () => {
    readMock.mockResolvedValue({
      ...LATIN1,
      content: "a\nb\nc\n",
      encoding: "UTF-8",
      encoding_fallback: false,
      mixed_line_endings: true,
      eol: "CRLF",
    })
    await mountWithTab(PATH)
    await loaded("a\nb\nc\n")
    const notice = (await screen.findByText(/mixes line endings/)).closest(
      "[role=status]",
    ) as HTMLElement
    expect(notice.textContent).toContain("writes every line ending as CRLF")
    expect(await screen.findByText("Mixed")).toBeTruthy()
    expect(screen.queryByText("LF")).toBeNull()
  })

  it("says so when a file read in a chosen code page now looks like UTF-8", async () => {
    readMock.mockResolvedValue({
      ...LATIN1,
      content: "caf\u00c3\u00a9\n",
      encoding_fallback: false,
      looks_like_utf8: true,
    })
    await mountWithTab(PATH)
    const notice = (await screen.findByText(/looks like valid UTF-8/)).closest(
      "[role=status]",
    ) as HTMLElement
    expect(notice.textContent).toContain("open as Windows-1252")
    expect(notice.textContent).toContain("the status bar")
  })

  it("names a large file's diff encoding and rereads the diff in a picked one", async () => {
    const headAnswer = (text: string, encoding: string) =>
      ({
        path: PATH,
        head: {
          text,
          shown_lines: 4,
          total_lines: 4,
          truncated: false,
          total_is_at_least: false,
          binary: false,
          encoding,
          encoding_fallback: encoding === "windows-1252",
        },
      }) as unknown as Awaited<ReturnType<typeof diffMock>>
    diffMock.mockResolvedValue(headAnswer("@@ -1 +1 @@\n+\u0093\u00fa\n", "windows-1252"))
    await mountWithTab(PATH, "diff")
    await screen.findByTestId("diff-head-viewer")
    expect((await encodingButton()).textContent).toContain("Windows-1252")
    diffMock.mockResolvedValue(headAnswer("@@ -1 +1 @@\n+\u65e5\n", "Shift_JIS"))
    fireEvent.click(await encodingButton())
    fireEvent.click(await screen.findByRole("menuitem", { name: /reopen with encoding/i }))
    // A diff has no save, so the menu offers no Save with encoding.
    expect(screen.queryByRole("menuitem", { name: /save with encoding/i })).toBeNull()
    fireEvent.click(await screen.findByRole("menuitem", { name: /^Shift_JIS/ }))
    await waitFor(() =>
      expect((diffMock.mock.calls.at(-1) as unknown[])?.[2]).toBe("Shift_JIS"),
    )
    await waitFor(() =>
      expect(
        screen.getByTestId("diff-head-viewer").getAttribute("data-text"),
      ).toContain("\u65e5"),
    )
    expect((await encodingButton()).textContent).toContain("Shift_JIS")
  })

  it("keeps the diff as it was when a picked encoding is refused, naming the file and encoding", async () => {
    const { FileApiError } = await import("@/lib/fileApi")
    const { answerRead } = await import("@/lib/jsonRequest")
    const { chip } = await import("@/lib/prose")
    diffMock.mockResolvedValue({
      path: PATH,
      head: {
        text: "@@ -1 +1 @@\n+caf\u00e9\n",
        shown_lines: 2,
        total_lines: 2,
        truncated: false,
        total_is_at_least: false,
        binary: false,
        encoding: "windows-1252",
        encoding_fallback: true,
      },
    } as unknown as Awaited<ReturnType<typeof diffMock>>)
    await mountWithTab(PATH, "diff")
    await screen.findByTestId("diff-head-viewer")
    const said = [chip(PATH), " cannot be read as UTF-8."]
    diffMock.mockRejectedValueOnce(
      new FileApiError(422, `${PATH} cannot be read as UTF-8.`, {
        ...answerRead(null),
        kind: "wrong",
        reason: "refused",
        subject: "file",
        said,
      }),
    )
    await pick(/reopen with encoding/i, /^UTF-8$/)
    await waitFor(() => expect(toastError).toHaveBeenCalled())
    const notice = render(<>{toastError.mock.calls.at(-1)![0] as ReactNode}</>)
    expect(notice.container.textContent).toBe(
      `Couldn't read the diff of ${PATH} as UTF-8: ${PATH} cannot be read as UTF-8. It is still shown as it was.`,
    )
    expect(notice.container.querySelector("code")?.textContent).toBe(PATH)
    notice.unmount()
    expect(screen.getByTestId("diff-head-viewer").getAttribute("data-text")).toContain(
      "caf\u00e9",
    )
    expect((await encodingButton()).textContent).toContain("Windows-1252")
  })

  it("names a UTF-16 file in the status bar without calling it a guess", async () => {
    readMock.mockResolvedValue({
      ...LATIN1,
      encoding: "UTF-16LE",
      bom: true,
      encoding_fallback: false,
    })
    await mountWithTab(PATH)
    expect((await encodingButton()).textContent).toContain("UTF-16 LE")
    expect(screen.queryByText(/isn.t valid UTF-8/)).toBeNull()
  })

  it("saves in the encoding the file was read in", async () => {
    await mountDirty()
    fireEvent.click(screen.getByRole("button", { name: /^save/i }))
    await waitFor(() => expect(writeMock).toHaveBeenCalled())
    expect(writeMock.mock.calls[0][4]).toEqual({
      encoding: "windows-1252",
      bom: false,
    })
    // And says what it was read in, so the server tells a save from a
    // conversion.
    expect(writeMock.mock.calls[0][5]).toEqual({
      encoding: "windows-1252",
      bom: false,
    })
  })

  /// An editor closed and opened again is a new one. A save the old one
  /// sent must not touch the new one's tab when it answers: not its unsaved
  /// mark (or the typing done since closes without a confirm), not a
  /// conflict dialog offering to overwrite with the old text.
  for (const answer of ["success", "conflict"] as const) {
    it(`lets a save from a closed editor reach nothing when it answers (${answer})`, async () => {
      await mountDirty()
      let settle!: { ok: (v: unknown) => void; fail: (e: unknown) => void }
      writeMock.mockReturnValueOnce(
        new Promise((ok, fail) => {
          settle = { ok, fail }
        }) as never,
      )
      fireEvent.click(screen.getByRole("button", { name: /^save/i }))
      await waitFor(() => expect(writeMock).toHaveBeenCalled())
      cleanup()
      // Opened again: the draft comes back from the cache, still unsaved.
      const { EditorOverlay } = await import("@/components/EditorOverlay")
      render(<EditorOverlay />)
      const box = (await screen.findByTestId("code-editor")) as HTMLTextAreaElement
      await waitFor(() => expect(box.value).toBe("thé\n"))
      fireEvent.change(box, { target: { value: "typed in the new editor\n" } })
      editorSetTabDirtyMock.mockClear()
      if (answer === "success") {
        settle.ok({ modified: "2027-01-01T00:00:00+00:00", size: 5 })
      } else {
        const { FileConflictError } = await import("@/lib/fileApi")
        settle.fail(new FileConflictError({ modified: null, size: 1, deleted: false }))
      }
      await new Promise((r) => setTimeout(r, 300))
      expect(
        editorSetTabDirtyMock.mock.calls.filter((c) => c[1] === TAB_ID && c[2] === false),
      ).toEqual([])
      expect(screen.queryByText(/changed after you opened it/i)).toBeNull()
    })
  }

  it("starts no reopen while a save or conversion of the file is out", async () => {
    await mountWithTab(PATH)
    await loaded("café\n")
    const write = pending<{ modified: string; size: number }>()
    writeMock.mockReturnValueOnce(write.promise)
    await pick(/save with encoding/i, /^UTF-8$/)
    await waitFor(() => expect(writeMock).toHaveBeenCalled())
    fireEvent.click(await encodingButton())
    expect(
      (await screen.findByRole("menuitem", { name: /reopen with encoding/i })).getAttribute(
        "aria-disabled",
      ),
    ).toBe("true")
    write.resolve({ modified: "2027-01-01T00:00:00+00:00", size: 5 })
  })

  /// The mark is a flag and never text: a U+FEFF at the head of the text is a
  /// character like any other, so the bar names the file by its flag alone and
  /// a conversion sends the text exactly as the editor holds it (the server is
  /// the one to refuse a save it could not write back as that text).
  it("names the file by its mark flag alone and converts the text verbatim", async () => {
    readMock.mockResolvedValue({
      ...LATIN1,
      content: "\ufeffx",
      encoding: "UTF-8",
      bom: false,
      encoding_fallback: false,
    })
    await mountWithTab(PATH)
    await screen.findByTestId("code-editor")
    expect((await encodingButton()).textContent).not.toContain("with BOM")
    fireEvent.click(await encodingButton())
    fireEvent.click(await screen.findByRole("menuitem", { name: /save with encoding/i }))
    expect(
      (await screen.findByRole("menuitem", { name: /^UTF-8$/ })).getAttribute("aria-current"),
    ).toBe("true")
    fireEvent.click(await screen.findByRole("menuitem", { name: /^UTF-8 with BOM/ }))
    await waitFor(() => expect(writeMock).toHaveBeenCalled())
    expect(writeMock.mock.calls[0][2]).toBe("\ufeffx")
    expect(writeMock.mock.calls[0][4]).toEqual({ encoding: "UTF-8", bom: true })
  })

  /// The editor holds LF; a CRLF file is written back in CRLF, converted at
  /// the save, so an edit never changes the file's style.
  it("writes a CRLF file's breaks back as CRLF", async () => {
    readMock.mockResolvedValue({
      ...LATIN1,
      content: "a\r\nb\r\n",
      encoding: "UTF-8",
      bom: false,
      encoding_fallback: false,
      eol: "CRLF",
      mixed_line_endings: false,
    })
    // The editor holds the text in LF; the bar names what a save writes.
    await mountDirty("a\nb\n", "a\nb\nc\n")
    fireEvent.click(screen.getByRole("button", { name: /^save/i }))
    await waitFor(() => expect(writeMock).toHaveBeenCalled())
    expect(writeMock.mock.calls[0][2]).toBe("a\r\nb\r\nc\r\n")
  })

  /// Saving in the encoding and mark the file already has is neither an edit
  /// nor a conversion; the row is shown as current and does nothing.
  it("offers the current encoding as current, never as a save", async () => {
    await mountWithTab(PATH)
    await loaded("café\n")
    fireEvent.click(await encodingButton())
    fireEvent.click(await screen.findByRole("menuitem", { name: /save with encoding/i }))
    const current = await screen.findByRole("menuitem", { name: /^Windows-1252/ })
    expect(current.getAttribute("aria-disabled")).toBe("true")
    expect(current.getAttribute("aria-current")).toBe("true")
    fireEvent.click(current)
    await new Promise((r) => setTimeout(r, 100))
    expect(writeMock).not.toHaveBeenCalled()
  })

  /// One operation per file: while a reopen is out, no second reopen, save
  /// or conversion can start, so no two answers can race on one buffer.
  it("starts nothing else on a file while a reopen of it is out", async () => {
    await mountWithTab(PATH)
    await loaded("café\n")
    const first = pending<typeof LATIN1>()
    readMock.mockReturnValueOnce(first.promise)
    await pick(/reopen with encoding/i, /^Windows-1252/)
    await waitFor(() => expect(readMock.mock.calls.at(-1)?.[2]).toBe("windows-1252"))
    fireEvent.click(await encodingButton())
    for (const row of [/reopen with encoding/i, /save with encoding/i]) {
      expect(
        (await screen.findByRole("menuitem", { name: row })).getAttribute("aria-disabled"),
      ).toBe("true")
    }
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" })
    first.resolve({ ...LATIN1, content: "first\n", encoding_fallback: false })
    const box = await loaded("first\n")
    await waitFor(() => expect(box.getAttribute("data-read-only")).toBe("false"))
  })

  /// A freshness check that finds the file changed while a reopen is out must
  /// not start a reload of its own: it would supersede the reopen the person
  /// asked for and apply a reading in the old encoding.
  it("lets no freshness reload supersede a reopen that is out", async () => {
    readMock.mockResolvedValue({
      ...LATIN1,
      modified: "2026-01-01T00:00:00+00:00",
      size: 5,
    } as typeof LATIN1)
    await mountWithTab(PATH)
    await loaded("café\n")
    const reopen = pending<typeof LATIN1>()
    readMock.mockReturnValueOnce(reopen.promise)
    await pick(/reopen with encoding/i, /^Shift_JIS/)
    await waitFor(() => expect(readMock.mock.calls.at(-1)?.[2]).toBe("Shift_JIS"))
    const reads = readMock.mock.calls.length
    infoMock.mockResolvedValue({
      path: PATH,
      kind: "file" as const,
      size: 99,
      modified: "2027-01-01T00:00:00+00:00",
      mode: "644",
      permissions: "rw-r--r--",
      symlink_target: null,
      git: { state: "clean" as const },
    })
    fireEvent(window, new Event("focus"))
    await new Promise((r) => setTimeout(r, 300))
    expect(readMock.mock.calls.length).toBe(reads)
    reopen.resolve({ ...LATIN1, content: "日\n", encoding: "Shift_JIS", encoding_fallback: false })
    await loaded("日\n")
  })

  /// A read-only buffer's text never changes from the editor: nobody can type
  /// there, so any change event is the editor's own echo (Monaco drops a
  /// leading U+FEFF on setValue), and taking it would lose the character
  /// from a conversion.
  it("never lets an editor event change a read-only buffer's text", async () => {
    readMock.mockResolvedValue({
      ...LATIN1,
      content: "\ufeffx",
      encoding: "UTF-8",
      bom: true,
      encoding_fallback: false,
      read_only: true,
      unwritable: "doubled_mark",
    })
    await mountWithTab(PATH)
    const box = (await screen.findByTestId("code-editor")) as HTMLTextAreaElement
    await waitFor(() => expect(box.value).toBe("\ufeffx"))
    fireEvent.change(box, { target: { value: "x" } })
    await pick(/save with encoding/i, /^UTF-16 LE/)
    await waitFor(() => expect(writeMock).toHaveBeenCalled())
    expect(writeMock.mock.calls[0][2]).toBe("\ufeffx")
  })

  it("reopens a clean buffer in the chosen encoding at once, and says so", async () => {
    await mountWithTab(PATH)
    await loaded("café\n")
    readMock.mockResolvedValue({
      ...LATIN1,
      content: "日本\n",
      encoding: "Shift_JIS",
      encoding_fallback: false,
    })
    await pick(/reopen with encoding/i, /^Shift_JIS/)
    await waitFor(() => expect(readMock.mock.calls.at(-1)?.[2]).toBe("Shift_JIS"))
    await loaded("日本\n")
    expect((await encodingButton()).textContent).toContain("Shift_JIS")
    // No longer a guess: the person said what it is.
    expect(screen.queryByText(/isn.t valid UTF-8/)).toBeNull()
    await waitFor(() => expect(toastSuccess).toHaveBeenCalled())
  })

  it("keeps the chosen encoding through a rename, the way the language pick does", async () => {
    treeMock.mockImplementation(async () => ({
      dir: "",
      entries: [
        { name: "big.txt", path: PATH, is_dir: false, is_symlink: false, expandable: false },
      ],
    }))
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    const view = await mountWithTab(PATH)
    await loaded("café\n")
    readMock.mockResolvedValue({
      ...LATIN1,
      content: "\u65e5\u672c\n",
      encoding: "Shift_JIS",
      encoding_fallback: false,
    })
    await pick(/reopen with encoding/i, /^Shift_JIS/)
    await loaded("\u65e5\u672c\n")

    const tree = await screen.findByTestId("file-tree-drop-surface")
    fireEvent.contextMenu(await within(tree).findByText("big.txt"))
    fireEvent.click(await screen.findByText(/^Rename…$/))
    fireEvent.change(await screen.findByDisplayValue("big.txt"), {
      target: { value: "renamed.txt" },
    })
    fireEvent.click(screen.getByRole("button", { name: /^rename$/i }))
    await waitFor(() => expect(renameMock).toHaveBeenCalled())
    mockState = {
      ...mockState,
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: {
          tabs: [
            { id: TAB_ID, path: "src/renamed.txt", dirty: false, preview: false, mode: "file" as const },
          ],
          activeId: TAB_ID,
        },
      },
    } as DuxState
    view.rerender(<EditorOverlay />)
    await waitFor(() =>
      expect(readMock.mock.calls.at(-1)?.slice(1, 3)).toEqual([
        "src/renamed.txt",
        "Shift_JIS",
      ]),
    )
    treeMock.mockImplementation(async () => ({ dir: "", entries: [] }))
  })

  /// A reopen of a clean file replaces its text when the read lands; typing
  /// before then would be thrown away with no confirm. So the editor takes no
  /// typing until the reopen answers, either way.
  it("takes no typing while a reopen is out, and gives it back after", async () => {
    await mountWithTab(PATH)
    await loaded("caf\u00e9\n")
    const read = pending<typeof LATIN1>()
    readMock.mockReturnValueOnce(read.promise)
    await pick(/reopen with encoding/i, /^Shift_JIS/)
    await waitFor(() =>
      expect(screen.getByTestId("code-editor").getAttribute("data-read-only")).toBe("true"),
    )
    read.resolve({ ...LATIN1, content: "\u65e5\n", encoding: "Shift_JIS", encoding_fallback: false })
    await loaded("\u65e5\n")
    await waitFor(() =>
      expect(screen.getByTestId("code-editor").getAttribute("data-read-only")).toBe("false"),
    )
  })

  it("gives typing back when a reopen is refused", async () => {
    await mountWithTab(PATH)
    await loaded("caf\u00e9\n")
    readMock.mockRejectedValueOnce(new Error("the file is not valid UTF-8"))
    await pick(/reopen with encoding/i, /^UTF-8$/)
    await waitFor(() => expect(toastError).toHaveBeenCalled())
    expect(screen.getByTestId("code-editor").getAttribute("data-read-only")).toBe("false")
  })

  it("asks before a reopen throws away unsaved edits", async () => {
    await mountDirty()
    const reads = readMock.mock.calls.length
    await pick(/reopen with encoding/i, /^Shift_JIS/)
    const dialog = await screen.findByRole("dialog", {
      name: /discard your edits and reopen/i,
    })
    expect(readMock.mock.calls.length).toBe(reads)
    fireEvent.click(
      within(dialog).getByRole("button", { name: /discard & reopen/i }),
    )
    await waitFor(() => expect(readMock.mock.calls.at(-1)?.[2]).toBe("Shift_JIS"))
  })

  /// A read that never comes back (the path swapped for a FIFO) must not hold
  /// the file for the life of the page: past the deadline the reopen fails out
  /// loud, the text takes typing again, and the file takes another operation.
  it("gives up on a reopen the server never answers", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      await mountWithTab(PATH)
      const box = await loaded("café\n")
      readMock.mockReturnValueOnce(new Promise(() => {}))
      await pick(/reopen with encoding/i, /^UTF-8$/)
      await waitFor(() => expect(box.getAttribute("data-read-only")).toBe("true"))
      vi.advanceTimersByTime(60_000)
      await waitFor(() => expect(box.getAttribute("data-read-only")).toBe("false"))
      expect(JSON.stringify(toastError.mock.calls)).toContain("didn't answer")
      expect(box.value).toBe("café\n")
      // The lane is free: another reopen starts.
      readMock.mockClear()
      await pick(/reopen with encoding/i, /^Windows-1252/)
      await waitFor(() => expect(readMock).toHaveBeenCalled())
    } finally {
      vi.useRealTimers()
    }
  })

  it("keeps the buffer as it was when the reopen is refused", async () => {
    await mountWithTab(PATH)
    const box = await loaded("café\n")
    readMock.mockRejectedValueOnce(new Error("the file is not valid UTF-8"))
    await pick(/reopen with encoding/i, /^UTF-8$/)
    await waitFor(() => expect(toastError).toHaveBeenCalled())
    expect(box.value).toBe("café\n")
    expect((await encodingButton()).textContent).toContain("Windows-1252")
  })

  it("names the file and encoding, keeps dux's sentence, and says the old text stands when a reopen fails", async () => {
    const { FileApiError } = await import("@/lib/fileApi")
    const { answerRead } = await import("@/lib/jsonRequest")
    const { chip } = await import("@/lib/prose")
    await mountWithTab(PATH)
    await loaded("café\n")
    const said = [chip(PATH), " cannot be read as UTF-8."]
    readMock.mockRejectedValueOnce(
      new FileApiError(422, `${PATH} cannot be read as UTF-8.`, {
        ...answerRead(null),
        kind: "wrong",
        reason: "refused",
        subject: "file",
        said,
      }),
    )
    await pick(/reopen with encoding/i, /^UTF-8$/)
    await waitFor(() => expect(toastError).toHaveBeenCalled())
    const notice = render(<>{toastError.mock.calls.at(-1)![0] as ReactNode}</>)
    expect(notice.container.textContent).toBe(
      `Couldn't reopen ${PATH} as UTF-8: ${PATH} cannot be read as UTF-8. It is still open as it was.`,
    )
    expect(notice.container.querySelector("code")?.textContent).toBe(PATH)
    notice.unmount()
    expect((await encodingButton()).textContent).toContain("Windows-1252")
  })

  it("says what the file is busy with once, above both encoding rows, and nothing when idle", async () => {
    const SAVING = "This file is being saved. Choose an encoding once the save has finished."
    const REOPENING =
      "This file is being reopened in another encoding. Choose an encoding once it has finished."
    const RELOADING =
      "This file is being reloaded from disk. Choose an encoding once it has finished."
    const CHECKING =
      "This file is being checked against the disk. Choose an encoding once it has finished."
    await mountWithTab(PATH)
    await loaded("café\n")
    const { acquireLane, laneKey } = await import("@/lib/editorLane")
    const open = async () => {
      fireEvent.click(await encodingButton())
      const reopen = (await screen.findByRole("menuitem", { name: /reopen with encoding/i })) as HTMLElement
      const save = (await screen.findByRole("menuitem", { name: /save with encoding/i })) as HTMLElement
      return { reopen, save }
    }
    const close = async () => {
      fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" })
      await waitFor(() => expect(screen.queryByRole("menu")).toBeNull())
    }
    const idle = await open()
    for (const item of [idle.reopen, idle.save]) {
      expect(item.getAttribute("aria-disabled")).not.toBe("true")
      expect(item.hasAttribute("aria-describedby")).toBe(false)
    }
    expect(document.querySelector('[data-slot="menu-reason"]')).toBeNull()
    await close()

    const cases = [
      ["save", SAVING],
      ["convert", SAVING],
      ["reopen", REOPENING],
      ["reload", RELOADING],
      ["freshness", CHECKING],
    ] as const
    for (const [op, sentence] of cases) {
      const release = acquireLane(laneKey(rootKey(agentRoot(SESSION)), PATH), op)!
      const { reopen, save } = await open()
      const lines = [...document.querySelectorAll('[data-slot="menu-reason"]')]
      expect(lines.map((l) => l.textContent)).toEqual([sentence])
      const line = lines[0]!
      for (const item of [reopen, save]) {
        expect(item.getAttribute("aria-disabled")).toBe("true")
        expect(document.getElementById(item.getAttribute("aria-describedby") ?? "")).toBe(line)
        expect(line.compareDocumentPosition(item) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
      }
      expect(reopen.compareDocumentPosition(save) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
      release()
      await close()
    }
  })

  it("converts the file with Save with encoding, and the item then says UTF-8", async () => {
    await mountWithTab(PATH)
    await loaded("café\n")
    await pick(/save with encoding/i, /^UTF-8$/)
    await waitFor(() => expect(writeMock).toHaveBeenCalled())
    expect(writeMock.mock.calls[0][4]).toEqual({ encoding: "UTF-8", bom: false })
    await waitFor(async () =>
      expect((await encodingButton()).getAttribute("aria-label")).toBe(
        "File encoding: UTF-8",
      ),
    )
    expect(screen.queryByText(/isn.t valid UTF-8/)).toBeNull()
  })

  it("refuses a character the encoding cannot hold, says which and where, and keeps the text", async () => {
    const { FileUnmappableError } = await import("@/lib/fileApi")
    writeMock.mockRejectedValueOnce(
      new FileUnmappableError({
        message: "refusing to save",
        character: "☃",
        line: 1,
        column: 6,
        encoding: "windows-1252",
      }),
    )
    // Dirty, so Save is offered.
    const box = await mountDirty()
    fireEvent.change(box, { target: { value: "caf\u00e9 \u2603\n" } })
    fireEvent.click(screen.getByRole("button", { name: /^save/i }))
    await waitFor(() => expect(toastError).toHaveBeenCalled())
    const shown = render(<>{toastError.mock.calls[0][0]}</>)
    expect(shown.container.textContent).toContain("U+2603")
    expect(shown.container.textContent).toContain("line 1, column 6")
    expect(shown.container.textContent).toContain("nothing was written")
    expect(box.value).toBe("café ☃\n")
  })
})

// "Open in new tab" opens the same file in the same view at the same spot, and
// an address carrying that view opens the editor in it.
describe("the editor's view travels with its address", () => {
  const view = (patch: Record<string, unknown>) => ({
    preview: false,
    line: null,
    top: null,
    language: null,
    encoding: null,
    ...patch,
  })

  beforeEach(async () => {
    vi.clearAllMocks()
    installBootStubs()
    // The SVG preview renders through an object URL.
    installObjectUrlMocks()
    const { clearRootDrafts } = await import("@/lib/editorDrafts")
    clearRootDrafts(rootKey(agentRoot(SESSION)))
    readMock.mockResolvedValue({
      path: PATH,
      content: ON_DISK,
      binary: false,
      read_only: false,
    })
    stubModelPath = PATH
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
    removeObjectUrlMocks()
  })

  async function mountRouted(
    path: string,
    routeView?: Record<string, unknown>,
    mode: "file" | "diff" = "file",
  ) {
    stubModelPath = path
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    const { getSnapshot } = await import("@/lib/store")
    mockState = {
      ...getSnapshot(),
      changes: changesSlice([]),
      editorTarget: { root: agentRoot(SESSION), initialPath: path },
      editorRoute: {
        root: agentRoot(SESSION),
        mode,
        path,
        view: routeView === undefined ? undefined : view(routeView),
      },
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: {
          tabs: [{ id: TAB_ID, path, dirty: false, preview: false, mode }],
          activeId: TAB_ID,
        },
      },
    } as DuxState
    return render(<EditorOverlay />)
  }

  async function newTabLink(): Promise<HTMLAnchorElement> {
    return (await screen.findByRole("link", { name: /open in new tab/i })) as HTMLAnchorElement
  }

  it("carries Preview, and reports it to the address", async () => {
    await mountRouted("icons/logo.svg")
    await screen.findByTestId("code-editor")
    fireEvent.click(screen.getByRole("button", { name: /preview/i }))
    await waitFor(async () =>
      expect((await newTabLink()).getAttribute("href")).toBe(
        "#/editor/agent/s1/file/icons%2Flogo.svg?view=preview",
      ),
    )
    expect(editorSyncViewMock).toHaveBeenCalledWith(agentRoot(SESSION), "icons/logo.svg", {
      preview: true,
    })
  })

  it("carries the diff view", async () => {
    await mountRouted(PATH, undefined, "diff")
    expect((await newTabLink()).getAttribute("href")).toBe(
      "#/editor/agent/s1/diff/src%2Fbig.txt",
    )
  })

  it("carries the cursor line and scroll position read when the link is pressed", async () => {
    await mountRouted(PATH)
    await screen.findByTestId("code-editor")
    const link = await newTabLink()
    expect(link.getAttribute("href")).toBe("#/editor/agent/s1/file/src%2Fbig.txt")
    fireEvent.pointerDown(link)
    expect(link.getAttribute("href")).toBe("#/editor/agent/s1/file/src%2Fbig.txt?line=4&top=2")
  })

  it("carries a language picked by hand", async () => {
    await mountRouted(PATH)
    await screen.findByTestId("code-editor")
    fireEvent.click(await screen.findByRole("button", { name: /^syntax language:/i }))
    fireEvent.click(await screen.findByRole("option", { name: /^TOML$/ }))
    await waitFor(async () =>
      expect((await newTabLink()).getAttribute("href")).toBe(
        "#/editor/agent/s1/file/src%2Fbig.txt?lang=toml",
      ),
    )
    expect(editorSyncViewMock).toHaveBeenCalledWith(agentRoot(SESSION), PATH, {
      language: "toml",
    })
  })

  it("says in this tab that the new one opens the saved file when there are unsaved edits", async () => {
    await mountWithDirtyTab()
    fireEvent.click(await newTabLink())
    expect(toastInfo).toHaveBeenCalledTimes(1)
  })

  it("opens in the address's preview", async () => {
    await mountRouted("icons/logo.svg", { preview: true })
    const img = await screen.findByAltText("icons/logo.svg")
    expect(img.getAttribute("src")).toMatch(/^blob:/)
  })

  it("opens with the address's language once the registry has it", async () => {
    await mountRouted(PATH, { language: "toml" })
    await waitFor(() =>
      expect(screen.getByTestId("code-editor").getAttribute("data-language")).toBe("toml"),
    )
  })

  it("reads the file in the address's encoding from the first read, and keeps it", async () => {
    await mountRouted(PATH, { encoding: "Shift_JIS" })
    await screen.findByTestId("code-editor")
    expect(readMock.mock.calls.map((call) => call[2])).toEqual(["Shift_JIS"])
    // The buffer holds the choice once the read lands: the new-tab link, which
    // reads it from there, carries it on.
    await waitFor(async () =>
      expect((await newTabLink()).getAttribute("href")).toBe(
        "#/editor/agent/s1/file/src%2Fbig.txt?enc=Shift_JIS",
      ),
    )
  })

  it("goes to the address's spot once, then hands it back to the store", async () => {
    await mountRouted(PATH, { line: 7, top: 3 })
    await waitFor(() =>
      expect(editorConsumeArrivalMock).toHaveBeenCalledWith(agentRoot(SESSION), PATH),
    )
    expect(STATUS_EDITOR.setPosition).toHaveBeenCalledTimes(1)
    expect(STATUS_EDITOR.setPosition).toHaveBeenCalledWith({ lineNumber: 7, column: 1 })
    expect(STATUS_EDITOR.setScrollTop).toHaveBeenCalledWith(60)
  })

  it("drops the spot without going anywhere when the file opens in its preview", async () => {
    await mountRouted("icons/logo.svg", { preview: true, line: 7 })
    await screen.findByAltText("icons/logo.svg")
    await waitFor(() =>
      expect(editorConsumeArrivalMock).toHaveBeenCalledWith(agentRoot(SESSION), "icons/logo.svg"),
    )
    expect(STATUS_EDITOR.setPosition).not.toHaveBeenCalled()
  })
})

// The same journey through the real store: the editor's report lands there, the
// address follows, and the view the store then holds is what the editor renders
// from.
describe("the editor's view and the store, end to end", () => {
  beforeEach(async () => {
    vi.clearAllMocks()
    installBootStubs()
    installObjectUrlMocks()
    realStore = true
    const store = await import("@/lib/store")
    store.closeEditor()
    store.editorClearRoot(agentRoot(SESSION))
    const { clearRootDrafts } = await import("@/lib/editorDrafts")
    clearRootDrafts(rootKey(agentRoot(SESSION)))
    readMock.mockResolvedValue({
      path: PATH,
      content: ON_DISK,
      binary: false,
      read_only: false,
    })
    treeMock.mockImplementation(async () => ({
      dir: "",
      entries: [
        { name: "big.txt", path: PATH, is_dir: false, is_symlink: false, expandable: false },
      ],
    }))
    stubModelPath = PATH
  })

  afterEach(async () => {
    const store = await import("@/lib/store")
    store.closeEditor()
    realStore = false
    cleanup()
    vi.unstubAllGlobals()
    removeObjectUrlMocks()
    treeMock.mockImplementation(async () => ({ dir: "", entries: [] }))
  })

  async function openReal(path: string) {
    const store = await import("@/lib/store")
    store.openEditor(agentRoot(SESSION), path)
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    render(<EditorOverlay />)
    return store
  }

  it("writes Preview into the address and renders it from what the store holds", async () => {
    const store = await openReal("icons/logo.svg")
    await screen.findByTestId("code-editor")
    fireEvent.click(screen.getByRole("button", { name: /preview/i }))
    await screen.findByAltText("icons/logo.svg")
    expect(store.getSnapshot().editorRoute?.view?.preview).toBe(true)
    expect(location.hash).toBe("#/agent/s1/editor/file/icons%2Flogo.svg?view=preview")
  })

  it("keeps a picked language through a rename, in the editor and in the address", async () => {
    const store = await openReal(PATH)
    await screen.findByTestId("code-editor")
    fireEvent.click(await screen.findByRole("button", { name: /^syntax language:/i }))
    fireEvent.click(await screen.findByRole("option", { name: /^TOML$/ }))
    await waitFor(() => expect(location.hash).toContain("lang=toml"))

    const tree = await screen.findByTestId("file-tree-drop-surface")
    fireEvent.contextMenu(await within(tree).findByText("big.txt"))
    fireEvent.click(await screen.findByText(/^Rename…$/))
    fireEvent.change(await screen.findByDisplayValue("big.txt"), {
      target: { value: "renamed.txt" },
    })
    fireEvent.click(screen.getByRole("button", { name: /^rename$/i }))
    await waitFor(() =>
      expect(store.getSnapshot().editorRoute?.path).toBe("src/renamed.txt"),
    )
    await waitFor(() =>
      expect(screen.getByTestId("code-editor").getAttribute("data-language")).toBe("toml"),
    )
    expect(store.getSnapshot().editorRoute?.view?.language).toBe("toml")
    expect(location.hash).toBe("#/agent/s1/editor/file/src%2Frenamed.txt?lang=toml")
  })
})

// The browser's own Tab, for jsdom, which has none: focus moves to the next
// element in document order that takes keyboard focus, the dialog's focus
// guards included, and the guard then routes it.
function pressTab(shift = false) {
  const order = Array.from(
    document.querySelectorAll<HTMLElement>(
      "a[href], button:not([disabled]), input:not([disabled]), textarea, [tabindex]",
    ),
  ).filter((el) => el.tabIndex >= 0)
  const at = order.indexOf(document.activeElement as HTMLElement)
  act(() => order[at + (shift ? -1 : 1)]?.focus())
}

// A browser check: open the editor, Tab past the status bar's last button and
// focus comes back to the editor header, and Shift-Tab from the header's first
// button lands on the status bar, never on the page underneath. Inside the code
// itself Tab indents, and Monaco's own Ctrl-M switches Tab to moving focus.
describe("the editor's keyboard walk", () => {
  beforeEach(() => {
    vi.clearAllMocks()
    installBootStubs()
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  it("keeps Tab inside the open editor and reaches its status bar", async () => {
    const behind = document.createElement("button")
    behind.textContent = "Behind the editor"
    document.body.prepend(behind)
    try {
      await mountWithTab("src/a.ts", "file", ["src/a.ts"])
      await screen.findByTestId("code-editor")
      const popup = document.querySelector<HTMLElement>('[data-slot="dialog-content"]')!
      const inside = Array.from(
        popup.querySelectorAll<HTMLElement>("a[href], button:not([disabled]), input, [tabindex]"),
      ).filter((el) => el.tabIndex >= 0)
      const first = inside[0]
      const last = inside[inside.length - 1]
      const statusBar = screen.getByLabelText("Copy path src/a.ts").closest(".border-t")!
      expect(statusBar.contains(last)).toBe(true)
      // The File/Diff pair meets flush; the group lifts the focused segment's
      // ring over its neighbour.
      const file = await screen.findByRole("button", { name: "File" })
      expect(file.parentElement!.className).toContain("[&>*]:focus-visible:z-10")
      act(() => last.focus())
      pressTab()
      await waitFor(() => expect(document.activeElement).toBe(first))
      pressTab(true)
      await waitFor(() => expect(document.activeElement).toBe(last))
    } finally {
      behind.remove()
    }
  })
})

// The upload behind a file dropped on the tree, spied so a refused drop can be
// seen to send nothing.
const uploadMock = vi.hoisted(() => vi.fn())
vi.mock("@/lib/fileDropApi", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/fileDropApi")>()),
  uploadDroppedFile: (...a: unknown[]) => uploadMock(...a),
}))

// A page that does not drive the row the editor's root belongs to may read
// every file but write none: the server refuses those writes, and a buffer
// that took keystrokes it could never save would lose them on close.
describe("the editor while this page does not drive the row", () => {
  const AGENT_READ_ONLY =
    "Read-only: this agent is active on another device, so its files cannot be changed here. Take over the agent to edit them."
  let retire: () => void = () => {}
  function drive(row: string, driver: "other" | "this") {
    act(() => {
      retire()
      retire = registerPaneCoverForTest(row, driver)
    })
  }

  beforeEach(async () => {
    vi.clearAllMocks()
    installBootStubs()
    const { clearRootDrafts } = await import("@/lib/editorDrafts")
    clearRootDrafts(rootKey(agentRoot(SESSION)))
    readMock.mockResolvedValue({ path: PATH, content: ON_DISK, binary: false, read_only: false })
    writeMock.mockResolvedValue({ modified: "2026-01-01T00:00:00+00:00", size: TYPED.length })
  })

  afterEach(async () => {
    retire()
    retire = () => {}
    const { resetPaneCovers } = await import("@/lib/paneCover")
    resetPaneCovers()
    cleanup()
    vi.unstubAllGlobals()
    treeMock.mockImplementation(async () => ({ dir: "", entries: [] }))
  })

  it("keeps a dirty buffer's text, read-only and unsavable, and lets it save again on take-over", async () => {
    const box = await mountWithDirtyTab()
    const save = () => screen.getByRole("button", { name: /save/i })

    drive("agent:s1", "other")
    expect(screen.getByText(AGENT_READ_ONLY)).toBeTruthy()
    expect(box.value).toBe(TYPED)
    expect(box.dataset.readOnly).toBe("true")
    expect(save().hasAttribute("disabled")).toBe(true)

    drive("agent:s1", "this")
    expect(screen.queryByText(AGENT_READ_ONLY)).toBeNull()
    expect(box.dataset.readOnly).toBe("false")
    expect(save().hasAttribute("disabled")).toBe(false)
    fireEvent.click(save())
    await waitFor(() => expect(writeMock).toHaveBeenCalled())
    expect(writeMock.mock.calls[0]![2]).toBe(TYPED)
  })

  it("says the read-only sentence beneath Save with encoding while it is greyed", async () => {
    await mountWithDirtyTab()
    drive("agent:s1", "other")
    fireEvent.click(await screen.findByRole("button", { name: /^file encoding:/i }))
    const item = (await screen.findByRole("menuitem", { name: /save with encoding/i })) as HTMLElement
    expect(item.getAttribute("aria-disabled")).toBe("true")
    const why = document.getElementById(item.getAttribute("aria-describedby") ?? "")
    expect(why?.textContent).toBe(AGENT_READ_ONLY)
    expect(item.nextElementSibling?.contains(why ?? null)).toBe(true)
  })

  it("says both causes for Save with encoding while read-only and busy, each once", async () => {
    await mountWithDirtyTab()
    drive("agent:s1", "other")
    const { acquireLane, laneKey } = await import("@/lib/editorLane")
    const release = acquireLane(laneKey(rootKey(agentRoot(SESSION)), PATH), "reopen")!
    fireEvent.click(await screen.findByRole("button", { name: /^file encoding:/i }))
    const reopen = (await screen.findByRole("menuitem", { name: /reopen with encoding/i })) as HTMLElement
    const save = (await screen.findByRole("menuitem", { name: /save with encoding/i })) as HTMLElement
    const said = [...document.querySelectorAll('[data-slot="menu-reason"]')].map((l) => l.textContent)
    expect(said).toEqual([
      "This file is being reopened in another encoding. Choose an encoding once it has finished.",
      AGENT_READ_ONLY,
    ])
    const names = (el: HTMLElement) =>
      (el.getAttribute("aria-describedby") ?? "")
        .split(" ")
        .map((id) => document.getElementById(id)?.textContent)
    expect(names(reopen)).toEqual([said[0]])
    expect(names(save)).toEqual(said)
    release()
  })

  it("greys out creating, renaming, moving and deleting, and refuses a dropped file out loud", async () => {
    treeMock.mockImplementation(async () => ({
      dir: "",
      entries: [{ name: "src", path: "src", is_dir: true, is_symlink: false, expandable: true }],
    }))
    const { EditorOverlay } = await import("@/components/EditorOverlay")
    const { getSnapshot } = await import("@/lib/store")
    const snapshot = getSnapshot()
    mockState = {
      ...snapshot,
      bootstrap: { ...snapshot.bootstrap, file_drop_max_bytes: 1024 },
      editorTarget: { root: agentRoot(SESSION), initialPath: null },
      editorTabs: {},
    } as DuxState
    drive("agent:s1", "other")
    render(<EditorOverlay />)

    expect(screen.getByRole("button", { name: /new file/i }).hasAttribute("disabled")).toBe(true)
    const row = await screen.findByText("src")
    fireEvent.contextMenu(row)
    for (const item of ["New File…", "New Folder…", "Upload here…", "Rename…", "Move…", "Delete…"]) {
      const el = (await screen.findByText(item)).closest('[role="menuitem"]')!
      expect(el.getAttribute("aria-disabled"), item).toBe("true")
    }
    expect(
      (await screen.findByText("Folder info…")).closest('[role="menuitem"]')!.getAttribute("aria-disabled"),
    ).not.toBe("true")
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" })

    fireEvent.drop(row, {
      dataTransfer: {
        types: ["Files"],
        files: [new File(["x"], "logo.png")],
        items: [{ kind: "file", type: "", webkitGetAsEntry: () => ({ isDirectory: false, name: "logo.png" }) }],
        dropEffect: "none",
      },
    })
    await waitFor(() => expect(toastError).toHaveBeenCalled())
    expect(String(toastError.mock.calls.at(-1)![0])).toContain(AGENT_READ_ONLY)
    expect(uploadMock).not.toHaveBeenCalled()
  })

  it("follows a project or standalone terminal's own row for a terminal-rooted editor", async () => {
    await mountTerminalRootedTab()
    const box = (await screen.findByTestId("code-editor")) as HTMLTextAreaElement
    expect(box.dataset.readOnly).toBe("false")
    drive("terminal:t1", "other")
    expect(
      screen.getByText(
        "Read-only: this terminal is active on another device, so its files cannot be changed here. Take over the terminal to edit them.",
      ),
    ).toBeTruthy()
    expect(box.dataset.readOnly).toBe("true")
    drive("terminal:t1", "this")
    expect(box.dataset.readOnly).toBe("false")
  })

  it("shows the server's own sentence when it refuses a save anyway", async () => {
    writeMock.mockRejectedValue(
      new Error("Pixel 9 is driving this agent, so this page cannot change its files."),
    )
    const box = await mountWithDirtyTab()
    fireEvent.click(screen.getByRole("button", { name: /save/i }))
    await waitFor(() => expect(toastError).toHaveBeenCalled())
    expect(String(toastError.mock.calls[0]![0])).toBe(
      "Pixel 9 is driving this agent, so this page cannot change its files.",
    )
    expect(toastSuccess).not.toHaveBeenCalled()
    expect(box.value).toBe(TYPED)
  })
})

describe("structured file answers across open, save, rename, delete, and freshness", () => {
  beforeEach(async () => {
    vi.clearAllMocks()
    installBootStubs()
    const { clearRootDrafts } = await import("@/lib/editorDrafts")
    clearRootDrafts(rootKey(agentRoot(SESSION)))
    treeMock.mockImplementation(async (_root: unknown, dir?: unknown) => ({
      dir: String(dir ?? ""),
      entries:
        dir === ""
          ? [
              {
                name: "notes.md",
                path: "notes.md",
                is_dir: false,
                is_symlink: false,
                expandable: false,
              },
            ]
          : [],
    }))
    readMock.mockImplementation(async (_root: unknown, path?: unknown) => ({
      path: String(path ?? PATH),
      content: ON_DISK,
      binary: false,
      read_only: false,
      modified: "2026-01-01T00:00:00+00:00",
      size: ON_DISK.length,
    }))
    listMock.mockResolvedValue({ files: ["notes.md"], truncated: false })
  })

  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
    treeMock.mockImplementation(async () => ({ dir: "", entries: [] }))
  })

  async function mountEditor(path = "notes.md", dirty = false) {
    const { getSnapshot } = await import("@/lib/store")
    const { EditorOverlay } = await import("./EditorOverlay")
    mockState = {
      ...getSnapshot(),
      editorTarget: { root: agentRoot(SESSION), initialPath: path },
      editorTabs: {
        [rootKey(agentRoot(SESSION))]: {
          tabs: [{ id: TAB_ID, path, mode: "file", preview: false, dirty }],
          activeId: TAB_ID,
        },
      },
    } as DuxState
    return render(<EditorOverlay />)
  }

  it("says the search index could not be built, and why", async () => {
    listMock.mockRejectedValueOnce(new Error("the server is busy"))
    await mountEditor("notes.md")
    await waitFor(() => expect(toastError).toHaveBeenCalled())
    const notice = render(<>{toastError.mock.calls.at(-1)![0] as ReactNode}</>)
    expect(notice.container.textContent).toBe(
      "Could not index this folder's files for search: the server is busy.",
    )
    notice.unmount()
  })

  it("shows dux's sentence with chips on open when the file is gone", async () => {
    const { FileApiError } = await import("@/lib/fileApi")
    const { answerRead } = await import("@/lib/jsonRequest")
    const { chip } = await import("@/lib/prose")
    const gone = [chip("missing.ts"), " is not in this folder; it may have been removed or moved."]
    readMock.mockRejectedValueOnce(
      new FileApiError(404, "missing.ts is not in this folder; it may have been removed or moved.", {
        ...answerRead(null),
        kind: "wrong",
        reason: "unknown",
        subject: "file",
        said: gone,
      }),
    )
    await mountEditor("missing.ts")
    const alert = await screen.findByRole("alert")
    expect(alert.textContent).toBe("missing.ts is not in this folder; it may have been removed or moved.")
    expect(alert.querySelector("code")?.textContent).toBe("missing.ts")
    expect(toastError).not.toHaveBeenCalled()
  })

  it("keeps chips on save, rename, and delete failures for gone, failed, refused, in-the-way, and invalid", async () => {
    const { FileApiError } = await import("@/lib/fileApi")
    const { answerRead } = await import("@/lib/jsonRequest")
    const { chip } = await import("@/lib/prose")

    const parentGone = [chip("sub"), " does not exist, so dux could not save the file."]
    writeMock.mockRejectedValueOnce(
      new FileApiError(404, "sub does not exist, so dux could not save the file.", {
        ...answerRead(null),
        kind: "wrong",
        reason: "unknown",
        subject: "folder",
        said: parentGone,
      }),
    )
    await mountEditor(PATH, true)
    await screen.findByTestId("code-editor")
    fireEvent.click(screen.getByRole("button", { name: /^save/i }))
    await waitFor(() => expect(toastError).toHaveBeenCalledTimes(1))
    const saveToast = render(<>{toastError.mock.calls[0][0] as ReactNode}</>)
    expect(saveToast.container.textContent).toBe("sub does not exist, so dux could not save the file.")
    expect(saveToast.container.querySelector("code")?.textContent).toBe("sub")
    saveToast.unmount()

    const held = [chip("notes.md"), " is held by another operation."]
    renameMock.mockRejectedValueOnce(
      new FileApiError(409, "notes.md is held by another operation.", {
        ...answerRead(null),
        kind: "try-again",
        reason: "in-the-way",
        said: held,
      }),
    )
    const row = await screen.findByText("notes.md")
    fireEvent.contextMenu(row)
    fireEvent.click(await screen.findByText(/^Rename…$/))
    const field = await screen.findByDisplayValue("notes.md")
    fireEvent.change(field, { target: { value: "renamed.md" } })
    fireEvent.click(screen.getByRole("button", { name: /^rename$/i }))
    await waitFor(() => expect(toastError).toHaveBeenCalledTimes(2))
    const renameToast = render(<>{toastError.mock.calls[1][0] as ReactNode}</>)
    expect(renameToast.container.textContent).toBe("notes.md is held by another operation.")
    expect(renameToast.container.querySelector("code")?.textContent).toBe("notes.md")
    renameToast.unmount()
    fireEvent.click(screen.getByRole("button", { name: /^cancel$/i }))
    await waitFor(() => expect(screen.queryByRole("button", { name: /^rename$/i })).toBeNull())

    const deleteGone = [chip("notes.md"), " is not in this folder; it may have been removed or moved."]
    removeMock.mockRejectedValueOnce(
      new FileApiError(404, "notes.md is not in this folder; it may have been removed or moved.", {
        ...answerRead(null),
        kind: "wrong",
        reason: "unknown",
        subject: "file",
        said: deleteGone,
      }),
    )
    fireEvent.contextMenu(await screen.findByText("notes.md"))
    fireEvent.click(await screen.findByText(/^Delete…$/))
    fireEvent.click(await screen.findByRole("button", { name: /^delete$/i }))
    await waitFor(() => expect(toastError).toHaveBeenCalledTimes(3))
    const deleteToast = render(<>{toastError.mock.calls[2][0] as ReactNode}</>)
    expect(deleteToast.container.textContent).toBe(
      "notes.md is not in this folder; it may have been removed or moved.",
    )
    expect(deleteToast.container.querySelector("code")?.textContent).toBe("notes.md")
    deleteToast.unmount()
  })

  it("ignores a 404 whose subject is not file or folder during disk freshness checks", async () => {
    const { FileApiError } = await import("@/lib/fileApi")
    const { answerRead } = await import("@/lib/jsonRequest")
    infoMock.mockRejectedValue(
      new FileApiError(404, "Agent s1 is not there.", {
        ...answerRead(null),
        kind: "wrong",
        reason: "unknown",
        subject: "session",
      }),
    )
    await mountEditor("notes.md")
    await screen.findByTestId("code-editor")
    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(infoMock).toHaveBeenCalled())
    expect(screen.queryByText(/deleted on disk/i)).toBeNull()
  })
})

function registerPaneCoverForTest(row: string, driver: "other" | "this"): () => void {
  return paneCover.registerPaneCover("test-pane", driver === "other" ? "card" : "none", {
    row,
    driver,
  })
}
const paneCover = await import("@/lib/paneCover")
