//! HTTP endpoints for the web code editor: list the worktree's files, read and
//! write a file's working copy, and open a file in a locally-installed GUI editor
//! (a process spawned on the server). Request/response, so the editor gets real
//! content and errors and can drive per-file loading and saving state.
//!
//! The editor may touch any path inside the root, tracked or not, and may create
//! files, but nothing outside it. Containment is `dux_core`'s: `resolve_worktree_path`
//! rejects absolute, `..` and `.git` paths and escaping symlinks, and
//! `worktree_file::{read,write}_file` additionally refuse symlinks. There is no
//! git-tracked gate: the editor works against the worktree itself.
//!
//! `tree` lists one directory per request, `list` is a flat walk capped by
//! `[server] search_index_max_files`, and a save may carry the freshness token the
//! read handed out, which turns a moved file into a 409 rather than an overwrite.
//! Every route runs its file I/O off the async reactor, and a write invalidates the
//! changed-files cache so a `session.changes` event reaches subscribed clients.

use std::path::{Path as StdPath, PathBuf};
use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, FromRequestParts, Path as ApiPath, State, rejection::JsonRejection,
    },
    http::{StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use dux_core::answer::{Reason, Subject};
use dux_core::engine::RowChange;
use dux_core::model::TerminalRoute;
use dux_core::prose::Prose;

use crate::answer::Answer;
use crate::git_routes::resolve_editor_worktree;
use crate::rest_common::{DuxJson, DuxQuery, RouteRejection, id_within_bound, unknown_session};
use crate::server::AppState;

/// Largest raw asset the markdown-preview proxy will serve: bigger than the editable-file
/// cap (images run larger than source), but bounded so one request cannot buffer a blob.
/// A video or audio file is never buffered, only sent a part at a time, so it has none.
const MAX_RAW_BYTES: u64 = 25 * 1024 * 1024;

#[derive(Deserialize)]
struct ReadOp {
    path: String,
    /// Read in exactly this encoding (a WHATWG label) instead of by the automatic
    /// rules; absent for an ordinary read, and from every older client.
    #[serde(default)]
    encoding: Option<String>,
}

/// Resolve an optional client encoding label; an unknown label is answered 400 `invalid`
/// naming `field` rather than reading or writing the file in another encoding.
fn requested_encoding(
    label: Option<&str>,
    field: &'static str,
) -> Result<Option<&'static dux_core::text_encoding::Encoding>, RouteRejection> {
    match label {
        None => Ok(None),
        Some(label) => dux_core::text_encoding::encoding_for_label(label)
            .map(Some)
            .map_err(|_| {
                Answer::prose(
                    Reason::Invalid,
                    Prose::new().name(truncate_chars(label, 64)).text(
                        " is not a text encoding dux recognises. Choose one from the list and \
                         try again.",
                    ),
                )
                .field(field)
                .into_response()
                .into()
            }),
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn find_in_chain<T: std::error::Error + Send + Sync + 'static>(err: &anyhow::Error) -> Option<&T> {
    err.chain().find_map(|cause| cause.downcast_ref::<T>())
}

fn parent_label(rel_path: &str) -> &str {
    StdPath::new(rel_path)
        .parent()
        .and_then(StdPath::to_str)
        .filter(|p| !p.is_empty())
        .unwrap_or(rel_path)
}

fn worktree_path_error_answer(
    err: &dux_core::worktree_file::WorktreePathError,
    field: Option<&'static str>,
) -> Answer {
    use dux_core::worktree_file::WorktreePathError;
    let mut answer = match err {
        WorktreePathError::Invalid { path } => Answer::prose(
            Reason::Invalid,
            Prose::new()
                .name(path)
                .text(" is not a valid path inside this folder. Fix the path and try again."),
        ),
        WorktreePathError::EscapesWorktree { path } => Answer::prose(
            Reason::Invalid,
            Prose::new().name(path).text(
                " leaves this folder, so dux did not open or change it. Choose a path inside the \
                 folder.",
            ),
        ),
        WorktreePathError::GitDirectory { path } => Answer::prose(
            Reason::Invalid,
            Prose::new()
                .name(path)
                .text(" is inside the ")
                .name(".git")
                .text(" directory, which dux will not change from here. Choose another path."),
        ),
        WorktreePathError::WorktreeRoot => Answer::new(
            Reason::Invalid,
            "dux cannot delete the agent's root folder from here. Choose a file or subfolder \
             inside it instead.",
        ),
    };
    if let Some(field) = field {
        answer = answer.field(field);
    }
    answer
}

fn encoding_error_answer(err: &anyhow::Error, path: &str) -> Option<Answer> {
    use dux_core::text_encoding::{
        DecodeRefused, LeadingMarkInText, NoBomForEncoding, Unwritable, WouldRewriteUntouched,
    };

    if let Some(decode) = find_in_chain::<DecodeRefused>(err) {
        return Some(
            Answer::prose(
                Reason::Refused,
                Prose::new()
                    .name(path)
                    .text(" is not valid ")
                    .name(decode.encoding.name())
                    .text(format!(
                        " at byte {}. Reopen it in another encoding.",
                        decode.offset
                    )),
            )
            .field("encoding"),
        );
    }
    if let Some(mark) = find_in_chain::<LeadingMarkInText>(err) {
        let prose = if mark.from_file {
            Prose::new()
                .name(path)
                .text(" starts with the character U+FEFF, which ")
                .name(mark.encoding.name())
                .text(
                    " can only write as a byte-order mark, so the converted file would read back \
                     without it; nothing was written. dux can't convert this file; edit it \
                     outside dux.",
                )
        } else {
            Prose::new()
                .text("The text starts with the character U+FEFF, which ")
                .name(mark.encoding.name())
                .text(
                    " writes as a byte-order mark, so the file would read back without it; \
                     nothing was written. Delete that character and save again; a byte-order mark \
                     is chosen with Save with encoding, never typed.",
                )
        };
        return Some(Answer::prose(Reason::Refused, prose));
    }
    if let Some(rewrite) = find_in_chain::<WouldRewriteUntouched>(err) {
        let why = match rewrite.reason {
            Unwritable::RoundTrip => {
                "it would write some of the file's own characters back as different bytes"
            }
            Unwritable::DoubledMark => {
                "the file starts with two byte-order marks and a save would drop one"
            }
            Unwritable::LeadingMark => {
                "the file starts with a byte-order mark character a save would drop"
            }
        };
        return Some(Answer::prose(
            Reason::Refused,
            Prose::new()
                .text("dux cannot save ")
                .name(path)
                .text(" in ")
                .name(rewrite.encoding.name())
                .text(format!(
                    ": {why}; nothing was written. Reopen the file in another encoding, or save \
                     it in another one to convert it."
                )),
        ));
    }
    if let Some(no_bom) = find_in_chain::<NoBomForEncoding>(err) {
        return Some(
            Answer::prose(
                Reason::Invalid,
                Prose::new().name(no_bom.encoding.name()).text(
                    " has no byte-order mark, so a save cannot write one. Save without a \
                     byte-order mark instead.",
                ),
            )
            .field("bom"),
        );
    }
    if let Some(patch) = find_in_chain::<dux_core::diff::PatchNotInEncoding>(err) {
        return Some(
            Answer::prose(
                Reason::Refused,
                Prose::new()
                    .text("The diff of ")
                    .name(path)
                    .text(" is not valid ")
                    .name(patch.encoding.name())
                    .text(format!(
                        ": line {} of the patch is not text in that encoding. Reopen the file in \
                         another encoding.",
                        patch.line
                    )),
            )
            .field("encoding"),
        );
    }
    None
}

fn worktree_file_refused_answer(
    refused: &dux_core::worktree_file::WorktreeFileRefused,
    path: &str,
    field: Option<&'static str>,
    doing: &str,
) -> Answer {
    use dux_core::worktree_file::WorktreeFileRefused;
    let with_field = |answer: Answer| match field {
        Some(field) => answer.field(field),
        None => answer,
    };
    match refused {
        WorktreeFileRefused::Symlink { .. } => with_field(Answer::prose(
            Reason::Refused,
            Prose::new().name(path).text(format!(
                " is a symbolic link, so dux did not {doing}. Open or edit its target \
                 directly instead."
            )),
        )),
        WorktreeFileRefused::NotRegularFile { what, .. } => with_field(Answer::prose(
            Reason::Refused,
            Prose::new().name(path).text(format!(
                " is {what}, not a regular file, so dux cannot {doing}."
            )),
        )),
        WorktreeFileRefused::NotUtf8OnDisk => Answer::prose(
            Reason::Refused,
            Prose::new().name(path).text(
                " is not UTF-8 text on disk, so the editor never showed its contents and \
                 saving would replace them; nothing was written. Reopen it in its encoding \
                 and try again.",
            ),
        ),
        WorktreeFileRefused::NotValidInReadEncoding { encoding } => Answer::prose(
            Reason::Refused,
            Prose::new()
                .name(path)
                .text(" on disk is not valid ")
                .name(encoding.name())
                .text(
                    ", the encoding this save says it was read in, so it was not shown as it \
                     is; nothing was written. Reopen it and try again.",
                ),
        )
        .field("read_encoding"),
    }
}

fn untyped_worktree_failure_response(err: &anyhow::Error, path: &str, doing: &str) -> Response {
    if path.is_empty() {
        dux_core::logger::error(&dux_core::format_whole!("could not {doing}: {err:#}"));
        Answer::new(
            Reason::Failed,
            format!(
                "dux could not {doing}. Try again; if it keeps happening, dux's log has the \
                 details."
            ),
        )
        .into_response()
    } else {
        dux_core::logger::error(&dux_core::format_whole!(
            "could not {doing} {path}: {err:#}"
        ));
        Answer::prose(
            Reason::Failed,
            Prose::new()
                .text(format!("dux could not {doing} "))
                .name(path)
                .text(". Try again; if it keeps happening, dux's log has the details."),
        )
        .into_response()
    }
}

fn worktree_file_error_response(
    err: &anyhow::Error,
    path: &str,
    field: Option<&'static str>,
    subject: Subject,
    doing: &str,
) -> Response {
    use dux_core::worktree_file::{
        EntryExists, EntryMissing, ParentMissing, ReadTooLarge, SaveTooLarge, WorktreeFileRefused,
        WorktreePathError,
    };

    if let Some(refusal) = find_in_chain::<EditorMarkerRefusal>(err) {
        return editor_marker_refusal_response(refusal);
    }
    if let Some(path_err) = find_in_chain::<WorktreePathError>(err) {
        return worktree_path_error_answer(path_err, field).into_response();
    }
    if let Some(missing) = find_in_chain::<EntryMissing>(err) {
        return Answer::prose(
            Reason::Unknown,
            Prose::new()
                .name(&missing.0)
                .text(" is not in this folder; it may have been removed or moved."),
        )
        .subject(subject)
        .into_response();
    }
    if let Some(parent) = find_in_chain::<ParentMissing>(err) {
        return Answer::prose(
            Reason::Unknown,
            Prose::new().name(parent_label(&parent.path)).text(format!(
                " does not exist, so dux could not {doing}. Create the parent folder first, \
                 then try again."
            )),
        )
        .subject(Subject::Folder)
        .into_response();
    }
    if let Some(exists) = find_in_chain::<EntryExists>(err) {
        let mut answer = Answer::prose(
            Reason::Refused,
            Prose::new()
                .name(&exists.path)
                .text(" already exists in this folder. Choose another name and try again."),
        );
        if let Some(field) = field {
            answer = answer.field(field);
        }
        return answer.into_response();
    }
    if let Some(too_large) = find_in_chain::<ReadTooLarge>(err) {
        return Answer::prose(
            Reason::TooLarge,
            Prose::new().name(path).text(format!(
                " is too large for the editor to open ({} bytes; limit {} MB). Edit it outside \
                 dux instead.",
                too_large.size,
                too_large.limit / (1024 * 1024)
            )),
        )
        .into_response();
    }
    if let Some(too_large) = find_in_chain::<SaveTooLarge>(err) {
        return Answer::prose(
            Reason::TooLarge,
            Prose::new().name(path).text(format!(
                " is too large for the editor to save: it would be {} bytes on disk, over the {} \
                 MB limit. Nothing was written. Edit it outside dux instead.",
                too_large.size,
                dux_core::worktree_file::MAX_SAVED_BYTES / (1024 * 1024)
            )),
        )
        .into_response();
    }
    if let Some(answer) = encoding_error_answer(err, path) {
        return answer.into_response();
    }
    if let Some(refused) = find_in_chain::<WorktreeFileRefused>(err) {
        return worktree_file_refused_answer(refused, path, field, doing).into_response();
    }
    if let Some(io_err) = find_in_chain::<std::io::Error>(err) {
        return crate::answer::from_io_at(
            io_err,
            subject,
            doing,
            (!path.is_empty()).then_some(path),
            field,
        )
        .into_response();
    }
    untyped_worktree_failure_response(err, path, doing)
}

#[derive(Deserialize)]
struct WriteOp {
    path: String,
    content: String,
    /// The freshness token `read` handed out; present only with `expected_size`,
    /// since half a token counts as none. Refuses an overwrite of a moved file.
    #[serde(default)]
    expected_modified: Option<String>,
    #[serde(default)]
    expected_size: Option<u64>,
    /// The encoding to write the text in (a WHATWG label); absent means the text's
    /// own UTF-8, and such a save is still refused over a file that is not UTF-8.
    #[serde(default)]
    encoding: Option<String>,
    /// Start the file with the encoding's byte-order mark. Only meaningful with
    /// `encoding`, and refused for an encoding that has none.
    #[serde(default)]
    bom: bool,
    /// The encoding (a WHATWG label) and mark the client read the file in: the same
    /// as `encoding` and `bom` for an ordinary save, different for a conversion.
    #[serde(default)]
    read_encoding: Option<String>,
    #[serde(default)]
    read_bom: bool,
}

/// A save's success body: the file's stamp after the write, so the client can
/// re-baseline and not mistake its own save for somebody else's edit.
#[derive(Serialize)]
struct WriteResult {
    modified: Option<String>,
    size: u64,
    /// The verdict on what was written, judged the way a read would judge it, so the
    /// editor takes a conversion's outcome from the server; absent with no encoding.
    #[serde(flatten)]
    verdict: Option<WriteVerdict>,
}

/// What a save that stated an encoding wrote, as [`WriteResult`] carries it.
#[derive(Serialize)]
struct WriteVerdict {
    /// Why the text cannot be written back unchanged in this encoding, or
    /// `null` when it can.
    unwritable: Option<&'static str>,
    mixed_line_endings: bool,
    eol: &'static str,
}

/// A 409's body. `deleted` is its own field because a null `modified` is legitimate
/// on a filesystem that reports no mtime; a change and a deletion offer different actions.
#[derive(Serialize)]
struct WriteConflictBody {
    modified: Option<String>,
    size: Option<u64>,
    deleted: bool,
}

#[derive(Deserialize)]
struct PathOp {
    path: String,
}

#[derive(Deserialize)]
struct RenameOp {
    from: String,
    to: String,
}

#[derive(Deserialize)]
struct OpenInEditorOp {
    path: String,
    /// Which editor to open, as a dux-core editor config key/alias (e.g. "vscode",
    /// "zed"); absent means the configured/preferred editor.
    #[serde(default)]
    editor: Option<String>,
}

/// Query for the raw-asset proxy: a GET so it can back an `<img src>`, with a
/// worktree-relative `path` and the session resolved from the `:id` segment.
#[derive(Deserialize)]
struct RawQuery {
    path: String,
}

#[derive(Serialize)]
struct FileList {
    files: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    truncated: bool,
}

/// Request for the lazy tree listing: one worktree-relative directory
/// (`""` = the worktree root).
#[derive(Deserialize)]
struct TreeOp {
    #[serde(default)]
    dir: String,
}

/// One directory's children for the lazy file tree, pre-sorted dirs-first.
#[derive(Serialize)]
struct TreeList {
    dir: String,
    entries: Vec<dux_core::git::DirEntryInfo>,
}

#[derive(Serialize)]
struct OpenedEditor {
    /// Human-readable editor label (e.g. "VS Code") for the success toast.
    editor: String,
}

/// Largest request body the editor's save route accepts: six times the read cap,
/// since a byte can decode to a three-byte character and `serde_json` escapes a
/// control character to six; a smaller default would open a file it refuses to save.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "MAX_EDITABLE_BYTES is five megabytes, which a usize holds on every target, and a const cannot call TryFrom"
)]
const MAX_EDIT_WRITE_BYTES: usize =
    6 * dux_core::worktree_file::MAX_EDITABLE_BYTES as usize + 64 * 1024;

/// What an editor request's paths resolve against: the address decides, and each
/// address is an extractor answering a root or a 404. Terminal roots are pinned at
/// spawn, unlike a file drop that follows the shell, so a `cd` cannot move one.
trait EditorRoot: Send + 'static {
    /// The absolute directory every path in the request resolves against.
    fn path(&self) -> &StdPath;

    /// The agent whose changed-files broadcast a mutation here should refresh; a
    /// terminal root answers `None`, having no agent, changes pane or diff mode.
    fn changes_session(&self) -> Option<String>;

    /// The row of the agents list a write under this root belongs to.
    fn row(&self) -> RowChange;

    /// The flat walk backing the "Search files…" box: a worktree walks its own dot
    /// directories (the editor opens `.git/config` through it), a terminal root prunes them.
    fn search_walk(
        root: &StdPath,
        max_files: usize,
    ) -> anyhow::Result<dux_core::git::WorktreeFileList>;
}

/// An agent's worktree, from `/api/v1/sessions/{id}/files/*`.
struct SessionRoot {
    worktree: PathBuf,
    session_id: String,
}

impl EditorRoot for SessionRoot {
    fn path(&self) -> &StdPath {
        &self.worktree
    }
    fn changes_session(&self) -> Option<String> {
        Some(self.session_id.clone())
    }
    fn row(&self) -> RowChange {
        RowChange::Agent(self.session_id.clone())
    }
    fn search_walk(
        root: &StdPath,
        max_files: usize,
    ) -> anyhow::Result<dux_core::git::WorktreeFileList> {
        dux_core::git::worktree_files(root, max_files)
    }
}

impl FromRequestParts<AppState> for SessionRoot {
    type Rejection = RouteRejection;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, RouteRejection> {
        let ApiPath(id) = ApiPath::<String>::from_request_parts(parts, state)
            .await
            .map_err(|_| unknown_session())?;
        if !id_within_bound(&id) {
            return Err(unknown_session().into());
        }
        let worktree = resolve_editor_worktree(state, id.clone()).await?;
        Ok(Self {
            worktree,
            session_id: id,
        })
    }
}

/// A standalone terminal's pinned spawn directory, from
/// `/api/v1/terminals/{tid}/files/*`.
struct StandaloneTerminalRoot(TerminalDir);

