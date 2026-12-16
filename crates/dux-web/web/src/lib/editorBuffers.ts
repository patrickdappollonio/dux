import type {
  FileDiffContents,
  FileDiffHead,
  SaveVerdict,
  UnwritableReason,
  WorktreeFile,
} from "./fileApi"
import { encodingAfterSave, type SaveEncoding } from "./editorEncoding"
import type { Notice } from "./notify"

// The server's freshness token for a file's bytes: RFC 3339 mtime plus byte
// size. Both halves travel together and are compared together; see `stampsDiffer`.
export interface FileStamp {
  modified: string | null
  size: number | null
}

// `paused` holds back an in-place reload on a clean buffer while text is selected;
// `changed` means disk differs from unsaved edits (including edits during a reload).
export type DiskState = "fresh" | "changed" | "paused" | "deleted"

// The part of the store's changed-files slice the freshness helpers read.
// Structural, so this module stays free of the store, React and Monaco.
export interface ChangesSliceView {
  phase: string
  staged: readonly ChangedRowView[]
  unstaged: readonly ChangedRowView[]
}

export interface ChangedRowView {
  path: string
  status: string
  additions: number
  deletions: number
  /** The file's modification time and size as the server read them. */
  stamp?: string
  renamed_from?: string
  kind?: "directory" | "nested_repository" | "linked_worktree" | "symlink"
  file_count?: number
  nested_repositories?: number
  linked_worktrees?: number
  fingerprint?: string
  repositories_inside?: string[]
}

export type ReadingLock = { kind: "reopen"; label: string } | { kind: "reload" }

// Keyed by tab id; preview-replace reuses the tab id under a new `path`, so check `isBufferStale` first.
export interface TabBuffer {
  path: string
  // The path whose content is actually held in `loaded`/`draft`, or null
  // while a fetch for `path` is in flight / has never completed.
  loadedPath: string | null
  // True only while `fileApi.read` is in flight (set by `fileLoadSeedBuffer`);
  // diff-only seeds keep this false so switching to code mode still fetches.
  loading: boolean
  loaded: string
  draft: string
  binary: boolean
  readOnly: boolean
  diff: FileDiffContents | null
  // The head of git's patch, set instead of `diff` when the file is past the
  // size ceiling. Never both: the endpoint answers one shape or the other.
  diffHead: FileDiffHead | null
  diffLoadedPath: string | null
  diffLoadedSignal: string
  fileError: Notice | null
  diffError: Notice | null
  // Path whose last load settled with an error; `shouldSkipFileLoad` reads this
  // to stop render-loop retries until the user clicks Retry.
  errorPath: string | null
  // Captured when the read is issued (not when it resolves) so a concurrent edit
  // during the round trip cannot mark stale bytes as fresh.
  fileLoadedSignal: string
  // The freshness token for `loaded`, sent back with a save so the server can
  // refuse to clobber another writer's edit.
  stamp: FileStamp
  diskState: DiskState
  // `diskFactKey` values for the current banner and last "keep mine" dismissal
  // (a later change re-raises it); never used as the save token.
  diskFact: string | null
  acknowledgedDisk: string | null
  // The encoding `loaded` was decoded from (a WHATWG name) and whether the file
  // starts with a byte-order mark: together, what an ordinary save writes back.
  encoding: string
  bom: boolean
  // The encoding was the server's last resort for bytes that are not UTF-8,
  // not something the file said; the editor says so above the text.
  encodingFallback: boolean
  // Explicit encoding chosen via reopen or conversion; sent on later reads so
  // in-place reloads keep it instead of falling back to auto-detection.
  encodingRequested: string | null
  // Why this text cannot be saved in `encoding` without changing bytes nobody
  // edited; the buffer is read-only while it is set. See `WorktreeFile`.
  unwritable: UnwritableReason | null
  // The file's line endings are mixed or include a lone CR, so a save writes
  // every one as `eol`, the one style the editor holds.
  mixedEol: boolean
  // Null until a read names it (an older server names none).
  eol: "LF" | "CRLF" | null
  // Read in a code page the person chose, yet the bytes now look like UTF-8.
  looksLikeUtf8: boolean
  // Read-only for where the file is (a symlink, a .git path): no save of any
  // kind, converting included. Apart from `unwritable`.
  pathReadOnly: boolean
  // Monotonic id assigned whenever `loaded` is replaced from disk, matched by
  // `answerApplies` so stale async responses are dropped.
  generation: number
  // Non-null while a user-requested reopen or reload is in flight; disables
  // typing so edits are not silently overwritten when the read lands.
  readingLock: ReadingLock | null
  // BOM flag the next save will write; matches `bom` unless a save relabelled
  // the file as marked after the draft already removed the leading U+FEFF.
  draftBom: boolean
}

