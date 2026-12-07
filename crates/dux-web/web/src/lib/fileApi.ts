// HTTP client for editor file operations. Server validates containment, symlinks,
// and size caps; any path inside the root is editable (tracked or ignored).

import { rootApiBase, type EditorRoot } from "@/lib/editorRoot"
import type { DirEntry } from "@/lib/fileTree"
import type { WorktreeEntryInfo } from "@/lib/fileInfo"
import type { SaveEncoding } from "@/lib/editorEncoding"
import { type AnswerRead, ReplyError, answerRead } from "./jsonRequest"
import { type Outcome, bodyOr, jsonBodyOr, send, unansweredOutcome } from "./reply"

// Why a text cannot be saved in its encoding without changing bytes nobody
// edited. Mirrors the Rust `Unwritable`.
export type UnwritableReason = "round_trip" | "doubled_mark" | "leading_mark"

export interface WorktreeFile {
  path: string
  // True when the file is binary: `content` is empty and the editor refuses it.
  binary: boolean
  content: string
  /** WHATWG encoding name echoed on save; null for binary, absent on older servers. */
  encoding?: string | null
  /** The file starts with a byte-order mark, which `content` does not hold. */
  bom?: boolean
  /** The encoding is windows-1252 as a last resort for bytes that are not
   *  UTF-8, not something the file said about itself. */
  encoding_fallback?: boolean
  /** Set when saving in `encoding` would alter unedited bytes (`round_trip`,
   * `doubled_mark`, or `leading_mark`); file opens read-only until re-encoded. */
  unwritable?: UnwritableReason | null
  /** Read-only for where the file is (a symlink, a .git path): no save of any
   *  kind. Apart from `unwritable`, which only rules out this one encoding. */
  path_read_only?: boolean
  /** The line endings are mixed or include a lone CR, so a save writes every
   *  one as `eol`. */
  mixed_line_endings?: boolean
  /** The one line ending style the editor holds and a save writes. */
  eol?: "LF" | "CRLF" | null
  /** Read in a code page the person chose, yet the bytes are valid UTF-8 with
   *  non-ASCII in them: most likely rewritten as UTF-8 since. */
  looks_like_utf8?: boolean
  /** True when saving is disallowed (path-level or unwritable encoding). */
  read_only?: boolean
  /** Freshness token (RFC 3339 mtime + size) from fstat; echoed on save to reject
   * concurrent edits. Absent on older servers, disabling the conflict guard. */
  modified?: string | null
  size?: number | null
}

// What a successful save reports back: the file's stamp after the write, which
// the editor re-baselines on so its own save is not read as somebody else's.
export interface WriteResult extends SaveVerdict {
  modified: string | null
  size: number
}

// Server verdict on a saved file; present when the save specified an encoding.
export interface SaveVerdict {
  unwritable?: UnwritableReason | null
  mixed_line_endings?: boolean
  eol?: "LF" | "CRLF"
}


// HEAD vs working copy for Monaco diff (`""` when a side is absent). Mirrors Rust
// `DiffContents`.
export interface FileDiffContents {
  path: string
  original: string
  modified: string
  binary: boolean
}

// The head of git's own patch, answered for a version past the size ceiling the
// editor can hold. Mirrors the Rust `DiffHead`.
export interface FileDiffHead {
  text: string
  shown_lines: number
  total_lines: number
  truncated: boolean
  total_is_at_least: boolean
  binary: boolean
  /** The encoding the file's lines in the patch were read in; absent from an
   *  older server, which only ever showed UTF-8. */
  encoding?: string | null
  /** windows-1252 as the last resort for content that is not UTF-8. */
  encoding_fallback?: boolean
}

export interface FileDiffHeadAnswer {
  path: string
  head: FileDiffHead
}

export type FileDiffAnswer = FileDiffContents | FileDiffHeadAnswer

export function isDiffHeadAnswer(
  answer: FileDiffAnswer,
): answer is FileDiffHeadAnswer {
  return "head" in answer
}

export class FileApiError extends ReplyError {
  constructor(status: number, message: string, read: AnswerRead = answerRead(null)) {
    super(message, status, read)
    this.name = "FileApiError"
  }
}