/// A project terminal's pinned spawn directory, from
/// `/api/v1/projects/{pid}/terminals/{tid}/files/*`.
struct ProjectTerminalRoot(TerminalDir);

/// A terminal and the directory it was spawned in.
struct TerminalDir {
    terminal_id: String,
    path: PathBuf,
}

/// The shared body of both terminal roots. Only the extractors differ, because
/// only the address differs.
macro_rules! terminal_root {
    ($ty:ident) => {
        impl EditorRoot for $ty {
            fn path(&self) -> &StdPath {
                &self.0.path
            }
            fn changes_session(&self) -> Option<String> {
                None
            }
            fn row(&self) -> RowChange {
                RowChange::Pty(self.0.terminal_id.clone())
            }
            fn search_walk(
                root: &StdPath,
                max_files: usize,
            ) -> anyhow::Result<dux_core::git::WorktreeFileList> {
                dux_core::git::rooted_files(root, max_files)
            }
        }
    };
}

terminal_root!(StandaloneTerminalRoot);
terminal_root!(ProjectTerminalRoot);

impl FromRequestParts<AppState> for StandaloneTerminalRoot {
    type Rejection = RouteRejection;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, RouteRejection> {
        let ApiPath(tid) = ApiPath::<String>::from_request_parts(parts, state)
            .await
            .map_err(|_| unknown_terminal())?;
        resolve_terminal_root(state, TerminalRoute::Standalone, &tid)
            .await
            .map(Self)
    }
}

impl FromRequestParts<AppState> for ProjectTerminalRoot {
    type Rejection = RouteRejection;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, RouteRejection> {
        let ApiPath((pid, tid)) = ApiPath::<(String, String)>::from_request_parts(parts, state)
            .await
            .map_err(|_| unknown_terminal())?;
        if !id_within_bound(&pid) {
            return Err(unknown_terminal().into());
        }
        resolve_terminal_root(state, TerminalRoute::Project(&pid), &tid)
            .await
            .map(Self)
    }
}

/// The one place a terminal id becomes an editor root, for every terminal address: it
/// takes the route namespace, so a project terminal at the un-nested address, or one
/// from another project, is a 404 rather than a way to read a directory it did not name.
async fn resolve_terminal_root(
    state: &AppState,
    route: TerminalRoute<'_>,
    tid: &str,
) -> Result<TerminalDir, RouteRejection> {
    if !id_within_bound(tid) {
        return Err(unknown_terminal().into());
    }
    match state.engine.terminal_root(tid.to_string()).await {
        Ok(Some((owner, path))) if owner.is_at_route(route) => Ok(TerminalDir {
            terminal_id: tid.to_string(),
            path,
        }),
        Ok(_) => Err(unknown_terminal().into()),
        Err(unanswered) => Err(unanswered.into_response().into()),
    }
}

fn unknown_terminal() -> Response {
    crate::answer::unknown(dux_core::answer::Subject::Terminal).into_response()
}

/// Folders dux created for standalone agents, whose `.dux-agent-folder` mark
/// no editor write may touch regardless of which root the editor was opened at.
async fn protected_mark_folders(state: &AppState) -> Result<Vec<PathBuf>, RouteRejection> {
    state
        .engine
        .dux_created_standalone_folders()
        .await
        .map_err(|unanswered| unanswered.into_response().into())
}

/// Typed refusal for an editor write that would touch `.dux-agent-folder` in a
/// folder dux created, downcast into the server's answer scheme.
#[derive(Debug)]
struct EditorMarkerRefusal {
    path: String,
    field: &'static str,
    verb: &'static str,
    error: dux_core::plain_folder::MarkerProtectionError,
}

impl std::fmt::Display for EditorMarkerRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for EditorMarkerRefusal {}

fn check_editor_marker(
    root: &StdPath,
    path: &str,
    created_folders: &[PathBuf],
    field: &'static str,
    verb: &'static str,
    access: dux_core::plain_folder::MarkerAccess,
) -> Result<(), EditorMarkerRefusal> {
    dux_core::plain_folder::check_marker_write_in_folders(root, path, created_folders, access)
        .map_err(|error| EditorMarkerRefusal {
            path: path.to_string(),
            field,
            verb,
            error,
        })
}

fn editor_marker_refusal_response(refusal: &EditorMarkerRefusal) -> Response {
    use crate::answer::Answer;
    use dux_core::answer::{Reason, Subject};
    use dux_core::plain_folder::MarkerProtectionError;
    use dux_core::prose::Prose;
    match &refusal.error {
        MarkerProtectionError::ProtectedMarker => Answer::prose(
            Reason::Refused,
            Prose::new()
                .name(dux_core::agent_folders::MARKER_FILE_NAME)
                .text(format!(
                    " marks this folder as one dux created, so dux will not {} it.",
                    refusal.verb
                )),
        )
        .field(refusal.field)
        .into_response(),
        MarkerProtectionError::Unjudgeable => Answer::prose(
            Reason::Refused,
            Prose::new()
                .name(&refusal.path)
                .text(" is a path dux cannot judge against ")
                .name(dux_core::agent_folders::MARKER_FILE_NAME)
                .text(format!(
                    ", which marks this folder as one dux created, so dux will not {} it.",
                    refusal.verb
                )),
        )
        .field(refusal.field)
        .into_response(),
        MarkerProtectionError::SameFileAsMarker => Answer::prose(
            Reason::Refused,
            Prose::new()
                .name(&refusal.path)
                .text(" is the same file as ")
                .name(dux_core::agent_folders::MARKER_FILE_NAME)
                .text(format!(
                    ", which marks this folder as one dux created, so dux will not {} it.",
                    refusal.verb
                )),
        )
        .field(refusal.field)
        .into_response(),
        MarkerProtectionError::Io(err) => crate::answer::from_io_at(
            err,
            Subject::File,
            "check dux's folder mark for",
            Some(&refusal.path),
            Some(refusal.field),
        )
        .into_response(),
    }
}

/// Tell an agent's changes pane that a file moved underneath it; a terminal root has
/// no changes pane, so a write there emits nothing.
fn refresh_root_changes<R: EditorRoot>(state: &AppState, root: &R, worktree: &StdPath) {
    if let Some(session_id) = root.changes_session() {
        crate::git_routes::refresh_changed_files_now(state, session_id, worktree);
    }
}

/// The editor file routes for one address: the same handlers are registered for each,
/// and the guards live in the extractor, so nothing below knows which namespace it serves.
fn editor_file_routes<R>(prefix: &str) -> Router<AppState>
where
    R: EditorRoot + FromRequestParts<AppState, Rejection = RouteRejection>,
{
    Router::new()
        .route(&format!("{prefix}/list"), post(list_files::<R>))
        .route(&format!("{prefix}/tree"), post(list_tree::<R>))
        .route(&format!("{prefix}/read"), post(read_file::<R>))
        .route(&format!("{prefix}/raw"), get(read_raw::<R>))
        .route(
            &format!("{prefix}/write"),
            // Set explicitly: the framework's 2 MB default would let the editor open a
            // file it cannot save (see [`MAX_EDIT_WRITE_BYTES`]).
            post(write_file::<R>).layer(DefaultBodyLimit::max(MAX_EDIT_WRITE_BYTES)),
        )
        .route(&format!("{prefix}/writable"), post(writable::<R>))
        .route(&format!("{prefix}/info"), post(entry_info::<R>))
        .route(&format!("{prefix}/create-file"), post(create_file::<R>))
        .route(&format!("{prefix}/create-dir"), post(create_dir::<R>))
        .route(&format!("{prefix}/rename"), post(rename_entry::<R>))
        .route(&format!("{prefix}/delete"), post(delete_entry::<R>))
        .route(
            &format!("{prefix}/open-in-editor"),
            post(open_in_editor::<R>),
        )
}

/// Whether a write under this root would be let through for whoever asks: `204`, or
/// the `423` and sentence the write itself would get while another device drives the row.
async fn writable<R: EditorRoot>(
    State(state): State<AppState>,
    root: R,
) -> Result<StatusCode, RouteRejection> {
    state.engine.admit_row_change(root.row()).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The editor file routes. Path-keyed: the id is a path segment, validated by
/// `id_within_bound` and resolved to a root by the address's extractor before any handler.
pub fn routes() -> Router<AppState> {
    let session = "/api/v1/sessions/{id}/files";
    Router::new()
        .merge(editor_file_routes::<SessionRoot>(session))
        // `diff` is registered for the agent address only: a terminal-rooted editor
        // has no diff mode, so the route is absent rather than disabled.
        .route(&format!("{session}/diff"), post(diff_contents))
        .merge(editor_file_routes::<StandaloneTerminalRoot>(
            "/api/v1/terminals/{tid}/files",
        ))
        .merge(editor_file_routes::<ProjectTerminalRoot>(
            "/api/v1/projects/{pid}/terminals/{tid}/files",
        ))
}

/// The flat search walk, bounded by the same permit `list_tree` takes: it is the
/// more expensive of the two, a whole recursive walk against one `read_dir`.
async fn list_files<R: EditorRoot>(State(state): State<AppState>, root: R) -> Response {
    let _permit = match tree_list_permit(&state).await {
        Ok(permit) => permit,
        Err(resp) => return resp.into_response(),
    };
    let worktree = root.path().to_path_buf();
    let folder_for_err = dux_core::home_path::shorten_home(&worktree);
    let max_files = state.live_limits.search_index_max_files();
    match tokio::task::spawn_blocking(move || R::search_walk(&worktree, max_files)).await {
        Ok(Ok(listing)) => Json(FileList {
            files: listing.files,
            truncated: listing.truncated,
        })
        .into_response(),
        Ok(Err(e)) => worktree_file_error_response(
            &e,
            &folder_for_err,
            None,
            Subject::Folder,
            "list the folder",
        ),
        Err(e) => crate::answer::task_failed("list the folder", &e).into_response(),
    }
}

/// A permit from `state.tree_list_semaphore`, so a burst of directory work cannot
/// exhaust the blocking-thread pool; a request past the limit waits rather than gets a
/// 503. `None` means the config value is 0, unlimited. It also bounds `list_files`.
async fn tree_list_permit(
    state: &AppState,
) -> Result<Option<tokio::sync::OwnedSemaphorePermit>, RouteRejection> {
    match &state.tree_list_semaphore {
        Some(sem) => match Arc::clone(sem).acquire_owned().await {
            Ok(permit) => Ok(Some(permit)),
            Err(_) => Err(Answer::new(
                Reason::Failed,
                "dux could not list the folder because its file-listing limit closed \
                 unexpectedly. Restart dux and try again.",
            )
            .into_response()
            .into()),
        },
        None => Ok(None),
    }
}

fn non_utf8_refusal(path: &str, field: &'static str, verb: &str) -> Response {
    Answer::prose(
        Reason::Refused,
        Prose::new().name(path).text(format!(
            " cannot be {verb} because its name is not valid UTF-8."
        )),
    )
    .field(field)
    .into_response()
}

/// Lazy tree listing: one directory per request, no recursion, no cap; the blocking
/// `read_dir` runs off the async reactor, bounded by [`tree_list_permit`].
async fn list_tree<R: EditorRoot>(
    State(state): State<AppState>,
    root: R,
    DuxJson(op): DuxJson<TreeOp>,
) -> Response {
    let worktree = root.path().to_path_buf();
    let root_for_err = dux_core::home_path::shorten_home(&worktree);
    let _permit = match tree_list_permit(&state).await {
        Ok(permit) => permit,
        Err(resp) => return resp.into_response(),
    };
    let dir = op.dir;
    let dir_echo = dir.clone();
    match tokio::task::spawn_blocking(move || {
        dux_core::git::list_dir(&worktree, &dir).map_err(|e| {
            let non_utf8 =
                !dir.is_empty() && dux_core::plain_folder::path_has_non_utf8_match(&worktree, &dir);
            (e, non_utf8)
        })
    })
    .await
    {
        Ok(Ok(entries)) => Json(TreeList {
            dir: dir_echo,
            entries,
        })
        .into_response(),
        Ok(Err((_, true))) => non_utf8_refusal(&dir_echo, "dir", "opened"),
        Ok(Err((e, false))) => {
            let path_for_err = if dir_echo.is_empty() {
                root_for_err.as_str()
            } else {
                dir_echo.as_str()
            };
            worktree_file_error_response(
                &e,
                path_for_err,
                Some("dir"),
                Subject::Folder,
                "list the folder",
            )
        }
        Err(e) => crate::answer::task_failed("list the folder", &e).into_response(),
    }
}

async fn read_file<R: EditorRoot>(root: R, DuxJson(op): DuxJson<ReadOp>) -> Response {
    let worktree = root.path().to_path_buf();
    let path = op.path;
    let path_for_err = path.clone();
    let requested = match requested_encoding(op.encoding.as_deref(), "encoding") {
        Ok(requested) => requested,
        Err(resp) => return resp.into_response(),
    };
    match tokio::task::spawn_blocking(move || {
        dux_core::worktree_file::read_file_as(&worktree, &path, requested).map_err(|e| {
            let non_utf8 = dux_core::plain_folder::path_has_non_utf8_match(&worktree, &path);
            (e, non_utf8)
        })
    })
    .await
    {
        Ok(Ok(file)) => Json(file).into_response(),
        Ok(Err((_, true))) => non_utf8_refusal(&path_for_err, "path", "opened"),
        Ok(Err((e, false))) => worktree_file_error_response(
            &e,
            &path_for_err,
            Some("path"),
            Subject::File,
            "read the file",
        ),
        Err(e) => crate::answer::task_failed("read the file", &e).into_response(),
    }
}

/// Resolve the directory `diff_contents` works in, answering by the shared scheme.
async fn resolve_diff_directory(
    state: &AppState,
    session_id: String,
) -> Result<crate::git_routes::ChangesDirectory, RouteRejection> {
    crate::git_routes::resolve_changes_directory(state, session_id).await
}

/// What the diff endpoint answers with: the two sides, or the head of git's own patch
/// for a file past the size ceiling. Untagged, so a client reads which key is present.
#[derive(serde::Serialize)]
#[serde(untagged)]
enum DiffAnswer {
    Contents(dux_core::diff::DiffContents),
    Head {
        path: String,
        head: dux_core::diff::DiffHead,
    },
}

/// Return the two raw sides (HEAD vs working copy) of a changed file for the editor's
/// Monaco diff; a file past the size ceiling answers with the diff head instead.
async fn diff_contents(
    State(state): State<AppState>,
    crate::rest_common::DuxPath(id): crate::rest_common::DuxPath<String>,
    DuxJson(op): DuxJson<ReadOp>,
) -> Response {
    if !id_within_bound(&id) {
        return unknown_session();
    }
    let (worktree, check) = match resolve_diff_directory(&state, id).await {
        Ok(crate::git_routes::ChangesDirectory::Git(w, check)) => (w, check),
        Ok(crate::git_routes::ChangesDirectory::PlainFolder(folder)) => {
            let path = op.path;
            let requested = match requested_encoding(op.encoding.as_deref(), "encoding") {
                Ok(requested) => requested,
                Err(resp) => return resp.into_response(),
            };
            let path_for_read = path.clone();
            return match tokio::task::spawn_blocking(move || {
                dux_core::diff::plain_file_diff_contents_as(&folder, &path_for_read, requested)
                    .map(DiffAnswer::Contents)
            })
            .await
            {
                Ok(Ok(answer)) => Json(answer).into_response(),
                Ok(Err(err)) => plain_file_diff_error_response(&path, err),
                Err(e) => crate::answer::task_failed("read the file", &e).into_response(),
            };
        }
        Err(r) => return r.into_response(),
    };
    let path = op.path;
    let path_for_err = path.clone();
    let requested = match requested_encoding(op.encoding.as_deref(), "encoding") {
        Ok(requested) => requested,
        Err(resp) => return resp.into_response(),
    };
    let read = tokio::task::spawn_blocking(move || {
        check.confirm("diff the file")?;
        Ok(
            match dux_core::diff::file_diff_contents_as(&worktree, &path, requested) {
                Ok(contents) => Ok(DiffAnswer::Contents(contents)),
                // Past the size ceiling, answer with the head of git's own patch rather
                // than an error: the reader wanted the change and there is one to show.
                Err(e) if e.downcast_ref::<dux_core::diff::DiffTooLarge>().is_some() => {
                    match dux_core::diff::diff_head_via_git_as(&worktree, &path, requested) {
                        Ok(head) => Ok(DiffAnswer::Head {
                            path: path.clone(),
                            head,
                        }),
                        // The person asked for an encoding the patch is not valid in:
                        // that is the whole answer, and the size story would bury it.
                        Err(fallback)
                            if fallback
                                .downcast_ref::<dux_core::diff::PatchNotInEncoding>()
                                .is_some() =>
                        {
                            Err(fallback)
                        }
                        Err(fallback) => Err(fallback
                            .context(format!("{e}; the git fallback could not answer either"))),
                    }
                }
                Err(e) => Err(e),
            },
        )
    })
    .await;
    match read {
        Ok(Err(refused)) => {
            let refused: dux_core::engine::FolderRefused = refused;
            crate::answer::Answer::prose(dux_core::answer::Reason::Refused, refused.into_prose())
                .into_response()
        }
        Ok(Ok(Ok(answer))) => Json(answer).into_response(),
        Ok(Ok(Err(e))) => worktree_file_error_response(
            &e,
            &path_for_err,
            Some("path"),
            Subject::File,
            "diff the file",
        ),
        Err(e) => crate::answer::task_failed("diff the file", &e).into_response(),
    }
}

fn plain_file_diff_error_response(path: &str, err: dux_core::diff::PlainFileDiffError) -> Response {
    use crate::answer::Answer;
    use dux_core::answer::{Reason, Subject};
    use dux_core::diff::PlainFileDiffError;
    use dux_core::prose::Prose;
    match err {
        PlainFileDiffError::InvalidPath => Answer::prose(
            Reason::Invalid,
            Prose::new()
                .name(path)
                .text(" is not a valid path inside this agent's folder."),
        )
        .field("path")
        .into_response(),
        PlainFileDiffError::ProtectedMarker => Answer::prose(
            Reason::Refused,
            Prose::new()
                .name(dux_core::agent_folders::MARKER_FILE_NAME)
                .text(
                    " marks this folder as one dux created, so dux does not open it from the \
                     Changes pane.",
                ),
        )
        .field("path")
        .into_response(),
        PlainFileDiffError::Symlink => Answer::prose(
            Reason::Refused,
            Prose::new()
                .name(path)
                .text(" is a symbolic link; dux does not follow links in this list."),
        )
        .field("path")
        .into_response(),
        PlainFileDiffError::SymlinkTraversal => Answer::prose(
            Reason::Refused,
            Prose::new()
                .name(path)
                .text(" goes through a symbolic link; dux does not follow links in this list."),
        )
        .field("path")
        .into_response(),
        PlainFileDiffError::EscapesFolder => Answer::prose(
            Reason::Invalid,
            Prose::new()
                .name(path)
                .text(" leaves this agent's folder, so dux did not open it."),
        )
        .field("path")
        .into_response(),
        PlainFileDiffError::NotFound => Answer::prose(
            Reason::Unknown,
            Prose::new()
                .name(path)
                .text(" is not in this folder anymore; it may have been removed."),
        )
        .subject(Subject::File)
        .into_response(),
        PlainFileDiffError::NonUtf8Name => Answer::prose(
            Reason::Refused,
            Prose::new()
                .name(path)
                .text(" cannot be opened because its name is not valid UTF-8."),
        )
        .field("path")
        .into_response(),
        PlainFileDiffError::IsADirectory => Answer::prose(
            Reason::Refused,
            Prose::new()
                .name(format!("{path}/"))
                .text(" is a folder, not a file."),
        )
        .field("path")
        .into_response(),
        PlainFileDiffError::NotARegularFile => Answer::prose(
            Reason::Refused,
            Prose::new()
                .name(path)
                .text(" is not a regular file, so dux cannot open it."),
        )
        .field("path")
        .into_response(),
        PlainFileDiffError::TooLarge { bytes, limit } => Answer::prose(
            Reason::TooLarge,
            Prose::new().name(path).text(format!(
                " is too large to display ({bytes} bytes; limit {limit} bytes)."
            )),
        )
        .into_response(),
        PlainFileDiffError::Io(err) => crate::answer::from_io_at(
            &err,
            Subject::File,
            "read the file",
            Some(path),
            Some("path"),
        )
        .into_response(),
    }
}

/// What the raw route answers with: a whole file read into memory (an image, under
/// [`MAX_RAW_BYTES`]), or a video or audio file opened to be sent a range at a time.
enum RawFile {
    Whole {
        mime: &'static str,
        bytes: Vec<u8>,
    },
    Media {
        file: std::fs::File,
        meta: std::fs::Metadata,
        media_type: &'static str,
    },
}

enum RawReadError {
    Outside,
    GitInternal,
    TooLarge { size: u64 },
    Other(anyhow::Error),
}

fn raw_read_error_response(err: &RawReadError, path: &str) -> Response {
    match err {
        RawReadError::Outside => Answer::prose(
            Reason::Invalid,
            Prose::new()
                .name(path)
                .text(" leaves this folder, so dux will not serve it."),
        )
        .field("path")
        .into_response(),
        RawReadError::GitInternal => Answer::prose(
            Reason::Invalid,
            Prose::new()
                .name(path)
                .text(" is inside the ")
                .name(".git")
                .text(" directory, which dux will not serve as a raw asset."),
        )
        .field("path")
        .into_response(),
        RawReadError::TooLarge { size } => Answer::prose(
            Reason::TooLarge,
            Prose::new().name(path).text(format!(
                " is too large to serve raw ({size} bytes; limit {} MB).",
                MAX_RAW_BYTES / (1024 * 1024)
            )),
        )
        .into_response(),
        RawReadError::Other(e) => {
            worktree_file_error_response(e, path, Some("path"), Subject::File, "read the file")
        }
    }
}

/// Serve a file's raw bytes for the markdown preview's relative-image proxy, the
/// editor's picture and its player, bounded by the tree-list permit; containment is
/// checked twice so nothing outside the root is served, and the Content-Type is
/// guessed from the extension. A video or audio file answers the `Range` header.
async fn read_raw<R: EditorRoot>(
    State(state): State<AppState>,
    root: R,
    headers: axum::http::HeaderMap,
    DuxQuery(q): DuxQuery<RawQuery>,
) -> Response {
    let worktree = root.path().to_path_buf();
    let path = q.path;
    let path_for_err = path.clone();
    let permit = match tree_list_permit(&state).await {
        Ok(permit) => permit,
        Err(resp) => return resp.into_response(),
    };
    let result = tokio::task::spawn_blocking(move || -> Result<RawFile, (RawReadError, bool)> {
        let work = || -> Result<RawFile, RawReadError> {
            // Use the read-permissive resolver so symlinked images reach this proxy, but
            // refuse .git/ internals: they hold no renderable assets and exposing them is risk.
            let (abs, is_git, is_outside) =
                dux_core::worktree_file::resolve_worktree_path_for_read(&worktree, &path)
                    .map_err(RawReadError::Other)?;

            // Stage 1: reject straight away a path the resolver found escaping the worktree
            // through a symlink; the image proxy serves nothing outside the worktree.
            if is_outside {
                return Err(RawReadError::Outside);
            }

            // Also refuse .git/ internals: they are not renderable image assets.
            if is_git {
                return Err(RawReadError::GitInternal);
            }

            let meta = std::fs::symlink_metadata(&abs)
                .map_err(|e| RawReadError::Other(anyhow::Error::new(e)))?;
            // Resolve symlinks to get the real target for the size check and read.
            let real = if meta.file_type().is_symlink() {
                std::fs::canonicalize(&abs)
                    .map_err(|e| RawReadError::Other(anyhow::Error::new(e)))?
            } else {
                abs.clone()
            };

            // Stage 2: re-check containment after following a leaf symlink, in case the
            // link was swapped between the resolver call and the canonicalize above.
            if meta.file_type().is_symlink() {
                let wt_real = std::fs::canonicalize(&worktree)
                    .map_err(|e| RawReadError::Other(anyhow::Error::new(e)))?;
                if !real.starts_with(&wt_real) {
                    return Err(RawReadError::Outside);
                }
            }

            // A video or song is opened, not read: the browser asks for it a
            // range at a time, so its size is no limit.
            if let Some(media_type) = crate::media_files::media_type_for_path(&path) {
                let file =
                    dux_core::worktree_file::open_nofollow(&real).map_err(RawReadError::Other)?;
                let meta = file
                    .metadata()
                    .map_err(|e| RawReadError::Other(anyhow::Error::new(e)))?;
                return Ok(RawFile::Media {
                    file,
                    meta,
                    media_type,
                });
            }

            let real_meta =
                std::fs::metadata(&real).map_err(|e| RawReadError::Other(anyhow::Error::new(e)))?;
            if real_meta.len() > MAX_RAW_BYTES {
                return Err(RawReadError::TooLarge {
                    size: real_meta.len(),
                });
            }
            // read_nofollow (O_NOFOLLOW) closes the TOCTOU window between canonicalize()
            // above and the read: a swap to a symlink fails the open instead of following it.
            let bytes =
                dux_core::worktree_file::read_nofollow(&real).map_err(RawReadError::Other)?;
            Ok(RawFile::Whole {
                mime: mime_for_path(&path),
                bytes,
            })
        };
        work().map_err(|e| {
            let non_utf8 = dux_core::plain_folder::path_has_non_utf8_match(&worktree, &path);
            (e, non_utf8)
        })
    })
    .await;
    // Held only while the file is checked and opened: a media body streams for as
    // long as the person plays it.
    drop(permit);
    match result {
        Ok(Ok(RawFile::Media {
            file,
            meta,
            media_type,
        })) => crate::media_files::media_response(
            file,
            &meta,
            media_type,
            headers
                .get(header::RANGE)
                .and_then(|value| value.to_str().ok()),
            headers
                .get(header::IF_RANGE)
                .and_then(|value| value.to_str().ok()),
        ),
        Ok(Ok(RawFile::Whole { mime, bytes })) => (
            [
                (header::CONTENT_TYPE, mime),
                // Working-copy content can change between views, so this response is not
                // cached.
                (header::CACHE_CONTROL, "no-cache"),
                // An `<img src>` runs no scripts, but a direct navigation renders an SVG
                // in dux's origin, which can carry `<script>`; these headers leave
                // subresource rendering alone, so markdown images still display.
                (header::CONTENT_SECURITY_POLICY, "sandbox"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CONTENT_DISPOSITION, "attachment"),
            ],
            bytes,
        )
            .into_response(),
        Ok(Err((_, true))) => non_utf8_refusal(&path_for_err, "path", "opened"),
        Ok(Err((err, false))) => raw_read_error_response(&err, &path_for_err),
        Err(e) => crate::answer::task_failed("read the file", &e).into_response(),
    }
}

/// Best-effort Content-Type from a path's extension, enough for the image types
/// markdown references; anything else falls back to a generic binary type.
fn mime_for_path(path: &str) -> &'static str {
    let ext = path
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(_, ext)| ext.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/x-icon",
        _ => "application/octet-stream",
    }
}