export type BufferEncodingFacts = Pick<
  TabBuffer,
  | "encoding"
  | "bom"
  | "encodingFallback"
  | "encodingRequested"
  | "unwritable"
  | "mixedEol"
  | "eol"
  | "looksLikeUtf8"
  | "pathReadOnly"
  | "draftBom"
>

// Defaults absent fields to plain UTF-8 for older servers; without `path_read_only`,
// `read_only` with no `unwritable` reason is treated as path read-only.
export function encodingFromFile(
  file: WorktreeFile,
  requested: string | null,
): BufferEncodingFacts {
  const unwritable = file.unwritable ?? null
  return {
    encoding: file.encoding ?? "UTF-8",
    bom: file.bom ?? false,
    encodingFallback: file.encoding_fallback ?? false,
    encodingRequested: requested,
    unwritable,
    mixedEol: file.mixed_line_endings ?? false,
    eol: file.eol ?? null,
    looksLikeUtf8: file.looks_like_utf8 ?? false,
    pathReadOnly:
      file.path_read_only ?? ((file.read_only ?? false) && unwritable === null),
    draftBom: file.bom ?? false,
  }
}

export function normalizeEol(text: string, eol: "LF" | "CRLF"): string {
  return text.replace(/\r\n|\r|\n/g, eol === "CRLF" ? "\r\n" : "\n")
}

// Normalizes to LF in Monaco so a live model never changes EOL (which breaks
// Monaco's undo offsets); `textForSave` restores `eol` on write.
export function editorTextOf(file: WorktreeFile): string {
  return file.eol ? normalizeEol(file.content, "LF") : file.content
}

export function textForSave(
  buffer: { eol?: "LF" | "CRLF" | null } | undefined,
  text: string,
): string {
  const eol = buffer?.eol ?? null
  return eol === null ? text : normalizeEol(text, eol)
}

// Page-global counter so preview-replaced tabs sharing a tab id cannot
// collide on generation 1 across different files.
let lastGeneration = 0
export function freshGeneration(): number {
  lastGeneration += 1
  return lastGeneration
}

export interface AnswerTicket {
  path: string
  generation: number
}

// Gates async read/save responses: requires the originating editor to still be
// mounted (`alive`) and the tab to hold the same `path` and `generation`.
export function answerApplies(
  ticket: AnswerTicket,
  alive: boolean,
  buffer: { path: string; generation?: number } | undefined,
): boolean {
  return (
    alive &&
    buffer !== undefined &&
    buffer.path === ticket.path &&
    (buffer.generation ?? 0) === ticket.generation
  )
}

export function bufferSaveEncoding(
  buffer: Pick<TabBuffer, "encoding" | "bom"> & { draftBom?: boolean } | undefined,
): { encoding: string; bom: boolean } {
  return {
    encoding: buffer?.encoding ?? "UTF-8",
    bom: buffer?.draftBom ?? buffer?.bom ?? false,
  }
}

export function bufferReadEncoding(
  buffer: Pick<TabBuffer, "encoding" | "bom">,
): { encoding: string; bom: boolean } {
  return { encoding: buffer.encoding ?? "UTF-8", bom: buffer.bom ?? false }
}

export function isBufferDirty(
  buffer: Pick<TabBuffer, "draft" | "loaded" | "bom"> & { draftBom?: boolean },
): boolean {
  return (
    buffer.draft !== buffer.loaded ||
    (buffer.draftBom ?? buffer.bom ?? false) !== (buffer.bom ?? false)
  )
}

// A disk fact flattened to one comparable string, or "deleted" when no file is
// there. Only ever compared for equality, never parsed.
export function diskFactKey(onDisk: FileStamp | null): string {
  if (onDisk === null) return "deleted"
  return `${onDisk.modified ?? ""}|${onDisk.size ?? ""}`
}