/** True when dux says the entry is not there: a file or folder the route
 * named has been removed or moved since the client listed it. */
export function isEntryGoneError(error: unknown): error is FileApiError {
  return (
    error instanceof FileApiError &&
    error.reason === "unknown" &&
    (error.subject === "file" || error.subject === "folder")
  )
}

// HTTP 422 when the text contains a character unrepresentable in the target encoding.
export class FileUnmappableError extends FileApiError {
  readonly character: string
  readonly line: number
  readonly column: number
  readonly encoding: string
  constructor(
    body: {
      message: string
      character: string
      line: number
      column: number
      encoding: string
    },
    read: AnswerRead = { ...answerRead(null), kind: "wrong", reason: "unmappable" },
  ) {
    super(422, body.message, read)
    this.name = "FileUnmappableError"
    this.character = body.character
    this.line = body.line
    this.column = body.column
    this.encoding = body.encoding
  }
}

// Save refused because the file changed or was deleted on disk since read;
// carries the current stamp so callers can offer overwrite, reload, or close.
export class FileConflictError extends FileApiError {
  readonly modified: string | null
  readonly size: number | null
  readonly deleted: boolean
  constructor(
    body: {
      modified: string | null
      size: number | null
      deleted: boolean
    },
    read: AnswerRead = {
      ...answerRead(null),
      kind: "try-again",
      reason: "changed",
      subject: "file",
    },
    message?: string,
  ) {
    super(
      409,
      message ??
        (body.deleted
          ? "the file was deleted on disk after you opened it"
          : "the file changed on disk after you opened it"),
      read,
    )
    this.name = "FileConflictError"
    this.modified = body.modified
    this.size = body.size
    this.deleted = body.deleted
  }
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null
}

// The structured refusals carry what the editor shows; one whose body cannot
// be read falls through to FileApiError.
function fileError(outcome: Outcome<unknown>): Error {
  const { body } = outcome
  const read = answerRead(outcome)
  if (outcome.reason === "unmappable" && isObject(body)) {
    const b = body as {
      message?: string
      character?: string
      line?: number
      column?: number
      encoding?: string
    }
    return new FileUnmappableError(
      {
        message: b.message ?? "the text cannot be written in this encoding",
        character: b.character ?? "",
        line: b.line ?? 0,
        column: b.column ?? 0,
        encoding: b.encoding ?? "",
      },
      read,
    )
  }
  if (
    outcome.reason === "changed" &&
    outcome.subject === "file" &&
    isObject(body) &&
    isObject(body.conflict) &&
    "deleted" in body.conflict
  ) {
    const b = body.conflict as {
      modified?: string | null
      size?: number | null
      deleted?: boolean
    }
    return new FileConflictError(
      {
        modified: b.modified ?? null,
        size: b.size ?? null,
        deleted: b.deleted === true,
      },
      read,
      outcome.message,
    )
  }
  return new FileApiError(outcome.reply.status, outcome.message, read)
}

// A request the network lost rejects with the network's own error.
// Every file route is a POST, so each caller says whether it reads or changes.
type FileRequest = "read" | "change"

async function postFileOutcome<T>(
  path: string,
  body: Record<string, unknown>,
  request: FileRequest,
): Promise<Outcome<T>> {
  const outcome = await send<T>("POST", path, { change: request === "change", json: body })
  if (unansweredOutcome(outcome) && outcome.kind === "no-answer" && outcome.reason === "network") {
    throw outcome.cause
  }
  return outcome
}

async function postFile<T>(
  path: string,
  body: Record<string, unknown>,
  request: FileRequest,
): Promise<T> {
  return jsonBodyOr(await postFileOutcome<T>(path, body, request), fileError)
}

async function postFileNoContent(
  path: string,
  body: Record<string, unknown>,
): Promise<void> {
  bodyOr(await postFileOutcome(path, body, "change"), fileError)
}

const fileUrl = (root: EditorRoot, action: string) =>
  `${rootApiBase(root)}/files/${action}`