/// The answer to a save the write itself refused: a freshness conflict, a file too
/// large, text the chosen encoding cannot hold, or a path or disk problem.
fn write_refusal(e: &anyhow::Error, path: &str) -> Response {
    if let Some(conflict) = find_in_chain::<dux_core::worktree_file::WriteConflict>(e) {
        let prose = if conflict.deleted {
            Prose::new().name(path).text(
                " was deleted on disk after you opened it; nothing was written. Close it or keep \
                 your copy.",
            )
        } else {
            Prose::new().name(path).text(
                " changed on disk after you opened it; nothing was written. Reload it or \
                 overwrite it.",
            )
        };
        return Answer::prose(Reason::Changed, prose)
            .subject(Subject::File)
            .data(
                "conflict",
                WriteConflictBody {
                    modified: conflict.current.as_ref().and_then(|s| s.modified.clone()),
                    size: conflict.current.as_ref().map(|s| s.size),
                    deleted: conflict.deleted,
                },
            )
            .into_response();
    }
    if let Some(refused) = find_in_chain::<dux_core::text_encoding::Unmappable>(e) {
        return Answer::prose(
            Reason::Unmappable,
            Prose::new()
                .name(path)
                .text(" holds ")
                .name(refused.character.to_string())
                .text(format!(
                    " at line {}, column {}, which ",
                    refused.line, refused.column
                ))
                .name(refused.encoding.name())
                .text(
                    " cannot encode; nothing was written. Remove or replace that character, or \
                     save in another encoding.",
                ),
        )
        .data("character", refused.character.to_string())
        .data("line", refused.line)
        .data("column", refused.column)
        .data("encoding", refused.encoding.name())
        .into_response();
    }
    worktree_file_error_response(e, path, Some("path"), Subject::File, "save the file")
}

fn run_write_file_blocking(
    wt: &StdPath,
    path: &str,
    content: &str,
    encoding: Option<dux_core::worktree_file::SaveEncoding>,
    expected: Option<&dux_core::worktree_file::FileStamp>,
    created_folders: &[PathBuf],
) -> Result<
    (
        dux_core::worktree_file::FileStamp,
        Option<dux_core::text_encoding::SavedVerdict>,
    ),
    Option<anyhow::Error>,
> {
    if dux_core::plain_folder::path_has_non_utf8_match(wt, path) {
        return Err(None);
    }
    check_editor_marker(
        wt,
        path,
        created_folders,
        "path",
        "overwrite",
        dux_core::plain_folder::MarkerAccess::OverwriteContent,
    )
    .map_err(|err| Some(anyhow::Error::new(err)))?;
    dux_core::worktree_file::write_file_encoded(wt, path, content, encoding, expected)
        .map(|stamp| {
            (
                stamp,
                encoding.map(|save| {
                    dux_core::text_encoding::saved_verdict(
                        content,
                        save.encoding,
                        if save.bom {
                            dux_core::text_encoding::ByteOrderMark::Written
                        } else {
                            dux_core::text_encoding::ByteOrderMark::Omitted
                        },
                    )
                }),
            )
        })
        .map_err(Some)
}

/// The root extractor runs before the body is read, so a bad address answers 404 before
/// any body diagnostic, oversize included; pinned by `a_bad_id_beats_the_body_diagnostic`.
async fn write_file<R: EditorRoot>(
    State(state): State<AppState>,
    root: R,
    op: Result<Json<WriteOp>, JsonRejection>,
) -> Response {
    // Taken as a Result so the oversize case can say what happened; the framework's
    // own rejection is a bare "length limit exceeded" with no number or hint.
    let Json(op) = match op {
        Ok(op) => op,
        Err(rejection) => return write_rejection(&rejection),
    };
    let worktree = root.path().to_path_buf();
    let wt = worktree.clone();
    let path = op.path;
    let path_for_err = path.clone();
    let content = op.content;
    let expected = op
        .expected_size
        .zip(op.expected_modified)
        .map(|(size, modified)| dux_core::worktree_file::FileStamp {
            modified: Some(modified),
            size,
        });
    let read_as = match requested_encoding(op.read_encoding.as_deref(), "read_encoding") {
        Ok(read) => read.map(|read| (read, op.read_bom)),
        Err(resp) => return resp.into_response(),
    };
    let encoding = match requested_encoding(op.encoding.as_deref(), "encoding") {
        Ok(encoding) => encoding.map(|encoding| dux_core::worktree_file::SaveEncoding {
            encoding,
            bom: op.bom,
            read_as,
        }),
        Err(resp) => return resp.into_response(),
    };
    let created_folders = match protected_mark_folders(&state).await {
        Ok(folders) => folders,
        Err(r) => return r.into_response(),
    };
    let hold = match crate::rest_common::hold_targets_answered(
        &state,
        &root.row(),
        root.path(),
        &[&path],
        dux_core::worktree_ops::WorktreeOpKind::EditorWrite,
        "save the file",
    )
    .await
    {
        Ok(hold) => hold,
        Err(r) => return r.into_response(),
    };
    let stamp = match tokio::task::spawn_blocking(move || {
        let _hold = hold;
        run_write_file_blocking(
            &wt,
            &path,
            &content,
            encoding,
            expected.as_ref(),
            &created_folders,
        )
    })
    .await
    {
        Ok(Ok(written)) => written,
        Ok(Err(None)) => return non_utf8_refusal(&path_for_err, "path", "saved"),
        Ok(Err(Some(e))) => return write_refusal(&e, &path_for_err),
        Err(e) => {
            return crate::answer::task_failed("save the file", &e).into_response();
        }
    };
    refresh_root_changes(&state, &root, &worktree);
    let (stamp, verdict) = stamp;
    Json(WriteResult {
        modified: stamp.modified,
        size: stamp.size,
        verdict: verdict.map(|v| WriteVerdict {
            unwritable: v
                .unwritable
                .map(dux_core::text_encoding::Unwritable::as_str),
            mixed_line_endings: v.line_endings.mixed,
            eol: v.line_endings.saves_as.label(),
        }),
    })
    .into_response()
}

/// Turn a save-route body rejection into a response by the shared scheme: the size case
/// names the cap in MB and says the file can still be edited outside dux.
fn write_rejection(rejection: &JsonRejection) -> Response {
    // Only the length limit is the too-large case; a body that failed to buffer
    // is answered like any other unreadable request.
    if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
        let limit_mb = MAX_EDIT_WRITE_BYTES / (1024 * 1024);
        return Answer::new(
            Reason::TooLarge,
            format!(
                "This file is too large for the editor to save: the request body \
                 is over the {limit_mb} MB limit. Edit it outside dux instead."
            ),
        )
        .into_response();
    }
    crate::rest_common::unreadable_body(rejection).into_response()
}

/// Describe one entry for the editor's read-only file-info panel: path, kind, size,
/// modified time, permissions, and what git says. It is side-effect free, so unlike the
/// mutating routes it does not touch the changed-files cache.
async fn entry_info<R: EditorRoot>(root: R, DuxJson(op): DuxJson<PathOp>) -> Response {
    let worktree = root.path().to_path_buf();
    let path = op.path;
    let path_for_err = path.clone();
    match tokio::task::spawn_blocking(move || {
        dux_core::worktree_file::entry_info(&worktree, &path).map_err(|e| {
            let non_utf8 = dux_core::plain_folder::path_has_non_utf8_match(&worktree, &path);
            (e, non_utf8)
        })
    })
    .await
    {
        Ok(Ok(info)) => Json(info).into_response(),
        Ok(Err((_, true))) => non_utf8_refusal(&path_for_err, "path", "inspected"),
        Ok(Err((e, false))) => worktree_file_error_response(
            &e,
            &path_for_err,
            Some("path"),
            Subject::File,
            "inspect the entry",
        ),
        Err(e) => crate::answer::task_failed("inspect the entry", &e).into_response(),
    }
}

/// The kind of entry a create makes: what dux calls it, what it blames when the
/// entry is there already, and the core call that makes one.
struct NewEntry {
    subject: Subject,
    doing: &'static str,
    make: fn(&StdPath, &str) -> anyhow::Result<()>,
}

const NEW_FILE: NewEntry = NewEntry {
    subject: Subject::File,
    doing: "create the file",
    make: dux_core::worktree_file::create_file,
};

const NEW_FOLDER: NewEntry = NewEntry {
    subject: Subject::Folder,
    doing: "create the folder",
    make: dux_core::worktree_file::create_dir,
};

/// Create the empty entry at `op.path`: refuses an existing entry or a missing
/// parent, same as `write_file`'s create arm, and refuses the `.dux-agent-folder`
/// marker in a folder dux created.
async fn create_entry<R: EditorRoot>(
    state: AppState,
    root: R,
    op: PathOp,
    new: NewEntry,
) -> Response {
    let worktree = root.path().to_path_buf();
    let wt = worktree.clone();
    let path = op.path;
    let path_for_err = path.clone();
    let created_folders = match protected_mark_folders(&state).await {
        Ok(folders) => folders,
        Err(r) => return r.into_response(),
    };
    let hold = match crate::rest_common::hold_targets_answered(
        &state,
        &root.row(),
        root.path(),
        &[&path],
        dux_core::worktree_ops::WorktreeOpKind::EditorWrite,
        new.doing,
    )
    .await
    {
        Ok(hold) => hold,
        Err(r) => return r.into_response(),
    };
    match tokio::task::spawn_blocking(move || {
        let _hold = hold;
        check_editor_marker(
            &wt,
            &path,
            &created_folders,
            "path",
            "replace",
            dux_core::plain_folder::MarkerAccess::EntryOnly,
        )
        .map_err(anyhow::Error::new)?;
        (new.make)(&wt, &path)
    })
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            return worktree_file_error_response(
                &e,
                &path_for_err,
                Some("path"),
                new.subject,
                new.doing,
            );
        }
        Err(e) => {
            return crate::answer::task_failed(new.doing, &e).into_response();
        }
    }
    refresh_root_changes(&state, &root, &worktree);
    StatusCode::OK.into_response()
}

/// Create a new empty file at `op.path`. See `dux_core::worktree_file::create_file`.
async fn create_file<R: EditorRoot>(
    State(state): State<AppState>,
    root: R,
    DuxJson(op): DuxJson<PathOp>,
) -> Response {
    create_entry(state, root, op, NEW_FILE).await
}

/// Create a new directory at `op.path`, creating missing intermediate
/// components. See `dux_core::worktree_file::create_dir`.
async fn create_dir<R: EditorRoot>(
    State(state): State<AppState>,
    root: R,
    DuxJson(op): DuxJson<PathOp>,
) -> Response {
    create_entry(state, root, op, NEW_FOLDER).await
}