// The neutral seed: no content and no file read in flight. Base for the diff
// path, which spreads a fetched diff on top, and for `fileLoadSeedBuffer`.
export function emptyBuffer(path: string): TabBuffer {
  return {
    path,
    loadedPath: null,
    loading: false,
    loaded: "",
    draft: "",
    binary: false,
    readOnly: false,
    diff: null,
    diffHead: null,
    diffLoadedPath: null,
    diffLoadedSignal: "",
    fileError: null,
    diffError: null,
    errorPath: null,
    fileLoadedSignal: "",
    stamp: { modified: null, size: null },
    diskState: "fresh",
    diskFact: null,
    acknowledgedDisk: null,
    encoding: "UTF-8",
    bom: false,
    encodingFallback: false,
    encodingRequested: null,
    unwritable: null,
    mixedEol: false,
    eol: null,
    looksLikeUtf8: false,
    pathReadOnly: false,
    generation: 0,
    readingLock: null,
    draftBom: false,
  }
}

// The seed `loadFileBuffer` installs the instant it issues a `fileApi.read`:
// the neutral buffer plus `loading: true`, the one place that flag is set.
export function fileLoadSeedBuffer(path: string): TabBuffer {
  return { ...emptyBuffer(path), loading: true }
}

// True when a preview-replaced tab (`openFile` in `editorTabs.ts`) reused a
// tab id for a different path, so the cached buffer belongs to the old file.
export function isBufferStale(
  buffer: { path: string } | undefined,
  currentPath: string,
): boolean {
  return buffer === undefined || buffer.path !== currentPath
}

// Skips auto-fetching while loaded, in flight, or settled with an error for
// `currentPath` (preventing render-loop retries; manual Retry clears `errorPath`).
export function shouldSkipFileLoad(
  buffer:
    | { path: string; loadedPath: string | null; loading: boolean; errorPath: string | null }
    | undefined,
  currentPath: string,
): boolean {
  if (isBufferStale(buffer, currentPath)) return false
  const b = buffer!
  return b.loadedPath === currentPath || b.loading || b.errorPath === currentPath
}

// Drops closed tab ids; returns the same Map instance when unchanged to skip setState.
export function pruneByIds<V>(
  map: Map<string, V>,
  liveIds: ReadonlySet<string>,
): Map<string, V> {
  let stale = false
  for (const id of map.keys()) {
    if (!liveIds.has(id)) {
      stale = true
      break
    }
  }
  if (!stale) return map
  const next = new Map<string, V>()
  for (const [id, value] of map) {
    if (liveIds.has(id)) next.set(id, value)
  }
  return next
}

export function pruneSetByIds(
  set: Set<string>,
  liveIds: ReadonlySet<string>,
): Set<string> {
  let stale = false
  for (const id of set) {
    if (!liveIds.has(id)) {
      stale = true
      break
    }
  }
  if (!stale) return set
  const next = new Set<string>()
  for (const id of set) {
    if (liveIds.has(id)) next.add(id)
  }
  return next
}

// Disk freshness: with no file watcher, changed-files broadcasts trigger a
// metadata check (never a direct reload) so saves and slice refetches are no-ops.

// Change signal: status, +/- counts and the server's stamp of the file, so an
// edit with identical line deltas moves it too. It triggers metadata checks
// rather than proving state.
export function changeSignalFor(
  slice: ChangesSliceView | null,
  path: string | null,
): string {
  if (path === null || slice === null) return ""
  const f =
    slice.unstaged.find((x) => x.path === path) ??
    slice.staged.find((x) => x.path === path)
  if (f) return `${f.status}:${f.additions}:${f.deletions}:${f.stamp ?? ""}`
  // A file inside a folded folder has no row of its own: the folder answers
  // for it, and its file count is what moves when something inside changes.
  const folder = [...slice.unstaged, ...slice.staged].find(
    (x) => x.kind === "directory" && path.startsWith(`${x.path}/`),
  )
  return folder
    ? `${folder.status}:folder:${folder.file_count ?? 0}:${folder.fingerprint ?? ""}`
    : ""
}