export const fileApi = {
  // Whether the server would let this tab write under the root right now:
  // false while another device drives the root's row, or when it cannot be asked.
  writable: async (root: EditorRoot): Promise<boolean> => {
    try {
      return (await send("POST", fileUrl(root, "writable"), { change: false })).taken
    } catch {
      return false
    }
  },
  // Flat file list for "Search files…" (minus .git/objects and .git/logs), capped
  // by `[server] search_index_max_files` with `truncated` set when hit.
  list: (root: EditorRoot) =>
    postFile<{ files: string[]; truncated?: boolean }>(
      fileUrl(root, "list"),
      {},
      "read",
    ),
  // Non-recursive directory listing (`""` = root), pre-sorted dirs-first.
  tree: (root: EditorRoot, dir: string) =>
    postFile<{ dir: string; entries: DirEntry[] }>(fileUrl(root, "tree"), { dir }, "read"),
  // The read-only facts behind the "File info…" panel. A missing entry answers
  // 404 (the panel dismisses itself); a refused path answers 400 (it says why).
  info: (root: EditorRoot, path: string) =>
    postFile<WorktreeEntryInfo>(fileUrl(root, "info"), { path }, "read"),
  // With `encoding` (WHATWG name), decodes strictly and returns 400 on invalid
  // bytes instead of inserting replacement characters.
  read: (root: EditorRoot, path: string, encoding?: string | null) =>
    postFile<WorktreeFile>(
      fileUrl(root, "read"),
      { path, ...(encoding ? { encoding } : {}) },
      "read",
    ),
  // Raw bytes GET URL (server sends Cache-Control: no-cache, so no cache-buster needed).
  rawUrl: (root: EditorRoot, path: string) =>
    `${fileUrl(root, "raw")}?path=${encodeURIComponent(path)}`,
  // HEAD vs working copy, or a patch head when a side exceeds the editable size cap;
  // optional `encoding` decodes both sides in the tab's chosen encoding when valid.
  diff: (root: EditorRoot, path: string, encoding?: string | null) =>
    postFile<FileDiffAnswer>(
      fileUrl(root, "diff"),
      { path, ...(encoding ? { encoding } : {}) },
      "read",
    ),
  // Saves working copy; rejects with FileConflictError (409) when `expected` is stale
  // or FileUnmappableError (422) when `encoding` cannot represent a character.
  write: (
    root: EditorRoot,
    path: string,
    content: string,
    expected?: { modified: string | null; size: number | null },
    encoding?: SaveEncoding,
    readAs?: SaveEncoding,
  ) =>
    postFile<WriteResult>(
      fileUrl(root, "write"),
      {
        path,
        content,
        ...(encoding ? { encoding: encoding.encoding, bom: encoding.bom } : {}),
        // Lets the server distinguish an ordinary save from an encoding conversion.
        ...(readAs ? { read_encoding: readAs.encoding, read_bom: readAs.bom } : {}),
        // Send both halves or neither: the server ignores a partial freshness token.
        ...(expected && expected.modified !== null && expected.size !== null
          ? { expected_modified: expected.modified, expected_size: expected.size }
          : {}),
      },
      "change",
    ),
  // Spawns a local GUI editor by dux-core key and returns its label (local-access only).
  openInEditor: (root: EditorRoot, path: string, editor: string) =>
    postFile<{ editor: string }>(
      fileUrl(root, "open-in-editor"),
      { path, editor },
      "change",
    ).then((r) => r.editor),
  // Create a new empty file. An entry already there is refused (422 `refused`),
  // as is a missing parent folder (422 `unknown` with the folder as its subject).
  createFile: (root: EditorRoot, path: string) =>
    postFileNoContent(fileUrl(root, "create-file"), { path }),
  // Create a new directory, creating missing intermediate components. An entry
  // already there is refused (422 `refused`).
  createDir: (root: EditorRoot, path: string) =>
    postFileNoContent(fileUrl(root, "create-dir"), { path }),
  // Rename/move a file or directory. A destination already there is refused
  // (422 `refused`, no overwrite).
  rename: (root: EditorRoot, from: string, to: string) =>
    postFileNoContent(fileUrl(root, "rename"), { from, to }),
  // Permanently deletes a file or directory recursively.
  remove: (root: EditorRoot, path: string) =>
    postFileNoContent(fileUrl(root, "delete"), { path }),
}