/// Rename/move `op.from` to `op.to` (file or directory). See
/// `dux_core::worktree_file::rename_entry`.
async fn rename_entry<R: EditorRoot>(
    State(state): State<AppState>,
    root: R,
    DuxJson(op): DuxJson<RenameOp>,
) -> Response {
    let worktree = root.path().to_path_buf();
    let wt = worktree.clone();
    let from = op.from;
    let to = op.to;
    let wt_check = worktree.clone();
    let from_check = from.clone();
    let to_check = to.clone();
    let name_check = tokio::task::spawn_blocking(move || {
        if dux_core::plain_folder::path_has_non_utf8_match(&wt_check, &from_check) {
            Some((from_check, "from"))
        } else if dux_core::plain_folder::path_has_non_utf8_match(&wt_check, &to_check) {
            Some((to_check, "to"))
        } else {
            None
        }
    })
    .await;
    match name_check {
        Ok(Some((bad, field))) => return non_utf8_refusal(&bad, field, "renamed"),
        Ok(None) => {}
        Err(e) => return crate::answer::task_failed("check the file name", &e).into_response(),
    }
    let created_folders = match protected_mark_folders(&state).await {
        Ok(folders) => folders,
        Err(r) => return r.into_response(),
    };
    let from_target = from.clone();
    let to_target = to.clone();
    let outcome = destructive_editor_op(
        &state,
        &root.row(),
        root.path(),
        &from_target,
        Some(&to_target),
        dux_core::folder_wait::Doing::Moving,
        move |clear| {
            check_editor_marker(
                &wt,
                &from,
                &created_folders,
                "from",
                "rename or move",
                dux_core::plain_folder::MarkerAccess::EntryOnly,
            )
            .map_err(anyhow::Error::new)?;
            check_editor_marker(
                &wt,
                &to,
                &created_folders,
                "to",
                "replace",
                dux_core::plain_folder::MarkerAccess::EntryOnly,
            )
            .map_err(anyhow::Error::new)?;
            dux_core::worktree_file::rename_entry(&wt, &from, &to, clear)
        },
    )
    .await;
    if let Err(rejection) = outcome {
        return rejection.into_response();
    }
    refresh_root_changes(&state, &root, &worktree);
    StatusCode::OK.into_response()
}

/// Delete `op.path` (file or, recursively, a directory). Permanent: no trash on
/// the server. See `dux_core::worktree_file::delete_entry`.
async fn delete_entry<R: EditorRoot>(
    State(state): State<AppState>,
    root: R,
    DuxJson(op): DuxJson<PathOp>,
) -> Response {
    let worktree = root.path().to_path_buf();
    let wt = worktree.clone();
    let path = op.path;
    let wt_check = worktree.clone();
    let path_check = path.clone();
    let name_check = tokio::task::spawn_blocking(move || {
        dux_core::plain_folder::path_has_non_utf8_match(&wt_check, &path_check)
    })
    .await;
    match name_check {
        Ok(true) => return non_utf8_refusal(&path, "path", "deleted"),
        Ok(false) => {}
        Err(e) => return crate::answer::task_failed("check the file name", &e).into_response(),
    }
    let created_folders = match protected_mark_folders(&state).await {
        Ok(folders) => folders,
        Err(r) => return r.into_response(),
    };
    let target = path.clone();
    let outcome = destructive_editor_op(
        &state,
        &root.row(),
        root.path(),
        &target,
        None,
        dux_core::folder_wait::Doing::Deleting,
        move |clear| {
            check_editor_marker(
                &wt,
                &path,
                &created_folders,
                "path",
                "delete",
                dux_core::plain_folder::MarkerAccess::EntryOnly,
            )
            .map_err(anyhow::Error::new)?;
            dux_core::worktree_file::delete_entry(&wt, &path, clear)
        },
    )
    .await;
    if let Err(rejection) = outcome {
        return rejection.into_response();
    }
    refresh_root_changes(&state, &root, &worktree);
    StatusCode::OK.into_response()
}

/// The verb a refusal of the editor's `doing` says dux did not do.
fn editor_verb(doing: dux_core::folder_wait::Doing) -> &'static str {
    match doing {
        dux_core::folder_wait::Doing::Moving => "move",
        dux_core::folder_wait::Doing::Deleting => "delete",
        dux_core::folder_wait::Doing::Discarding => "discard",
    }
}

/// The editor op `op` on a worker, behind `check` and the claims of `guard`: its
/// result and the refusal that stopped it, or the sentence that its folder
/// stopped answering meanwhile.
fn cleared_editor_op(
    check: Option<dux_core::engine::DestructiveCheck>,
    guard: crate::rest_common::DestructiveGuard,
    doing: dux_core::folder_wait::Doing,
    op: impl for<'c> FnOnce(
        &mut dyn FnMut()
            -> Result<dux_core::destructive::Cleared<'c>, dux_core::destructive::Refused>,
    ) -> anyhow::Result<()>
    + Send
    + 'static,
) -> Result<(anyhow::Result<()>, Option<Prose>), Prose> {
    let guarded = check.clone();
    let what = editor_verb(doing);
    let work = move || {
        let claims: Vec<&dux_core::worktree_ops::DestructiveClaim> = guard.claims.iter().collect();
        let mut refused_prose: Option<Prose> = None;
        let mut clear = || match &check {
            Some(check) => match check.clear_prose(&claims, what) {
                Ok(cleared) => Ok(cleared),
                Err(prose) => {
                    let plain = prose.plain();
                    refused_prose = Some(prose);
                    Err(dux_core::destructive::Refused(plain))
                }
            },
            None => Err(dux_core::destructive::Refused(
                "dux did not touch it: nothing was checked.".to_string(),
            )),
        };
        op(&mut clear).map_err(|error| EditFailed {
            error,
            refused: refused_prose,
        })
    };
    let bounded = match guarded {
        Some(guarded) => guarded.unless_silent(doing, None, work),
        None => Ok(work()),
    };
    bounded.map(|ended| match ended {
        Ok(()) => (Ok(()), None),
        Err(failed) => (Err(failed.error), failed.refused),
    })
}

/// An editor delete or move that failed, with the refusal that stopped it when one did.
struct EditFailed {
    error: anyhow::Error,
    refused: Option<Prose>,
}

impl std::fmt::Display for EditFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.error, f)
    }
}

/// Run an editor delete or move of `source` (and optional `destination`) behind the
/// one gate every destructive file operation passes: removing a folder takes everything
/// under it, while removing or moving a link is judged at the link's own path.
async fn destructive_editor_op(
    state: &AppState,
    row: &RowChange,
    root: &std::path::Path,
    source: &str,
    destination: Option<&str>,
    doing: dux_core::folder_wait::Doing,
    op: impl for<'c> FnOnce(
        &mut dyn FnMut()
            -> Result<dux_core::destructive::Cleared<'c>, dux_core::destructive::Refused>,
    ) -> anyhow::Result<()>
    + Send
    + 'static,
) -> Result<(), RouteRejection> {
    let folders = state.engine.admit_write(row.clone()).await?;
    let source_path = root.join(source);
    let dest_path = destination.map(|target| root.join(target));
    crate::rest_common::refuse_destructive_landing_answered(
        folders,
        source_path.clone(),
        dest_path.clone(),
    )
    .await?;
    let mut targets: Vec<&str> = vec![source];
    let mut target_paths = vec![source_path];
    if let (Some(dest), Some(dest_path)) = (destination, dest_path) {
        targets.push(dest);
        target_paths.push(dest_path);
    }
    let entry = format!("{} the entry", editor_verb(doing));
    let guard = crate::rest_common::guard_destructive_targets_answered(
        state,
        root.to_path_buf(),
        target_paths,
        dux_core::worktree_ops::WorktreeOpKind::EditorWrite,
        "an editor delete or move",
        &entry,
    )
    .await?;
    let mut check: Option<dux_core::engine::DestructiveCheck> = None;
    for target in &targets {
        let one = state
            .engine
            .destructive_check(root.join(target))
            .await
            .map_err(|unanswered| RouteRejection::from(unanswered.into_response()))?;
        check = Some(match check {
            Some(check) => check.and(one),
            None => one,
        });
    }
    let outcome =
        tokio::task::spawn_blocking(move || cleared_editor_op(check, guard, doing, op)).await;
    let outcome = match outcome {
        Ok(Err(silent)) => {
            return Err(Answer::prose(Reason::NoAnswer, silent)
                .into_response()
                .into());
        }
        Ok(Ok(ended)) => Ok(ended),
        Err(e) => Err(e),
    };
    match outcome {
        Ok((Ok(()), _)) => Ok(()),
        Ok((Err(e), refused_prose)) => {
            if let Some(refusal) = find_in_chain::<EditorMarkerRefusal>(&e) {
                return Err(editor_marker_refusal_response(refusal).into());
            }
            if let Some(refused) = find_in_chain::<dux_core::destructive::Refused>(&e) {
                let answer = match refused_prose {
                    Some(prose) => Answer::prose(Reason::InTheWay, prose),
                    None => Answer::new(Reason::InTheWay, refused.to_string()),
                };
                return Err(answer.into_response().into());
            }
            let (err_path, field) = match destination {
                Some(dest) => {
                    if find_in_chain::<dux_core::worktree_file::RenamePathError>(&e)
                        .is_some_and(|p| p.is_destination)
                        || find_in_chain::<dux_core::worktree_file::EntryExists>(&e).is_some()
                        || find_in_chain::<dux_core::worktree_file::WorktreePathError>(&e)
                            .and_then(dux_core::worktree_file::WorktreePathError::path)
                            == Some(dest)
                        || find_in_chain::<dux_core::worktree_file::ParentMissing>(&e)
                            .is_some_and(|p| p.path == dest)
                    {
                        (dest, "to")
                    } else {
                        (source, "from")
                    }
                }
                None => (source, "path"),
            };
            Err(
                worktree_file_error_response(&e, err_path, Some(field), Subject::File, &entry)
                    .into(),
            )
        }
        Err(e) => Err(crate::answer::task_failed(&entry, &e)
            .into_response()
            .into()),
    }
}

enum OpenInEditorError {
    Path(anyhow::Error),
    Missing,
    UnknownEditor,
    EditorNotInstalled {
        label: &'static str,
    },
    NoEditorAvailable,
    LaunchFailed {
        label: &'static str,
        requested_editor: bool,
        error: anyhow::Error,
    },
}

fn editor_spawn_unrunnable(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::NotFound
            | std::io::ErrorKind::PermissionDenied
            | std::io::ErrorKind::IsADirectory
            | std::io::ErrorKind::NotADirectory
    ) || err.raw_os_error() == Some(rustix::io::Errno::NOEXEC.raw_os_error())
}

fn open_in_editor_error_response(err: &OpenInEditorError, path: &str) -> Response {
    match err {
        OpenInEditorError::Path(e) => {
            worktree_file_error_response(e, path, Some("path"), Subject::File, "open the file")
        }
        OpenInEditorError::Missing => Answer::prose(
            Reason::Unknown,
            Prose::new()
                .name(path)
                .text(" is not in this folder; it may have been removed or moved."),
        )
        .subject(Subject::File)
        .into_response(),
        OpenInEditorError::UnknownEditor => Answer::new(
            Reason::Invalid,
            "That editor key is not one dux recognises. Choose a supported editor and try again.",
        )
        .field("editor")
        .into_response(),
        OpenInEditorError::EditorNotInstalled { label } => Answer::prose(
            Reason::Refused,
            Prose::new().name(*label).text(
                " is not installed on this machine (no matching command on PATH). Install it or \
                 choose another editor.",
            ),
        )
        .field("editor")
        .into_response(),
        OpenInEditorError::NoEditorAvailable => Answer::new(
            Reason::Refused,
            "No supported editor was found on PATH. Install Cursor, VS Code, Zed, VSCodium, or \
             Sublime Text and try again.",
        )
        .into_response(),
        OpenInEditorError::LaunchFailed {
            label,
            requested_editor,
            error,
        } => {
            if let Some(launch_err) = find_in_chain::<dux_core::editor::EditorLaunchError>(error) {
                match launch_err {
                    dux_core::editor::EditorLaunchError::PathMissing { .. } => {
                        return open_in_editor_error_response(&OpenInEditorError::Missing, path);
                    }
                    dux_core::editor::EditorLaunchError::SpawnFailed { source, .. }
                        if editor_spawn_unrunnable(source) =>
                    {
                        let mut answer = Answer::prose(
                            Reason::Refused,
                            Prose::new().text("dux could not start ").name(*label).text(
                                ". Check that it is installed and can be run, or choose another \
                                 editor.",
                            ),
                        );
                        if *requested_editor {
                            answer = answer.field("editor");
                        }
                        return answer.into_response();
                    }
                    dux_core::editor::EditorLaunchError::SpawnFailed { .. } => {}
                }
            }
            dux_core::logger::error(&format!("could not launch {label} for {path}: {error:#}"));
            Answer::prose(
                Reason::Failed,
                Prose::new().text("dux could not launch ").name(*label).text(
                    ". Check that it is installed and runnable, or check dux's log for details.",
                ),
            )
            .into_response()
        }
    }
}