// Only compares on a `loaded` slice: an empty signal on loading/errored/idle
// slices means "unknown", not "unmodified", and would cause spurious reloads.
export function fileSignalMoved(
  buffer: TabBuffer | undefined,
  currentPath: string,
  slice: ChangesSliceView | null,
): boolean {
  if (slice === null || slice.phase !== "loaded") return false
  if (isBufferStale(buffer, currentPath)) return false
  const b = buffer!
  if (b.loadedPath !== currentPath) return false
  return changeSignalFor(slice, currentPath) !== b.fileLoadedSignal
}

// Compares both mtime (coarse clock ticks alias writes) and size (length-preserving
// edits); null vs non-null counts as different to err toward re-reading.
export function stampsDiffer(a: FileStamp, b: FileStamp): boolean {
  return a.modified !== b.modified || a.size !== b.size
}

// The part of the info route's answer the freshness check reads. Structural, so
// this module stays free of the info panel's own types.
export interface EntryStampSource {
  modified: string | null
  size: number | null
  target_modified?: string | null
  target_size?: number | null
}

// Prefers `target_*` because reads follow symlinks while info stats the link
// itself; plain files and dangling links omit target fields and use the entry stamp.
export function stampFromInfo(info: EntryStampSource): FileStamp {
  const modified = info.target_modified ?? null
  const size = info.target_size ?? null
  if (modified !== null || size !== null) return { modified, size }
  return { modified: info.modified, size: info.size }
}

// Updates the buffer in place, preserving `loadedPath` so `CodeEditor` stays
// mounted and Monaco keeps its model, undo stack, and scroll state.
export function reloadedInPlace(
  prev: TabBuffer,
  path: string,
  file: WorktreeFile,
  signal: string,
  requested: string | null = prev.encodingRequested ?? null,
): TabBuffer {
  return {
    ...prev,
    ...encodingFromFile(file, requested),
    path,
    loadedPath: path,
    loading: false,
    loaded: editorTextOf(file),
    generation: freshGeneration(),
    readingLock: null,
    draft: editorTextOf(file),
    binary: file.binary,
    readOnly: file.read_only ?? false,
    fileError: null,
    errorPath: null,
    fileLoadedSignal: signal,
    stamp: { modified: file.modified ?? null, size: file.size ?? null },
    diskState: "fresh",
    diskFact: null,
    acknowledgedDisk: null,
    // Invalidates cached diff so diff view refetches against the new content.
    diffLoadedPath: null,
  }
}

// Adopts the post-write stamp and signal so the next changed-files broadcast
// does not mistake this save for an external edit.
export function baselineSavedBuffer(
  prev: TabBuffer,
  body: string,
  stamp: FileStamp,
  signal: string,
  saved: SaveEncoding = bufferSaveEncoding(prev),
  verdict?: SaveVerdict,
): TabBuffer {
  const unwritable = verdict ? (verdict.unwritable ?? null) : null
  // BOM is tracked as a flag rather than in text, so Monaco's draft stays untouched.
  const loaded = body
  const draft = prev.draft
  const bom = saved.bom
  const draftBom = saved.bom
  return {
    ...prev,
    ...encodingAfterSave(
      {
        encoding: prev.encoding ?? "UTF-8",
        bom: prev.bom ?? false,
        encodingFallback: prev.encodingFallback ?? false,
        encodingRequested: prev.encodingRequested ?? null,
      },
      saved,
    ),
    bom,
    draftBom,
    draft,
    // Writability comes from the server's verdict; `pathReadOnly` never clears on conversion.
    mixedEol: verdict?.mixed_line_endings ?? false,
    eol: verdict?.eol ?? prev.eol,
    unwritable,
    looksLikeUtf8: false,
    readOnly: (prev.pathReadOnly ?? false) || unwritable !== null,
    loaded,
    fileLoadedSignal: signal,
    stamp,
    diskState: "fresh",
    diskFact: null,
    acknowledgedDisk: null,
    diffLoadedPath: null,
  }
}

// Pending directories for `FileTree` to force-refetch, keyed by `nonce`.
export interface TreeRevalidateBatch {
  dirs: string[]
  nonce: number
}

// Callers must pass this to functional `setState`: React batches same-tick
// updates, so a plain assignment would drop earlier directories.
export function unionRevalidateBatch(
  prev: TreeRevalidateBatch | null,
  dirs: string[],
  nonce: number,
): TreeRevalidateBatch {
  return { dirs: [...new Set([...(prev?.dirs ?? []), ...dirs])], nonce }
}