/// Open a file in a locally-installed GUI editor, reusing the TUI's detection and launch
/// path. `op.editor` names a dux-core editor config key, falling back to
/// `config.editor.default`; the editor is spawned on the server machine.
async fn open_in_editor<R: EditorRoot>(
    State(state): State<AppState>,
    root: R,
    DuxJson(op): DuxJson<OpenInEditorOp>,
) -> Response {
    let worktree = root.path().to_path_buf();
    let configured = match state.engine.editor_default().await {
        Ok(configured) => configured,
        Err(unanswered) => return unanswered.into_response(),
    };
    let path = op.path;
    let path_for_err = path.clone();
    let requested = op.editor;
    let detect_editors = std::sync::Arc::clone(&state.detect_editors);
    // Detecting editors scans PATH and launching spawns a process, both blocking,
    // so run them off the async reactor.
    let result =
        tokio::task::spawn_blocking(move || -> Result<String, (OpenInEditorError, bool)> {
            let work = || -> Result<String, OpenInEditorError> {
                let abs = dux_core::git::resolve_worktree_path(&worktree, &path)
                    .map_err(OpenInEditorError::Path)?;
                match std::fs::metadata(&abs) {
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        return Err(OpenInEditorError::Missing);
                    }
                    Err(e) => return Err(OpenInEditorError::Path(anyhow::Error::new(e))),
                }
                let editors = (detect_editors)();
                let requested_editor = requested.is_some();
                let choice = match requested {
                    Some(name) => {
                        // The key comes from the fixed editor menu: bounded by chars,
                        // and the refusal names no raw value, which could carry controls.
                        if name.chars().count() > 64 {
                            return Err(OpenInEditorError::UnknownEditor);
                        }
                        let label = dux_core::editor::editor_label(&name)
                            .ok_or(OpenInEditorError::UnknownEditor)?;
                        editors
                            .into_iter()
                            .find(|editor| {
                                dux_core::editor::matches_configured_editor(editor, &name)
                            })
                            .ok_or(OpenInEditorError::EditorNotInstalled { label })?
                    }
                    None => dux_core::editor::preferred_editor(&editors, &configured)
                        .ok_or(OpenInEditorError::NoEditorAvailable)?,
                };
                dux_core::editor::launch_editor(&choice, &abs).map_err(|error| {
                    OpenInEditorError::LaunchFailed {
                        label: choice.label,
                        requested_editor,
                        error,
                    }
                })?;
                Ok(choice.label.to_string())
            };
            work().map_err(|e| {
                let non_utf8 = dux_core::plain_folder::path_has_non_utf8_match(&worktree, &path);
                (e, non_utf8)
            })
        })
        .await;
    match result {
        Ok(Ok(editor)) => Json(OpenedEditor { editor }).into_response(),
        Ok(Err((_, true))) => non_utf8_refusal(&path_for_err, "path", "opened"),
        Ok(Err((e, false))) => open_in_editor_error_response(&e, &path_for_err),
        Err(e) => crate::answer::task_failed("open the file in the editor", &e).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_list_omits_truncated_unless_it_is_true() {
        let list = |truncated| FileList {
            files: vec!["a".to_string()],
            truncated,
        };
        assert_eq!(
            serde_json::to_string(&list(false)).unwrap(),
            r#"{"files":["a"]}"#
        );
        assert_eq!(
            serde_json::to_string(&list(true)).unwrap(),
            r#"{"files":["a"],"truncated":true}"#
        );
    }

    #[test]
    fn mime_for_path_maps_image_extensions_case_insensitively() {
        assert_eq!(mime_for_path("assets/logo.png"), "image/png");
        assert_eq!(mime_for_path("a/b/Photo.JPG"), "image/jpeg");
        assert_eq!(mime_for_path("x.jpeg"), "image/jpeg");
        assert_eq!(mime_for_path("icon.svg"), "image/svg+xml");
        assert_eq!(mime_for_path("anim.GIF"), "image/gif");
        assert_eq!(mime_for_path("p.webp"), "image/webp");
    }

    #[test]
    fn mime_for_path_falls_back_for_unknown_or_extensionless() {
        assert_eq!(mime_for_path("README"), "application/octet-stream");
        assert_eq!(mime_for_path("notes.txt"), "application/octet-stream");
        // A dot in a directory name must not be read as the file's extension.
        assert_eq!(mime_for_path("v1.2/Makefile"), "application/octet-stream");
    }

    /// A path the marker guard cannot judge is refused with a sentence that says
    /// so, never one claiming it is the mark's file.
    #[tokio::test]
    async fn a_path_the_marker_guard_cannot_judge_is_not_reported_as_the_marker_file() {
        use axum::body::to_bytes;
        let refusal = EditorMarkerRefusal {
            path: "sub/../.dux-agent-folder".to_string(),
            field: "path",
            verb: "overwrite",
            error: dux_core::plain_folder::MarkerProtectionError::Unjudgeable,
        };
        let resp = editor_marker_refusal_response(&refusal);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let message = body["message"].as_str().unwrap();
        assert!(
            !message.contains("is the same file as"),
            "the guard cannot judge this path, so it must not call it the mark's file: {message}"
        );
        assert!(message.contains("cannot judge against"), "{message}");
        assert!(
            !message.contains("holds a path"),
            "a path cannot hold a path: {message}"
        );
    }

    /// Symlink containment tests for the `read_raw` image proxy.
    ///
    /// These tests exercise the two-stage containment logic in `read_raw`'s
    /// blocking closure at the filesystem level, mirroring what the handler does:
    ///
    /// Stage 1: `resolve_worktree_path_for_read` sets `is_outside = true` when
    ///           the symlink resolves outside the worktree.
    /// Stage 2: After `canonicalize()` on a leaf symlink, we re-verify the
    ///           target is still under the canonical worktree root.
    ///
    /// RED before fix: outside symlinks would pass through; GREEN after fix: they
    /// are rejected, while in-worktree symlinks are still served.
    mod symlink_containment {
        use std::fs;
        use std::path::PathBuf;

        use dux_core::worktree_file::resolve_worktree_path_for_read;

        /// Build a minimal temp directory layout:
        ///   <tmp>/
        ///     worktree/
        ///       real.png          ← the actual image inside the worktree
        ///       inlink.png        → real.png          (symlink INSIDE)
        ///       outlink.png       → <tmp>/outside.png (symlink OUTSIDE)
        ///     outside.png         ← file that must NOT be reachable via the proxy
        fn setup_dirs() -> (tempfile::TempDir, PathBuf) {
            let tmp = tempfile::tempdir().expect("tempdir");
            let root = tmp.path();

            let worktree = root.join("worktree");
            fs::create_dir_all(&worktree).unwrap();

            // A real file inside the worktree.
            let real = worktree.join("real.png");
            fs::write(&real, b"\x89PNG\r\n\x1a\n").unwrap(); // minimal PNG header

            // In-worktree symlink: worktree/inlink.png → worktree/real.png
            let inlink = worktree.join("inlink.png");
            std::os::unix::fs::symlink(&real, &inlink).unwrap();

            // Outside file: <tmp>/outside.png
            let outside = root.join("outside.png");
            fs::write(&outside, b"SECRET").unwrap();

            // Out-of-worktree symlink: worktree/outlink.png → <tmp>/outside.png
            let outlink = worktree.join("outlink.png");
            std::os::unix::fs::symlink(&outside, &outlink).unwrap();

            (tmp, worktree)
        }

        /// Stage 1 containment: a symlink whose target is OUTSIDE the worktree
        /// must have `is_outside = true` so the handler can reject it immediately.
        #[test]
        fn outside_symlink_is_flagged_by_resolver() {
            let (_tmp, worktree) = setup_dirs();
            let (_, _, is_outside) =
                resolve_worktree_path_for_read(&worktree, "outlink.png").unwrap();
            assert!(
                is_outside,
                "outlink.png resolves outside the worktree: is_outside must be true"
            );
        }

        /// Stage 1 containment: the handler must REFUSE an outside-resolving symlink.
        /// This mirrors the `if is_outside { bail!(...) }` guard in `read_raw`.
        #[test]
        fn outside_symlink_is_refused_by_read_raw_logic() {
            let (_tmp, worktree) = setup_dirs();
            let result: anyhow::Result<()> = (|| {
                let (_, _, is_outside) = resolve_worktree_path_for_read(&worktree, "outlink.png")?;
                if is_outside {
                    anyhow::bail!("refusing to serve path outside the worktree");
                }
                Ok(())
            })();
            assert!(
                result.is_err(),
                "read_raw must refuse a symlink whose target is outside the worktree"
            );
            let msg = result.unwrap_err().to_string();
            assert!(
                msg.contains("refusing"),
                "error message should say 'refusing', got: {msg}"
            );
        }

        /// Stage 2 containment: after `canonicalize()` on a leaf symlink, we
        /// re-verify the target is inside the worktree. This mirrors the
        /// `!real.starts_with(&wt_real)` guard in `read_raw`.
        #[test]
        fn stage2_rejects_out_of_tree_canonicalized_target() {
            let (_tmp, worktree) = setup_dirs();
            let outlink = worktree.join("outlink.png");

            // Replicate stage-2 logic exactly as written in the handler.
            let result: anyhow::Result<()> = (|| {
                let real = std::fs::canonicalize(&outlink)?;
                let wt_real = std::fs::canonicalize(&worktree)
                    .map_err(|e| anyhow::anyhow!("cannot canonicalize worktree: {e}"))?;
                if !real.starts_with(&wt_real) {
                    anyhow::bail!("refusing to serve symlink target outside worktree");
                }
                Ok(())
            })();

            assert!(
                result.is_err(),
                "stage-2 check must reject a canonicalized target outside the worktree"
            );
        }

        /// A symlink whose target is INSIDE the worktree must NOT be flagged as
        /// outside, and the stage-2 canonicalize check must pass: the proxy must
        /// continue to serve in-worktree images correctly.
        #[test]
        fn inside_symlink_is_allowed() {
            let (_tmp, worktree) = setup_dirs();

            // Stage 1: resolver must NOT flag the in-worktree link as outside.
            let (abs, _, is_outside) =
                resolve_worktree_path_for_read(&worktree, "inlink.png").unwrap();
            assert!(
                !is_outside,
                "inlink.png resolves inside the worktree: is_outside must be false"
            );

            // Stage 2: canonicalize and re-verify containment.
            let meta = std::fs::symlink_metadata(&abs).unwrap();
            assert!(
                meta.file_type().is_symlink(),
                "inlink.png must be a symlink"
            );

            let real = std::fs::canonicalize(&abs).unwrap();
            let wt_real = std::fs::canonicalize(&worktree).unwrap();
            assert!(
                real.starts_with(&wt_real),
                "canonicalized target of inlink.png must be inside the worktree"
            );
        }
    }

    /// `read_raw` git-dir guard: the image proxy must refuse `.git/` paths even
    /// though `resolve_worktree_path_for_read` permits them (for the text editor).
    mod git_dir_guard {
        use dux_core::worktree_file::resolve_worktree_path_for_read;

        fn setup_worktree_with_git() -> tempfile::TempDir {
            let dir = tempfile::tempdir().expect("tempdir");
            let wt = dir.path();
            // Minimal .git directory with a config file (stands in for any git internal).
            std::fs::create_dir(wt.join(".git")).unwrap();
            std::fs::write(
                wt.join(".git/config"),
                "[core]\n\trepositoryformatversion = 0\n",
            )
            .unwrap();
            // A normal image inside the worktree.
            std::fs::write(wt.join("logo.png"), b"\x89PNG\r\n\x1a\n").unwrap();
            dir
        }

        /// `.git/config` must have `is_git = true` from the resolver so the
        /// guard in `read_raw` can reject it.
        #[test]
        fn git_config_is_flagged_as_git_dir() {
            let dir = setup_worktree_with_git();
            let (_, is_git, _) = resolve_worktree_path_for_read(dir.path(), ".git/config").unwrap();
            assert!(
                is_git,
                ".git/config must be flagged as a git-dir path by the resolver"
            );
        }

        /// Mirroring `read_raw`'s `if is_git { bail! }` guard: a `.git/` path
        /// must be refused by the image proxy logic.
        #[test]
        fn read_raw_refuses_git_internal_path() {
            let dir = setup_worktree_with_git();
            let result: anyhow::Result<()> = (|| {
                let (_, is_git, is_outside) =
                    resolve_worktree_path_for_read(dir.path(), ".git/config")?;
                if is_outside {
                    anyhow::bail!("refusing to serve path outside the worktree");
                }
                if is_git {
                    anyhow::bail!("refusing to serve git internal path via image proxy");
                }
                Ok(())
            })();
            assert!(result.is_err(), "read_raw must refuse .git/ paths");
            let msg = result.unwrap_err().to_string();
            assert!(
                msg.contains("git internal"),
                "error should mention 'git internal', got: {msg}"
            );
        }

        /// A normal image inside the worktree must NOT be refused.
        #[test]
        fn read_raw_allows_normal_in_worktree_image() {
            let dir = setup_worktree_with_git();
            let (_, is_git, is_outside) =
                resolve_worktree_path_for_read(dir.path(), "logo.png").unwrap();
            assert!(!is_outside, "logo.png must not be flagged as outside");
            assert!(!is_git, "logo.png must not be flagged as git-dir");
        }
    }

    /// Endpoint tests for the four VS Code-style file management routes:
    /// create-file, create-dir, rename, delete. Boots a real engine with a
    /// session pointed at a real worktree directory (not a git repo: these
    /// operations don't need git, only the containment guards in
    /// `dux_core::worktree_file`), mirroring `changes.rs`'s `boot()` helper but
    /// serving requests through the real axum router.
    mod fs_op_endpoints {
        use axum::body::to_bytes;
        use axum::http::{Request, StatusCode};
        use dux_core::config::{DuxPaths, ProjectConfig};
        use dux_core::storage::SessionStore;
        use tower::ServiceExt;

        fn now() -> chrono::DateTime<chrono::Utc> {
            chrono::Utc::now()
        }

        fn sample_session(id: &str, worktree: &str) -> dux_core::model::AgentSession {
            let n = now();
            dux_core::model::AgentSession {
                id: id.to_string(),
                slot_tab_id: format!("{id}-slot"),
                provider: dux_core::model::ProviderKind::new("claude"),
                title: None,
                started_providers: Vec::new(),
                desired_running: true,
                auto_reopen_enabled: false,
                status: dux_core::model::SessionStatus::Detached,
                created_at: n,
                updated_at: n,
                last_focused_tab: None,
                workspace: dux_core::model::AgentWorkspace::Managed(
                    dux_core::model::ManagedWorkspace {
                        project_id: "p1".to_string(),
                        project_path: None,
                        source_branch: "main".to_string(),
                        branch_name: "feat".to_string(),
                        initial_branch: "feat".to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: worktree.to_string(),
                    },
                ),
            }
        }

        /// Boots a real router with session "s1" pointed at a fresh worktree
        /// directory containing `hello.txt`. Returns the temp root (kept alive
        /// for the test), the worktree path, and the router.
        fn router_with_session() -> (
            dux_core::test_scratch::ScratchDir,
            std::path::PathBuf,
            axum::Router,
        ) {
            router_with_session_through(|handle| handle)
        }

        /// [`router_with_session`] with the engine handle passed through `wrap`
        /// and custom [`crate::server::RouterParams`].
        fn router_with_session_params(
            wrap: impl FnOnce(crate::engine_actor::EngineHandle) -> crate::engine_actor::EngineHandle,
            params: crate::server::RouterParams,
        ) -> (
            dux_core::test_scratch::ScratchDir,
            std::path::PathBuf,
            axum::Router,
        ) {
            let tmp = dux_core::test_scratch::ScratchDir::new();
            let root = tmp.path().to_path_buf();
            let wt = root.join("wt");
            std::fs::create_dir_all(&wt).unwrap();
            std::fs::write(wt.join("hello.txt"), "hi\n").unwrap();

            let paths = crate::test_support::test_paths(&root);
            std::fs::create_dir_all(&paths.worktrees_root).unwrap();
            {
                let store = SessionStore::open(&paths.sessions_db_path).unwrap();
                store
                    .upsert_project(&ProjectConfig {
                        id: "p1".to_string(),
                        path: root.to_string_lossy().into_owned(),
                        name: Some("p1".to_string()),
                        default_provider: None,
                        leading_branch: None,
                        auto_reopen_agents: None,
                        startup_command: None,
                        env: std::collections::BTreeMap::new(),
                    })
                    .unwrap();
                store
                    .create_session(&sample_session("s1", wt.to_string_lossy().as_ref()))
                    .unwrap();
            }
            let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
            let handle = crate::test_support::spawn_test_engine(engine, &tmp);
            let app = crate::server::build_app(wrap(handle), axum::Router::new(), params);
            (tmp, wt, app)
        }

        /// [`router_with_session`] with the engine handle passed through `wrap`.
        fn router_with_session_through(
            wrap: impl FnOnce(crate::engine_actor::EngineHandle) -> crate::engine_actor::EngineHandle,
        ) -> (
            dux_core::test_scratch::ScratchDir,
            std::path::PathBuf,
            axum::Router,
        ) {
            router_with_session_params(wrap, crate::server::RouterParams::plain_http())
        }

        fn router_with_editors(
            editors: std::sync::Arc<std::sync::Mutex<Vec<dux_core::editor::DetectedEditor>>>,
        ) -> (
            dux_core::test_scratch::ScratchDir,
            std::path::PathBuf,
            axum::Router,
        ) {
            router_with_session_params(
                |handle| handle,
                crate::server::RouterParams::plain_http()
                    .with_editor_detector(move || editors.lock().unwrap().clone()),
            )
        }

        /// A delete whose occupancy check the engine takes and never answers is
        /// the 503 for no answer, and deletes nothing.
        #[tokio::test]
        async fn a_delete_the_engine_never_checks_is_no_answer_and_deletes_nothing() {
            use crate::engine_actor::{EngineRequest, Pass, passing_through};
            let (_tmp, wt, app) = router_with_session_through(|handle| {
                passing_through(handle, |request| match request {
                    EngineRequest::DestructiveCheck(..) => Pass::Drop,
                    _ => Pass::Forward,
                })
            });
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/delete",
                    &serde_json::json!({ "path": "hello.txt" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(
                resp.headers()
                    .get(dux_core::answer::REASON_HEADER)
                    .and_then(|value| value.to_str().ok()),
                Some("no-answer")
            );
            assert!(wt.join("hello.txt").exists());
        }

        fn header<'a>(resp: &'a axum::response::Response, name: &str) -> Option<&'a str> {
            resp.headers().get(name).and_then(|v| v.to_str().ok())
        }

        /// Every editor write into a worktree whose removal has begun is
        /// refused with a 409 in-the-way that says so, and writes nothing: a save landing
        /// after the folder went would otherwise bring it back.
        #[tokio::test]
        async fn editor_writes_are_refused_once_the_worktree_removal_has_begun() {
            let (_tmp, wt, app, ops) = router_with_session_and_ops();
            let _removal = ops.announce_removal(&wt);
            for (route, body) in [
                (
                    "write",
                    serde_json::json!({ "path": "new.txt", "content": "x" }),
                ),
                ("create-file", serde_json::json!({ "path": "made.txt" })),
                ("create-dir", serde_json::json!({ "path": "a/b" })),
                (
                    "rename",
                    serde_json::json!({ "from": "hello.txt", "to": "moved.txt" }),
                ),
                ("delete", serde_json::json!({ "path": "hello.txt" })),
            ] {
                let resp = app
                    .clone()
                    .oneshot(json_req(
                        &format!("/api/v1/sessions/s1/files/{route}"),
                        &body,
                    ))
                    .await
                    .unwrap();
                assert_eq!(resp.status(), StatusCode::CONFLICT, "{route}");
                assert_eq!(
                    header(&resp, dux_core::answer::REASON_HEADER),
                    Some("in-the-way"),
                    "{route}"
                );
                let json = body_json(resp).await;
                assert_eq!(json["error"], "in-the-way", "{route}: {json}");
                assert!(
                    json["message"]
                        .as_str()
                        .is_some_and(|m| m.contains("removing the worktree")),
                    "{route}: {json}"
                );
            }
            assert!(!wt.join("new.txt").exists());
            assert!(!wt.join("made.txt").exists());
            assert!(!wt.join("a").exists());
            assert!(wt.join("hello.txt").exists());
        }

        /// While an editor save is running it holds the worktree, so a removal
        /// waits for it instead of racing it.
        #[tokio::test]
        async fn an_editor_write_is_released_once_it_has_finished() {
            let (_tmp, wt, app, ops) = router_with_session_and_ops();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({ "path": "new.txt", "content": "x" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert!(ops.holders(&wt).is_empty(), "the hold ends with the write");
        }

        fn router_with_session_and_ops() -> (
            dux_core::test_scratch::ScratchDir,
            std::path::PathBuf,
            axum::Router,
            dux_core::worktree_ops::WorktreeOps,
        ) {
            let (tmp, wt, _) = router_with_session();
            let paths = DuxPaths {
                root: tmp.path().to_path_buf(),
                config_path: tmp.path().join("config.toml"),
                sessions_db_path: tmp.path().join("sessions.sqlite3"),
                worktrees_root: tmp.path().join("worktrees"),
                lock_path: tmp.path().join("dux2.lock"),
                socket_path: tmp.path().join("dux.sock"),
            };
            let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
            let ops = engine.worktree_ops().clone();
            let handle = crate::test_support::spawn_test_engine(engine, &tmp);
            (tmp, wt, crate::server::router(handle), ops)
        }

        fn json_req(uri: &str, body: &serde_json::Value) -> Request<axum::body::Body> {
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap()
        }

        #[tokio::test]
        async fn create_file_endpoint_creates_an_empty_file() {
            let (_tmp, wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/create-file",
                    &serde_json::json!({ "path": "new.txt" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(std::fs::read_to_string(wt.join("new.txt")).unwrap(), "");
        }

        #[tokio::test]
        async fn create_file_endpoint_rejects_overwrite_with_422_refused() {
            let (_tmp, _wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/create-file",
                    &serde_json::json!({ "path": "hello.txt" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("refused")
            );
            let body = body_json(resp).await;
            assert_eq!(body["error"], "refused");
            assert!(
                body["segments"]
                    .as_array()
                    .is_some_and(|segs| segs.iter().any(|s| s["name"] == "hello.txt")),
                "{body}"
            );
        }

        #[tokio::test]
        async fn create_file_endpoint_rejects_git_path() {
            let (_tmp, _wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/create-file",
                    &serde_json::json!({ "path": ".git/evil" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid")
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some("path")
            );
        }

        #[tokio::test]
        async fn create_dir_endpoint_creates_a_directory() {
            let (_tmp, wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/create-dir",
                    &serde_json::json!({ "path": "a/b/c" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert!(wt.join("a/b/c").is_dir());
        }

        #[tokio::test]
        async fn create_dir_endpoint_rejects_existing_entry_with_422_refused() {
            let (_tmp, _wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/create-dir",
                    &serde_json::json!({ "path": "hello.txt" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("refused")
            );
        }

        #[tokio::test]
        async fn rename_endpoint_renames_a_file() {
            let (_tmp, wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/rename",
                    &serde_json::json!({ "from": "hello.txt", "to": "renamed.txt" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert!(!wt.join("hello.txt").exists());
            assert!(wt.join("renamed.txt").exists());
        }

        #[tokio::test]
        async fn rename_endpoint_rejects_existing_destination_with_422_refused() {
            let (_tmp, wt, app) = router_with_session();
            std::fs::write(wt.join("dst.txt"), "already here\n").unwrap();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/rename",
                    &serde_json::json!({ "from": "hello.txt", "to": "dst.txt" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("refused")
            );
            // The refused rename must not overwrite the destination's content
            // (no partial/silent clobber on a rejected no-overwrite request).
            assert_eq!(
                std::fs::read_to_string(wt.join("dst.txt")).unwrap(),
                "already here\n"
            );
        }

        #[tokio::test]
        async fn rename_endpoint_rejects_git_destination_with_400() {
            let (_tmp, _wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/rename",
                    &serde_json::json!({ "from": "hello.txt", "to": ".git/evil" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid")
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some("to")
            );
        }

        #[tokio::test]
        async fn delete_endpoint_deletes_a_file() {
            let (_tmp, wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/delete",
                    &serde_json::json!({ "path": "hello.txt" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert!(!wt.join("hello.txt").exists());
        }

        #[tokio::test]
        async fn delete_endpoint_rejects_worktree_root_with_400() {
            let (_tmp, wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/delete",
                    &serde_json::json!({ "path": "." }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert!(wt.exists());
        }

        #[tokio::test]
        async fn delete_endpoint_rejects_git_path_with_400() {
            let (_tmp, wt, app) = router_with_session();
            std::fs::create_dir(wt.join(".git")).unwrap();
            std::fs::write(wt.join(".git/config"), "[core]\n").unwrap();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/delete",
                    &serde_json::json!({ "path": ".git/config" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert!(wt.join(".git/config").exists());
        }

        #[tokio::test]
        async fn create_file_endpoint_unknown_session_is_404() {
            let (_tmp, _wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/does-not-exist/files/create-file",
                    &serde_json::json!({ "path": "new.txt" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        }

        /// A successful mutation must invalidate the REST changed-files cache so a
        /// subsequent GET recomputes instead of serving a stale snapshot from
        /// before the mutation. We can't easily observe the `/ws/events` push in
        /// a oneshot test, so this asserts the response is OK and the body is
        /// empty (the documented no-content success contract every route shares).
        #[tokio::test]
        async fn create_file_endpoint_returns_no_content_body_on_success() {
            let (_tmp, _wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/create-file",
                    &serde_json::json!({ "path": "empty-body.txt" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            assert!(bytes.is_empty());
        }

        /// The save route must accept a file the read route was willing to open.
        /// The default limit is 2 MB and the read cap is 5 MB, so without a
        /// raised limit a 3 MB file opens and then fails to save.
        #[tokio::test]
        async fn a_file_larger_than_the_framework_default_still_saves() {
            let (_tmp, wt, app) = router_with_session();
            let content = "a".repeat(3 * 1024 * 1024);
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({ "path": "big.txt", "content": content }),
                ))
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::OK,
                "a 3 MB save is inside the editor's read cap and must go through"
            );
            assert_eq!(
                std::fs::metadata(wt.join("big.txt")).unwrap().len(),
                3 * 1024 * 1024
            );
        }

        async fn body_json(resp: axum::response::Response) -> serde_json::Value {
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice(&bytes).expect("a JSON body")
        }

        async fn read_json(
            app: &axum::Router,
            body: serde_json::Value,
        ) -> axum::response::Response {
            app.clone()
                .oneshot(json_req("/api/v1/sessions/s1/files/read", &body))
                .await
                .unwrap()
        }

        #[tokio::test]
        async fn read_reports_the_encoding_and_whether_it_was_a_fallback() {
            let (_tmp, wt, app) = router_with_session();
            let plain =
                body_json(read_json(&app, serde_json::json!({ "path": "hello.txt" })).await).await;
            assert_eq!(plain["encoding"], "UTF-8");
            assert_eq!(plain["bom"], false);
            assert_eq!(plain["encoding_fallback"], false);
            assert!(plain["unwritable"].is_null());
            assert_eq!(plain["mixed_line_endings"], false);
            assert_eq!(plain["eol"], "LF");
            assert_eq!(plain["looks_like_utf8"], false);

            // Text this encoding cannot write back unchanged opens read-only
            // with the reason on the wire, never as binary.
            std::fs::write(wt.join("nec.txt"), [0x87, 0x90]).unwrap();
            let nec = body_json(
                read_json(
                    &app,
                    serde_json::json!({ "path": "nec.txt", "encoding": "shift_jis" }),
                )
                .await,
            )
            .await;
            assert_eq!(nec["binary"], false);
            assert_eq!(nec["read_only"], true);
            assert_eq!(nec["unwritable"], "round_trip");
            assert_eq!(nec["path_read_only"], false);

            // The server holds the line itself: the client's read-only is not
            // the only thing between this save and `81 E0`.
            let resp = app
                .clone()
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({
                        "path": "nec.txt",
                        "content": nec["content"],
                        "expected_modified": nec["modified"],
                        "expected_size": nec["size"],
                        "encoding": "Shift_JIS",
                    }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("refused")
            );
            assert_eq!(std::fs::read(wt.join("nec.txt")).unwrap(), [0x87, 0x90]);

            std::fs::write(wt.join("latin1.txt"), b"caf\xe9\n").unwrap();
            let latin1 =
                body_json(read_json(&app, serde_json::json!({ "path": "latin1.txt" })).await).await;
            assert_eq!(latin1["binary"], false);
            assert_eq!(latin1["content"], "caf\u{e9}\n");
            assert_eq!(latin1["encoding"], "windows-1252");
            assert_eq!(latin1["encoding_fallback"], true);
        }

        #[tokio::test]
        async fn read_in_a_requested_encoding_or_refuse_it() {
            let (_tmp, wt, app) = router_with_session();
            std::fs::write(wt.join("jp.txt"), [0x93, 0xfa, 0x96, 0x7b]).unwrap();
            let resp = read_json(
                &app,
                serde_json::json!({ "path": "jp.txt", "encoding": "shift_jis" }),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK);
            let body = body_json(resp).await;
            assert_eq!(body["content"], "\u{65e5}\u{672c}");
            assert_eq!(body["encoding"], "Shift_JIS");
            assert_eq!(body["encoding_fallback"], false);

            // Bytes that are not valid in the requested encoding are refused,
            // never shown with replacement characters.
            let resp = read_json(
                &app,
                serde_json::json!({ "path": "jp.txt", "encoding": "utf-8" }),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("refused")
            );
            let body = body_json(resp).await;
            assert!(
                body["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("not valid UTF-8")),
                "{body}"
            );

            let resp = read_json(
                &app,
                serde_json::json!({ "path": "jp.txt", "encoding": "klingon" }),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid")
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some("encoding")
            );
        }

        #[tokio::test]
        async fn a_save_in_the_read_encoding_writes_those_bytes() {
            let (_tmp, wt, app) = router_with_session();
            std::fs::write(wt.join("latin1.txt"), b"caf\xe9\r\n").unwrap();
            let stamp =
                body_json(read_json(&app, serde_json::json!({ "path": "latin1.txt" })).await).await;
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({
                        "path": "latin1.txt",
                        "content": "th\u{e9}\r\n",
                        "expected_modified": stamp["modified"],
                        "expected_size": stamp["size"],
                        "encoding": "windows-1252",
                        "bom": false,
                    }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(std::fs::read(wt.join("latin1.txt")).unwrap(), b"th\xe9\r\n");
        }

        /// A character the encoding cannot hold is a 422 that names it and
        /// where it is, and the file is left exactly as it was.
        #[tokio::test]
        async fn a_near_fit_character_is_422_and_nothing_is_written() {
            let (_tmp, wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({
                        "path": "yen.txt",
                        "content": "\u{a5}100\n",
                        "encoding": "Shift_JIS",
                    }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("unmappable")
            );
            assert_eq!(body_json(resp).await["character"], "\u{a5}");
            assert!(!wt.join("yen.txt").exists());
        }

        /// What the save wrote, judged by the server: a conversion that still
        /// leaves two marks is read-only in its new encoding too, and the
        /// client must not assume otherwise.
        #[tokio::test]
        async fn a_save_answers_with_the_verdict_on_what_it_wrote() {
            let (_tmp, _wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({
                        "path": "ok.txt",
                        "content": "a\r\nb\r\n",
                        "encoding": "UTF-8",
                    }),
                ))
                .await
                .unwrap();
            let body = body_json(resp).await;
            assert!(body["unwritable"].is_null());
            assert_eq!(body["mixed_line_endings"], false);
            assert_eq!(body["eol"], "CRLF");
        }

        /// The verdict's three keys are all there (a writable save says
        /// `unwritable: null`) when the save stated an encoding, and all absent
        /// when it did not.
        #[tokio::test]
        async fn a_save_carries_its_verdict_keys_only_when_it_stated_an_encoding() {
            let (_tmp, _wt, app) = router_with_session();
            let save = |body: serde_json::Value| {
                let app = app.clone();
                async move {
                    let resp = app
                        .oneshot(json_req("/api/v1/sessions/s1/files/write", &body))
                        .await
                        .unwrap();
                    let body = body_json(resp).await;
                    let object = body.as_object().unwrap().clone();
                    ["unwritable", "mixed_line_endings", "eol"].map(|key| object.get(key).cloned())
                }
            };
            let stated = save(serde_json::json!({
                "path": "ok.txt",
                "content": "a\n",
                "encoding": "UTF-8",
            }))
            .await;
            assert_eq!(
                stated,
                [
                    Some(serde_json::Value::Null),
                    Some(serde_json::Value::Bool(false)),
                    Some(serde_json::json!("LF")),
                ]
            );
            let unstated = save(serde_json::json!({ "path": "ok2.txt", "content": "a\n" })).await;
            assert_eq!(unstated, [None, None, None]);
        }

        #[tokio::test]
        async fn an_unmappable_character_is_422_with_its_details() {
            let (_tmp, wt, app) = router_with_session();
            std::fs::write(wt.join("latin1.txt"), b"caf\xe9\n").unwrap();
            let stamp =
                body_json(read_json(&app, serde_json::json!({ "path": "latin1.txt" })).await).await;
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({
                        "path": "latin1.txt",
                        "content": "caf\u{e9}\n\u{20ac}\u{65e5}\n",
                        "expected_modified": stamp["modified"],
                        "expected_size": stamp["size"],
                        "encoding": "windows-1252",
                    }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("unmappable")
            );
            let body = body_json(resp).await;
            assert_eq!(body["error"], "unmappable");
            assert_eq!(body["character"], "\u{65e5}");
            assert_eq!(body["line"], 2);
            assert_eq!(body["column"], 2);
            assert_eq!(body["encoding"], "windows-1252");
            assert!(body["segments"].is_array(), "{body}");
            assert_eq!(std::fs::read(wt.join("latin1.txt")).unwrap(), b"caf\xe9\n");
        }

        /// A page that predates encodings sends no encoding, and its guarded
        /// save over bytes that are not UTF-8 is still refused.
        #[tokio::test]
        async fn a_save_with_no_encoding_over_a_non_utf8_file_is_still_refused() {
            let (_tmp, wt, app) = router_with_session();
            std::fs::write(wt.join("latin1.txt"), b"caf\xe9\n").unwrap();
            let stamp =
                body_json(read_json(&app, serde_json::json!({ "path": "latin1.txt" })).await).await;
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({
                        "path": "latin1.txt",
                        "content": "typed over nothing\n",
                        "expected_modified": stamp["modified"],
                        "expected_size": stamp["size"],
                    }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("refused")
            );
            assert_eq!(std::fs::read(wt.join("latin1.txt")).unwrap(), b"caf\xe9\n");
        }

        /// The read route must hand the editor the token a later save sends
        /// back, or the guard below has nothing to compare against.
        #[tokio::test]
        async fn read_returns_the_files_stamp() {
            let (_tmp, _wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/read",
                    &serde_json::json!({ "path": "hello.txt" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body = body_json(resp).await;
            assert_eq!(body["size"], 3);
            assert!(
                body["modified"].is_string(),
                "the read must carry an mtime: {body}"
            );
        }

        /// A save's success body is the client's new baseline. Without it the
        /// user's OWN save moves the changed-files signal and the editor would
        /// then believe somebody else edited the file.
        #[tokio::test]
        async fn a_successful_write_returns_the_fresh_stamp() {
            let (_tmp, _wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({ "path": "hello.txt", "content": "typed\n" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body = body_json(resp).await;
            assert_eq!(body["size"], 6);
            assert!(body["modified"].is_string());
        }

        #[tokio::test]
        async fn a_write_with_a_matching_stamp_is_accepted() {
            let (_tmp, wt, app) = router_with_session();
            let read = app
                .clone()
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/read",
                    &serde_json::json!({ "path": "hello.txt" }),
                ))
                .await
                .unwrap();
            let stamp = body_json(read).await;
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({
                        "path": "hello.txt",
                        "content": "mine\n",
                        "expected_modified": stamp["modified"],
                        "expected_size": stamp["size"],
                    }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(
                std::fs::read_to_string(wt.join("hello.txt")).unwrap(),
                "mine\n"
            );
        }

        /// The data-loss fix, end to end: the agent edits the file while the
        /// editor holds an older buffer, and the save is refused with the facts
        /// the browser needs to offer a choice.
        #[tokio::test]
        async fn a_write_with_a_stale_stamp_is_409_with_the_current_stamp() {
            let (_tmp, wt, app) = router_with_session();
            let read = app
                .clone()
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/read",
                    &serde_json::json!({ "path": "hello.txt" }),
                ))
                .await
                .unwrap();
            let stamp = body_json(read).await;
            std::fs::write(wt.join("hello.txt"), "the agent's work\n").unwrap();

            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({
                        "path": "hello.txt",
                        "content": "clobber\n",
                        "expected_modified": stamp["modified"],
                        "expected_size": stamp["size"],
                    }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::CONFLICT);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("changed")
            );
            assert_eq!(
                header(&resp, dux_core::answer::SUBJECT_HEADER),
                Some("file")
            );
            let body = body_json(resp).await;
            assert_eq!(body["error"], "changed");
            assert_eq!(body["conflict"]["deleted"], false);
            assert_eq!(body["conflict"]["size"], "the agent's work\n".len());
            assert!(body["conflict"]["modified"].is_string());
            assert!(
                body["segments"]
                    .as_array()
                    .is_some_and(|segs| segs.iter().any(|s| s["name"] == "hello.txt")),
                "{body}"
            );
            assert_eq!(
                std::fs::read_to_string(wt.join("hello.txt")).unwrap(),
                "the agent's work\n",
                "a refused save must leave the file exactly as it was"
            );
        }

        #[tokio::test]
        async fn a_write_onto_a_file_deleted_underneath_is_409_and_creates_nothing() {
            let (_tmp, wt, app) = router_with_session();
            let read = app
                .clone()
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/read",
                    &serde_json::json!({ "path": "hello.txt" }),
                ))
                .await
                .unwrap();
            let stamp = body_json(read).await;
            std::fs::remove_file(wt.join("hello.txt")).unwrap();

            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({
                        "path": "hello.txt",
                        "content": "back\n",
                        "expected_modified": stamp["modified"],
                        "expected_size": stamp["size"],
                    }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::CONFLICT);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("changed")
            );
            assert_eq!(
                header(&resp, dux_core::answer::SUBJECT_HEADER),
                Some("file")
            );
            let body = body_json(resp).await;
            assert_eq!(body["error"], "changed");
            assert_eq!(body["conflict"]["deleted"], true);
            assert!(body["conflict"]["modified"].is_null());
            assert!(!wt.join("hello.txt").exists());
        }

        /// A client that sends no token is every other writer and every older
        /// page: it must behave exactly as it did before the guard existed.
        #[tokio::test]
        async fn a_write_with_no_stamp_still_overwrites_unconditionally() {
            let (_tmp, wt, app) = router_with_session();
            std::fs::write(wt.join("hello.txt"), "changed by someone else\n").unwrap();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({ "path": "hello.txt", "content": "overwritten\n" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(
                std::fs::read_to_string(wt.join("hello.txt")).unwrap(),
                "overwritten\n"
            );
        }

        /// Half a token is no token: guarding on a size with no mtime (or the
        /// other way round) would compare against a value nobody supplied.
        #[tokio::test]
        async fn a_half_specified_stamp_is_ignored_rather_than_half_enforced() {
            let (_tmp, wt, app) = router_with_session();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({
                        "path": "hello.txt",
                        "content": "written\n",
                        "expected_size": 999_999,
                    }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(
                std::fs::read_to_string(wt.join("hello.txt")).unwrap(),
                "written\n"
            );
        }

        /// Past the cap the refusal must SAY it is a size problem and name the
        /// limit, rather than the framework's bare length message.
        #[tokio::test]
        async fn an_over_limit_save_is_refused_with_a_message_naming_the_limit() {
            let (_tmp, wt, app) = router_with_session();
            let content = "a".repeat(crate::file_routes::MAX_EDIT_WRITE_BYTES + 1);
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({ "path": "huge.txt", "content": content }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("too-large")
            );
            let body = body_json(resp).await;
            assert_eq!(body["error"], "too-large");
            let msg = body["message"].as_str().unwrap();
            let limit = format!(
                "{} MB",
                crate::file_routes::MAX_EDIT_WRITE_BYTES / (1024 * 1024)
            );
            assert!(
                msg.contains("too large") && msg.contains(&limit),
                "the refusal must name the cause and the limit: {body}"
            );
            assert!(
                !wt.join("huge.txt").exists(),
                "a refused save must write nothing"
            );
        }

        /// A save whose body stopped arriving is the shared "could not read the
        /// request" answer, not the size sentence: sending it again is what helps.
        #[tokio::test]
        async fn a_save_whose_body_failed_to_arrive_is_a_bad_request() {
            let (_tmp, wt, app) = router_with_session();
            let body = axum::body::Body::from_stream(futures_util::stream::once(async {
                Err::<axum::body::Bytes, _>(std::io::Error::other("connection reset"))
            }));
            let req = Request::builder()
                .method("POST")
                .uri("/api/v1/sessions/s1/files/write")
                .header("content-type", "application/json")
                .body(body)
                .unwrap();
            let resp = app.oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid")
            );
            let body = body_json(resp).await;
            let msg = body["message"].as_str().unwrap();
            assert!(
                msg.contains("could not read the request") && !msg.contains("too large"),
                "a body that failed to arrive is not a size problem: {body}"
            );
            assert_eq!(
                std::fs::read_to_string(wt.join("hello.txt")).unwrap(),
                "hi\n",
                "a refused save must write nothing"
            );
        }

        /// A file the reader opens must save: 4 MiB of € in windows-1252 is
        /// 12 MiB of UTF-8 in the request, and 4 MiB on disk.
        #[tokio::test]
        async fn a_code_page_file_the_editor_opened_saves_however_its_text_grows() {
            let (_tmp, wt, app) = router_with_session();
            std::fs::write(wt.join("euro.txt"), vec![0x80u8; 4 * 1024 * 1024]).unwrap();
            let read =
                body_json(read_json(&app, serde_json::json!({ "path": "euro.txt" })).await).await;
            assert_eq!(read["encoding"], "windows-1252");
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({
                        "path": "euro.txt",
                        "content": read["content"],
                        "expected_modified": read["modified"],
                        "expected_size": read["size"],
                        "encoding": "windows-1252",
                    }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(
                std::fs::metadata(wt.join("euro.txt")).unwrap().len(),
                4 * 1024 * 1024
            );
        }

        /// The limit that matters is the file that would be written, and its
        /// refusal says so.
        #[tokio::test]
        async fn a_save_whose_file_would_be_too_large_is_refused_naming_that_limit() {
            let (_tmp, wt, app) = router_with_session();
            let content = "a".repeat(
                usize::try_from(dux_core::worktree_file::MAX_SAVED_BYTES)
                    .expect("ten megabytes fits a usize")
                    + 1,
            );
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({ "path": "huge.txt", "content": content, "encoding": "UTF-8" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("too-large")
            );
            let body = body_json(resp).await;
            assert_eq!(body["error"], "too-large");
            let msg = body["message"].as_str().unwrap();
            assert!(msg.contains("on disk") && msg.contains("10 MB"), "{body}");
            assert!(!wt.join("huge.txt").exists());
        }

        #[tokio::test]
        async fn a_conversion_states_the_encoding_it_was_read_in() {
            let (_tmp, wt, app) = router_with_session();
            std::fs::write(wt.join("j.txt"), "\u{3042}\u{71d0}").unwrap();
            let read =
                body_json(read_json(&app, serde_json::json!({ "path": "j.txt" })).await).await;
            let resp = app
                .clone()
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/write",
                    &serde_json::json!({
                        "path": "j.txt",
                        "content": read["content"],
                        "expected_modified": read["modified"],
                        "expected_size": read["size"],
                        "encoding": "Shift_JIS",
                        "read_encoding": "UTF-8",
                    }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let back = body_json(
                read_json(
                    &app,
                    serde_json::json!({ "path": "j.txt", "encoding": "Shift_JIS" }),
                )
                .await,
            )
            .await;
            assert_eq!(back["content"], "\u{3042}\u{71d0}");
            assert!(back["unwritable"].is_null());
        }

        #[tokio::test]
        async fn a_save_whose_text_starts_with_a_mark_character_is_refused() {
            let (_tmp, wt, app) = router_with_session();
            for (encoding, bom) in [("UTF-8", false), ("UTF-16LE", true)] {
                let resp = app
                    .clone()
                    .oneshot(json_req(
                        "/api/v1/sessions/s1/files/write",
                        &serde_json::json!({
                            "path": "m.txt",
                            "content": "\u{feff}a",
                            "encoding": encoding,
                            "bom": bom,
                        }),
                    ))
                    .await
                    .unwrap();
                assert_eq!(
                    resp.status(),
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "{encoding}"
                );
                assert_eq!(
                    header(&resp, dux_core::answer::REASON_HEADER),
                    Some("refused"),
                    "{encoding}"
                );
                let body = body_json(resp).await;
                let text = body["message"].as_str().unwrap();
                assert!(
                    text.contains("U+FEFF") && text.contains("nothing was written"),
                    "{text}"
                );
            }
            assert!(!wt.join("m.txt").exists());
        }

        /// The root extractor runs before the body is read, so a request that
        /// is wrong in BOTH ways (unknown id and an over-limit body) answers
        /// for the address first: 404, never the body diagnostic. This pins
        /// the extractor-first ordering the `write_file` doc comment names.
        #[tokio::test]
        async fn a_bad_id_beats_the_body_diagnostic() {
            let (_tmp, _wt, app) = router_with_session();
            let content = "a".repeat(crate::file_routes::MAX_EDIT_WRITE_BYTES + 1);
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/ghost/files/write",
                    &serde_json::json!({ "path": "huge.txt", "content": content }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("unknown")
            );
            assert_eq!(
                header(&resp, dux_core::answer::SUBJECT_HEADER),
                Some("session")
            );
        }

        #[tokio::test]
        async fn a_read_only_directory_makes_create_and_write_answer_500_failed() {
            use std::os::unix::fs::PermissionsExt;

            if rustix::process::geteuid().is_root() {
                return;
            }
            let (_tmp, wt, app) = router_with_session();
            let locked = wt.join("locked");
            std::fs::create_dir(&locked).unwrap();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();

            for (route, payload, expected_path) in [
                (
                    "create-file",
                    serde_json::json!({ "path": "locked/new.txt" }),
                    "locked/new.txt",
                ),
                (
                    "create-dir",
                    serde_json::json!({ "path": "locked/sub" }),
                    "locked/sub",
                ),
                (
                    "write",
                    serde_json::json!({ "path": "locked/new.txt", "content": "x" }),
                    "locked/new.txt",
                ),
            ] {
                let resp = app
                    .clone()
                    .oneshot(json_req(
                        &format!("/api/v1/sessions/s1/files/{route}"),
                        &payload,
                    ))
                    .await
                    .unwrap();
                let status = resp.status();
                let reason = header(&resp, dux_core::answer::REASON_HEADER).map(str::to_string);
                let body = body_json(resp).await;
                if status != StatusCode::INTERNAL_SERVER_ERROR {
                    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755))
                        .unwrap();
                }
                assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{route}: {body}");
                assert_eq!(reason.as_deref(), Some("failed"), "{route}: {body}");
                assert_eq!(body["error"], "failed", "{route}: {body}");
                assert!(
                    body["segments"]
                        .as_array()
                        .is_some_and(|segs| segs.iter().any(|s| s["name"] == expected_path)),
                    "{route}: disk failure must name {expected_path} as a chip: {body}"
                );
            }
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        #[tokio::test]
        async fn missing_files_and_folders_answer_404_unknown_with_their_subject() {
            let (_tmp, _wt, app) = router_with_session();

            for (route, payload, subject) in [
                ("read", serde_json::json!({ "path": "gone.txt" }), "file"),
                ("info", serde_json::json!({ "path": "gone.txt" }), "file"),
                (
                    "rename",
                    serde_json::json!({ "from": "gone.txt", "to": "dst.txt" }),
                    "file",
                ),
                ("delete", serde_json::json!({ "path": "gone.txt" }), "file"),
                (
                    "open-in-editor",
                    serde_json::json!({ "path": "gone.txt" }),
                    "file",
                ),
                ("tree", serde_json::json!({ "dir": "gone-dir" }), "folder"),
                (
                    "create-file",
                    serde_json::json!({ "path": "no-parent/new.txt" }),
                    "folder",
                ),
            ] {
                let resp = app
                    .clone()
                    .oneshot(json_req(
                        &format!("/api/v1/sessions/s1/files/{route}"),
                        &payload,
                    ))
                    .await
                    .unwrap();
                assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{route}");
                assert_eq!(
                    header(&resp, dux_core::answer::REASON_HEADER),
                    Some("unknown"),
                    "{route}"
                );
                assert_eq!(
                    header(&resp, dux_core::answer::SUBJECT_HEADER),
                    Some(subject),
                    "{route}"
                );
                assert_eq!(body_json(resp).await["error"], "unknown", "{route}");
            }

            let resp = app
                .oneshot(
                    Request::builder()
                        .method("GET")
                        .uri("/api/v1/sessions/s1/files/raw?path=gone.txt")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("unknown")
            );
            assert_eq!(
                header(&resp, dux_core::answer::SUBJECT_HEADER),
                Some("file")
            );
        }

        #[tokio::test]
        async fn read_raw_over_the_size_limit_answers_413_too_large() {
            let (_tmp, wt, app) = router_with_session();
            let huge = std::fs::File::create(wt.join("huge.bin")).unwrap();
            huge.set_len(crate::file_routes::MAX_RAW_BYTES + 1).unwrap();

            let resp = app
                .oneshot(
                    Request::builder()
                        .method("GET")
                        .uri("/api/v1/sessions/s1/files/raw?path=huge.bin")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("too-large")
            );
            let body = body_json(resp).await;
            assert_eq!(body["error"], "too-large");
            assert!(
                body["segments"]
                    .as_array()
                    .is_some_and(|segs| segs.iter().any(|s| s["name"] == "huge.bin")),
                "{body}"
            );
        }

        fn raw_get(path: &str, range: Option<&str>) -> Request<axum::body::Body> {
            let headers: Vec<(&str, &str)> = range.map(|r| ("range", r)).into_iter().collect();
            raw_get_with(path, &headers)
        }

        fn raw_get_with(path: &str, headers: &[(&str, &str)]) -> Request<axum::body::Body> {
            let mut req = Request::builder()
                .method("GET")
                .uri(format!("/api/v1/sessions/s1/files/raw?path={path}"));
            for (name, value) in headers {
                req = req.header(*name, *value);
            }
            req.body(axum::body::Body::empty()).unwrap()
        }

        /// Moves a file's modification time a minute on, so a rewrite within the
        /// same clock tick still reads as a different version.
        fn touch_later(path: &std::path::Path) {
            let file = std::fs::File::options().write(true).open(path).unwrap();
            let then = file.metadata().unwrap().modified().unwrap();
            file.set_modified(then + std::time::Duration::from_secs(60))
                .unwrap();
        }

        fn clip_bytes(len: usize) -> Vec<u8> {
            (0..len).map(|i| u8::try_from(i % 251).unwrap()).collect()
        }

        #[tokio::test]
        async fn a_media_file_is_served_whole_with_its_type_and_ranges_offered() {
            let (_tmp, wt, app) = router_with_session();
            let bytes = clip_bytes(1000);
            std::fs::write(wt.join("clip.mp4"), &bytes).unwrap();

            let resp = app.oneshot(raw_get("clip.mp4", None)).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(header(&resp, "content-type"), Some("video/mp4"));
            assert_eq!(header(&resp, "accept-ranges"), Some("bytes"));
            assert_eq!(header(&resp, "content-length"), Some("1000"));
            let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            assert_eq!(body.as_ref(), bytes.as_slice());
        }

        /// The file is past the cap on other raw files, so this also proves a long
        /// video plays: only the part asked for is read.
        #[tokio::test]
        async fn a_range_in_the_middle_of_a_large_media_file_answers_with_that_part() {
            use std::io::{Seek, SeekFrom, Write};
            let (_tmp, wt, app) = router_with_session();
            let len = crate::file_routes::MAX_RAW_BYTES * 2;
            let middle = len / 2;
            let mut file = std::fs::File::create(wt.join("long.webm")).unwrap();
            file.set_len(len).unwrap();
            file.seek(SeekFrom::Start(middle)).unwrap();
            file.write_all(b"0123456789").unwrap();
            drop(file);

            let range = format!("bytes={}-{}", middle + 2, middle + 6);
            let resp = app
                .oneshot(raw_get("long.webm", Some(&range)))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
            assert_eq!(header(&resp, "content-type"), Some("video/webm"));
            assert_eq!(
                header(&resp, "content-range"),
                Some(format!("bytes {}-{}/{len}", middle + 2, middle + 6).as_str())
            );
            assert_eq!(header(&resp, "content-length"), Some("5"));
            let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            assert_eq!(body.as_ref(), b"23456");
        }

        #[tokio::test]
        async fn a_range_past_the_end_of_a_media_file_answers_416_with_the_length() {
            let (_tmp, wt, app) = router_with_session();
            std::fs::write(wt.join("song.mp3"), clip_bytes(1000)).unwrap();

            let resp = app
                .oneshot(raw_get("song.mp3", Some("bytes=1000-")))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);
            assert_eq!(header(&resp, "content-range"), Some("bytes */1000"));
        }

        /// What keeps a file opened straight from its address from running as a page
        /// under dux's origin, on a picture read whole and on a video sent in parts.
        #[tokio::test]
        async fn a_raw_file_opened_directly_is_a_download_that_runs_nothing() {
            let (_tmp, wt, app) = router_with_session();
            std::fs::write(wt.join("logo.png"), clip_bytes(100)).unwrap();
            std::fs::write(wt.join("clip.mp4"), clip_bytes(100)).unwrap();

            for (path, range) in [
                ("logo.png", None),
                ("clip.mp4", None),
                ("clip.mp4", Some("bytes=0-9")),
            ] {
                let resp = app.clone().oneshot(raw_get(path, range)).await.unwrap();
                assert!(resp.status().is_success(), "{path} {range:?}");
                assert_eq!(
                    header(&resp, "content-disposition"),
                    Some("attachment"),
                    "{path} {range:?}"
                );
                assert_eq!(
                    header(&resp, "content-security-policy"),
                    Some("sandbox"),
                    "{path} {range:?}"
                );
                assert_eq!(
                    header(&resp, "x-content-type-options"),
                    Some("nosniff"),
                    "{path} {range:?}"
                );
            }
        }

        /// A browser compares these between the range requests of one playback; a
        /// file rewritten in place or replaced by another must not match.
        #[tokio::test]
        async fn a_media_file_names_its_version_and_a_changed_file_names_another() {
            let (_tmp, wt, app) = router_with_session();
            let file = wt.join("clip.webm");
            std::fs::write(&file, clip_bytes(1000)).unwrap();
            let validators = |resp: &axum::response::Response| {
                (
                    header(resp, "etag").map(str::to_string),
                    header(resp, "last-modified").map(str::to_string),
                )
            };

            let first = app
                .clone()
                .oneshot(raw_get("clip.webm", None))
                .await
                .unwrap();
            let (etag, modified) = validators(&first);
            let etag = etag.expect("an ETag");
            assert!(etag.starts_with('"'), "a strong ETag: {etag}");
            assert!(
                modified.as_deref().is_some_and(|m| m.ends_with(" GMT")),
                "{modified:?}"
            );
            let part = app
                .clone()
                .oneshot(raw_get("clip.webm", Some("bytes=0-9")))
                .await
                .unwrap();
            assert_eq!(validators(&part), (Some(etag.clone()), modified.clone()));

            // Rewritten in place at the same length and stamped with the same
            // modification time, as a write inside one timestamp tick would leave it,
            // or a tool that keeps the time: the change time still moves.
            let when = std::fs::metadata(&file).unwrap().modified().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(30));
            std::fs::write(&file, vec![5u8; 1000]).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(when)
                .unwrap();
            assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), when);
            let same_time = app
                .clone()
                .oneshot(raw_get("clip.webm", None))
                .await
                .unwrap();
            let (same_time_etag, _) = validators(&same_time);
            assert_ne!(same_time_etag.as_deref(), Some(etag.as_str()));

            std::fs::write(&file, vec![7u8; 1000]).unwrap();
            touch_later(&file);
            let rewritten = app
                .clone()
                .oneshot(raw_get("clip.webm", None))
                .await
                .unwrap();
            let (rewritten_etag, rewritten_modified) = validators(&rewritten);
            assert_ne!(rewritten_etag.as_deref(), Some(etag.as_str()));
            assert_ne!(rewritten_modified, modified);

            let other = wt.join("other.webm");
            std::fs::write(&other, vec![7u8; 1000]).unwrap();
            let when = std::fs::metadata(&file).unwrap().modified().unwrap();
            std::fs::File::options()
                .write(true)
                .open(&other)
                .unwrap()
                .set_modified(when)
                .unwrap();
            std::fs::rename(&other, &file).unwrap();
            let replaced = app
                .clone()
                .oneshot(raw_get("clip.webm", None))
                .await
                .unwrap();
            assert_ne!(validators(&replaced).0, rewritten_etag);
        }

        #[tokio::test]
        async fn a_range_asked_for_one_version_of_a_media_file_is_sent_only_from_that_version() {
            let (_tmp, wt, app) = router_with_session();
            let file = wt.join("song.ogg");
            let bytes = clip_bytes(1000);
            std::fs::write(&file, &bytes).unwrap();
            let first = app
                .clone()
                .oneshot(raw_get("song.ogg", None))
                .await
                .unwrap();
            let etag = header(&first, "etag").unwrap().to_string();
            let modified = header(&first, "last-modified").unwrap().to_string();
            let weak = format!("W/{etag}");

            for (if_range, want) in [
                (etag.as_str(), StatusCode::PARTIAL_CONTENT),
                // A date cannot vouch for one version: it names a whole second.
                (modified.as_str(), StatusCode::OK),
                ("\"another-version\"", StatusCode::OK),
                (weak.as_str(), StatusCode::OK),
                ("Thu, 01 Jan 1970 00:00:00 GMT", StatusCode::OK),
            ] {
                let resp = app
                    .clone()
                    .oneshot(raw_get_with(
                        "song.ogg",
                        &[("range", "bytes=10-19"), ("if-range", if_range)],
                    ))
                    .await
                    .unwrap();
                assert_eq!(resp.status(), want, "{if_range}");
                let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
                let expected: &[u8] = if want == StatusCode::OK {
                    &bytes
                } else {
                    &bytes[10..20]
                };
                assert_eq!(body.as_ref(), expected, "{if_range}");
            }

            let changed = vec![9u8; 1200];
            std::fs::write(&file, &changed).unwrap();
            touch_later(&file);
            let resp = app
                .clone()
                .oneshot(raw_get_with(
                    "song.ogg",
                    &[("range", "bytes=10-19"), ("if-range", etag.as_str())],
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(header(&resp, "content-range"), None);
            let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            assert_eq!(body.as_ref(), changed.as_slice());
        }

        #[tokio::test]
        async fn a_media_path_that_leaves_the_folder_is_refused() {
            let (tmp, wt, app) = router_with_session();
            let outside = tmp.path().join("private.mp4");
            std::fs::write(&outside, clip_bytes(100)).unwrap();
            std::os::unix::fs::symlink(&outside, wt.join("escape.mp4")).unwrap();
            std::fs::create_dir_all(wt.join(".git")).unwrap();
            std::fs::write(wt.join(".git/inside.mp4"), clip_bytes(100)).unwrap();

            for path in ["escape.mp4", ".git/inside.mp4", "../private.mp4"] {
                let resp = app
                    .clone()
                    .oneshot(raw_get(path, Some("bytes=0-9")))
                    .await
                    .unwrap();
                assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{path}");
                // The player reads this reason as a file it cannot reach from here.
                assert_eq!(
                    header(&resp, dux_core::answer::REASON_HEADER),
                    Some("invalid"),
                    "{path}"
                );
                assert_eq!(header(&resp, "content-range"), None, "{path}");
            }
        }

        #[tokio::test]
        async fn open_in_editor_rejects_unknown_key_as_400_and_missing_editor_as_422() {
            let (_tmp, _wt, app) = router_with_session();
            let resp = app
                .clone()
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/open-in-editor",
                    &serde_json::json!({ "path": "hello.txt", "editor": "emacs" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid")
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some("editor")
            );

            let (_tmp_empty, _wt_empty, empty_app) =
                router_with_editors(std::sync::Arc::new(std::sync::Mutex::new(Vec::new())));
            let resp = empty_app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/open-in-editor",
                    &serde_json::json!({ "path": "hello.txt" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("refused")
            );
            assert_eq!(body_json(resp).await["error"], "refused");
        }

        #[tokio::test]
        async fn open_in_editor_answers_422_when_editor_program_is_missing_or_unrunnable() {
            use std::os::unix::fs::PermissionsExt;

            let editors = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let (tmp, _wt, app) = router_with_editors(std::sync::Arc::clone(&editors));
            let missing_cmd = tmp.path().join("no-such-dir").join("true");
            *editors.lock().unwrap() = vec![dux_core::editor::DetectedEditor {
                kind: dux_core::editor::EditorKind::Zed,
                label: "Zed",
                config_key: "zed",
                command: missing_cmd.to_string_lossy().into_owned(),
            }];
            let resp = app
                .clone()
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/open-in-editor",
                    &serde_json::json!({ "path": "hello.txt", "editor": "zed" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("refused")
            );
            let body = body_json(resp).await;
            assert_eq!(body["error"], "refused");
            let msg = body["message"].as_str().unwrap();
            assert!(msg.contains("Zed") && msg.contains("installed"), "{body}");
            assert!(
                body["segments"]
                    .as_array()
                    .is_some_and(|segs| segs.iter().any(|s| s["name"] == "Zed")),
                "{body}"
            );

            if rustix::process::geteuid().is_root() {
                return;
            }
            let non_exec = tmp.path().join("true");
            std::fs::write(&non_exec, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();
            *editors.lock().unwrap() = vec![dux_core::editor::DetectedEditor {
                kind: dux_core::editor::EditorKind::VsCode,
                label: "VS Code",
                config_key: "vscode",
                command: non_exec.to_string_lossy().into_owned(),
            }];
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/open-in-editor",
                    &serde_json::json!({ "path": "hello.txt", "editor": "vscode" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("refused")
            );
            let body = body_json(resp).await;
            assert_eq!(body["error"], "refused");
            let msg = body["message"].as_str().unwrap();
            assert!(
                msg.contains("VS Code") && msg.contains("installed"),
                "{body}"
            );
            assert!(
                body["segments"]
                    .as_array()
                    .is_some_and(|segs| segs.iter().any(|s| s["name"] == "VS Code")),
                "{body}"
            );
        }

        #[tokio::test]
        async fn open_in_editor_answers_404_when_file_vanishes_before_launch() {
            let tmp = tempfile::tempdir().unwrap();
            let choice = dux_core::editor::detect_installed_editors()
                .into_iter()
                .next()
                .expect("stand-in editors exist in test builds");
            let error = dux_core::editor::launch_editor(&choice, &tmp.path().join("hello.txt"))
                .expect_err("launching a missing path must fail with PathMissing");
            let resp = crate::file_routes::open_in_editor_error_response(
                &crate::file_routes::OpenInEditorError::LaunchFailed {
                    label: choice.label,
                    requested_editor: false,
                    error,
                },
                "hello.txt",
            );
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("unknown")
            );
            assert_eq!(
                header(&resp, dux_core::answer::SUBJECT_HEADER),
                Some("file")
            );
            let body = body_json(resp).await;
            assert_eq!(body["error"], "unknown");
            assert!(
                body["segments"]
                    .as_array()
                    .is_some_and(|segs| segs.iter().any(|s| s["name"] == "hello.txt")),
                "{body}"
            );
        }

        #[tokio::test]
        async fn malformed_file_route_bodies_and_queries_answer_400_invalid() {
            let (_tmp, _wt, app) = router_with_session();
            for route in ["read", "write", "create-file", "tree"] {
                let resp = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method("POST")
                            .uri(format!("/api/v1/sessions/s1/files/{route}"))
                            .header("content-type", "application/json")
                            .body(axum::body::Body::from("{bad json"))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{route}");
                assert_eq!(
                    header(&resp, dux_core::answer::REASON_HEADER),
                    Some("invalid"),
                    "{route}"
                );
                assert_eq!(body_json(resp).await["error"], "invalid", "{route}");
            }

            let resp = app
                .oneshot(
                    Request::builder()
                        .method("GET")
                        .uri("/api/v1/sessions/s1/files/raw")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid")
            );
            assert_eq!(body_json(resp).await["error"], "invalid");
        }

        #[tokio::test]
        async fn disk_rejected_file_names_answer_400_invalid_with_their_field() {
            let (_tmp, _wt, app) = router_with_session();
            let too_long = "a".repeat(300);

            for (route, payload, field) in [
                ("read", serde_json::json!({ "path": too_long }), "path"),
                (
                    "create-file",
                    serde_json::json!({ "path": too_long }),
                    "path",
                ),
                (
                    "create-dir",
                    serde_json::json!({ "path": too_long }),
                    "path",
                ),
                (
                    "write",
                    serde_json::json!({ "path": too_long, "content": "x" }),
                    "path",
                ),
                ("info", serde_json::json!({ "path": too_long }), "path"),
                ("delete", serde_json::json!({ "path": too_long }), "path"),
                (
                    "rename",
                    serde_json::json!({ "from": too_long, "to": "dst.txt" }),
                    "from",
                ),
                (
                    "rename",
                    serde_json::json!({ "from": "hello.txt", "to": too_long }),
                    "to",
                ),
                ("tree", serde_json::json!({ "dir": too_long }), "dir"),
                (
                    "open-in-editor",
                    serde_json::json!({ "path": too_long }),
                    "path",
                ),
                ("read", serde_json::json!({ "path": "bad\0name" }), "path"),
            ] {
                let resp = app
                    .clone()
                    .oneshot(json_req(
                        &format!("/api/v1/sessions/s1/files/{route}"),
                        &payload,
                    ))
                    .await
                    .unwrap();
                assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{route} ({field})");
                assert_eq!(
                    header(&resp, dux_core::answer::REASON_HEADER),
                    Some("invalid"),
                    "{route} ({field})"
                );
                assert_eq!(
                    header(&resp, dux_core::client::stated::FIELD_HEADER),
                    Some(field),
                    "{route} ({field})"
                );
                assert_eq!(
                    body_json(resp).await["error"],
                    "invalid",
                    "{route} ({field})"
                );
            }

            let resp = app
                .oneshot(
                    Request::builder()
                        .method("GET")
                        .uri(format!("/api/v1/sessions/s1/files/raw?path={too_long}"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid")
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some("path")
            );
            assert_eq!(body_json(resp).await["error"], "invalid");
        }

        fn init_git_worktree(wt: &std::path::Path) {
            for args in [
                ["init", "-q", "-b", "main"].as_slice(),
                ["config", "user.name", "test"].as_slice(),
                ["config", "user.email", "test@example.com"].as_slice(),
                ["add", "hello.txt"].as_slice(),
                ["commit", "-q", "-m", "initial"].as_slice(),
            ] {
                let status = dux_core::test_git::fixture_git()
                    .args(args)
                    .current_dir(wt)
                    .status()
                    .unwrap();
                assert!(status.success(), "git {args:?} failed");
            }
        }

        async fn assert_link_handled_at_link_itself(app: &axum::Router, link_name: &str) {
            let resp = app
                .clone()
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/info",
                    &serde_json::json!({ "path": link_name }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "info on {link_name}");
            let body = body_json(resp).await;
            assert_eq!(body["kind"], "symlink", "info on {link_name}: {body}");

            for (route, payload) in [
                (
                    "write",
                    serde_json::json!({ "path": link_name, "content": "x" }),
                ),
                ("diff", serde_json::json!({ "path": link_name })),
            ] {
                let resp = app
                    .clone()
                    .oneshot(json_req(
                        &format!("/api/v1/sessions/s1/files/{route}"),
                        &payload,
                    ))
                    .await
                    .unwrap();
                assert_eq!(
                    resp.status(),
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "{route} on {link_name}"
                );
                assert_eq!(
                    header(&resp, dux_core::answer::REASON_HEADER),
                    Some("refused"),
                    "{route} on {link_name}"
                );
                let body = body_json(resp).await;
                assert_eq!(body["error"], "refused", "{route} on {link_name}: {body}");
                assert!(
                    body["message"].as_str().unwrap().contains("symbolic link"),
                    "{route} on {link_name}: {body}"
                );
            }

            let resp = app
                .clone()
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/rename",
                    &serde_json::json!({ "from": "hello.txt", "to": link_name }),
                ))
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "rename onto {link_name}"
            );
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("refused"),
                "rename onto {link_name}"
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some("to"),
                "rename onto {link_name}"
            );
            let body = body_json(resp).await;
            assert_eq!(body["error"], "refused", "rename onto {link_name}: {body}");
            assert!(
                body["message"].as_str().unwrap().contains("already exists"),
                "rename onto {link_name}: {body}"
            );
        }

        #[tokio::test]
        async fn a_symlink_loop_is_handled_at_the_link_and_never_escapes_worktree() {
            let (tmp, wt, app) = router_with_session();
            init_git_worktree(&wt);
            std::os::unix::fs::symlink("loop-b", wt.join("loop-a")).unwrap();
            std::os::unix::fs::symlink("loop-a", wt.join("loop-b")).unwrap();

            assert_link_handled_at_link_itself(&app, "loop-a").await;

            for (route, payload) in [
                ("read", serde_json::json!({ "path": "loop-a" })),
                ("open-in-editor", serde_json::json!({ "path": "loop-a" })),
                ("tree", serde_json::json!({ "dir": "loop-a" })),
            ] {
                let resp = app
                    .clone()
                    .oneshot(json_req(
                        &format!("/api/v1/sessions/s1/files/{route}"),
                        &payload,
                    ))
                    .await
                    .unwrap();
                assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR, "{route}");
                assert_eq!(
                    header(&resp, dux_core::answer::REASON_HEADER),
                    Some("failed"),
                    "{route}"
                );
                let body = body_json(resp).await;
                assert_eq!(body["error"], "failed", "{route}: {body}");
                assert!(
                    !body["message"]
                        .as_str()
                        .unwrap()
                        .contains("leaves this folder"),
                    "{route}: {body}"
                );
            }

            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("GET")
                        .uri("/api/v1/sessions/s1/files/raw?path=loop-a")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("failed")
            );
            assert_eq!(body_json(resp).await["error"], "failed");

            // A symlink that truly points outside still answers 400 invalid ("leaves this folder").
            let outside = tmp.path().join("outside.txt");
            std::fs::write(&outside, "secret\n").unwrap();
            std::os::unix::fs::symlink(&outside, wt.join("escape.txt")).unwrap();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/info",
                    &serde_json::json!({ "path": "escape.txt" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid")
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some("path")
            );
            let body = body_json(resp).await;
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains("leaves this folder"),
                "{body}"
            );
        }

        #[tokio::test]
        async fn a_link_to_an_unreadable_in_folder_target_is_handled_at_the_link_itself() {
            use std::os::unix::fs::PermissionsExt;

            if rustix::process::geteuid().is_root() {
                return;
            }
            let (_tmp, wt, app) = router_with_session();
            init_git_worktree(&wt);
            let locked = wt.join("locked");
            std::fs::create_dir(&locked).unwrap();
            std::fs::write(locked.join("secret.txt"), "secret\n").unwrap();
            std::os::unix::fs::symlink("locked/secret.txt", wt.join("in-link")).unwrap();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

            let result =
                std::panic::AssertUnwindSafe(assert_link_handled_at_link_itself(&app, "in-link"));
            let outcome = futures_util::FutureExt::catch_unwind(result).await;
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
            if let Err(payload) = outcome {
                std::panic::resume_unwind(payload);
            }
        }

        async fn assert_leaves_folder(
            app: &axum::Router,
            route: &str,
            payload: serde_json::Value,
            field: &str,
        ) {
            let resp = app
                .clone()
                .oneshot(json_req(
                    &format!("/api/v1/sessions/s1/files/{route}"),
                    &payload,
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{route} {payload}");
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid"),
                "{route} {payload}"
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some(field),
                "{route} {payload}"
            );
            let body = body_json(resp).await;
            assert_eq!(body["error"], "invalid", "{route} {payload}: {body}");
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains("leaves this folder"),
                "{route} {payload}: {body}"
            );
        }

        async fn assert_raw_leaves_folder(app: &axum::Router, path: &str) {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("GET")
                        .uri(format!("/api/v1/sessions/s1/files/raw?path={path}"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "raw {path}");
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid"),
                "raw {path}"
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some("path"),
                "raw {path}"
            );
            let body = body_json(resp).await;
            assert_eq!(body["error"], "invalid", "raw {path}: {body}");
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains("leaves this folder"),
                "raw {path}: {body}"
            );
        }

        #[tokio::test]
        async fn a_link_to_an_outside_loop_answers_400_invalid_everywhere() {
            let (tmp, wt, app) = router_with_session();
            init_git_worktree(&wt);
            let outside = tmp.path().join("outside");
            std::fs::create_dir(&outside).unwrap();
            std::os::unix::fs::symlink("loop-b", outside.join("loop-a")).unwrap();
            std::os::unix::fs::symlink("loop-a", outside.join("loop-b")).unwrap();
            std::os::unix::fs::symlink(outside.join("loop-a"), wt.join("escape-loop")).unwrap();
            std::os::unix::fs::symlink("hop-two", wt.join("hop-loop")).unwrap();
            std::os::unix::fs::symlink(outside.join("loop-a"), wt.join("hop-two")).unwrap();
            std::os::unix::fs::symlink(outside.join("cross-b"), wt.join("cross-a")).unwrap();
            std::os::unix::fs::symlink(wt.join("cross-a"), outside.join("cross-b")).unwrap();

            for path in ["escape-loop", "hop-loop", "cross-a"] {
                for (route, payload, field) in [
                    ("info", serde_json::json!({ "path": path }), "path"),
                    (
                        "write",
                        serde_json::json!({ "path": path, "content": "x" }),
                        "path",
                    ),
                    ("diff", serde_json::json!({ "path": path }), "path"),
                    ("create-file", serde_json::json!({ "path": path }), "path"),
                    ("create-dir", serde_json::json!({ "path": path }), "path"),
                    (
                        "rename",
                        serde_json::json!({ "from": "hello.txt", "to": path }),
                        "to",
                    ),
                    (
                        "open-in-editor",
                        serde_json::json!({ "path": path }),
                        "path",
                    ),
                    ("tree", serde_json::json!({ "dir": path }), "dir"),
                ] {
                    assert_leaves_folder(&app, route, payload, field).await;
                }
                assert_raw_leaves_folder(&app, path).await;
            }
            // A path through a link to an outside loop is refused on delete and rename source too.
            assert_leaves_folder(
                &app,
                "delete",
                serde_json::json!({ "path": "escape-loop/child" }),
                "path",
            )
            .await;
            assert_leaves_folder(
                &app,
                "rename",
                serde_json::json!({ "from": "escape-loop/child", "to": "dst.txt" }),
                "from",
            )
            .await;
        }

        #[tokio::test]
        async fn a_path_through_a_link_into_an_unreadable_outside_folder_answers_400_invalid() {
            use std::os::unix::fs::PermissionsExt;

            if rustix::process::geteuid().is_root() {
                return;
            }
            let (tmp, wt, app) = router_with_session();
            init_git_worktree(&wt);
            let outside_locked = tmp.path().join("outside-locked");
            std::fs::create_dir(&outside_locked).unwrap();
            let secret = outside_locked.join("secret.txt");
            std::fs::write(&secret, "do not touch\n").unwrap();
            std::os::unix::fs::symlink(&outside_locked, wt.join("escape-dir")).unwrap();
            std::fs::set_permissions(&outside_locked, std::fs::Permissions::from_mode(0o000))
                .unwrap();

            let check = async {
                for path in ["escape-dir/secret.txt", "escape-dir/sub/secret.txt"] {
                    for (route, payload, field) in [
                        ("info", serde_json::json!({ "path": path }), "path"),
                        (
                            "write",
                            serde_json::json!({ "path": path, "content": "pwned" }),
                            "path",
                        ),
                        ("diff", serde_json::json!({ "path": path }), "path"),
                        ("create-file", serde_json::json!({ "path": path }), "path"),
                        ("create-dir", serde_json::json!({ "path": path }), "path"),
                        (
                            "rename",
                            serde_json::json!({ "from": "hello.txt", "to": path }),
                            "to",
                        ),
                        (
                            "rename",
                            serde_json::json!({ "from": path, "to": "moved.txt" }),
                            "from",
                        ),
                        ("delete", serde_json::json!({ "path": path }), "path"),
                        (
                            "open-in-editor",
                            serde_json::json!({ "path": path }),
                            "path",
                        ),
                        ("tree", serde_json::json!({ "dir": path }), "dir"),
                    ] {
                        assert_leaves_folder(&app, route, payload, field).await;
                    }
                    assert_raw_leaves_folder(&app, path).await;
                }
            };
            let outcome =
                futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(check)).await;
            std::fs::set_permissions(&outside_locked, std::fs::Permissions::from_mode(0o755))
                .unwrap();
            if let Err(payload) = outcome {
                std::panic::resume_unwind(payload);
            }
            assert_eq!(std::fs::read_to_string(&secret).unwrap(), "do not touch\n");
        }

        #[tokio::test]
        async fn a_vanished_worktree_answers_404_not_escapes_worktree() {
            let (_tmp, wt, app) = router_with_session();
            std::fs::remove_dir_all(&wt).unwrap();
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/info",
                    &serde_json::json!({ "path": "hello.txt" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("unknown")
            );
            let body = body_json(resp).await;
            assert!(
                !body["message"]
                    .as_str()
                    .unwrap()
                    .contains("leaves this folder"),
                "{body}"
            );
        }

        #[tokio::test]
        async fn overlong_unknown_encoding_name_is_shortened_with_ellipsis() {
            let (_tmp, _wt, app) = router_with_session();
            let long_label = "x".repeat(80);
            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/read",
                    &serde_json::json!({ "path": "hello.txt", "encoding": long_label }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid")
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some("encoding")
            );
            let body = body_json(resp).await;
            let expected = format!("{}…", "x".repeat(64));
            assert!(
                body["segments"]
                    .as_array()
                    .is_some_and(|segs| segs.iter().any(|s| s["name"] == expected)),
                "shortened encoding label must end with '…': {body}"
            );
        }

        #[tokio::test]
        async fn escaping_unresolvable_read_and_returning_info_answer_invalid() {
            let (_tmp, wt, app) = router_with_session();
            let outside = dux_core::test_scratch::ScratchDir::new();
            std::os::unix::fs::symlink(
                outside.path().join("loop-b"),
                outside.path().join("loop-a"),
            )
            .unwrap();
            std::os::unix::fs::symlink(
                outside.path().join("loop-a"),
                outside.path().join("loop-b"),
            )
            .unwrap();
            std::os::unix::fs::symlink(outside.path().join("loop-a"), wt.join("out-loop")).unwrap();
            std::os::unix::fs::symlink(outside.path(), wt.join("out")).unwrap();
            std::os::unix::fs::symlink(wt.join("hello.txt"), outside.path().join("back")).unwrap();

            let resp = app
                .clone()
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/read",
                    &serde_json::json!({ "path": "out-loop" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid")
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some("path")
            );

            let resp = app
                .oneshot(json_req(
                    "/api/v1/sessions/s1/files/info",
                    &serde_json::json!({ "path": "out/back" }),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                header(&resp, dux_core::answer::REASON_HEADER),
                Some("invalid")
            );
            assert_eq!(
                header(&resp, dux_core::client::stated::FIELD_HEADER),
                Some("path")
            );
        }
    }
}
