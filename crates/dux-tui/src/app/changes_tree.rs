//! Folded folders in the changes pane: the rows shown once a folder reported
//! whole is expanded, and the workers that list, stage, unstage or delete one off
//! the UI thread, since a folder can hold tens of thousands of files.

use super::MouseTarget;
use super::mouse_events::wheel_lines;
use super::mouse_targets::cursor_from_single_line_click;
use super::row_card::changes_agent_row;
use super::{
    App, ConfirmFocus, DiscardFileFate, ExpandedFolderSeen, FocusPane, FolderListing, FolderOp,
    FolderOpDone, FullscreenOverlay, InputTarget, ListingStatus, MouseClickTarget,
    PendingFolderListing, PendingFolderOp, PendingPlainDiscard, PromptState, RightSection,
};
use crate::git;
use crate::keybindings::{Action, BindingScope};
use crate::model::ChangedFile;
use crate::statusline::StatusTone;
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, MouseEvent};
use dux_core::engine::{EventReaction, StatusUpdate};
use dux_core::git::ChangesSide;
use dux_core::model::{ChangedFileKind, folder_count_label, total_file_count};
use dux_core::pty::ScrollDirection;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Instant;

/// One row of the changes pane, flattened from the listing and its expanded
/// folders.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ChangesRow<'a> {
    /// A file or folder. `depth` is how many expanded folders it sits inside.
    Entry {
        file: &'a ChangedFile,
        depth: usize,
        expanded: bool,
    },
    /// An expanded folder whose contents a worker is still listing.
    Loading { depth: usize },
    /// An expanded folder whose listing failed.
    Failed { depth: usize, message: &'a str },
}

impl<'a> ChangesRow<'a> {
    /// The file or folder this row stands for, `None` for a placeholder row.
    pub(crate) fn file(&self) -> Option<&'a ChangedFile> {
        match self {
            Self::Entry { file, .. } => Some(file),
            Self::Loading { .. } | Self::Failed { .. } => None,
        }
    }
}

/// Which half of the changes pane a section is, `None` for the commit box.
pub(crate) fn changes_side(section: RightSection) -> Option<ChangesSide> {
    match section {
        RightSection::Staged => Some(ChangesSide::Staged),
        RightSection::Unstaged => Some(ChangesSide::Unstaged),
        RightSection::CommitInput => None,
    }
}

/// How an entry is shaped on screen: a folder's path takes a trailing slash,
/// which is what tells it apart from a file of the same name.
#[derive(Clone, Copy)]
pub(crate) enum EntryShape {
    /// A file or a symbolic link.
    File,
    /// A folder, nested repository, or linked worktree.
    Folder,
}

/// How an entry is named on screen.
pub(crate) fn entry_label(file_path: &str, shape: EntryShape) -> String {
    match shape {
        EntryShape::Folder => format!("{file_path}/"),
        EntryShape::File => file_path.to_string(),
    }
}

/// Whether a changed-file kind is drawn as a folder, with a trailing slash.
pub(crate) fn kind_shape(kind: &ChangedFileKind) -> EntryShape {
    if matches!(
        kind,
        ChangedFileKind::Directory(_)
            | ChangedFileKind::LazyDirectory { .. }
            | ChangedFileKind::NestedRepository
            | ChangedFileKind::LinkedWorktree
    ) {
        EntryShape::Folder
    } else {
        EntryShape::File
    }
}

pub(crate) fn folder_label(file: &ChangedFile) -> String {
    entry_label(&file.path, kind_shape(&file.kind))
}

fn run_plain_folder_discard(
    folder: &Path,
    path: &str,
    folders: &dux_core::engine::DrivenFolders,
    destructive: &dux_core::engine::DestructiveCheck,
    claim: &dux_core::worktree_ops::DestructiveClaim,
) -> Result<(), dux_core::status_text::StatusText> {
    let prepared = dux_core::plain_folder::prepare_delete(folder, path)
        .map_err(|err| dux_core::status_text::StatusText::from(err.into_prose(path)))?;
    let target = prepared.target();
    let driven = if prepared.is_symlink() {
        folders.refusal_unlinking_link(target)
    } else {
        folders.refusal_touching(target)
    };
    if let Some(refused) = driven {
        return Err(refused.prose().into());
    }
    let claims = [claim];
    prepared
        .delete(|| destructive.clear_prose(&claims, "delete"))
        .map_err(|err| err.into_prose(path).into())
}

/// The status key a folder listing's busy and final share, so expanding the
/// same folder again replaces its message rather than stacking a second one.
fn listing_status_key(session_id: &str, side: ChangesSide, dir: &str) -> String {
    format!("changes-folder:{session_id}:{side:?}:{dir}")
}

/// The status key a whole-folder operation's busy and final share.
fn op_status_key(session_id: &str, dir: &str) -> String {
    format!("changes-folder-op:{session_id}:{dir}")
}

/// Where one expanded folder's own row is, for [`App::reconcile_changes_tree`].
enum RowLookup<'a> {
    Found(&'a ChangedFile),
    /// Its parent folder is being listed, so there is no answer yet.
    Unknown,
    Gone,
}

/// Where one row of an expanded section comes from, without borrowing it: the
/// layout is cached across frames, and rows are materialized from it on demand.
#[derive(Clone, Copy, Debug)]
enum RowSlot {
    /// `files[index]` of the listing itself.
    Top { index: usize, expanded: bool },
    /// `children[index]` of the expanded folder `dirs[dir]`.
    Child {
        dir: usize,
        index: usize,
        depth: usize,
        expanded: bool,
    },
    /// The expanded folder `dirs[dir]` is being listed.
    Loading { depth: usize },
    /// The expanded folder `dirs[dir]` failed to list.
    Failed { dir: usize, depth: usize },
}

/// What a cached layout was built from: the agent, the changed-files revision
/// (which moves on every new assignment), the list length (which also catches an
/// in-place change only tests make), and the expansion generation.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LayoutKey {
    session: Option<String>,
    revision: u64,
    list_len: usize,
    generation: u64,
}

/// The cached row layout of one half of the pane.
pub(crate) struct RowsLayout {
    key: LayoutKey,
    dirs: Vec<String>,
    slots: Vec<RowSlot>,
}

fn layout_rows(
    slots: &mut Vec<RowSlot>,
    dirs: &mut Vec<String>,
    files: &[ChangedFile],
    parent: Option<usize>,
    expanded: &HashMap<String, FolderListing>,
    depth: usize,
) {
    for (index, file) in files.iter().enumerate() {
        let listing = file
            .is_expandable()
            .then(|| expanded.get(&file.path))
            .flatten();
        slots.push(match parent {
            None => RowSlot::Top {
                index,
                expanded: listing.is_some(),
            },
            Some(dir) => RowSlot::Child {
                dir,
                index,
                depth,
                expanded: listing.is_some(),
            },
        });
        let Some(listing) = listing else {
            continue;
        };
        dirs.push(file.path.clone());
        let dir = dirs.len() - 1;
        if listing.error.is_some() {
            slots.push(RowSlot::Failed {
                dir,
                depth: depth + 1,
            });
        } else if let Some(children) = listing.children.as_deref() {
            layout_rows(slots, dirs, children, Some(dir), expanded, depth + 1);
        } else {
            slots.push(RowSlot::Loading { depth: depth + 1 });
        }
    }
}

/// The furthest a diff of `visual_lines` wrapped rows scrolls in a pane
/// `height` rows tall: its last row on the pane's last row.
pub(super) fn diff_max_scroll(visual_lines: usize, height: u16) -> usize {
    visual_lines.saturating_sub(usize::from(height.max(1)))
}

/// What a successful commit says; `push_key` is `Some` only when the agent can
/// push, because a standalone agent has no branch and would be refused.
fn commit_success_message(push_key: Option<&str>) -> String {
    match push_key {
        Some(key) => format!("Changes committed successfully. Press {key} to push to remote."),
        None => "Changes committed successfully in this agent's folder.".to_string(),
    }
}

/// Which of the selected agent's git verdicts a changes-panel action needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GitUse {
    /// A change to the repository (stage, discard, commit).
    Mutation,
    /// A read for the changes panel (a diff).
    Read,
}

impl App {
    /// Mark the expansions changed, so the cached row layout rebuilds.
    fn bump_changes_tree(&mut self) {
        self.changes_tree.generation = self.changes_tree.generation.wrapping_add(1);
    }

    /// The key the cached layout of `side` must match.
    fn layout_key(&self, side: ChangesSide) -> LayoutKey {
        let files = self.side_files(side);
        LayoutKey {
            session: self.selected_session().map(|s| s.id.clone()),
            revision: self.engine.changed_files_revision,
            list_len: files.len(),
            generation: self.changes_tree.generation,
        }
    }

    /// Run `read` against the up-to-date layout of `side`, rebuilding it first
    /// when the lists, the expansions or the agent moved.
    fn with_layout<T>(&self, side: ChangesSide, read: impl FnOnce(&RowsLayout) -> T) -> T {
        let key = self.layout_key(side);
        let mut cache = self.changes_tree.rows_cache.borrow_mut();
        let stale = cache.get(&side).is_none_or(|layout| layout.key != key);
        if stale {
            let mut slots = Vec::new();
            let mut dirs = Vec::new();
            if let Some(expanded) = self.expanded_folders(side) {
                layout_rows(
                    &mut slots,
                    &mut dirs,
                    self.side_files(side),
                    None,
                    expanded,
                    0,
                );
            }
            cache.insert(side, RowsLayout { key, dirs, slots });
        }
        read(cache.get(&side).expect("inserted just above"))
    }

    /// True when no folder of `side` is expanded, which is the common case
    /// and needs no layout at all: the rows are the listing, one to one.
    fn nothing_expanded(&self, side: ChangesSide) -> bool {
        self.expanded_folders(side).is_none_or(HashMap::is_empty)
    }

    /// Turn one cached slot back into a row borrowing the lists.
    fn materialize(
        &self,
        side: ChangesSide,
        dirs: &[String],
        slot: RowSlot,
    ) -> Option<ChangesRow<'_>> {
        let files = self.side_files(side);
        let expanded = self.expanded_folders(side);
        let listing = |dir: usize| expanded.and_then(|map| map.get(dirs.get(dir)?));
        Some(match slot {
            RowSlot::Top { index, expanded } => ChangesRow::Entry {
                file: files.get(index)?,
                depth: 0,
                expanded,
            },
            RowSlot::Child {
                dir,
                index,
                depth,
                expanded,
            } => ChangesRow::Entry {
                file: listing(dir)?.children.as_deref()?.get(index)?,
                depth,
                expanded,
            },
            RowSlot::Loading { depth } => ChangesRow::Loading { depth },
            RowSlot::Failed { dir, depth } => ChangesRow::Failed {
                depth,
                message: listing(dir)?.error.as_deref()?,
            },
        })
    }

    /// How many rows `section` shows, expanded folders included.
    pub(crate) fn changes_row_count(&self, section: RightSection) -> usize {
        let Some(side) = changes_side(section) else {
            return 0;
        };
        if self.nothing_expanded(side) {
            return self.side_files(side).len();
        }
        self.with_layout(side, |layout| layout.slots.len())
    }

    /// Row `index` of `section`.
    pub(crate) fn changes_row(
        &self,
        section: RightSection,
        index: usize,
    ) -> Option<ChangesRow<'_>> {
        let side = changes_side(section)?;
        if self.nothing_expanded(side) {
            return self
                .side_files(side)
                .get(index)
                .map(|file| ChangesRow::Entry {
                    file,
                    depth: 0,
                    expanded: false,
                });
        }
        let found = self.with_layout(side, |layout| {
            layout
                .slots
                .get(index)
                .copied()
                .map(|slot| (slot, layout.dirs.clone()))
        });
        let (slot, dirs) = found?;
        self.materialize(side, &dirs, slot)
    }

    /// Rows `start..end` of `section`, which is all a frame draws.
    pub(crate) fn changes_rows_window(
        &self,
        section: RightSection,
        start: usize,
        end: usize,
    ) -> Vec<ChangesRow<'_>> {
        let Some(side) = changes_side(section) else {
            return Vec::new();
        };
        if self.nothing_expanded(side) {
            let files = self.side_files(side);
            let end = end.min(files.len());
            return files
                .get(start.min(end)..end)
                .unwrap_or_default()
                .iter()
                .map(|file| ChangesRow::Entry {
                    file,
                    depth: 0,
                    expanded: false,
                })
                .collect();
        }
        let (slots, dirs) = self.with_layout(side, |layout| {
            let end = end.min(layout.slots.len());
            (
                layout.slots[start.min(end)..end].to_vec(),
                layout.dirs.clone(),
            )
        });
        slots
            .into_iter()
            .filter_map(|slot| self.materialize(side, &dirs, slot))
            .collect()
    }

    /// The listing one half of the pane shows, before any folder is expanded.
    fn side_files(&self, side: ChangesSide) -> &[ChangedFile] {
        match side {
            ChangesSide::Staged => &self.engine.staged_files,
            ChangesSide::Unstaged => &self.engine.unstaged_files,
        }
    }

    /// The expanded folders of the selected agent, for one half of the pane.
    fn expanded_folders(&self, side: ChangesSide) -> Option<&HashMap<String, FolderListing>> {
        let session = self.selected_session()?;
        self.changes_tree
            .by_session
            .get(&session.id)?
            .expanded
            .get(&side)
    }

    /// The rows the pane shows for `section`: the listing, with every expanded
    /// folder's contents under it, all at once for the file search and the
    /// collapsed rail; a frame draws only its window.
    pub(crate) fn changes_rows(&self, section: RightSection) -> Vec<ChangesRow<'_>> {
        self.changes_rows_window(section, 0, usize::MAX)
    }

    /// The row the cursor is on.
    pub(crate) fn selected_changes_row(&self) -> Option<ChangesRow<'_>> {
        self.changes_row(self.right_section, self.files_index)
    }

    /// `Some(expanded)` when the cursor is on a folder that can be expanded,
    /// which is what decides the Enter key's word in the hints.
    pub(crate) fn selected_folder_expanded(&self) -> Option<bool> {
        match self.selected_changes_row()? {
            ChangesRow::Entry { file, expanded, .. } if file.is_expandable() => Some(expanded),
            _ => None,
        }
    }

    /// Name what the diff key does on the row under the cursor: on a folder it
    /// expands or collapses, and on a repository of its own it does nothing, so
    /// its hint is dropped; the key itself is found by action, not by name.
    pub(crate) fn name_the_folder_key(&self, hints: &mut Vec<(String, &'static str)>) {
        let diff_key = self.bindings.label_for(Action::OpenDiff);
        let Some(position) = hints.iter().position(|(key, _)| *key == diff_key) else {
            return;
        };
        match self.selected_changed_file().map(|file| &file.kind) {
            Some(ChangedFileKind::Directory { .. } | ChangedFileKind::LazyDirectory { .. }) => {
                let expanded = self.selected_folder_expanded().unwrap_or(false);
                hints[position].1 = if expanded { "Collapse" } else { "Expand" };
            }
            Some(ChangedFileKind::NestedRepository | ChangedFileKind::LinkedWorktree) => {
                hints.remove(position);
            }
            Some(ChangedFileKind::Symlink) if self.selected_session_is_plain_folder() => {
                hints.remove(position);
            }
            Some(ChangedFileKind::File | ChangedFileKind::Symlink) | None => {}
        }
    }

    /// Enter on a folder row: expand it, or collapse it when it is expanded.
    /// Answers `false` on a file so the caller opens its diff instead; a folder
    /// never gets a diff, which would read a directory as a file.
    pub(crate) fn toggle_selected_folder(&mut self) -> bool {
        let Some(row) = self.selected_changes_row() else {
            return false;
        };
        let (path, kind, expanded, non_utf8_name) = match row {
            ChangesRow::Entry { file, expanded, .. } if file.is_folder() => (
                file.path.clone(),
                file.kind.clone(),
                expanded,
                file.non_utf8_name,
            ),
            ChangesRow::Entry { .. } => return false,
            // A placeholder row stands for nothing to open.
            ChangesRow::Loading { .. } | ChangesRow::Failed { .. } => return true,
        };
        let Some(side) = changes_side(self.right_section) else {
            return true;
        };
        let Some(session_id) = self.selected_session().map(|s| s.id.clone()) else {
            return true;
        };
        let seen = match kind {
            ChangedFileKind::Directory(contents) => ExpandedFolderSeen::Git(contents),
            ChangedFileKind::LazyDirectory { .. } => ExpandedFolderSeen::Plain {
                revision: self.engine.changed_files_revision,
            },
            ChangedFileKind::NestedRepository => {
                self.set_info(dux_core::status_text![
                    q(format!("{path}/")),
                    " is a repository of its own, so git does not look inside it and \
                     there is nothing of this worktree's in it to list. Its row stages, unstages \
                     and deletes it whole."
                ]);
                return true;
            }
            ChangedFileKind::LinkedWorktree => {
                self.set_info(dux_core::status_text![
                    q(format!("{path}/")),
                    " is a worktree of this same repository, so its changes are its \
                     own and git does not list them here. Manage it from the worktree manager."
                ]);
                return true;
            }
            ChangedFileKind::File | ChangedFileKind::Symlink => return false,
        };
        if expanded {
            self.collapse_folder(&session_id, side, &path);
            return true;
        }
        if non_utf8_name {
            self.set_status_text(
                StatusTone::Error,
                dux_core::status_text![
                    "Cannot open ",
                    q(format!("{path}/")),
                    ": its name on disk is not valid UTF-8, so dux cannot address it safely."
                ],
            );
            return true;
        }
        let Some(seq) = self.spawn_selected_folder_listing(&session_id, side, &path, &seen) else {
            return true;
        };
        self.changes_tree
            .by_session
            .entry(session_id)
            .or_default()
            .expanded
            .entry(side)
            .or_default()
            .insert(
                path,
                FolderListing {
                    children: None,
                    pending_seq: Some(seq),
                    error: None,
                    seen,
                },
            );
        self.bump_changes_tree();
        true
    }

    fn spawn_selected_folder_listing(
        &mut self,
        session_id: &str,
        side: ChangesSide,
        path: &str,
        seen: &ExpandedFolderSeen,
    ) -> Option<u64> {
        match seen {
            ExpandedFolderSeen::Git(_) => {
                // Listing a folder is a read of the worktree, through the same gate the
                // diff uses.
                let worktree = self.diff_worktree_for_selection()?;
                Some(self.spawn_folder_listing(
                    session_id,
                    worktree,
                    side,
                    path,
                    ListingStatus::Announced,
                ))
            }
            ExpandedFolderSeen::Plain { .. } => {
                let folder = self
                    .engine
                    .session_git_access(session_id)
                    .filter(dux_core::engine::SessionGitAccess::lists_plain_folder)
                    .map(|access| access.directory().to_path_buf())?;
                Some(self.spawn_plain_folder_listing(
                    session_id,
                    folder,
                    side,
                    path,
                    ListingStatus::Announced,
                ))
            }
        }
    }

    /// Forget an expanded folder and every folder expanded inside it.
    fn collapse_folder(&mut self, session_id: &str, side: ChangesSide, dir: &str) {
        let Some(map) = self
            .changes_tree
            .by_session
            .get_mut(session_id)
            .and_then(|tree| tree.expanded.get_mut(&side))
        else {
            return;
        };
        let inside = format!("{dir}/");
        map.retain(|path, _| path != dir && !path.starts_with(&inside));
        self.bump_changes_tree();
        self.clamp_files_cursor();
    }

    /// Ask a worker for one folder's contents. An announced `status` raises a
    /// keyed busy and a final for it; a quiet refresh of a folder already on
    /// screen does neither, because the rows it replaces are still there to read.
    fn spawn_folder_listing(
        &mut self,
        session_id: &str,
        worktree: PathBuf,
        side: ChangesSide,
        dir: &str,
        status: ListingStatus,
    ) -> u64 {
        self.changes_tree.listing_seq = self.changes_tree.listing_seq.wrapping_add(1);
        let seq = self.changes_tree.listing_seq;
        let status_key =
            (status == ListingStatus::Announced).then(|| listing_status_key(session_id, side, dir));
        if let Some(key) = &status_key {
            self.changes_tree
                .listing_status_owner
                .insert(key.clone(), seq);
            self.engine.register_status_key(key);
            self.status.set(
                Instant::now(),
                Some(key.clone()),
                StatusTone::Busy,
                dux_core::status_text!["Listing what is inside ", q(format!("{dir}/")), "\u{2026}"],
            );
        }
        let (tx, rx) = mpsc::channel();
        let worker_dir = dir.to_string();
        // A thread that fails to start drops `tx`, which the drain reads as a
        // failed listing, so the busy above still reaches a final.
        let _ = thread::Builder::new()
            .name("dux-changes-folder".into())
            .spawn(move || {
                // A folder expansion: a git child stopped at its deadline says
                // only that, since nothing fetches the folder again by itself.
                let answer =
                    git::as_folder_read(|| git::changed_dir_children(&worktree, &worker_dir, side))
                        .map_err(|err| format!("{err:#}"));
                let _ = tx.send(answer);
            });
        self.changes_tree
            .pending_listings
            .push(PendingFolderListing {
                session_id: session_id.to_string(),
                side,
                dir: dir.to_string(),
                seq,
                status_key,
                rx,
            });
        seq
    }

    /// Ask a worker for one level inside a plain folder (dux-created standalone
    /// folder with no git repo), sharing the engine's line-count cache.
    fn spawn_plain_folder_listing(
        &mut self,
        session_id: &str,
        folder: PathBuf,
        side: ChangesSide,
        dir: &str,
        status: ListingStatus,
    ) -> u64 {
        self.changes_tree.listing_seq = self.changes_tree.listing_seq.wrapping_add(1);
        let seq = self.changes_tree.listing_seq;
        let status_key =
            (status == ListingStatus::Announced).then(|| listing_status_key(session_id, side, dir));
        if let Some(key) = &status_key {
            self.changes_tree
                .listing_status_owner
                .insert(key.clone(), seq);
            self.engine.register_status_key(key);
            self.status.set(
                Instant::now(),
                Some(key.clone()),
                StatusTone::Busy,
                dux_core::status_text!["Listing what is inside ", q(format!("{dir}/")), "\u{2026}"],
            );
        }
        let (tx, rx) = mpsc::channel();
        let worker_dir = dir.to_string();
        let cache = self.engine.plain_folder_line_count_cache();
        let max_bytes = self.engine.plain_folder_line_count_max_bytes();
        let _ = thread::Builder::new()
            .name("dux-plain-folder".into())
            .spawn(move || {
                let answer = dux_core::plain_folder::list_level_cached(
                    &folder,
                    &worker_dir,
                    max_bytes,
                    Some(&cache),
                )
                .map_err(|err| err.to_string());
                let _ = tx.send(answer);
            });
        self.changes_tree
            .pending_listings
            .push(PendingFolderListing {
                session_id: session_id.to_string(),
                side,
                dir: dir.to_string(),
                seq,
                status_key,
                rx,
            });
        seq
    }

    /// Fold every finished folder listing and folder operation into the pane.
    /// Called once per run-loop tick with the other drains.
    pub(crate) fn drain_changes_tree_work(&mut self) {
        // The row under the cursor, by path: a listing that lands can add or
        // remove rows above it, and the cursor follows the row, not its index.
        let anchor = self.selected_changed_file().map(|file| file.path.clone());
        let listed = self.drain_folder_listings();
        let operated = self.drain_folder_ops();
        let discarded = self.drain_plain_discards();
        if listed || operated || discarded {
            self.mark_frame_dirty();
        }
        if listed {
            self.reconcile_changes_tree();
            if let Some(path) = anchor
                && let Some(index) = self
                    .changes_rows(self.right_section)
                    .iter()
                    .position(|row| row.file().is_some_and(|file| file.path == path))
            {
                self.files_index = index;
            }
            self.clamp_files_cursor();
        }
    }

    fn drain_folder_listings(&mut self) -> bool {
        let mut landed = Vec::new();
        let mut index = 0;
        while index < self.changes_tree.pending_listings.len() {
            let answer = match self.changes_tree.pending_listings[index].rx.try_recv() {
                Ok(answer) => answer,
                Err(mpsc::TryRecvError::Empty) => {
                    index += 1;
                    continue;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err("the worker listing it stopped before answering".to_string())
                }
            };
            let pending = self.changes_tree.pending_listings.remove(index);
            landed.push((pending, answer));
        }
        let any = !landed.is_empty();
        for (pending, answer) in landed {
            self.apply_folder_listing(&pending, answer);
        }
        any
    }

    fn apply_folder_listing(
        &mut self,
        pending: &PendingFolderListing,
        answer: Result<Vec<ChangedFile>, String>,
    ) {
        // Only the listing that raised the key's busy may finish or clear it:
        // a newer listing of the same folder shares the key.
        let owns_status = pending.status_key.as_ref().is_some_and(|key| {
            self.changes_tree.listing_status_owner.get(key) == Some(&pending.seq)
        });
        if owns_status && let Some(key) = &pending.status_key {
            self.changes_tree.listing_status_owner.remove(key);
        }
        let status_key = pending.status_key.clone().filter(|_| owns_status);
        let entry = self
            .changes_tree
            .by_session
            .get_mut(&pending.session_id)
            .and_then(|tree| tree.expanded.get_mut(&pending.side))
            .and_then(|map| map.get_mut(&pending.dir))
            .filter(|entry| entry.pending_seq == Some(pending.seq));
        let Some(entry) = entry else {
            // Collapsed, or asked for again, while the worker ran: nothing on
            // screen waits for this answer, so retire its spinner quietly when
            // the spinner is its own.
            if let Some(key) = &status_key {
                self.status.clear(key, None);
            }
            return;
        };
        entry.pending_seq = None;
        let is_plain = matches!(entry.seen, ExpandedFolderSeen::Plain { .. });
        let label = format!("{}/", pending.dir);
        let message = match answer {
            Ok(children) => {
                let folders = children.iter().filter(|c| c.is_folder()).count();
                let files = children.len() - folders;
                let total = total_file_count(&children);
                entry.children = Some(children);
                entry.error = None;
                let summary: dux_core::status_text::StatusText = if is_plain {
                    if folders == 0 && files == 0 {
                        dux_core::status_text!["Expanded ", q(label), ": folder is empty."]
                    } else {
                        dux_core::status_text![
                            "Expanded ",
                            q(label),
                            format!(
                                ": {} and {} directly inside.",
                                dux_core::model::count_words(folders, "folder", "folders"),
                                dux_core::model::count_words(files, "file", "files"),
                            )
                        ]
                    }
                } else {
                    dux_core::status_text![
                        "Expanded ",
                        q(label),
                        format!(
                            ": {} and {} directly inside, {} in all.",
                            dux_core::model::count_words(folders, "folder", "folders"),
                            dux_core::model::count_words(files, "file", "files"),
                            dux_core::model::count_words(total, "file", "files"),
                        )
                    ]
                };
                (StatusTone::Info, summary)
            }
            Err(err) => {
                entry.error = Some(err.clone());
                (
                    StatusTone::Error,
                    dux_core::status_text![
                        "Could not list what is inside ",
                        q(label),
                        format!(
                            ": {}. Collapse it and expand it again to retry.",
                            err.trim().trim_end_matches('.')
                        )
                    ],
                )
            }
        };
        // The folder's rows changed (its contents, or why they failed).
        self.bump_changes_tree();
        if let Some(key) = status_key {
            self.status
                .set(Instant::now(), Some(key), message.0, message.1);
        }
    }

    /// Bring the selected agent's expanded folders in line with the listing: a
    /// folder no longer a folded row is forgotten, and one whose count moved is
    /// listed again quietly; called after every applied changed-files read and listing.
    pub(crate) fn reconcile_changes_tree(&mut self) {
        let Some(session_id) = self.selected_session().map(|s| s.id.clone()) else {
            return;
        };
        if self.changes_tree.lists_for.as_deref() != Some(session_id.as_str()) {
            return;
        }
        let Some(tree) = self.changes_tree.by_session.get(&session_id) else {
            return;
        };
        let mut drops: Vec<(ChangesSide, String)> = Vec::new();
        let mut refreshes: Vec<(ChangesSide, String, ExpandedFolderSeen)> = Vec::new();
        let current_revision = self.engine.changed_files_revision;
        for (side, map) in &tree.expanded {
            let top = self.side_files(*side);
            for (dir, listing) in map {
                match find_folder_row(top, map, dir) {
                    RowLookup::Found(row) if row.is_expandable() => {
                        let target_seen = match &row.kind {
                            ChangedFileKind::Directory(contents) => {
                                Some(ExpandedFolderSeen::Git(contents.clone()))
                            }
                            ChangedFileKind::LazyDirectory { .. } => {
                                Some(ExpandedFolderSeen::Plain {
                                    revision: current_revision,
                                })
                            }
                            _ => None,
                        };
                        if let Some(now) = target_seen
                            && now != listing.seen
                            && listing.pending_seq.is_none()
                        {
                            refreshes.push((*side, dir.clone(), now));
                        }
                    }
                    RowLookup::Found(_) | RowLookup::Gone => drops.push((*side, dir.clone())),
                    RowLookup::Unknown => {}
                }
            }
        }
        for (side, dir) in drops {
            self.collapse_folder(&session_id, side, &dir);
        }
        if refreshes.is_empty() {
            return;
        }
        let Some(access) = self.engine.session_git_access(&session_id) else {
            return;
        };
        let directory = access.directory().to_path_buf();
        let can_read_git = access.changes_panel_works();
        let can_read_plain = access.lists_plain_folder() && self.changes_pane_is_visible();
        for (side, dir, seen) in refreshes {
            let seq = match &seen {
                ExpandedFolderSeen::Git(_) if can_read_git => self.spawn_folder_listing(
                    &session_id,
                    directory.clone(),
                    side,
                    &dir,
                    ListingStatus::Silent,
                ),
                ExpandedFolderSeen::Plain { .. } if can_read_plain => self
                    .spawn_plain_folder_listing(
                        &session_id,
                        directory.clone(),
                        side,
                        &dir,
                        ListingStatus::Silent,
                    ),
                _ => continue,
            };
            if let Some(entry) = self
                .changes_tree
                .by_session
                .get_mut(&session_id)
                .and_then(|tree| tree.expanded.get_mut(&side))
                .and_then(|map| map.get_mut(&dir))
            {
                entry.pending_seq = Some(seq);
                entry.seen = seen;
            }
        }
    }

    /// Stage, unstage or delete a whole folder on a worker, with a keyed busy and
    /// a final that says what happened; the changed files are read again once it
    /// finishes.
    pub(crate) fn start_folder_op(&mut self, op: FolderOp, folder: &ChangedFile) {
        let Some(session_id) = self.selected_session().map(|s| s.id.clone()) else {
            self.set_error("Select an agent first: a folder belongs to an agent's worktree.");
            return;
        };
        let Some(worktree) = self.changes_worktree_for_selection() else {
            return;
        };
        let label = folder_label(folder);
        let count_words = folder_count_label(folder).unwrap_or_else(|| "1 file".to_string());
        let status_key = op_status_key(&session_id, &folder.path);
        if self
            .changes_tree
            .pending_ops
            .iter()
            .any(|pending| pending.status_key == status_key)
        {
            self.set_status_text(
                StatusTone::Info,
                dux_core::status_text![
                    q(label),
                    " is already being changed. Wait for that to finish before asking again."
                ],
            );
            return;
        }
        // Held for as long as the worker runs, like every other worktree
        // operation: a removal waits for it, and one already under way refuses it.
        let what = match op {
            FolderOp::Stage => "stage the folder",
            FolderOp::Unstage => "unstage the folder",
            FolderOp::Delete => "delete the folder's files",
        };
        let hold = match self.row_hold_for_git_change(&session_id, &worktree, what) {
            Some(Ok(hold)) => hold,
            Some(Err(refused)) => {
                self.set_engine_error(&refused);
                return;
            }
            None => return,
        };
        // A delete claims the folder first, asks the occupancy question under the
        // claim, and its worker clears the claim right before deleting; claiming
        // before any status keeps a refusal a plain error with no busy left open.
        let target = worktree.join(&folder.path);
        let _ui_thread = dux_core::engine::destructive_guard::engine_thread();
        let claim = if op == FolderOp::Delete {
            match self.engine.worktree_ops().claim_for_destructive_as(
                &target,
                std::time::Duration::ZERO,
                "a changes-pane delete",
            ) {
                Ok(claim) => Some(claim),
                Err(reason) => {
                    self.set_error(reason.prose("delete", &target));
                    return;
                }
            }
        } else {
            None
        };
        let busy = folder_op_busy(op, &label, &count_words);
        self.engine.register_status_key(&status_key);
        self.status.set(
            Instant::now(),
            Some(status_key.clone()),
            StatusTone::Busy,
            busy,
        );

        let (tx, rx) = mpsc::channel();
        let path = folder.path.clone();
        // What lives there (a standalone agent, another agent's worktree, a
        // project, something dux started) is asked of the engine's state here; the
        // blocking part of the answer is read on the worker.
        let destructive = self.engine.destructive_check(&target);
        let driven = if op == FolderOp::Delete {
            self.engine
                .admit_write(&dux_core::engine::RowChange::NoRow)
                .unwrap_or_default()
        } else {
            dux_core::engine::DrivenFolders::default()
        };
        let confirmed = confirmed_entry(folder);
        let folder_check = self.folder_check_of(&session_id);
        // In line with every other git change to this worktree, from either
        // surface: it runs after the ones asked for before it.
        let ticket = dux_core::changes_lane::ticket(&worktree);
        let (watch, late_key) = (destructive.clone(), status_key.clone());
        let work = move |turn| {
            let (_hold, _turn) = (hold, turn);
            confirm_folder(folder_check.as_ref(), what)?;
            run_folder_op(
                op,
                &worktree,
                path,
                confirmed,
                &driven,
                &destructive,
                claim.as_ref(),
            )
        };
        spawn_folder_op(op, watch, ticket, late_key, tx, work);
        self.changes_tree.pending_ops.push(PendingFolderOp {
            session_id,
            op,
            label,
            count_words,
            repository: folder.kind == ChangedFileKind::NestedRepository,
            status_key,
            rx,
        });
    }

    /// Permanently delete a file, folder, or symbolic link inside a dux-created
    /// plain folder off the UI thread, through the same engine checks and
    /// refusals the web Changes pane uses.
    pub(crate) fn start_plain_folder_discard(&mut self, file_path: &str, kind: &ChangedFileKind) {
        let Some((session_id, folder)) = self.plain_folder_discard_target(file_path) else {
            return;
        };
        let label = entry_label(file_path, kind_shape(kind));
        let status_key = op_status_key(&session_id, file_path);
        if self
            .changes_tree
            .pending_plain_discards
            .iter()
            .any(|pending| pending.status_key == status_key)
        {
            self.set_status_text(
                StatusTone::Info,
                dux_core::status_text![
                    q(label),
                    " is already being deleted. Wait for that to finish before asking again."
                ],
            );
            return;
        }
        let hold = match self.row_hold_for_git_change(&session_id, &folder, "delete the file") {
            Some(Ok(hold)) => hold,
            Some(Err(refused)) => {
                self.set_engine_error(&refused);
                return;
            }
            None => return,
        };
        let folders = match self
            .engine
            .admit_write(&dux_core::engine::RowChange::Agent(session_id.clone()))
        {
            Ok(folders) => folders,
            Err(driven) => {
                self.set_error(driven.prose());
                return;
            }
        };
        let target = folder.join(file_path);
        let _ui_thread = dux_core::engine::destructive_guard::engine_thread();
        let claim = match self.engine.worktree_ops().claim_for_destructive_as(
            &target,
            std::time::Duration::ZERO,
            "a changes-pane delete",
        ) {
            Ok(claim) => claim,
            Err(reason) => {
                self.set_error(reason.prose("delete", &target));
                return;
            }
        };
        let destructive = self.engine.destructive_check(&target);
        self.engine.register_status_key(&status_key);
        self.status.set(
            Instant::now(),
            Some(status_key.clone()),
            StatusTone::Busy,
            dux_core::status_text!["Deleting ", q(label.clone()), "\u{2026}"],
        );
        let (tx, rx) = mpsc::channel();
        let path = file_path.to_string();
        let late_key = status_key.clone();
        let _ = thread::Builder::new()
            .name("dux-plain-discard".into())
            .spawn(move || {
                let guarded = destructive.clone();
                let outcome = guarded
                    .unless_silent(
                        dux_core::folder_wait::Doing::Deleting,
                        Some(late_key),
                        move || {
                            let _hold = hold;
                            run_plain_folder_discard(&folder, &path, &folders, &destructive, &claim)
                        },
                    )
                    .unwrap_or_else(|silent| Err(dux_core::status_text::StatusText::from(silent)));
                let _ = tx.send(outcome);
            });
        self.changes_tree
            .pending_plain_discards
            .push(PendingPlainDiscard {
                session_id,
                label,
                status_key,
                rx,
            });
    }

    fn plain_folder_discard_target(&mut self, file_path: &str) -> Option<(String, PathBuf)> {
        let Some(session_id) = self.selected_session().map(|s| s.id.clone()) else {
            self.set_error("Select an agent first: a file belongs to an agent's folder.");
            return None;
        };
        if !dux_core::model::is_lexically_normal_path(file_path) {
            self.set_status_text(
                StatusTone::Error,
                dux_core::plain_folder::PlainFolderDeleteError::InvalidPath
                    .into_prose(file_path)
                    .into(),
            );
            return None;
        }
        if file_path == dux_core::agent_folders::MARKER_FILE_NAME {
            self.set_status_text(
                StatusTone::Error,
                dux_core::plain_folder::PlainFolderDeleteError::ProtectedMarker
                    .into_prose(file_path)
                    .into(),
            );
            return None;
        }
        let Some(access) = self.engine.session_git_access(&session_id) else {
            self.set_error("Select an agent first: a file belongs to an agent's folder.");
            return None;
        };
        if !access.lists_plain_folder() {
            self.set_status_text(
                StatusTone::Error,
                dux_core::plain_folder::discard_refusal_prose().into(),
            );
            return None;
        }
        Some((session_id, access.directory().to_path_buf()))
    }

    fn drain_plain_discards(&mut self) -> bool {
        let mut landed = Vec::new();
        let mut index = 0;
        while index < self.changes_tree.pending_plain_discards.len() {
            let outcome = match self.changes_tree.pending_plain_discards[index]
                .rx
                .try_recv()
            {
                Ok(outcome) => outcome,
                Err(mpsc::TryRecvError::Empty) => {
                    index += 1;
                    continue;
                }
                Err(mpsc::TryRecvError::Disconnected) => Err(
                    "The worker deleting the file stopped before answering. Refresh and try again."
                        .into(),
                ),
            };
            landed.push((
                self.changes_tree.pending_plain_discards.remove(index),
                outcome,
            ));
        }
        let any = !landed.is_empty();
        let mut reload = false;
        for (pending, outcome) in landed {
            let (tone, message): (StatusTone, dux_core::status_text::StatusText) = match outcome {
                Ok(()) => {
                    if self.selected_session().map(|s| s.id.as_str())
                        == Some(pending.session_id.as_str())
                    {
                        reload = true;
                    }
                    (
                        StatusTone::Info,
                        dux_core::plain_folder::discard_done_prose(
                            dux_core::plain_folder::PlainDiscardTarget::One(&pending.label),
                        )
                        .into(),
                    )
                }
                Err(message) => (StatusTone::Error, message),
            };
            self.status
                .set(Instant::now(), Some(pending.status_key), tone, message);
        }
        if reload {
            self.reload_changed_files();
        }
        any
    }

    fn drain_folder_ops(&mut self) -> bool {
        let mut landed = Vec::new();
        let mut index = 0;
        while index < self.changes_tree.pending_ops.len() {
            let outcome = match self.changes_tree.pending_ops[index].rx.try_recv() {
                Ok(outcome) => outcome,
                Err(mpsc::TryRecvError::Empty) => {
                    index += 1;
                    continue;
                }
                Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!(
                    "the worker running it stopped before answering"
                )),
            };
            landed.push((self.changes_tree.pending_ops.remove(index), outcome));
        }
        let any = !landed.is_empty();
        let mut reload = false;
        for (pending, outcome) in landed {
            let (tone, message) = self.folder_op_outcome_status(&pending, outcome);
            self.status.set_scoped(
                Instant::now(),
                Some(pending.status_key),
                tone,
                message,
                dux_core::statusline::StatusScope::All,
                dux_core::statusline::Stickiness::Dismisses,
            );
            reload |= self
                .selected_session()
                .is_some_and(|session| session.id == pending.session_id);
        }
        if reload {
            self.reload_changed_files();
        }
        any
    }
}

/// Find the row an expanded folder hangs from: a row of the listing itself,
/// or a row inside its parent folder's listing.
fn find_folder_row<'a>(
    top: &'a [ChangedFile],
    expanded: &'a HashMap<String, FolderListing>,
    dir: &str,
) -> RowLookup<'a> {
    if let Some(row) = top.iter().find(|file| file.path == dir) {
        return RowLookup::Found(row);
    }
    let Some((parent, _)) = dir.rsplit_once('/') else {
        return RowLookup::Gone;
    };
    match expanded.get(parent) {
        Some(listing) => match listing.children.as_deref() {
            Some(children) => children
                .iter()
                .find(|file| file.path == dir)
                .map_or(RowLookup::Gone, RowLookup::Found),
            None => RowLookup::Unknown,
        },
        None => RowLookup::Gone,
    }
}

/// The spinner's sentence while `op` runs on the folder `label`.
fn folder_op_busy(
    op: FolderOp,
    label: &str,
    count_words: &str,
) -> dux_core::status_text::StatusText {
    match op {
        FolderOp::Stage => {
            dux_core::status_text!["Staging ", q(label), format!(" ({count_words})\u{2026}")]
        }
        FolderOp::Unstage => {
            dux_core::status_text!["Unstaging ", q(label), format!(" ({count_words})\u{2026}")]
        }
        FolderOp::Delete => {
            dux_core::status_text!["Deleting ", q(label), format!(" ({count_words})\u{2026}")]
        }
    }
}

/// What the user confirmed they were deleting, which the delete refuses if the
/// folder is no longer that; the file count is what the delete refuses to exceed.
fn confirmed_entry(folder: &ChangedFile) -> git::ConfirmedEntry {
    match &folder.kind {
        ChangedFileKind::NestedRepository => git::ConfirmedEntry::Repository,
        ChangedFileKind::Directory(contents) => git::ConfirmedEntry::Folder {
            files: contents.deletable_files(),
        },
        ChangedFileKind::File
        | ChangedFileKind::Symlink
        | ChangedFileKind::LinkedWorktree
        | ChangedFileKind::LazyDirectory { .. } => git::ConfirmedEntry::Folder {
            files: folder.file_count(),
        },
    }
}

impl App {
    fn folder_op_outcome_status(
        &self,
        pending: &PendingFolderOp,
        outcome: anyhow::Result<FolderOpDone>,
    ) -> (StatusTone, dux_core::status_text::StatusText) {
        let label = &pending.label;
        let count = &pending.count_words;
        match (pending.op, outcome) {
            (FolderOp::Stage, Ok(_)) if pending.repository => (
                StatusTone::Info,
                dux_core::status_text![
                    "Staged ",
                    q(label),
                    " as a link to the repository inside it (a submodule-style entry \
                     recording its current commit), not as its files."
                ],
            ),
            (FolderOp::Stage, Ok(done)) if done.report.left_anything_out() => (
                StatusTone::Info,
                dux_core::status_text![
                    "Staged ",
                    q(label),
                    format!(
                        " without the repositories inside it: left out {}, which staging \
                         would record as links to repositories, not as files.",
                        done.report.left_out_words()
                    )
                ],
            ),
            (FolderOp::Stage, Ok(_)) => (
                StatusTone::Info,
                dux_core::status_text![
                    "Staged ",
                    q(label),
                    format!(" ({count}): the whole folder is in the staged changes now.")
                ],
            ),
            (FolderOp::Unstage, Ok(_)) => (
                StatusTone::Info,
                dux_core::status_text![
                    "Unstaged ",
                    q(label),
                    format!(" ({count}): the whole folder is back in the unstaged changes.")
                ],
            ),
            (FolderOp::Delete, Ok(_)) if pending.repository => (
                StatusTone::Info,
                dux_core::status_text![
                    "Deleted ",
                    q(label),
                    ", a repository of its own, with its history. This cannot be undone."
                ],
            ),
            // What actually went, which may be fewer than the dialog said.
            (FolderOp::Delete, Ok(done)) => (
                StatusTone::Info,
                dux_core::status_text![
                    "Deleted the untracked files in ",
                    q(label),
                    format!(
                        " ({}). Files the repository ignores and repositories of their \
                         own inside it are kept. This cannot be undone.",
                        dux_core::model::count_words(done.deleted_files, "file", "files")
                    )
                ],
            ),
            (op, Err(err)) => {
                if let Some(refusal) = self.engine_refusal_status(&err) {
                    return (StatusTone::Error, refusal);
                }
                let verb = match op {
                    FolderOp::Stage => "stage",
                    FolderOp::Unstage => "unstage",
                    FolderOp::Delete => "delete",
                };
                let plain = format!("{err:#}");
                (
                    StatusTone::Error,
                    dux_core::status_text![
                        format!("Could not {verb} "),
                        q(label),
                        format!(": {}.", plain.trim().trim_end_matches('.'))
                    ],
                )
            }
        }
    }

    fn handle_files_search_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_files_search();
                return;
            }
            KeyCode::Enter => {
                self.files_search_active = false;
                return;
            }
            _ => {}
        }
        if self.files_search.handle_key(key) {
            let query = self.files_search.text.clone();
            let found_match = self.update_files_search(query);
            if !found_match && self.has_files_search() {
                self.set_info("No file matches the current search.");
            }
        }
    }

    pub(super) fn handle_files_key(&mut self, key: KeyEvent) -> Result<()> {
        if self.files_search_active {
            self.handle_files_search_key(key);
            return Ok(());
        }

        if let Some(action) = self.bindings.lookup(&key, BindingScope::Files) {
            if changes_agent_row(action) && self.refuse_row_change() {
                return Ok(());
            }
            match action {
                Action::MoveDown if self.right_section != RightSection::CommitInput => {
                    let len = self.current_files_len();
                    if self.files_index + 1 < len {
                        self.files_index += 1;
                    }
                }
                Action::MoveUp
                    if self.right_section != RightSection::CommitInput && self.files_index > 0 =>
                {
                    self.files_index -= 1;
                }
                Action::StageUnstage if self.right_section != RightSection::CommitInput => {
                    self.toggle_stage_selected_file()?;
                }
                Action::CommitChanges => {
                    if self.selected_session_is_plain_folder() {
                        let _ = self.changes_worktree_for_selection();
                    } else if !self.engine.staged_files.is_empty() {
                        self.execute_commit()?;
                    }
                }
                Action::OpenDiff => {
                    if self.right_section == RightSection::CommitInput {
                        if !self.engine.staged_files.is_empty() && !self.refuse_row_change() {
                            self.input_target = InputTarget::CommitMessage;
                        }
                    } else {
                        self.open_diff_for_selected_file();
                    }
                }
                Action::DiscardChanges if self.right_section != RightSection::CommitInput => {
                    self.confirm_discard_selected_file();
                }
                Action::EngageCommitInput => {
                    if self.selected_session_is_plain_folder() {
                        let _ = self.changes_worktree_for_selection();
                    } else if !self.engine.staged_files.is_empty() {
                        self.input_target = InputTarget::CommitMessage;
                    }
                }
                Action::PushToRemote => {
                    self.push_to_remote()?;
                }
                Action::PullFromRemote => {
                    self.pull_from_remote()?;
                }
                Action::SearchFiles => {
                    self.files_search_active = true;
                }
                Action::SearchNext if !self.advance_files_search_match() => {
                    self.set_info("No active file search matches.");
                }
                _ => {}
            }
        } else if key.code == KeyCode::Esc && self.has_files_search() {
            self.clear_files_search();
        }
        Ok(())
    }

    pub(super) fn handle_commit_input_key(&mut self, key: KeyEvent) {
        // Exit actions are dispatched via bindings; text input stays hardcoded.
        if let Some(Action::ExitCommitInput) = self.bindings.lookup(&key, BindingScope::CommitInput)
        {
            self.input_target = InputTarget::None;
            return;
        }
        // The advertised "empty the focused full-text field" key: the commit pane
        // is such a field, but `TextInput` does not answer the binding, so this does.
        if let Some(Action::ClearTextField) = self.bindings.lookup(&key, BindingScope::CommitInput)
        {
            self.commit_input.clear();
            return;
        }
        // TextInput handles Enter (newline), Up/Down (line nav), and all
        // editing keys in multiline mode.
        self.commit_input.handle_key(key);
    }

    /// The answer to a Changes key when no agent is selected, in the words the
    /// empty pane's card uses.
    fn refuse_without_agent(&mut self) {
        let why = self
            .changes_empty_reason()
            .unwrap_or(dux_core::changes_empty_prose::ChangesEmpty::Nothing);
        self.set_error(dux_core::changes_empty_prose::changes_empty_refusal(why));
    }

    fn toggle_stage_selected_file(&mut self) -> Result<()> {
        if self.selected_session().is_none() {
            self.refuse_without_agent();
            return Ok(());
        }
        let Some(worktree) = self.changes_worktree_for_selection() else {
            return Ok(());
        };
        if self.right_section == RightSection::CommitInput {
            return Ok(());
        }
        let Some(file) = self.selected_changed_file() else {
            return Ok(());
        };
        // A folder can hold tens of thousands of files, so staging it is a worker's
        // job, never this thread's. Staging a worktree of this repository would
        // record a link, so only a stage stops; unstaging is fine.
        if self.right_section == RightSection::Unstaged
            && file.kind == dux_core::model::ChangedFileKind::LinkedWorktree
        {
            let path = file.path.clone();
            self.set_error(dux_core::prose::Prose::new().name(format!("{path}/")).text(
                " is a worktree of this same repository; staging it would record a link \
                         to it, not its files. Manage it from the worktree manager.",
            ));
            return Ok(());
        }
        if file.is_folder() {
            let folder = file.clone();
            let op = match self.right_section {
                RightSection::Staged => FolderOp::Unstage,
                _ => FolderOp::Stage,
            };
            // A folder holding only repositories stages nothing; the core refuses it
            // too, and this spares a worker that could not keep its word.
            if let (FolderOp::Stage, dux_core::model::ChangedFileKind::Directory(contents)) =
                (op, &folder.kind)
                && contents.file_count == 0
            {
                self.set_info(git::nothing_in_folder_prose(
                    &folder.path,
                    contents.nested_repositories,
                    contents.linked_worktrees,
                    git::FolderAction::Stage,
                ));
                return Ok(());
            }
            self.start_folder_op(op, &folder);
            return Ok(());
        }
        let path = file.path.clone();
        let Some(session_id) = self.selected_session().map(|session| session.id.clone()) else {
            return Ok(());
        };
        let reaction = match self.right_section {
            RightSection::Unstaged => self.row_stage_file(&session_id, worktree, path),
            RightSection::Staged => self.row_unstage_file(&session_id, worktree, path),
            RightSection::CommitInput => return Ok(()),
        };
        let Some(reaction) = reaction.transpose()? else {
            return Ok(());
        };
        // The stage runs on a worker, whose completion reads the listing again.
        self.apply_reaction(reaction);
        // If the section we were in is now empty, move to the other one.
        if self.right_section == RightSection::Staged && self.engine.staged_files.is_empty() {
            self.right_section = RightSection::Unstaged;
            self.clamp_files_cursor();
        } else if self.right_section == RightSection::Unstaged
            && self.engine.unstaged_files.is_empty()
        {
            self.right_section = RightSection::Staged;
            self.clamp_files_cursor();
        }
        Ok(())
    }

    pub(crate) fn confirm_discard_selected_file(&mut self) {
        match self.right_section {
            RightSection::Unstaged => {}
            RightSection::Staged => {
                self.set_error("Unstage the file first to discard changes.");
                return;
            }
            RightSection::CommitInput => return,
        }
        let Some(file) = self.selected_changed_file() else {
            return;
        };
        // Two folders a delete would not act on get a sentence, not a dialog: one
        // holding only their own repositories (which the delete keeps) and a worktree
        // of this repository (which the worktree manager removes).
        match &file.kind {
            // The bare repositories a delete keeps count as repositories of
            // their own here: their files are all it would otherwise take.
            dux_core::model::ChangedFileKind::Directory(contents)
                if contents.deletable_files() == 0 =>
            {
                self.set_info(git::nothing_in_folder_prose(
                    &file.path,
                    contents.nested_repositories + contents.bare_repositories.len(),
                    contents.linked_worktrees,
                    git::FolderAction::Delete,
                ));
                return;
            }
            dux_core::model::ChangedFileKind::LinkedWorktree => {
                self.set_error(git::linked_worktree_not_deleted_prose(&file.path));
                return;
            }
            dux_core::model::ChangedFileKind::File
            | dux_core::model::ChangedFileKind::Symlink
            | dux_core::model::ChangedFileKind::Directory(_)
            | dux_core::model::ChangedFileKind::LazyDirectory { .. }
            | dux_core::model::ChangedFileKind::NestedRepository => {}
        }
        let plain_folder = self.selected_session_is_plain_folder();
        let (file_path, kind) = (file.path.clone(), file.kind.clone());
        // An untracked file is deleted from disk, a tracked one restored; the
        // dialog says which, from the row's status ("??" for an untracked
        // file, "?" for one inside an untracked folder). The status is read
        // again when the discard runs.
        let fate = if matches!(file.status.trim(), "?" | "??") {
            DiscardFileFate::Delete
        } else {
            DiscardFileFate::Restore
        };
        self.prompt = PromptState::ConfirmDiscardFile {
            file_path,
            kind,
            plain_folder,
            fate,
            focus: ConfirmFocus::Cancel,
        };
    }

    pub(crate) fn execute_commit(&mut self) -> Result<()> {
        if self.selected_session().is_none() {
            self.refuse_without_agent();
            return Ok(());
        }
        let Some(worktree) = self.changes_worktree_for_selection() else {
            return Ok(());
        };
        let message = self.commit_input.text.clone();
        // An empty message needs no git. Nothing staged is decided against live status
        // by the shared core preflight on the commit's worker; this thread never runs git.
        if message.trim().is_empty() {
            self.set_error(dux_core::engine::COMMIT_EMPTY_MESSAGE);
            return Ok(());
        }
        // Offer the push hint only where pushing is possible: a standalone agent has
        // no branch, and advertising the key would walk the user into a refusal.
        let push_key = self
            .selected_session()
            .filter(|session| session.supports_branch_git())
            .map(|_| self.bindings.label_for(Action::PushToRemote));
        let success_message = commit_success_message(push_key.as_deref());
        let Some(session_id) = self.selected_session().map(|session| session.id.clone()) else {
            return Ok(());
        };
        let Some(reaction) = self
            .row_commit(&session_id, worktree, message.clone(), success_message)
            .transpose()?
        else {
            return Ok(());
        };
        // The typed message is cleared when the commit's final says it landed; the
        // changes list is read again when the worker finishes.
        if let EventReaction::Status(StatusUpdate {
            tone: StatusTone::Busy,
            key: Some(key),
            ..
        }) = &reaction
        {
            self.pending_commit = Some((key.clone(), message));
        }
        self.apply_reaction(reaction);
        Ok(())
    }

    /// The directory a changes-panel action may run git in: a managed worktree, or
    /// a standalone agent's folder when it is itself a repository. Sets the status
    /// and answers `None` on refusal; the web's `git_routes` twin reads the same verdict.
    pub(crate) fn changes_worktree_for_selection(&mut self) -> Option<PathBuf> {
        self.selection_changes_directory(GitUse::Mutation)
    }

    /// The same directory for a changes-panel read (a file diff). Keeping reads and
    /// mutations apart lets them diverge when they must, and a stale `WorkingRepo`
    /// verdict cannot render a plain folder's files as fully added.
    pub(crate) fn diff_worktree_for_selection(&mut self) -> Option<PathBuf> {
        self.selection_changes_directory(GitUse::Read)
    }

    /// `git_use` picks which of the two engine predicates decides. Both set the
    /// folder's own refusal sentence and answer `None`.
    fn selection_changes_directory(&mut self, git_use: GitUse) -> Option<PathBuf> {
        let session_id = self.selected_session()?.id.clone();
        let access = self.engine.session_git_access(&session_id)?;
        let allowed = if git_use == GitUse::Mutation {
            access.mutations_allowed()
        } else {
            access.changes_panel_works()
        };
        if !allowed {
            self.set_error(
                access
                    .quiet_reason()
                    .unwrap_or_else(|| "dux cannot work with git in this folder.".to_string()),
            );
            return None;
        }
        Some(access.directory().to_path_buf())
    }

    /// What git must find at `session_id`'s folder before a git change runs there.
    fn folder_check_of(&self, session_id: &str) -> Option<dux_core::engine::FolderCheck> {
        self.engine
            .session_git_access(session_id)
            .and_then(|access| access.folder_check().cloned())
    }

    fn push_to_remote(&mut self) -> Result<()> {
        let Some(session) = self.selected_session() else {
            self.refuse_without_agent();
            return Ok(());
        };
        // Push publishes a branch, which a standalone agent lacks; the same gate the
        // HTTP route uses, so a key and a curl refuse in the same words.
        let session_id = session.id.clone();
        let worktree = match self.engine.branch_git_workspace(
            &session_id,
            "push",
            dux_core::engine::STANDALONE_ADD_AS_PROJECT_REMEDY,
        ) {
            Ok(worktree) => PathBuf::from(worktree.worktree_path),
            Err(err) => {
                self.set_engine_error(&err);
                return Ok(());
            }
        };
        let Some(reaction) = self.row_push(&session_id, worktree).transpose()? else {
            return Ok(());
        };
        self.apply_reaction(reaction);
        Ok(())
    }

    fn pull_from_remote(&mut self) -> Result<()> {
        let Some(session) = self.selected_session() else {
            self.refuse_without_agent();
            return Ok(());
        };
        // The same workspace gate the wire's git routes use: pulling publishes into a
        // managed branch, and a standalone agent has none.
        let session_id = session.id.clone();
        let worktree = match self.engine.branch_git_workspace(
            &session_id,
            "pull into",
            dux_core::engine::STANDALONE_ADD_AS_PROJECT_REMEDY,
        ) {
            Ok(worktree) => PathBuf::from(worktree.worktree_path),
            Err(err) => {
                self.set_engine_error(&err);
                return Ok(());
            }
        };
        let Some(reaction) = self
            .row_pull(
                &session_id,
                worktree,
                "Pulling latest changes from remote\u{2026}"
                    .to_string()
                    .into(),
                "Pull already in progress for this worktree. Wait for the current pull to finish."
                    .to_string()
                    .into(),
            )
            .transpose()?
        else {
            return Ok(());
        };
        self.apply_reaction(reaction);
        Ok(())
    }

    fn open_selected_file_diff_from_mouse(&mut self) {
        self.open_diff_for_selected_file();
    }

    fn set_file_selection(&mut self, section: RightSection, index: Option<usize>) {
        self.focus = FocusPane::Files;
        self.input_target = InputTarget::None;
        self.fullscreen_overlay = FullscreenOverlay::None;
        self.right_section = section;
        if let Some(index) = index {
            self.files_index = index;
        }
        self.clamp_files_cursor();
    }

    fn engage_commit_input(&mut self) {
        if self.refuse_row_change() {
            return;
        }
        self.focus = FocusPane::Files;
        self.right_section = RightSection::CommitInput;
        self.input_target = InputTarget::CommitMessage;
        self.fullscreen_overlay = FullscreenOverlay::None;
    }

    fn set_commit_cursor_from_mouse(&mut self, column: u16, row: u16) {
        let Some(text_area) = self.mouse_layout.commit_text_area else {
            self.commit_input.move_end();
            return;
        };
        let display_row = usize::from(row.saturating_sub(text_area.y));
        let display_col = usize::from(column.saturating_sub(text_area.x));
        self.commit_input
            .set_cursor_from_display_pos(display_row, display_col);
    }

    /// Land the caret in the changes list's search row. The renderer pads it
    /// with the two-cell `"/ "` prefix.
    fn set_files_search_cursor_from_mouse(&mut self, column: u16) {
        let Some(text_area) = self.mouse_layout.files_search else {
            return;
        };
        self.files_search.cursor = cursor_from_single_line_click(
            &self.files_search.text,
            self.files_search.cursor,
            text_area,
            2,
            column,
        );
    }

    pub(super) fn scroll_commit_input(&mut self, direction: ScrollDirection) {
        let delta = if direction == ScrollDirection::Down {
            wheel_lines::<isize>()
        } else {
            -wheel_lines::<isize>()
        };
        self.commit_input.scroll_by(delta);
    }

    pub(super) fn scroll_file_selection(
        &mut self,
        section: RightSection,
        direction: ScrollDirection,
    ) {
        self.set_file_selection(section, Some(self.files_index));
        if self.right_section == RightSection::CommitInput {
            return;
        }

        let len = self.current_files_len();
        if len == 0 {
            return;
        }

        if direction == ScrollDirection::Down {
            if self.files_index + 1 < len {
                self.files_index += 1;
            }
        } else if self.files_index > 0 {
            self.files_index -= 1;
        }
    }

    pub(super) fn handle_files_pointer_target(
        &mut self,
        target: MouseTarget,
        mouse: MouseEvent,
    ) -> bool {
        match target {
            MouseTarget::FilesPane => {
                self.focus = FocusPane::Files;
                self.input_target = InputTarget::None;
                self.fullscreen_overlay = FullscreenOverlay::None;
            }
            MouseTarget::UnstagedFile(index) => {
                self.set_file_selection(RightSection::Unstaged, index);
                if index.is_some() {
                    let double_click =
                        self.register_mouse_click(MouseClickTarget::UnstagedPane, index);
                    if double_click {
                        self.open_selected_file_diff_from_mouse();
                    }
                }
            }
            MouseTarget::StagedFile(index) => {
                self.set_file_selection(RightSection::Staged, index);
                if index.is_some() {
                    let double_click =
                        self.register_mouse_click(MouseClickTarget::StagedPane, index);
                    if double_click {
                        self.open_selected_file_diff_from_mouse();
                    }
                }
            }
            MouseTarget::FilesSearch => {
                self.focus = FocusPane::Files;
                self.input_target = InputTarget::None;
                self.fullscreen_overlay = FullscreenOverlay::None;
                self.files_search_active = true;
                self.set_files_search_cursor_from_mouse(mouse.column);
            }
            MouseTarget::CommitChrome => {
                self.set_file_selection(RightSection::CommitInput, None);
            }
            MouseTarget::CommitText => {
                let ready_to_edit = self.focus == FocusPane::Files
                    && self.right_section == RightSection::CommitInput
                    && self.input_target != InputTarget::CommitMessage;
                if ready_to_edit || self.input_target == InputTarget::CommitMessage {
                    self.engage_commit_input();
                    self.set_commit_cursor_from_mouse(mouse.column, mouse.row);
                } else {
                    self.set_file_selection(RightSection::CommitInput, None);
                }
            }
            _ => return false,
        }
        true
    }
}

/// Run `work`, the folder operation `op`, on a worker once it has its turn in
/// `ticket`'s lane, which it holds until it ends, and send its answer on `tx`: a
/// delete whose folder stops answering ends with the sentence that says so, and
/// says later under `key` how it ended.
fn spawn_folder_op(
    op: FolderOp,
    check: dux_core::destructive::DestructiveCheck,
    ticket: dux_core::changes_lane::Ticket,
    key: String,
    tx: mpsc::Sender<anyhow::Result<FolderOpDone>>,
    work: impl FnOnce(dux_core::changes_lane::Turn) -> anyhow::Result<FolderOpDone> + Send + 'static,
) {
    let _ = thread::Builder::new()
        .name("dux-changes-folder-op".into())
        .spawn(move || {
            // Only work that has its turn is watched: until then it has done nothing.
            let turn = ticket.wait();
            let done = if op == FolderOp::Delete {
                check
                    .unless_silent(
                        dux_core::folder_wait::Doing::Deleting,
                        Some(key),
                        move || work(turn),
                    )
                    .unwrap_or_else(|silent| {
                        Err(anyhow::Error::new(dux_core::answer::Refused::prose(silent)))
                    })
            } else {
                work(turn)
            };
            let _ = tx.send(done);
        });
}

/// Ask git, on the worker, whether the agent's folder is still what its
/// verdict says: git walks up from one that is not, and would act on the
/// checkout around it. With no check, the agent is gone or its folder is no
/// longer one git may run in, and nothing runs.
fn confirm_folder(
    check: Option<&dux_core::engine::FolderCheck>,
    doing: &str,
) -> anyhow::Result<()> {
    let refused = |prose| anyhow::Error::new(dux_core::answer::Refused::prose(prose));
    match check.map(|check| check.confirm(doing)) {
        Some(Ok(())) => Ok(()),
        Some(Err(refused_there)) => Err(refused(refused_there.into_prose())),
        None => Err(refused(dux_core::prose::Prose::new().text(format!(
            "dux did not {doing}: the agent is gone, or its folder is no longer one git may run \
             in, so git ran nothing there. Select the agent again and try again."
        )))),
    }
}

/// The worker's half of a folder operation: stage, unstage or delete `path`
/// in `worktree`.
fn run_folder_op(
    op: FolderOp,
    worktree: &Path,
    path: String,
    confirmed: git::ConfirmedEntry,
    driven: &dux_core::engine::DrivenFolders,
    destructive: &dux_core::destructive::DestructiveCheck,
    claim: Option<&dux_core::worktree_ops::DestructiveClaim>,
) -> anyhow::Result<FolderOpDone> {
    match op {
        FolderOp::Stage => git::stage_with_report(worktree, &[path]).map(|report| FolderOpDone {
            report,
            deleted_files: 0,
        }),
        FolderOp::Unstage => git::unstage_file(worktree, &path).map(|()| FolderOpDone::default()),
        FolderOp::Delete => {
            delete_untracked_folder(worktree, &path, confirmed, driven, destructive, claim).map(
                |deleted_files| FolderOpDone {
                    deleted_files,
                    ..FolderOpDone::default()
                },
            )
        }
    }
}

/// Deletes a folder only if live status still calls it untracked: the row was
/// classified when the dialog opened, and deleting what is now tracked would
/// destroy work that exists nowhere else.
fn delete_untracked_folder(
    worktree: &Path,
    path: &str,
    confirmed: git::ConfirmedEntry,
    driven: &dux_core::engine::DrivenFolders,
    check: &dux_core::destructive::DestructiveCheck,
    claim: Option<&dux_core::worktree_ops::DestructiveClaim>,
) -> anyhow::Result<usize> {
    if let Some(refused) = driven.refusal_deleting(&worktree.join(path)) {
        return Err(anyhow::Error::new(refused.clone()));
    }
    if !git::discard_classify(worktree, path)? {
        anyhow::bail!(
            "it is no longer untracked, so dux left it alone; refresh the changes and look again"
        );
    }
    let claims: Vec<&dux_core::worktree_ops::DestructiveClaim> = claim.into_iter().collect();
    let mut refused_prose = None;
    git::discard_confirmed(
        worktree,
        path,
        dux_core::git::FileTracking::Untracked,
        Some(confirmed),
        || {
            check.clear_prose(&claims, "delete").map_err(|prose| {
                let plain = prose.plain();
                refused_prose = Some(prose);
                dux_core::destructive::Refused(plain)
            })
        },
    )
    .map_err(|err| match refused_prose {
        Some(prose) => anyhow::Error::new(dux_core::answer::Refused::in_the_way_prose(prose)),
        None => err,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::LeftItem;
    use crate::app::test_support::*;
    use crate::app::{
        AgentSession, CenterMode, ConfirmAnswer, ConfirmFocus, FocusPane, PromptState, TextInput,
    };
    use crate::keybindings::HintContext;
    use crate::model::{ProviderKind, SessionStatus};
    use chrono::Utc;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use crossterm::event::{MouseButton, MouseEventKind};
    use dux_core::engine::InFlightKey;
    use ratatui::layout::Rect;
    use ratatui::text::Line;
    use ratatui::{Terminal, backend::TestBackend};
    use std::fmt::Write as _;
    use std::sync::Arc;
    use std::time::Duration;

    fn folder(path: &str, status: &str, file_count: usize) -> ChangedFile {
        ChangedFile {
            status: status.to_string(),
            path: path.to_string(),
            additions: 0,
            deletions: 0,
            binary: false,
            diff_excluded: false,
            renamed_from: None,
            kind: ChangedFileKind::directory(file_count),
            non_utf8_name: false,
        }
    }

    fn file(path: &str, status: &str) -> ChangedFile {
        ChangedFile {
            status: status.to_string(),
            path: path.to_string(),
            additions: 1,
            deletions: 0,
            binary: false,
            diff_excluded: false,
            renamed_from: None,
            kind: ChangedFileKind::File,
            non_utf8_name: false,
        }
    }

    /// An app whose selected agent's worktree is a real repository holding an
    /// untracked `node_modules` of 13 files (three packages of four, and one
    /// file at the top) next to an untracked `notes.md`.
    fn repo_app() -> (App, PathBuf) {
        let mut app = test_app(default_bindings());
        let worktree = PathBuf::from(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        );
        std::fs::create_dir_all(&worktree).unwrap();
        run_git(&worktree, &["init", "-q", "-b", "main"]);
        run_git(&worktree, &["config", "user.name", "test"]);
        run_git(&worktree, &["config", "user.email", "t@t"]);
        std::fs::write(worktree.join("README"), "readme\n").unwrap();
        run_git(&worktree, &["add", "README"]);
        run_git(&worktree, &["commit", "-q", "-m", "init"]);
        for index in 0..12 {
            let dir = worktree.join(format!("node_modules/pkg{}", index / 4));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("f{index}.js")), "x\n").unwrap();
        }
        std::fs::write(worktree.join("node_modules/top.js"), "top\n").unwrap();
        std::fs::write(worktree.join("notes.md"), "notes\n").unwrap();
        app.selected_left = 1;
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;
        app.files_index = 0;
        app.panes.right_hidden = false;
        load_lists(&mut app, &worktree);
        (app, worktree)
    }

    /// Apply a fresh changed-files read the way the pane does when one lands.
    fn load_lists(app: &mut App, worktree: &Path) {
        let (staged, unstaged) = git::changed_files_for_display(worktree).expect("changed files");
        app.engine.set_changed_files(staged, unstaged);
        app.changes_tree.lists_for = app.selected_session().map(|s| s.id.clone());
        app.reconcile_changes_tree();
        app.clamp_files_cursor();
    }

    /// Drain folder work until `done` holds, or fail after a few seconds.
    fn settle(app: &mut App, done: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            app.drain_changes_tree_work();
            if done(app) {
                return;
            }
            assert!(Instant::now() < deadline, "folder work never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn idle(app: &App) -> bool {
        app.changes_tree.pending_listings.is_empty() && app.changes_tree.pending_ops.is_empty()
    }

    /// Each row of a section in a compact form: indent, marker, name.
    fn describe(app: &App, section: RightSection) -> Vec<String> {
        app.changes_rows(section)
            .into_iter()
            .map(|row| match row {
                ChangesRow::Entry {
                    file,
                    depth,
                    expanded,
                } => {
                    let marker = match (&file.kind, expanded) {
                        (ChangedFileKind::Directory { .. }, true) => "v ",
                        (ChangedFileKind::Directory { .. }, false) => "> ",
                        _ => "",
                    };
                    format!(
                        "{}{marker}{} {}",
                        "  ".repeat(depth),
                        folder_label(file),
                        file.file_count()
                    )
                }
                ChangesRow::Loading { depth } => format!("{}loading", "  ".repeat(depth)),
                ChangesRow::Failed { depth, .. } => format!("{}failed", "  ".repeat(depth)),
            })
            .collect()
    }

    /// A folder stage waits its turn behind a change to the same worktree
    /// still running from anywhere (the engine, a browser), so changes asked
    /// one after the other never land the other way round.
    #[test]
    fn a_folder_stage_waits_for_an_earlier_change_to_its_worktree() {
        let (mut app, worktree) = repo_app();
        load_lists(&mut app, &worktree);
        app.files_index = 0;
        let running = dux_core::changes_lane::ticket(&worktree).wait();

        app.handle_key(space()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        app.drain_changes_tree_work();
        assert_eq!(
            app.changes_tree.pending_ops.len(),
            1,
            "the stage ran past the earlier change"
        );

        drop(running);
        settle(&mut app, idle);
        let index = crate::app::test_support::run_git_output(&worktree, &["ls-files", "--stage"]);
        assert!(index.contains("node_modules/top.js"), "{index}");
    }

    /// A folder stage holds the worktree like every other operation in it:
    /// refused with a sentence once the worktree's removal has begun, with no
    /// worker started and nothing staged.
    #[test]
    fn a_folder_op_is_refused_in_a_worktree_being_removed() {
        let (mut app, worktree) = repo_app();
        let _claim = app.engine.worktree_ops().announce_removal(&worktree);
        app.start_folder_op(FolderOp::Stage, &folder("node_modules/", "??", 13));
        assert!(
            app.changes_tree.pending_ops.is_empty(),
            "no worker was started"
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status.text().contains("dux is removing the worktree"),
            "{}",
            app.status.text()
        );
        let staged = std::process::Command::new("git")
            .args([
                "-C",
                worktree.to_str().unwrap(),
                "diff",
                "--cached",
                "--name-only",
            ])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&staged.stdout).trim(), "");
    }

    /// A changes-pane folder delete whose claim is refused starts no worker,
    /// so it retires its own keyed busy and live status key, or the
    /// "Deleting" spinner would outlive the refusal.
    #[test]
    fn a_refused_folder_delete_claim_retires_its_busy() {
        let (mut app, worktree) = repo_app();
        let target = worktree.join("node_modules");
        let _other = app
            .engine
            .worktree_ops()
            .claim_for_destructive(&target)
            .expect("another delete holds the folder");
        app.start_folder_op(FolderOp::Delete, &folder("node_modules/", "??", 13));
        assert!(
            app.changes_tree.pending_ops.is_empty(),
            "refused: no worker"
        );
        let session_id = app.engine.sessions[0].id.clone();
        let key = op_status_key(&session_id, "node_modules/");
        let live = app.engine.status_op_is_live(&key);
        let later = Instant::now() + Duration::from_secs(300);
        app.status.tick(later, dux_core::statusline::BUSY_TIMEOUT);
        let open_busy: Vec<_> = app
            .status
            .snapshot()
            .into_iter()
            .filter(|status| status.key.as_deref() == Some(key.as_str()) && status.tone == "busy")
            .collect();
        assert!(
            open_busy.is_empty(),
            "five minutes after the refusal the delete's busy is still open: {open_busy:?}"
        );
        assert!(
            !live,
            "the refused delete left its status key {key} registered as a live operation"
        );
    }

    fn render_text(app: &mut App, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal.draw(|frame| app.render(frame)).expect("render");
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect()
    }

    fn enter() -> KeyEvent {
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    }

    fn space() -> KeyEvent {
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE)
    }

    fn hint_word(app: &App) -> Option<&'static str> {
        let enter = app.bindings.label_for(Action::OpenDiff);
        app.footer_hints_for(HintContext::Files)
            .into_iter()
            .find(|(key, _)| *key == enter)
            .map(|(_, word)| word)
    }

    #[test]
    fn a_folded_folder_renders_as_one_row_with_its_count() {
        let mut app = test_app(default_bindings());
        app.engine.unstaged_files =
            vec![folder("node_modules", "?", 28_747), file("notes.md", "?")];
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;
        // Selected, so the row is drawn unabridged in this narrow pane.
        app.files_index = 0;
        app.panes.right_hidden = false;

        let screen = render_text(&mut app, 140, 40);

        let row = screen
            .iter()
            .find(|line| line.contains("node_modules/"))
            .unwrap_or_else(|| panic!("the folder renders a row:\n{}", screen.join("\n")));
        assert!(row.contains("? \u{25b8} node_modules/"), "{row}");
        assert!(row.contains("28,747 files"), "{row}");
        let title = screen
            .iter()
            .find(|line| line.contains("Changes ("))
            .expect("the section has a title");
        assert!(
            title.contains("Changes (28748)"),
            "the total counts the files inside the folder: {title}"
        );
    }

    /// A folder staged whole beside a nested clone stays one staged row, and
    /// the row says the repository inside was not staged.
    #[test]
    fn a_staged_folder_row_says_which_repositories_it_left_out() {
        let mut app = test_app(default_bindings());
        app.engine.staged_files = vec![ChangedFile {
            kind: ChangedFileKind::Directory(dux_core::model::FolderContents {
                file_count: 5,
                repositories_not_staged: 1,
                ..Default::default()
            }),
            ..file("vendor", "A")
        }];
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Staged;
        app.files_index = 0;
        app.panes.right_hidden = false;
        // Wide enough for the whole label.
        app.right_width_pct = 50;

        let screen = render_text(&mut app, 160, 40);

        let row = screen
            .iter()
            .find(|line| line.contains("vendor/"))
            .unwrap_or_else(|| panic!("the folder renders a row:\n{}", screen.join("\n")));
        assert!(
            row.contains("5 files \u{b7} 1 nested repository not staged"),
            "{row}"
        );
    }

    #[test]
    fn enter_expands_a_folder_a_level_at_a_time_and_collapses_it_again() {
        let (mut app, _worktree) = repo_app();
        assert_eq!(
            describe(&app, RightSection::Unstaged),
            vec!["> node_modules/ 13", "notes.md 1"]
        );
        assert_eq!(hint_word(&app), Some("Expand"));

        app.handle_key(enter()).unwrap();
        assert_eq!(
            describe(&app, RightSection::Unstaged),
            vec!["v node_modules/ 13", "  loading", "notes.md 1"],
            "the folder shows it is being listed until the worker answers"
        );
        assert_eq!(app.status.tone(), StatusTone::Busy);
        assert!(
            !matches!(app.center_mode, CenterMode::Diff { .. }),
            "a folder never opens a diff"
        );

        settle(&mut app, idle);
        assert_eq!(
            describe(&app, RightSection::Unstaged),
            vec![
                "v node_modules/ 13",
                "  > node_modules/pkg0/ 4",
                "  > node_modules/pkg1/ 4",
                "  > node_modules/pkg2/ 4",
                "  node_modules/top.js 1",
                "notes.md 1",
            ]
        );
        assert_eq!(app.status.tone(), StatusTone::Info);
        assert!(
            app.status.text().contains("node_modules/"),
            "{}",
            app.status.text()
        );
        assert_eq!(hint_word(&app), Some("Collapse"));

        // One level further down.
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(enter()).unwrap();
        settle(&mut app, idle);
        let rows = describe(&app, RightSection::Unstaged);
        assert_eq!(rows[1], "  v node_modules/pkg0/ 4");
        assert_eq!(rows[2], "    node_modules/pkg0/f0.js 1");
        assert_eq!(rows.len(), 10, "{rows:?}");

        // On a file inside, the key is the diff again.
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(hint_word(&app), Some("Diff"));

        // Collapsing the top folder forgets what was expanded inside it.
        app.files_index = 0;
        app.handle_key(enter()).unwrap();
        assert_eq!(
            describe(&app, RightSection::Unstaged),
            vec!["> node_modules/ 13", "notes.md 1"]
        );
        assert!(
            app.changes_tree.by_session["session-1"].expanded[&ChangesSide::Unstaged].is_empty()
        );
    }

    #[test]
    fn an_expanded_folder_renders_its_contents_indented_under_it() {
        let (mut app, _worktree) = repo_app();
        app.handle_key(enter()).unwrap();
        settle(&mut app, idle);

        let screen = render_text(&mut app, 140, 40);

        let folder_row = screen
            .iter()
            .position(|line| line.contains("\u{25be} node_modules/"))
            .expect("the expanded folder shows the open marker");
        let child = &screen[folder_row + 1];
        assert!(child.contains("  \u{25b8} pkg0/"), "{child}");
        assert!(child.contains("4 files"), "{child}");
    }

    /// A worktree of this same repository is the worktree manager's, so the
    /// stage key refuses it rather than recording a link to it.
    #[test]
    fn space_refuses_to_stage_a_linked_worktree() {
        let mut app = test_app(default_bindings());
        app.engine.unstaged_files = vec![ChangedFile {
            kind: ChangedFileKind::LinkedWorktree,
            ..file("inner-wt", "?")
        }];
        app.selected_left = 1;
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;
        app.files_index = 0;

        app.handle_key(space()).unwrap();

        assert!(app.changes_tree.pending_ops.is_empty());
        assert!(
            app.status.text().contains("worktree manager"),
            "{}",
            app.status.text()
        );
    }

    /// A link to a worktree staged elsewhere (by git on the command line, and
    /// listed as such inside an expanded staged folder) is unstaged from its
    /// own row: the refusal is about staging one, so it applies only there.
    #[test]
    fn space_unstages_a_staged_worktree_link() {
        let mut app = test_app(default_bindings());
        app.engine.staged_files = vec![ChangedFile {
            kind: ChangedFileKind::LinkedWorktree,
            ..file("inner-wt", "A")
        }];
        app.selected_left = 1;
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Staged;
        app.files_index = 0;

        app.handle_key(space()).unwrap();

        assert!(
            !app.status.text().contains("staging it would record"),
            "{}",
            app.status.text()
        );
        assert_eq!(
            app.changes_tree.pending_ops.len(),
            1,
            "an unstage is started"
        );
    }

    /// Staging a repository of its own records a link to it, not its files,
    /// and the status line says exactly that.
    #[test]
    fn staging_a_nested_repository_says_it_records_a_link() {
        let (mut app, worktree) = repo_app();
        let nested = worktree.join("clone");
        std::fs::create_dir_all(&nested).unwrap();
        run_git(&nested, &["init", "-q", "-b", "main"]);
        run_git(&nested, &["config", "user.name", "t"]);
        run_git(&nested, &["config", "user.email", "t@t"]);
        std::fs::write(nested.join("a.txt"), "a\n").unwrap();
        run_git(&nested, &["add", "a.txt"]);
        run_git(&nested, &["commit", "-q", "-m", "a"]);
        load_lists(&mut app, &worktree);
        app.files_index = app
            .changes_rows(RightSection::Unstaged)
            .iter()
            .position(|row| row.file().is_some_and(|f| f.path == "clone"))
            .expect("the nested repository row");

        app.handle_key(space()).unwrap();
        settle(&mut app, idle);

        assert!(
            app.status
                .text()
                .contains("a link to the repository inside it"),
            "{}",
            app.status.text()
        );
        assert!(
            !app.status
                .text()
                .contains("the whole folder is in the staged changes"),
            "{}",
            app.status.text()
        );
    }

    /// Staging a folder stages its files and leaves the repositories inside it
    /// out, and the status line says how many it left out.
    #[test]
    fn staging_a_folder_says_which_repositories_it_left_out() {
        let (mut app, worktree) = repo_app();
        let nested = worktree.join("node_modules/lib");
        std::fs::create_dir_all(&nested).unwrap();
        run_git(&nested, &["init", "-q", "-b", "main"]);
        run_git(&nested, &["config", "user.name", "t"]);
        run_git(&nested, &["config", "user.email", "t@t"]);
        std::fs::write(nested.join("a.txt"), "a\n").unwrap();
        run_git(&nested, &["add", "a.txt"]);
        run_git(&nested, &["commit", "-q", "-m", "a"]);
        load_lists(&mut app, &worktree);
        app.files_index = 0;

        app.handle_key(space()).unwrap();
        settle(&mut app, idle);

        let text = app.status.text();
        assert!(text.contains("Staged \"node_modules/\""), "{text}");
        assert!(text.contains("left out 1 nested repository"), "{text}");
        // No link to the repository reached the index.
        let index = crate::app::test_support::run_git_output(&worktree, &["ls-files", "--stage"]);
        assert!(!index.contains("160000"), "{index}");
        assert!(index.contains("node_modules/top.js"), "{index}");
    }

    #[test]
    fn space_stages_and_unstages_a_whole_folder_on_a_worker() {
        let (mut app, worktree) = repo_app();

        app.handle_key(space()).unwrap();
        assert_eq!(app.status.tone(), StatusTone::Busy);
        assert!(
            app.status
                .text()
                .contains("Staging \"node_modules/\" (13 files)")
        );
        settle(&mut app, idle);
        assert_eq!(app.status.tone(), StatusTone::Info);
        assert!(app.status.text().contains("Staged \"node_modules/\""));

        load_lists(&mut app, &worktree);
        assert_eq!(
            describe(&app, RightSection::Staged),
            vec!["> node_modules/ 13"]
        );
        assert_eq!(describe(&app, RightSection::Unstaged), vec!["notes.md 1"]);

        app.right_section = RightSection::Staged;
        app.files_index = 0;
        app.handle_key(space()).unwrap();
        settle(&mut app, idle);
        assert!(app.status.text().contains("Unstaged \"node_modules/\""));
        load_lists(&mut app, &worktree);
        assert!(app.engine.staged_files.is_empty());
        assert_eq!(
            describe(&app, RightSection::Unstaged),
            vec!["> node_modules/ 13", "notes.md 1"]
        );
    }

    #[test]
    fn discarding_a_folder_asks_first_then_deletes_it_on_a_worker() {
        let (mut app, worktree) = repo_app();

        app.confirm_discard_selected_file();
        let PromptState::ConfirmDiscardFile {
            file_path,
            kind,
            focus,
            ..
        } = &app.prompt
        else {
            panic!("the discard asks first");
        };
        assert_eq!(file_path, "node_modules");
        assert!(
            matches!(kind, ChangedFileKind::Directory(contents) if contents.file_count == 13),
            "{kind:?}"
        );
        assert_eq!(*focus, ConfirmFocus::Cancel, "Cancel is focused");
        let screen = render_text(&mut app, 140, 40).join("\n");
        assert!(screen.contains("node_modules/"), "{screen}");
        assert!(screen.contains("13 files"), "{screen}");

        // Cancel keeps everything.
        app.resolve_confirm_discard_file(ConfirmAnswer::Cancel);
        assert!(worktree.join("node_modules/top.js").exists());

        app.confirm_discard_selected_file();
        app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
        assert_eq!(app.status.tone(), StatusTone::Busy);
        settle(&mut app, idle);
        assert_eq!(app.status.tone(), StatusTone::Info);
        assert!(
            app.status
                .text()
                .contains("Deleted the untracked files in \"node_modules/\" (13 files)"),
            "{}",
            app.status.text()
        );
        assert!(!worktree.join("node_modules").exists());
        load_lists(&mut app, &worktree);
        assert_eq!(describe(&app, RightSection::Unstaged), vec!["notes.md 1"]);
    }

    /// The folder dialog says what the delete keeps as well as what it takes:
    /// ignored files were never counted, and repositories of their own inside
    /// are not entered.
    #[test]
    fn the_folder_delete_dialog_says_what_it_keeps() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmDiscardFile {
            file_path: "vendor".to_string(),
            kind: ChangedFileKind::Directory(dux_core::model::FolderContents {
                file_count: 1_200,
                nested_repositories: 1,
                linked_worktrees: 2,
                ..Default::default()
            }),
            plain_folder: false,
            fate: crate::app::DiscardFileFate::Restore,
            focus: ConfirmFocus::Cancel,
        };

        let screen = render_text(&mut app, 160, 50).join(" ");
        // The body wraps inside the dialog's frame; drop the frame to read it as prose.
        let screen = screen.replace('\u{2502}', " ");
        let screen = screen.split_whitespace().collect::<Vec<_>>().join(" ");

        assert!(screen.contains("1,200 files"), "{screen}");
        assert!(
            screen.contains("The 1 nested repository inside it is kept"),
            "{screen}"
        );
        assert!(
            screen.contains("The 2 worktrees of this repository inside it are kept"),
            "{screen}"
        );
        assert!(
            screen.contains("Files the repository ignores inside it are kept"),
            "{screen}"
        );
    }

    /// A folder delete keeps the bare repositories inside it, whose files the
    /// row counts: the dialog names them and says how many files it deletes.
    #[test]
    fn the_folder_delete_dialog_names_the_bare_repositories_it_keeps() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmDiscardFile {
            file_path: "vendor".to_string(),
            kind: ChangedFileKind::Directory(dux_core::model::FolderContents {
                file_count: 43,
                bare_repositories: vec!["vendor/fixture.git".to_string()],
                files_in_bare_repositories: 40,
                ..Default::default()
            }),
            plain_folder: false,
            fate: crate::app::DiscardFileFate::Restore,
            focus: ConfirmFocus::Cancel,
        };

        let screen = render_text(&mut app, 160, 50).join(" ");
        let screen = screen.replace('\u{2502}', " ");
        let screen = screen.split_whitespace().collect::<Vec<_>>().join(" ");

        assert!(screen.contains("and the 3 files inside it?"), "{screen}");
        assert!(
            screen.contains(
                "The bare repository vendor/fixture.git/ inside it is kept, with the 40 files it holds"
            ),
            "{screen}"
        );
    }

    /// A folder holding nothing but a bare repository has nothing a delete
    /// would remove, so the discard key says so instead of opening a dialog.
    #[test]
    fn the_discard_key_refuses_a_folder_holding_only_a_bare_repository() {
        let mut app = test_app(default_bindings());
        app.engine.unstaged_files = vec![ChangedFile {
            kind: ChangedFileKind::Directory(dux_core::model::FolderContents {
                file_count: 12,
                bare_repositories: vec!["top.git".to_string()],
                files_in_bare_repositories: 12,
                ..Default::default()
            }),
            ..file("top.git", "?")
        }];
        app.selected_left = 1;
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;
        app.files_index = 0;

        app.confirm_discard_selected_file();

        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.status
                .text()
                .contains("only repositories of their own, which a delete keeps"),
            "{}",
            app.status.text()
        );
    }

    #[test]
    fn the_nested_repository_delete_dialog_warns_about_its_history() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmDiscardFile {
            file_path: "vendor/lib".to_string(),
            kind: ChangedFileKind::NestedRepository,
            plain_folder: false,
            fate: crate::app::DiscardFileFate::Restore,
            focus: ConfirmFocus::Cancel,
        };

        let screen = render_text(&mut app, 160, 50).join(" ");
        let screen = screen.replace('\u{2502}', " ");
        let screen = screen.split_whitespace().collect::<Vec<_>>().join(" ");

        assert!(
            screen.contains("including its history and any commits not pushed anywhere else"),
            "{screen}"
        );
    }

    /// A folder holding only repositories of their own has nothing the delete
    /// would take, and a worktree of this repository is the worktree
    /// manager's: neither opens a delete dialog.
    #[test]
    fn the_discard_key_refuses_folders_it_would_not_delete() {
        let mut app = test_app(default_bindings());
        app.engine.unstaged_files = vec![
            ChangedFile {
                kind: ChangedFileKind::Directory(dux_core::model::FolderContents {
                    file_count: 0,
                    nested_repositories: 2,
                    ..Default::default()
                }),
                ..file("vendor", "?")
            },
            ChangedFile {
                kind: ChangedFileKind::LinkedWorktree,
                ..file("inner-wt", "?")
            },
        ];
        app.selected_left = 1;
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;

        app.files_index = 0;
        app.confirm_discard_selected_file();
        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.status
                .text()
                .contains("nothing in vendor/ that a delete would remove"),
            "{}",
            app.status.text()
        );
        assert_info_status_chip(&mut app, "vendor/");

        app.files_index = 1;
        app.confirm_discard_selected_file();
        assert!(matches!(app.prompt, PromptState::None));
        assert!(
            app.status.text().contains("git worktree remove")
                && !app.status.text().contains("worktree manager"),
            "{}",
            app.status.text()
        );
        assert_status_chip(&mut app, "inner-wt/");
    }

    /// Rows holding nothing but repositories, of each kind and a mix, for the
    /// refusal-wording tests below.
    fn repositories_only_rows(app: &mut App) {
        let only = |path: &str, nested_repositories, linked_worktrees| ChangedFile {
            kind: ChangedFileKind::Directory(dux_core::model::FolderContents {
                file_count: 0,
                nested_repositories,
                linked_worktrees,
                ..Default::default()
            }),
            ..file(path, "?")
        };
        app.engine.unstaged_files = vec![
            only("a-repos", 2, 0),
            only("b-worktrees", 0, 1),
            only("c-mixed", 1, 1),
        ];
        app.selected_left = 1;
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;
    }

    /// The refusal names what the folder actually holds: worktrees of this
    /// repository are not "repositories of their own", and a mix names both.
    #[test]
    fn the_discard_refusal_names_worktrees_and_mixes_truthfully() {
        for (index, holds) in [
            (0, "only repositories of their own, which a delete keeps"),
            (1, "only worktrees of this repository, which a delete keeps"),
            (
                2,
                "only repositories of their own and worktrees of this repository, which a \
                 delete keeps",
            ),
        ] {
            // A fresh app each time: the status line queues infos.
            let mut app = test_app(default_bindings());
            repositories_only_rows(&mut app);
            app.files_index = index;
            app.confirm_discard_selected_file();
            assert!(matches!(app.prompt, PromptState::None));
            let text = app.status.text();
            assert!(text.contains(holds), "{text}");
            assert_eq!(text.contains("worktree manager"), index > 0, "{text}");
            assert_eq!(text.contains("nested repository"), index != 1, "{text}");
        }
    }

    /// Space on a folder holding nothing but repositories stages nothing, so
    /// it says so instead of starting a stage that would claim it staged it.
    #[test]
    fn space_refuses_a_folder_that_holds_only_repositories() {
        for (index, holds) in [
            (
                0,
                "only repositories of their own, which staging a folder leaves out",
            ),
            (
                1,
                "only worktrees of this repository, which staging a folder leaves out",
            ),
            (
                2,
                "only repositories of their own and worktrees of this repository, which \
                 staging a folder leaves out",
            ),
        ] {
            let mut app = test_app(default_bindings());
            repositories_only_rows(&mut app);
            app.files_index = index;
            app.handle_key(space()).unwrap();
            assert!(
                app.changes_tree.pending_ops.is_empty(),
                "no stage is started for row {index}"
            );
            assert!(
                app.status.text().contains("to stage: it holds"),
                "{}",
                app.status.text()
            );
            assert!(app.status.text().contains(holds), "{}", app.status.text());
        }
    }

    /// A rename inside a folder staged whole keeps its count, but moves its
    /// index fingerprint, so an expanded staged folder is listed again.
    #[test]
    fn a_rename_inside_an_expanded_staged_folder_lists_it_again() {
        let (mut app, worktree) = repo_app();
        run_git(&worktree, &["add", "node_modules"]);
        load_lists(&mut app, &worktree);
        app.right_section = RightSection::Staged;
        app.files_index = 0;
        app.handle_key(enter()).unwrap();
        settle(&mut app, idle);
        assert!(
            describe(&app, RightSection::Staged).contains(&"  node_modules/top.js 1".to_string()),
            "{:?}",
            describe(&app, RightSection::Staged)
        );

        run_git(
            &worktree,
            &["mv", "node_modules/top.js", "node_modules/moved.js"],
        );
        load_lists(&mut app, &worktree);
        assert!(
            !app.changes_tree.pending_listings.is_empty(),
            "listed again"
        );
        settle(&mut app, idle);

        let rows = describe(&app, RightSection::Staged);
        assert!(
            rows.contains(&"  node_modules/moved.js 1".to_string()),
            "{rows:?}"
        );
        assert!(
            !rows.contains(&"  node_modules/top.js 1".to_string()),
            "{rows:?}"
        );
    }

    /// A folder listing that failed names the folder as a chip in the sentence
    /// saying it could not be listed.
    #[test]
    fn a_failed_folder_listing_draws_the_folder_as_a_chip() {
        let (mut app, _worktree) = repo_app();
        app.handle_key(enter()).unwrap();
        assert_eq!(app.changes_tree.pending_listings.len(), 1);
        let pending = app.changes_tree.pending_listings.remove(0);
        let label = format!("{}/", pending.dir);
        app.apply_folder_listing(&pending, Err("git could not read it".to_string()));
        assert_eq!(app.status.tone(), StatusTone::Error);
        assert_status_has_prose_chips(&app, &[label.as_str()], "failed folder listing");
    }

    /// A listing superseded by a newer one for the same folder answers late:
    /// its answer is dropped, and it must not take the newer listing's spinner
    /// with it, since both share the folder's status key.
    #[test]
    fn a_superseded_listing_leaves_the_newer_listings_spinner_alone() {
        let (mut app, _worktree) = repo_app();
        app.handle_key(enter()).unwrap();
        app.handle_key(enter()).unwrap();
        app.handle_key(enter()).unwrap();
        assert_eq!(app.changes_tree.pending_listings.len(), 2);
        assert_eq!(app.status.tone(), StatusTone::Busy);

        let superseded = app.changes_tree.pending_listings.remove(0);
        app.apply_folder_listing(&superseded, Ok(Vec::new()));

        assert_eq!(app.status.tone(), StatusTone::Busy, "{}", app.status.text());
        assert!(app.status.text().contains("Listing what is inside"));
        settle(&mut app, idle);
        assert!(
            app.status.text().contains("Expanded"),
            "{}",
            app.status.text()
        );
    }

    /// The dialog promised thirteen files; a folder that holds more by the
    /// time the confirm lands is refused, and nothing is deleted.
    #[test]
    fn a_folder_that_grew_after_the_dialog_is_not_deleted() {
        let (mut app, worktree) = repo_app();
        app.confirm_discard_selected_file();
        std::fs::write(worktree.join("node_modules/late.js"), "late\n").unwrap();

        app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
        settle(&mut app, idle);

        assert_eq!(app.status.tone(), StatusTone::Error);
        assert!(
            app.status.text().contains("it now holds 14 files"),
            "{}",
            app.status.text()
        );
        assert!(worktree.join("node_modules/top.js").exists());
    }

    /// Fewer files than the dialog said still goes, and the final line says
    /// how many actually went, not how many the dialog promised.
    #[test]
    fn a_folder_that_shrank_after_the_dialog_reports_what_went() {
        let (mut app, worktree) = repo_app();
        app.confirm_discard_selected_file();
        std::fs::remove_file(worktree.join("node_modules/top.js")).unwrap();

        app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
        settle(&mut app, idle);

        assert_eq!(app.status.tone(), StatusTone::Info, "{}", app.status.text());
        assert!(
            app.status.text().contains("(12 files)"),
            "{}",
            app.status.text()
        );
        assert!(!worktree.join("node_modules").exists());
    }

    /// The dialog promised one file; if a folder takes its name before the
    /// confirm lands, the discard refuses and cleans nothing.
    #[test]
    fn a_file_that_became_a_folder_after_the_dialog_is_not_cleaned() {
        let (mut app, worktree) = repo_app();
        app.files_index = 1;
        app.confirm_discard_selected_file();
        assert!(matches!(app.prompt, PromptState::ConfirmDiscardFile { .. }));
        std::fs::remove_file(worktree.join("notes.md")).unwrap();
        std::fs::create_dir_all(worktree.join("notes.md")).unwrap();
        std::fs::write(worktree.join("notes.md/a.txt"), "a\n").unwrap();

        app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
        // The discard runs on a worker; its final replaces the busy.
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.status.tone() == StatusTone::Busy {
            assert!(Instant::now() < deadline, "the discard never finished");
            app.drain_events();
            std::thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(app.status.tone(), StatusTone::Error);
        assert!(
            app.status.text().contains("changed since you looked"),
            "{}",
            app.status.text()
        );
        assert!(worktree.join("notes.md/a.txt").exists());
    }

    /// The dialog promised an ordinary folder; if it becomes a repository
    /// before the confirm lands, the delete refuses and deletes nothing.
    #[test]
    fn a_folder_that_became_a_repository_after_the_dialog_is_not_deleted() {
        let (mut app, worktree) = repo_app();
        app.confirm_discard_selected_file();
        run_git(
            &worktree.join("node_modules"),
            &["init", "-q", "-b", "main"],
        );

        app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
        settle(&mut app, idle);

        assert_eq!(app.status.tone(), StatusTone::Error);
        assert!(
            app.status.text().contains("changed since you looked"),
            "{}",
            app.status.text()
        );
        assert!(worktree.join("node_modules/top.js").exists());
        assert!(worktree.join("node_modules/.git").exists());
    }

    /// A repository row confirmed as one is deleted whole, and the line says
    /// what went.
    #[test]
    fn a_nested_repository_confirmed_as_one_is_deleted_whole() {
        let (mut app, worktree) = repo_app();
        let clone = worktree.join("clone");
        std::fs::create_dir_all(&clone).unwrap();
        run_git(&clone, &["init", "-q", "-b", "main"]);
        std::fs::write(clone.join("a.txt"), "a\n").unwrap();
        load_lists(&mut app, &worktree);
        app.files_index = describe(&app, RightSection::Unstaged)
            .iter()
            .position(|row| row.starts_with("clone/"))
            .expect("the repository row");

        app.confirm_discard_selected_file();
        app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
        settle(&mut app, idle);

        assert!(!clone.exists());
        assert!(
            app.status.text().contains("a repository of its own"),
            "{}",
            app.status.text()
        );
    }

    #[test]
    fn a_folder_that_became_tracked_is_not_deleted() {
        let (mut app, worktree) = repo_app();
        app.confirm_discard_selected_file();
        // An agent commits the folder before the user confirms.
        run_git(&worktree, &["add", "--", "node_modules"]);
        run_git(&worktree, &["commit", "-q", "-m", "vendor"]);

        app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
        settle(&mut app, idle);

        assert_eq!(app.status.tone(), StatusTone::Error);
        assert!(worktree.join("node_modules/top.js").exists());
    }

    #[test]
    fn a_file_inside_an_expanded_folder_stages_on_its_own() {
        let (mut app, worktree) = repo_app();
        app.handle_key(enter()).unwrap();
        settle(&mut app, idle);
        // The top-level file inside the folder.
        app.files_index = 4;
        assert_eq!(
            app.selected_changed_file().map(|f| f.path.as_str()),
            Some("node_modules/top.js")
        );

        app.handle_key(space()).unwrap();
        // The stage runs on a worker; its busy retires when it is done.
        let deadline = Instant::now() + Duration::from_secs(30);
        while app.status.tone() == StatusTone::Busy {
            assert!(Instant::now() < deadline, "the stage never finished");
            app.drain_events();
            std::thread::sleep(Duration::from_millis(5));
        }

        // Only that file is staged, and it is its own row: the folder is not
        // staged whole, so no folder row may claim it.
        let (staged, unstaged) = git::changed_files_for_display(&worktree).unwrap();
        assert_eq!(staged.len(), 1, "{staged:?}");
        assert_eq!(staged[0].path, "node_modules/top.js");
        assert!(!staged[0].is_folder());
        assert_eq!(
            dux_core::model::total_file_count(&unstaged),
            13,
            "the other twelve files and notes.md stay unstaged"
        );
    }

    #[test]
    fn an_expansion_is_forgotten_when_the_folder_leaves_the_listing() {
        let (mut app, worktree) = repo_app();
        app.handle_key(enter()).unwrap();
        settle(&mut app, idle);

        run_git(&worktree, &["add", "--", "node_modules"]);
        load_lists(&mut app, &worktree);

        assert!(
            app.changes_tree.by_session["session-1"].expanded[&ChangesSide::Unstaged].is_empty()
        );
        assert_eq!(describe(&app, RightSection::Unstaged), vec!["notes.md 1"]);
    }

    #[test]
    fn a_folder_whose_count_moved_is_listed_again_quietly() {
        let (mut app, worktree) = repo_app();
        app.handle_key(enter()).unwrap();
        settle(&mut app, idle);
        let settled_message = app.status.text();

        std::fs::write(worktree.join("node_modules/extra.js"), "e\n").unwrap();
        load_lists(&mut app, &worktree);
        assert_eq!(
            app.changes_tree.pending_listings.len(),
            1,
            "the count moved, so the folder is listed again"
        );
        assert!(
            app.changes_tree.pending_listings[0].status_key.is_none(),
            "a refresh of rows already on screen raises no spinner"
        );
        settle(&mut app, idle);

        assert!(
            describe(&app, RightSection::Unstaged)
                .contains(&"  node_modules/extra.js 1".to_string())
        );
        assert_eq!(app.status.text(), settled_message);
    }

    /// An edit to a file already inside the folder keeps its count, so the
    /// folder's fingerprint is what says the rows under it are stale.
    #[test]
    fn a_folder_whose_file_was_edited_is_listed_again_quietly() {
        let (mut app, worktree) = repo_app();
        app.handle_key(enter()).unwrap();
        settle(&mut app, idle);

        std::fs::write(worktree.join("node_modules/top.js"), "top\nmore\nlines\n").unwrap();
        load_lists(&mut app, &worktree);

        assert_eq!(
            app.changes_tree.pending_listings.len(),
            1,
            "the folder's contents changed, so it is listed again"
        );
        settle(&mut app, idle);
        let top = app
            .changes_rows(RightSection::Unstaged)
            .into_iter()
            .find_map(|row| row.file().filter(|f| f.path == "node_modules/top.js"))
            .map(|f| f.additions);
        assert_eq!(top, Some(3), "the edited file's line count is current");
    }

    /// Switching agents empties the lists until the new agent's read lands. A
    /// reconcile against those empty lists would take them for "every folder
    /// is gone" and forget what the user had expanded.
    #[test]
    fn an_agent_switch_does_not_forget_expanded_folders() {
        let (mut app, worktree) = repo_app();
        app.handle_key(enter()).unwrap();
        settle(&mut app, idle);

        app.selected_left = 0;
        app.reload_changed_files();
        app.selected_left = 1;
        app.reload_changed_files();
        assert!(
            app.engine.unstaged_files.is_empty(),
            "the switch emptied the lists"
        );
        app.reconcile_changes_tree();

        assert!(
            app.changes_tree.by_session["session-1"].expanded[&ChangesSide::Unstaged]
                .contains_key("node_modules"),
            "the expansion survives the empty lists"
        );
        load_lists(&mut app, &worktree);
        assert_eq!(
            describe(&app, RightSection::Unstaged)[0],
            "v node_modules/ 13"
        );
    }

    /// A quiet re-list can put rows above the cursor; the cursor stays on the
    /// row it was on rather than on the same row number.
    #[test]
    fn a_quiet_re_list_keeps_the_cursor_on_the_same_row() {
        let (mut app, worktree) = repo_app();
        app.handle_key(enter()).unwrap();
        settle(&mut app, idle);
        app.files_index = app.current_files_len() - 1;
        assert_eq!(
            app.selected_changed_file()
                .map(|f| f.path.clone())
                .as_deref(),
            Some("notes.md")
        );

        std::fs::write(worktree.join("node_modules/aaa.js"), "new\n").unwrap();
        load_lists(&mut app, &worktree);
        settle(&mut app, idle);

        assert_eq!(
            app.selected_changed_file()
                .map(|f| f.path.clone())
                .as_deref(),
            Some("notes.md")
        );
    }

    #[test]
    fn expanded_folders_are_remembered_while_the_selection_moves_away_and_back() {
        let (mut app, worktree) = repo_app();
        app.handle_key(enter()).unwrap();
        settle(&mut app, idle);

        app.selected_left = 0;
        app.reconcile_changes_tree();
        app.selected_left = 1;
        load_lists(&mut app, &worktree);

        assert_eq!(
            describe(&app, RightSection::Unstaged)[0],
            "v node_modules/ 13"
        );
        assert!(app.changes_tree.by_session.contains_key("session-1"));
    }

    /// The row layout is cached across frames, so it has to follow a new read
    /// of the lists and a change to the expansions, never serve stale rows.
    #[test]
    fn the_cached_rows_follow_the_lists_and_the_expansions() {
        let (mut app, worktree) = repo_app();
        app.handle_key(enter()).unwrap();
        settle(&mut app, idle);
        assert_eq!(app.current_files_len(), 6);

        std::fs::write(worktree.join("later.md"), "later\n").unwrap();
        load_lists(&mut app, &worktree);
        assert_eq!(app.current_files_len(), 7, "a new read adds its row");
        assert_eq!(
            describe(&app, RightSection::Unstaged)
                .last()
                .map(String::as_str),
            Some("notes.md 1")
        );

        app.files_index = describe(&app, RightSection::Unstaged)
            .iter()
            .position(|row| row == "v node_modules/ 13")
            .expect("the expanded folder");
        app.handle_key(enter()).unwrap();
        assert_eq!(
            app.current_files_len(),
            3,
            "collapsing drops the folder's rows"
        );
    }

    /// A new read that lands in the very allocation the old list had, with the
    /// same length, is still a new read: the cache follows assignments, not
    /// addresses.
    #[test]
    fn the_cached_rows_follow_a_new_list_in_the_same_allocation() {
        let (mut app, _worktree) = repo_app();
        app.handle_key(enter()).unwrap();
        settle(&mut app, idle);
        assert_eq!(
            describe(&app, RightSection::Unstaged)
                .last()
                .map(String::as_str),
            Some("notes.md 1")
        );

        let mut reused = std::mem::take(&mut app.engine.unstaged_files);
        let folder_row = reused[0].clone();
        reused.clear();
        reused.extend([file("other.md", "?"), folder_row]);
        let staged = std::mem::take(&mut app.engine.staged_files);
        app.engine.set_changed_files(staged, reused);

        assert_eq!(
            describe(&app, RightSection::Unstaged)[..2],
            ["other.md 1", "v node_modules/ 13"]
        );
    }

    #[test]
    fn a_nested_repository_row_neither_expands_nor_opens_a_diff() {
        let mut app = test_app(default_bindings());
        app.engine.unstaged_files = vec![ChangedFile {
            kind: ChangedFileKind::NestedRepository,
            ..file("vendor/lib", "?")
        }];
        app.selected_left = 1;
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;
        app.files_index = 0;

        app.handle_key(enter()).unwrap();

        assert!(!matches!(app.center_mode, CenterMode::Diff { .. }));
        assert!(app.changes_tree.pending_listings.is_empty());
        assert!(app.status.text().contains("repository of its own"));
        assert_eq!(
            hint_word(&app),
            None,
            "the key does nothing here, so the hints do not offer it"
        );
    }

    /// `name` is a full-strength chip on the status line, as a busy, warning or
    /// error status draws it.
    fn assert_status_chip(app: &mut App, name: &str) {
        let chip = app.theme.name_style();
        assert_status_chip_as(app, name, chip);
    }

    /// `name` is the quiet chip an information status draws, in the status
    /// line's own tone.
    fn assert_info_status_chip(app: &mut App, name: &str) {
        let chip = ratatui::style::Style::default()
            .fg(app.theme.overlay_bg)
            .bg(app.theme.status_info_fg);
        assert_status_chip_as(app, name, chip);
    }

    fn assert_status_chip_as(app: &mut App, name: &str, chip: ratatui::style::Style) {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let entry = app.status.most_recent().expect("status entry present");
        let segments = entry
            .segments
            .as_deref()
            .expect("status sentence must carry prose segments");
        assert!(
            segments.iter().any(|seg| matches!(
                seg,
                dux_core::prose::ProseSegment::Name { name: n, .. } if n == name
            )),
            "expected {name:?} as a name segment in {segments:?}"
        );

        let mut terminal = Terminal::new(TestBackend::new(140, 24)).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render app");
        let buf = terminal.backend().buffer();
        let rows: Vec<String> = (22..24)
            .map(|y| (0..140).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        let joined = rows.join("\n");
        assert!(
            !joined.contains(&format!("\"{name}\"")),
            "status line must not quote {name:?}:\n{joined}"
        );
        let chars: Vec<String> = name.chars().map(|c| c.to_string()).collect();
        let len = u16::try_from(chars.len()).unwrap();
        let mut found = false;
        for y in 22..24u16 {
            for x in 0..140u16.saturating_sub(len) {
                if (0..len).all(|i| buf[(x + i, y)].symbol() == chars[usize::from(i)]) {
                    found = true;
                    for cx in x..x + len {
                        let cell = &buf[(cx, y)];
                        assert_eq!(
                            (Some(cell.fg), Some(cell.bg)),
                            (chip.fg, chip.bg),
                            "{name:?} at ({x},{y}) col {cx} is not in chip colors:\n{joined}"
                        );
                        assert!(
                            !cell.modifier.contains(ratatui::style::Modifier::BOLD),
                            "{name:?} at ({x},{y}) col {cx} is bold:\n{joined}"
                        );
                    }
                    assert!(
                        x > 0
                            && buf[(x - 1, y)].symbol() == " "
                            && buf[(x - 1, y)].bg == chip.bg.unwrap(),
                        "{name:?} missing left chip pad:\n{joined}"
                    );
                    assert!(
                        buf[(x + len, y)].symbol() == " "
                            && buf[(x + len, y)].bg == chip.bg.unwrap(),
                        "{name:?} missing right chip pad:\n{joined}"
                    );
                }
            }
        }
        assert!(found, "{name:?} not rendered on status line:\n{joined}");
    }

    fn drain_engine_until_error(app: &mut App, label: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.drain_events();
            if app.status.tone() == crate::statusline::StatusTone::Error {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{label}: engine refusal never arrived; status={:?}",
                app.status.most_recent()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn changes_refusals_draw_names_as_chips_on_the_status_line() {
        // 1. "There is nothing in <folder> that a delete would remove" and "... to stage"
        let mut app = test_app(default_bindings());
        app.engine.unstaged_files = vec![ChangedFile {
            kind: ChangedFileKind::Directory(dux_core::model::FolderContents {
                file_count: 0,
                nested_repositories: 1,
                ..Default::default()
            }),
            ..file("vendor", "?")
        }];
        app.selected_left = 1;
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;
        app.files_index = 0;

        app.confirm_discard_selected_file();
        assert_info_status_chip(&mut app, "vendor/");

        let mut app = test_app(default_bindings());
        repositories_only_rows(&mut app);
        app.files_index = 0;
        app.handle_key(space()).unwrap();
        assert_info_status_chip(&mut app, "a-repos/");

        // 2. Engine stage refusal (linked worktree inside the working copy)
        let (mut app, worktree) = repo_app();
        run_git(
            &worktree,
            &["worktree", "add", "-q", "-b", "linked-chip-wt", "inner-wt"],
        );
        let reaction = app
            .engine
            .apply(dux_core::engine::Command::StageFile {
                worktree_path: worktree.clone(),
                path: "inner-wt".into(),
            })
            .expect("stage dispatched");
        app.apply_reaction(reaction);
        drain_engine_until_error(&mut app, "stage linked worktree");
        assert_status_chip(&mut app, "inner-wt/");

        // 3. Engine unstage failure (git failure keeps path as chip). The agent is
        // watched before its index breaks, so the read the unstage starts is not a
        // new selection's and its failure stays off the line.
        let (mut app, worktree) = repo_app();
        app.reload_changed_files();
        drain_until(&mut app, "the read of the intact repository", |app| {
            app.pending_changed_files_refresh.is_none()
        });
        std::fs::write(worktree.join(".git/index"), b"not-a-git-index").unwrap();
        let reaction = app
            .engine
            .apply(dux_core::engine::Command::UnstageFile {
                worktree_path: worktree.clone(),
                path: "notes.md".into(),
            })
            .expect("unstage dispatched");
        app.apply_reaction(reaction);
        drain_engine_until_error(&mut app, "unstage failure");
        assert_status_chip(&mut app, "notes.md");

        // 4. Engine discard refusal (DiscardClassifyError and git::Refusal)
        let (mut app, worktree) = repo_app();
        let reaction = app
            .engine
            .apply(dux_core::engine::Command::DiscardFileLive {
                worktree_path: worktree.clone(),
                path: "README".into(),
            })
            .expect("discard dispatched");
        app.apply_reaction(reaction);
        drain_engine_until_error(&mut app, "discard classify");
        assert_status_chip(&mut app, "README");

        let (mut app, worktree) = repo_app();
        let reaction = app
            .engine
            .apply(dux_core::engine::Command::DiscardFile {
                worktree_path: worktree.clone(),
                path: "notes.md".into(),
                is_untracked: true,
                confirmed: git::ConfirmedEntry::Folder { files: 1 },
            })
            .expect("discard dispatched");
        app.apply_reaction(reaction);
        drain_engine_until_error(&mut app, "discard changed folder");
        assert_status_chip(&mut app, "notes.md/");
    }

    /// A folder a listing narrates, and the file a plain-folder delete removes,
    /// reach the status line as a chip busy and final alike.
    #[test]
    fn folder_listing_and_plain_delete_statuses_draw_the_name_as_a_chip() {
        let (mut app, _worktree) = repo_app();
        app.handle_key(enter()).unwrap();
        assert_status_chip(&mut app, "node_modules/");
        settle(&mut app, idle);
        assert_info_status_chip(&mut app, "node_modules/");

        let plain = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(plain.path().join("inside")).unwrap();
        std::fs::write(plain.path().join("inside/a.txt"), "a\n").unwrap();
        let session_id = app.selected_session().unwrap().id.clone();
        let seq = app.spawn_plain_folder_listing(
            &session_id,
            plain.path().to_path_buf(),
            ChangesSide::Unstaged,
            "inside",
            ListingStatus::Announced,
        );
        app.changes_tree
            .by_session
            .entry(session_id)
            .or_default()
            .expanded
            .entry(ChangesSide::Unstaged)
            .or_default()
            .insert(
                "inside".to_string(),
                FolderListing {
                    children: None,
                    pending_seq: Some(seq),
                    error: None,
                    seen: ExpandedFolderSeen::Plain { revision: 0 },
                },
            );
        assert_status_chip(&mut app, "inside/");
        settle(&mut app, idle);
        assert_info_status_chip(&mut app, "inside/");

        let (tx, rx) = mpsc::channel();
        // Take the listing's finals off the line: under `Retain` an `Info`
        // leaves through the queue's dwell, one turn per tick.
        let mut now = Instant::now();
        for _ in 0..8 {
            now += Duration::from_secs(60);
            let _ = app.status.tick(now, dux_core::statusline::BUSY_TIMEOUT);
        }
        app.changes_tree
            .pending_plain_discards
            .push(PendingPlainDiscard {
                session_id: "s_elsewhere".to_string(),
                label: "notes.txt".to_string(),
                status_key: "plain-discard-status".to_string(),
                rx,
            });
        tx.send(Ok(())).unwrap();
        app.drain_plain_discards();
        assert_info_status_chip(&mut app, "notes.txt");
    }

    /// The busy and final sentences of a whole-folder stage, unstage and delete,
    /// and the two hints about a folder git will not list inside, carry the
    /// folder's path as a chip.
    #[test]
    fn folder_op_and_hint_statuses_draw_the_path_as_a_chip() {
        let (mut app, _worktree) = repo_app();

        for op in [FolderOp::Stage, FolderOp::Unstage, FolderOp::Delete] {
            app.start_folder_op(op, &folder("node_modules", "?", 13));
            assert_status_chip(&mut app, "node_modules/");
            settle(&mut app, idle);
            assert_info_status_chip(&mut app, "node_modules/");
        }

        let mut app = test_app(default_bindings());
        app.engine.unstaged_files = vec![ChangedFile {
            kind: ChangedFileKind::NestedRepository,
            ..file("vendor/lib", "?")
        }];
        app.selected_left = 1;
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;
        app.files_index = 0;
        app.handle_key(enter()).unwrap();
        assert_info_status_chip(&mut app, "vendor/lib/");

        let mut app = test_app(default_bindings());
        app.engine.unstaged_files = vec![ChangedFile {
            kind: ChangedFileKind::LinkedWorktree,
            ..file("inner-wt", "?")
        }];
        app.selected_left = 1;
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;
        app.files_index = 0;
        app.handle_key(enter()).unwrap();
        assert_info_status_chip(&mut app, "inner-wt/");
    }

    fn app_with_driven_nested_agent() -> (App, PathBuf) {
        use dux_core::attachments::{ConnectionFacts, Surface, Target, TargetKind};

        let (mut app, worktree) = repo_app();
        let nested = worktree.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("tracked.txt"), "committed\n").unwrap();
        run_git(&worktree, &["add", "nested/tracked.txt"]);
        run_git(
            &worktree,
            &["commit", "-q", "-m", "add tracked nested file"],
        );
        std::fs::write(nested.join("tracked.txt"), "edited-by-nested\n").unwrap();
        std::fs::write(nested.join("untracked.txt"), "draft-by-nested\n").unwrap();

        let mut nested_agent = app.engine.sessions[0].clone();
        nested_agent.id = "s_nested".to_string();
        nested_agent.slot_tab_id = "s_nested-slot".to_string();
        nested_agent.title = Some("nested-agent".to_string());
        nested_agent.workspace = dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen(nested.to_string_lossy().into_owned()),
        );
        app.engine.sessions.push(nested_agent);
        app.engine.attachments.register(
            "browser-nested",
            ConnectionFacts {
                surface: Surface::Browser,
                device: Some("Firefox".to_string()),
                address: Some("10.0.0.7".parse().unwrap()),
                verified: false,
                events: true,
                browser: None,
            },
            None,
        );
        app.engine
            .attachments
            .attach(
                "browser-nested",
                Target {
                    kind: TargetKind::Tab,
                    id: "s_nested-slot".to_string(),
                    agent: Some("s_nested".to_string()),
                },
                None,
                None,
            )
            .unwrap();
        let owners = std::sync::Arc::new(dux_core::pty_owners::PtySizeOwners::default());
        app.engine
            .attachments
            .use_owners(std::sync::Arc::clone(&owners));
        let browser_conn = owners.next_conn_id();
        owners.join_row(
            "s_nested-slot",
            dux_core::pty_owners::RowKey::Agent("s_nested".to_string()),
        );
        owners.claim_for_resize(
            "s_nested-slot",
            browser_conn,
            dux_core::pty_owners::ResizeIntent::TakeOver {
                expected_owner: None,
            },
            Some("Firefox"),
            |_| {},
        );
        assert!(
            !app.engine
                .admit_write(&dux_core::engine::RowChange::NoRow)
                .unwrap()
                .is_empty(),
            "s_nested must be driven by the browser"
        );
        (app, nested)
    }

    #[test]
    fn tui_discard_refuses_entries_inside_a_driven_nested_agent_folder() {
        let (mut app, nested) = app_with_driven_nested_agent();

        // 1. Untracked file inside the driven nested agent's folder.
        app.prompt = PromptState::ConfirmDiscardFile {
            file_path: "nested/untracked.txt".to_string(),
            kind: ChangedFileKind::File,
            plain_folder: false,
            fate: crate::app::DiscardFileFate::Restore,
            focus: ConfirmFocus::Cancel,
        };
        app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
        drain_engine_until_error(&mut app, "discard untracked in driven nested folder");
        assert!(
            app.status.text().contains("being driven from"),
            "expected driven refusal, got: {}",
            app.status.text()
        );
        assert_status_has_prose_chips(
            &app,
            &["nested-agent", "Firefox"],
            "untracked file in driven folder",
        );
        assert_eq!(
            std::fs::read_to_string(nested.join("untracked.txt")).unwrap(),
            "draft-by-nested\n",
            "untracked file inside driven nested folder must not be deleted"
        );

        // 2. Tracked modified file inside the driven nested agent's folder.
        app.status.set(Instant::now(), None, StatusTone::Info, "");
        app.prompt = PromptState::ConfirmDiscardFile {
            file_path: "nested/tracked.txt".to_string(),
            kind: ChangedFileKind::File,
            plain_folder: false,
            fate: crate::app::DiscardFileFate::Restore,
            focus: ConfirmFocus::Cancel,
        };
        app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
        drain_engine_until_error(&mut app, "discard tracked in driven nested folder");
        assert!(
            app.status.text().contains("being driven from"),
            "expected driven refusal, got: {}",
            app.status.text()
        );
        assert_status_has_prose_chips(
            &app,
            &["nested-agent", "Firefox"],
            "tracked file in driven folder",
        );
        assert_eq!(
            std::fs::read_to_string(nested.join("tracked.txt")).unwrap(),
            "edited-by-nested\n",
            "tracked file inside driven nested folder must not be restored"
        );

        // 3. Untracked folder inside the driven nested agent's folder (FolderOp::Delete).
        let sub = nested.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("a.txt"), "keep-sub\n").unwrap();
        app.status.set(Instant::now(), None, StatusTone::Info, "");
        app.prompt = PromptState::ConfirmDiscardFile {
            file_path: "nested/sub".to_string(),
            kind: ChangedFileKind::Directory(dux_core::model::FolderContents {
                file_count: 1,
                ..Default::default()
            }),
            plain_folder: false,
            fate: crate::app::DiscardFileFate::Restore,
            focus: ConfirmFocus::Cancel,
        };
        app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
        settle(&mut app, idle);
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status.text().contains("being driven from"),
            "expected driven refusal for folder delete, got: {}",
            app.status.text()
        );
        assert_status_has_prose_chips(
            &app,
            &["nested-agent", "Firefox"],
            "folder delete in driven folder",
        );
        assert_eq!(
            std::fs::read_to_string(sub.join("a.txt")).unwrap(),
            "keep-sub\n",
            "folder inside driven nested folder must not be deleted"
        );
    }

    fn assert_status_has_prose_chips(app: &App, expected_names: &[&str], context: &str) {
        let (_, _, status_text) = app
            .status
            .most_recent_tui_status()
            .unwrap_or_else(|| panic!("{context}: missing status text"));
        let prose = status_text.prose().unwrap_or_else(|| {
            panic!(
                "{context}: status was built from a flattened string: {:?}",
                status_text.message()
            )
        });
        let names: Vec<&str> = prose
            .segments()
            .iter()
            .filter_map(|seg| match seg {
                dux_core::prose::ProseSegment::Name { name, .. } => Some(name.as_str()),
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect();
        for expected in expected_names {
            assert!(
                names.contains(expected),
                "{context}: expected chip {expected:?}, got chips {names:?} in {prose:?}"
            );
        }
        let spans = crate::app::components::prose_spans(
            prose,
            ratatui::style::Style::default(),
            &app.theme,
        );
        let rendered: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            !rendered.contains('"'),
            "{context}: rendered prose must not quote names: {rendered}"
        );
    }

    #[test]
    fn tui_claimed_and_occupied_folder_refusals_use_shared_prose_chips() {
        let (mut app, worktree) = repo_app();
        let target = worktree.join("node_modules");
        let short_target = dux_core::home_path::shorten_home(&target);

        // 1. Folder claimed for removal: FolderOp::Delete uses ClaimRefused::prose.
        let claim = app
            .engine
            .worktree_ops()
            .claim_for_destructive_as(&target, Duration::ZERO, "an editor delete")
            .expect("claim target");
        app.status.set(Instant::now(), None, StatusTone::Info, "");
        app.start_folder_op(FolderOp::Delete, &folder("node_modules", "?", 13));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        let (_, _, status_text) = app.status.most_recent_tui_status().expect("status");
        let expected_claim = dux_core::worktree_ops::ClaimRefused::CoveredByRemoval {
            by: Some("an editor delete"),
            covering: None,
        }
        .prose("delete", &target);
        assert_eq!(
            status_text.prose(),
            Some(&expected_claim),
            "claimed folder refusal must match ClaimRefused::prose"
        );
        assert_status_has_prose_chips(&app, &[short_target.as_str()], "claimed folder delete");

        // 2. Command::DiscardFile on a claimed folder returns the same ClaimRefused::prose.
        let err = app
            .engine
            .apply(dux_core::engine::Command::DiscardFile {
                worktree_path: worktree.clone(),
                path: "node_modules".to_string(),
                is_untracked: true,
                confirmed: git::ConfirmedEntry::Folder { files: 13 },
            })
            .expect_err("claimed folder discard must be refused");
        let segments = dux_core::answer::reason_of(&err)
            .segments
            .expect("DiscardFile claim refusal must carry prose segments");
        assert_eq!(
            dux_core::prose::Prose::from_segments(segments),
            expected_claim
        );
        drop(claim);

        // 3. Occupied folder: a standalone agent inside `node_modules` refuses FolderOp::Delete
        //    and Command::DiscardFile with the path and agent name as chips.
        let nested_dir = target.join("pkg0");
        let short_nested = dux_core::home_path::shorten_home(&nested_dir);
        let mut occupant = app.engine.sessions[0].clone();
        occupant.id = "s_occ".to_string();
        occupant.slot_tab_id = "s_occ-slot".to_string();
        occupant.title = Some("occ-agent".to_string());
        occupant.workspace = dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen(nested_dir.to_string_lossy().into_owned()),
        );
        app.engine.sessions.push(occupant);

        app.status.set(Instant::now(), None, StatusTone::Info, "");
        app.start_folder_op(FolderOp::Delete, &folder("node_modules", "?", 13));
        settle(&mut app, idle);
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert_status_has_prose_chips(
            &app,
            &[short_target.as_str(), "occ-agent", short_nested.as_str()],
            "occupied folder delete",
        );

        let err = app
            .engine
            .apply(dux_core::engine::Command::DiscardFile {
                worktree_path: worktree.clone(),
                path: "node_modules".to_string(),
                is_untracked: true,
                confirmed: git::ConfirmedEntry::Folder { files: 13 },
            })
            .expect_err("occupied folder discard must be refused");
        let segments = dux_core::answer::reason_of(&err)
            .segments
            .expect("DiscardFile occupant refusal must carry prose segments");
        let prose = dux_core::prose::Prose::from_segments(segments);
        let names: Vec<&str> = prose
            .segments()
            .iter()
            .filter_map(|seg| match seg {
                dux_core::prose::ProseSegment::Name { name, .. } => Some(name.as_str()),
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect();
        assert!(
            names.contains(&short_target.as_str())
                && names.contains(&"occ-agent")
                && names.contains(&short_nested.as_str()),
            "DiscardFile occupant prose must chip target, agent, and nested path: {prose:?}"
        );
    }

    #[test]
    fn folder_op_pending_and_hold_refusals_use_prose_chips_and_set_engine_error() {
        let (mut app, worktree) = repo_app();
        // A claim names the folder as the filesystem resolves it, which differs
        // from the spelling the test built when the temporary folder sits behind
        // a symbolic link (macOS).
        let short_wt =
            dux_core::home_path::shorten_home(&worktree.canonicalize().expect("worktree"));
        let session_id = app.selected_session().expect("selected").id.clone();

        // 1. Already-pending folder op shows the folder name as a chip, never quoted.
        let (_tx, rx) = std::sync::mpsc::channel();
        app.changes_tree.pending_ops.push(PendingFolderOp {
            session_id: session_id.clone(),
            op: FolderOp::Stage,
            label: "src/ui".to_string(),
            count_words: "2 files".to_string(),
            repository: false,
            status_key: op_status_key(&session_id, "src/ui"),
            rx,
        });
        app.status.set(Instant::now(), None, StatusTone::Info, "");
        app.start_folder_op(FolderOp::Stage, &folder("src/ui", "M", 2));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Info);
        assert_status_has_prose_chips(&app, &["src/ui/"], "already-pending folder op");
        app.changes_tree.pending_ops.clear();

        // 2. Folder op hold refusal routes through set_engine_error with folder chip.
        let wt_claim = app
            .engine
            .worktree_ops()
            .claim_for_destructive(&worktree)
            .expect("claim worktree");
        app.status.set(Instant::now(), None, StatusTone::Info, "");
        app.start_folder_op(FolderOp::Stage, &folder("src/ui", "M", 2));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert_status_has_prose_chips(&app, &[short_wt.as_str()], "start_folder_op hold refusal");
        drop(wt_claim);

        // 3. Plain-folder discard hold refusal routes through set_engine_error with folder chip.
        let created = dux_core::agent_folders::create_agent_folder(
            &worktree.parent().expect("parent").join("plain-agents"),
            "plain-agent-dir",
        )
        .expect("create plain folder");
        let plain_root = created.path.clone();
        std::fs::write(plain_root.join("notes.txt"), "hello\n").expect("write notes");
        let short_plain =
            dux_core::home_path::shorten_home(&plain_root.canonicalize().expect("plain folder"));
        let mut plain_session = app.engine.sessions[0].clone();
        plain_session.id = "s-plain".to_string();
        plain_session.slot_tab_id = "s-plain-slot".to_string();
        plain_session.workspace =
            dux_core::model::AgentWorkspace::Folder(dux_core::model::FolderWorkspace {
                folder_path: plain_root.to_string_lossy().into_owned(),
                origin: dux_core::model::FolderOrigin::CreatedByDux(created.identity),
            });
        app.engine.sessions.push(plain_session);
        let _ = app.engine.record_folder_repo_status(
            "s-plain",
            dux_core::git::FolderRepoStatus::NoRepo,
            std::time::Instant::now(),
        );
        app.rebuild_left_items();
        app.reselect_left_session("s-plain");

        let plain_claim = app
            .engine
            .worktree_ops()
            .claim_for_destructive(&plain_root)
            .expect("claim plain folder");
        app.status.set(Instant::now(), None, StatusTone::Info, "");
        app.start_plain_folder_discard("notes.txt", &ChangedFileKind::File);
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert_status_has_prose_chips(
            &app,
            &[short_plain.as_str()],
            "start_plain_folder_discard hold refusal",
        );
        drop(plain_claim);
    }

    /// A plain folder's Changes pane names the path it deletes as a chip on the
    /// busy it shows while the delete runs.
    #[test]
    fn a_plain_folder_delete_busy_draws_the_path_as_a_chip() {
        let (mut app, worktree) = repo_app();
        let created = dux_core::agent_folders::create_agent_folder(
            &worktree.parent().expect("parent").join("plain-agents-busy"),
            "plain-agent-busy",
        )
        .expect("create plain folder");
        let plain_root = created.path.clone();
        std::fs::write(plain_root.join("notes.txt"), "hello\n").expect("write notes");
        let mut plain_session = app.engine.sessions[0].clone();
        plain_session.id = "s-plain-busy".to_string();
        plain_session.slot_tab_id = "s-plain-busy-slot".to_string();
        plain_session.workspace =
            dux_core::model::AgentWorkspace::Folder(dux_core::model::FolderWorkspace {
                folder_path: plain_root.to_string_lossy().into_owned(),
                origin: dux_core::model::FolderOrigin::CreatedByDux(created.identity),
            });
        app.engine.sessions.push(plain_session);
        let _ = app.engine.record_folder_repo_status(
            "s-plain-busy",
            dux_core::git::FolderRepoStatus::NoRepo,
            std::time::Instant::now(),
        );
        app.rebuild_left_items();
        app.reselect_left_session("s-plain-busy");

        app.status.set(Instant::now(), None, StatusTone::Info, "");
        app.start_plain_folder_discard("notes.txt", &ChangedFileKind::File);
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        assert_status_has_prose_chips(&app, &["notes.txt"], "plain folder delete busy");
    }

    #[test]
    fn folder_op_drain_shows_engine_refusals_through_shared_helper_and_keeps_plain_prefix() {
        use dux_core::operations::{InTheWay, OperationKind};

        let (mut app, _worktree) = repo_app();
        let session_id = app.selected_session().expect("selected").id.clone();
        let push_op = |app: &mut App, err: anyhow::Error| {
            let (tx, rx) = std::sync::mpsc::channel();
            tx.send(Err(err)).unwrap();
            app.changes_tree.pending_ops.push(PendingFolderOp {
                session_id: session_id.clone(),
                op: FolderOp::Stage,
                label: "src/ui".to_string(),
                count_words: "2 files".to_string(),
                repository: false,
                status_key: op_status_key(&session_id, "src/ui"),
                rx,
            });
            assert!(app.drain_folder_ops());
        };

        // 1. InTheWay routes through App::engine_refusal_status.
        push_op(
            &mut app,
            anyhow::Error::new(InTheWay {
                id: "op-cfg-1".to_string(),
                kind: OperationKind::ConfigWrite,
            }),
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            !app.status.text().contains("op-cfg-1")
                && !app.status.text().contains("Could not stage")
                && app
                    .status
                    .text()
                    .contains("still being written to config.toml"),
            "folder op InTheWay must route through the shared engine refusal helper: {}",
            app.status.text()
        );

        // 2. RowDriven routes through App::engine_refusal_status (no RowDriven special case)
        // and preserves the driving device chip.
        let driven = dux_core::engine::RowDriven {
            row: dux_core::pty_owners::RowKey::Agent(session_id.clone()),
            driver: Some("laptop".to_string()),
            reach: dux_core::engine::Reach::Named,
        };
        push_op(&mut app, anyhow::Error::new(driven));
        assert_status_has_prose_chips(&app, &["laptop"], "folder op RowDriven");

        // 3. Plain error keeps the "Could not stage ..." wrapper.
        push_op(&mut app, anyhow::anyhow!("permission denied"));
        assert_eq!(
            app.status.text(),
            "Could not stage \"src/ui\": permission denied."
        );
    }

    /// The commit success message advertises the push key only where pushing can
    /// succeed: a standalone agent has no branch, so it must not name a push key
    /// that refuses one keystroke later.
    #[test]
    fn the_commit_success_message_only_advertises_a_push_that_can_happen() {
        let managed = commit_success_message(Some("Ctrl-u"));
        assert!(
            managed.contains("Ctrl-u") && managed.contains("push"),
            "got: {managed}"
        );

        let standalone = commit_success_message(None);
        assert!(
            standalone.contains("committed successfully"),
            "still says the commit worked, got: {standalone}"
        );
        assert!(
            !standalone.to_lowercase().contains("push"),
            "and never points at a push that will be refused, got: {standalone}"
        );
    }

    #[test]
    fn refresh_selected_project_blocks_repeat_presses_while_pull_is_running() {
        let mut app = test_app(default_bindings());
        // Flat model: project actions resolve the selected AGENT's project, so
        // select the seeded session's row rather than a (now-absent) project header.
        app.selected_left = app
            .left_items()
            .iter()
            .position(|i| matches!(i, LeftItem::Session(_)))
            .expect("session row");

        app.refresh_selected_project()
            .expect("start project refresh");
        app.refresh_selected_project()
            .expect("repeat refresh should not error");

        let repo_path = app.engine.projects[0].path.clone();
        assert_eq!(
            app.engine.project_folder_action(&repo_path),
            Some(dux_core::engine::ProjectFolderAction::Pull)
        );
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Warning);
        assert!(
            app.status
                .text()
                .starts_with("dux is already pulling for project"),
            "{}",
            app.status.text()
        );
    }

    /// The key-driven git actions go through the same workspace gate the HTTP
    /// routes do, so a keystroke and a curl refuse a standalone agent for the
    /// same reason and in the same words. Push in particular publishes a
    /// BRANCH, which is the half that does not exist here.
    #[test]
    fn push_and_pull_keys_refuse_a_standalone_agent_with_the_shared_sentence() {
        let folder = tempfile::tempdir().expect("folder");
        for action in ["push", "pull"] {
            let mut app = test_app(default_bindings());
            select_standalone_agent(&mut app, folder.path());
            if action == "push" {
                app.push_to_remote().expect("the refusal is not an error");
            } else {
                app.pull_from_remote().expect("the refusal is not an error");
            }
            assert_eq!(
                app.status.tone(),
                crate::statusline::StatusTone::Error,
                "{action} must refuse: {}",
                app.status.text()
            );
            assert!(
                app.status.text().contains("standalone agent"),
                "{action} must say what this agent is: {}",
                app.status.text()
            );
            assert!(
                app.status.text().contains("as a project"),
                "{action} must point somewhere: {}",
                app.status.text()
            );
        }
    }

    /// The changes-panel actions are FOLDER driven, not agent driven: they
    /// refuse in a folder with no repository, and the refusal is the folder's
    /// own sentence rather than a git error about a repository nobody named.
    #[test]
    fn staging_keys_refuse_a_folder_with_no_repository_in_its_own_words() {
        let folder = tempfile::tempdir().expect("folder");
        let mut app = test_app(default_bindings());
        select_standalone_agent(&mut app, folder.path());
        app.engine.folder_repo_statuses.insert(
            app.engine.sessions[0].id.clone(),
            dux_core::git::FolderRepoStatus::NoRepo,
        );

        app.commit_input = TextInput::with_text("a message".to_string());
        app.execute_commit().expect("the refusal is not an error");
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status.text().contains("no git repository"),
            "got {}",
            app.status.text()
        );
        assert!(
            !app.status.text().to_lowercase().contains("busy"),
            "a folder with no repository is never a busy one: {}",
            app.status.text()
        );
    }

    /// Closing the diff retires the spinner straight away: the wait it was
    /// explaining is over from the user's point of view, whatever the worker is
    /// still doing.
    #[test]
    fn closing_the_diff_retires_its_pending_request() {
        let repo = tempfile::tempdir().expect("repo");
        let mut app = test_app(default_bindings());
        select_a_modified_file_in_a_repo(&mut app, repo.path());

        app.open_diff_for_selected_file();
        assert!(app.pending_diff.is_some());

        app.close_diff_view();

        assert!(matches!(app.center_mode, CenterMode::Agent));
        assert!(app.pending_diff.is_none(), "the request is abandoned");
    }

    #[test]
    fn pull_from_remote_blocks_repeat_presses_while_pull_is_running() {
        let mut app = test_app(default_bindings());
        app.selected_left = 1;

        app.pull_from_remote().expect("start session pull");
        app.pull_from_remote()
            .expect("repeat pull should not error");

        let repo_path = app.engine.sessions[0]
            .managed_worktree()
            .expect("managed test session")
            .to_string();
        assert!(app.engine.is_in_flight(&InFlightKey::Pull(repo_path)));
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Warning);
        assert!(app.status.text().contains("already in progress"));
    }

    /// The `refresh-changes` palette command has to actually ASK GIT AGAIN. The
    /// test seeds a bogus changed file that only a real recompute can dislodge,
    /// and pins the counts the final status reports, so deleting the refresh
    /// leaves the ghost in place and the message wrong.
    #[test]
    fn refresh_changes_command_recomputes_the_lists_and_reports_the_counts() {
        let mut app = test_app(default_bindings());
        init_git_repo_with_modified_file(&app, "tracked.txt", "before\n", "after\n");
        let ghost = changed_file("ghost.txt", " M", 0, 0);
        app.engine.staged_files = vec![ghost.clone()];
        app.engine.unstaged_files = vec![ghost];

        app.execute_command("refresh-changes")
            .expect("refresh changes");
        drain_until(&mut app, "busy status to settle", |app| {
            app.status.tone() != crate::statusline::StatusTone::Busy
        });

        assert!(
            app.engine.staged_files.is_empty(),
            "the seeded staged ghost must be gone, got: {:?}",
            app.engine.staged_files
        );
        assert_eq!(
            app.engine
                .unstaged_files
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            vec!["tracked.txt"],
            "the recompute must report what git actually says"
        );
        assert!(
            app.status.message().contains("0 staged, 1 unstaged"),
            "the final must report the counts it just computed, got: {}",
            app.status.message()
        );
    }

    /// The git read must happen on a worker, never on the interface thread: a
    /// repository another process has locked would otherwise freeze the whole
    /// TUI, and this command exists precisely for "I just did something in a
    /// shell", which is when a lock is most likely. The observable contract is
    /// that the call RETURNS with its busy still open and the lists untouched;
    /// only a later drain carries the answer.
    #[test]
    fn refresh_changes_command_reads_git_on_a_worker_not_on_the_ui_thread() {
        let mut app = test_app(default_bindings());
        init_git_repo_with_modified_file(&app, "tracked.txt", "before\n", "after\n");

        app.execute_command("refresh-changes")
            .expect("refresh changes");

        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Busy,
            "the command must return while the read is still in flight, got: {}",
            app.status.message()
        );
        assert!(
            app.engine.unstaged_files.is_empty(),
            "nothing may be computed inline, got: {:?}",
            app.engine.unstaged_files
        );

        drain_until(&mut app, "busy status to settle", |app| {
            app.status.tone() != crate::statusline::StatusTone::Busy
        });
        assert_eq!(
            app.engine
                .unstaged_files
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            vec!["tracked.txt"],
            "the worker's answer must land on the drain"
        );
    }

    /// A refresh whose watch moved while git was reading has nothing to report:
    /// the engine drops that answer as stale, so the lists never took it, and
    /// counting them would report the previous agent's numbers under this
    /// agent's name. The busy still has to go.
    #[test]
    fn refresh_changes_that_lost_its_watch_retires_the_busy_without_reporting() {
        let mut app = test_app(default_bindings());
        init_git_repo_with_modified_file(&app, "tracked.txt", "before\n", "after\n");

        app.execute_command("refresh-changes")
            .expect("refresh changes");
        // The user moves on before the answer lands.
        *app.engine.watched_worktree.lock().expect("watch lock") =
            Some(std::path::PathBuf::from("/tmp/dux-some-other-worktree"));
        drain_until(&mut app, "stale changed-files refresh to clear", |app| {
            app.pending_changed_files_refresh.is_none()
        });

        assert!(
            !app.status.message().contains("refreshed"),
            "a dropped answer must not be reported, got: {}",
            app.status.message()
        );
        assert!(
            app.status
                .snapshot()
                .iter()
                .all(|s| s.tone != crate::statusline::StatusTone::Busy.as_wire()),
            "no keyed busy may be left open"
        );
    }

    /// A git that could not answer is not an empty answer. Swallowing the error
    /// reports "0 staged, 0 unstaged", which tells the user their worktree is
    /// clean when dux has no idea what is in it.
    #[test]
    fn refresh_changes_command_reports_a_git_failure_as_a_failure() {
        let mut app = test_app(default_bindings());
        // A directory that EXISTS and is not a repository, so git answers with
        // an error. A directory that is GONE is a different thing with a verdict
        // of its own, and its own refusal. Outside the fixture's own repository,
        // or git walks up and answers about that one.
        let not_a_repo = dux_core::test_scratch::ScratchDir::new();
        app.engine.sessions[0]
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = not_a_repo.path().to_string_lossy().into_owned();

        app.execute_command("refresh-changes")
            .expect("refresh changes");
        drain_until(&mut app, "busy status to settle", |app| {
            app.status.tone() != crate::statusline::StatusTone::Busy
        });

        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Error,
            "a git failure must read as a failure, got: {}",
            app.status.message()
        );
        assert!(
            !app.status.message().contains("0 staged, 0 unstaged"),
            "a failure must never be reported as a clean worktree, got: {}",
            app.status.message()
        );
        assert!(
            app.status
                .snapshot()
                .iter()
                .all(|s| s.tone != crate::statusline::StatusTone::Busy.as_wire()),
            "no keyed busy may be left open"
        );
    }

    #[test]
    fn slash_search_selects_first_match_and_n_advances() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;
        app.engine.unstaged_files = vec![
            changed_file("src/lib.rs", "M", 1, 0),
            changed_file("src/main.rs", "M", 2, 1),
        ];
        app.engine.staged_files = vec![changed_file("tests/main.rs", "A", 3, 0)];

        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE))
            .unwrap();
        for ch in ['m', 'a', 'i', 'n'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .unwrap();
        }

        assert!(app.files_search_active);
        assert_eq!(app.files_search.text, "main");
        assert_eq!(app.right_section, RightSection::Unstaged);
        assert_eq!(app.files_index, 1);

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE))
            .unwrap();

        assert_eq!(app.right_section, RightSection::Staged);
        assert_eq!(app.files_index, 0);

        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE))
            .unwrap();

        assert_eq!(app.right_section, RightSection::Unstaged);
        assert_eq!(app.files_index, 1);
    }

    #[test]
    fn enter_opens_selected_file_diff_from_files_pane() {
        let mut app = test_app(default_bindings());
        init_git_repo_with_modified_file(
            &app,
            "src/main.rs",
            "fn main() {}\n",
            "fn main() { println!(\"hi\"); }\n",
        );
        app.engine.unstaged_files = vec![changed_file("src/main.rs", "M", 1, 1)];
        app.selected_left = 1;
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        assert_eq!(app.focus, FocusPane::Center);
        assert!(matches!(app.center_mode, CenterMode::Diff { .. }));
    }

    #[test]
    fn mouse_click_right_row_focuses_and_selects_unstaged_file() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.engine.unstaged_files = vec![
            changed_file("a.txt", "M", 1, 0),
            changed_file("b.txt", "M", 2, 1),
        ];
        app.focus = FocusPane::Center;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 79, 2));

        assert_eq!(app.focus, FocusPane::Files);
        assert_eq!(app.right_section, RightSection::Unstaged);
        assert_eq!(app.files_index, 1);
        assert!(matches!(app.center_mode, CenterMode::Agent));
    }

    #[test]
    fn mouse_click_staged_row_focuses_and_selects_that_section() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.engine.staged_files = vec![
            changed_file("a.txt", "M", 1, 0),
            changed_file("b.txt", "M", 2, 1),
        ];
        app.focus = FocusPane::Center;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 79, 10));

        assert_eq!(app.focus, FocusPane::Files);
        assert_eq!(app.right_section, RightSection::Staged);
        assert_eq!(app.files_index, 1);
    }

    /// After another agent is selected, both of its changes lists draw from
    /// their first file, whether the pane was shown or hidden during the switch.
    #[test]
    fn another_agents_changes_lists_start_at_their_top() {
        let files = |prefix: &str| {
            (0..60)
                .map(|index| changed_file(&format!("{prefix}{index}.txt"), "M", 1, 0))
                .collect::<Vec<_>>()
        };
        let first_drawn = |app: &App, rows: &str, section: RightSection| {
            let list = match section {
                RightSection::Staged => app.mouse_layout.staged_list,
                _ => app.mouse_layout.unstaged_list,
            }
            .expect("the list is drawn");
            let row = rows.lines().nth(usize::from(list.y)).unwrap_or_default();
            drawn_changes_file(row)
                .unwrap_or_else(|| panic!("{section:?}'s first row draws a file; got: {row}"))
        };
        for hidden in [false, true] {
            let mut app = test_app(default_bindings());
            let mut second = app.engine.sessions[0].clone();
            second.id = "session-2".to_string();
            app.engine.sessions.push(second);
            app.rebuild_left_items();
            app.selected_left = 1;
            app.engine.unstaged_files = files("f");
            app.engine.staged_files = files("f");
            app.focus = FocusPane::Files;
            for section in [RightSection::Unstaged, RightSection::Staged] {
                app.right_section = section;
                app.files_index = 59;
                let rows = screen(&render_at(&mut app, 120, 40));
                assert!(
                    first_drawn(&app, &rows, section) > 0,
                    "test premise: {section:?} is scrolled down"
                );
            }

            app.focus = FocusPane::Left;
            app.panes.right_hidden = hidden;
            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
                .unwrap();
            assert_eq!(
                app.selected_session().map(|session| session.id.as_str()),
                Some("session-2"),
                "test premise: the other agent is selected"
            );
            app.engine.unstaged_files = files("g");
            app.engine.staged_files = files("g");
            if hidden {
                render_at(&mut app, 120, 40);
                app.panes.right_hidden = false;
            }

            let rows = screen(&render_at(&mut app, 120, 40));
            for section in [RightSection::Unstaged, RightSection::Staged] {
                assert_eq!(
                    first_drawn(&app, &rows, section),
                    0,
                    "hidden during the switch: {hidden}; {section:?} starts at its top"
                );
            }
        }
    }

    #[test]
    fn mouse_wheel_routes_through_the_staged_file_section() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.engine.staged_files = (0..3)
            .map(|index| changed_file(&format!("{index}.txt"), "M", 1, 0))
            .collect();
        app.files_index = 0;

        app.handle_mouse(mouse(MouseEventKind::ScrollDown, 79, 10));

        assert_eq!(app.focus, FocusPane::Files);
        assert_eq!(app.right_section, RightSection::Staged);
        assert_eq!(app.files_index, 1);
    }

    #[test]
    fn mouse_click_right_pane_chrome_focuses_files_pane() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.focus = FocusPane::Left;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 99, 0));

        assert_eq!(app.focus, FocusPane::Files);
    }

    #[test]
    fn mouse_journey_can_switch_files_sections_by_clicking_rows() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.engine.unstaged_files = vec![changed_file("a.txt", "M", 1, 0)];
        app.engine.staged_files = vec![changed_file("b.txt", "A", 3, 0)];

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 79, 1));
        assert_eq!(app.right_section, RightSection::Unstaged);
        assert_eq!(app.files_index, 0);
        assert_eq!(app.focus, FocusPane::Files);
        assert!(matches!(app.center_mode, CenterMode::Agent));

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 79, 9));
        assert_eq!(app.right_section, RightSection::Staged);
        assert_eq!(app.files_index, 0);
        assert_eq!(app.focus, FocusPane::Files);
    }

    #[test]
    fn mouse_double_click_unstaged_file_row_opens_diff() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        init_git_repo_with_modified_file(
            &app,
            "src/main.rs",
            "fn main() {}\n",
            "fn main() { println!(\"hi\"); }\n",
        );
        app.engine.unstaged_files = vec![changed_file("src/main.rs", "M", 1, 1)];
        app.selected_left = 1;
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 79, 1));
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 79, 1));

        assert_eq!(app.focus, FocusPane::Center);
        assert!(matches!(app.center_mode, CenterMode::Diff { .. }));
    }

    /// Double-clicking a file when focus starts on Center must open the diff,
    /// even though the first click gives the pane its focus between them.
    #[test]
    fn mouse_double_click_unstaged_file_opens_diff_from_center_focus() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        init_git_repo_with_modified_file(
            &app,
            "src/main.rs",
            "fn main() {}\n",
            "fn main() { println!(\"hi\"); }\n",
        );
        app.engine.unstaged_files = vec![changed_file("src/main.rs", "M", 1, 1)];
        app.selected_left = 1;

        // Focus starts on the center pane (agent output), NOT on Files.
        app.focus = FocusPane::Center;
        app.right_section = RightSection::Unstaged;

        // The unstaged list's rows, with the hint bar's two rows reserved.
        // Rows 1..19 (height 18).
        app.mouse_layout.unstaged_list = Some(Rect::new(78, 1, 21, 18));

        // First click selects the file and moves focus to Files.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 79, 1));
        assert_eq!(app.focus, FocusPane::Files);
        assert!(!matches!(app.center_mode, CenterMode::Diff { .. }));

        // Second click at the same position must still detect the double-click,
        // whichever frame the run loop drew in between.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 79, 1));
        assert_eq!(app.focus, FocusPane::Center);
        assert!(matches!(app.center_mode, CenterMode::Diff { .. }));
    }

    #[test]
    fn mouse_wheel_center_diff_scrolls_lines() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.center_mode = CenterMode::Diff {
            lines: Arc::new(vec![
                Line::from("one"),
                Line::from("two"),
                Line::from("three"),
            ]),
            scroll: 0,
            gutter_width: 0,
            worktree_path: String::new(),
            rel_path: String::new(),
        };
        app.last_diff_height = 2;
        app.last_diff_visual_lines = 10;

        app.handle_mouse(mouse(MouseEventKind::ScrollDown, 30, 5));

        match app.center_mode {
            CenterMode::Diff { scroll, .. } => assert_eq!(scroll, 3),
            CenterMode::Agent => panic!("expected diff mode"),
        }
    }

    #[test]
    fn center_keyboard_scroll_actions_keep_their_distinct_diff_steps() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Center;
        app.center_mode = CenterMode::Diff {
            lines: Arc::new(vec![Line::from("diff")]),
            scroll: 4,
            gutter_width: 0,
            worktree_path: String::new(),
            rel_path: String::new(),
        };
        app.last_diff_height = 2;
        app.last_diff_visual_lines = 10;

        for (key, expected) in [
            (KeyCode::PageDown, 6),
            (KeyCode::Down, 7),
            (KeyCode::End, 8),
            (KeyCode::Up, 7),
            (KeyCode::PageUp, 5),
            (KeyCode::Home, 0),
        ] {
            app.handle_key(KeyEvent::new(key, KeyModifiers::NONE))
                .unwrap();
            match app.center_mode {
                CenterMode::Diff { scroll, .. } => assert_eq!(scroll, expected),
                CenterMode::Agent => panic!("expected diff mode"),
            }
        }
    }

    #[test]
    fn center_agent_actions_are_inert_while_a_diff_is_open() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Center;
        open_fake_diff(&mut app);

        for key in [
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
        ] {
            app.handle_key(key).unwrap();
            assert!(matches!(app.center_mode, CenterMode::Diff { .. }));
            assert_eq!(app.fullscreen_overlay, FullscreenOverlay::None);
            assert!(matches!(app.prompt, PromptState::None));
        }
    }

    #[test]
    fn left_move_down_closes_open_diff_when_moving_between_agents() {
        let mut app = test_app(default_bindings());
        let now = Utc::now();
        app.engine.sessions.push(AgentSession {
            id: "session-2".to_string(),
            slot_tab_id: "session-2-slot".to_string(),
            provider: ProviderKind::from_str("codex"),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: true,
            status: SessionStatus::Detached,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: app.engine.projects[0].id.clone(),
                    project_path: Some(app.engine.projects[0].path.clone()),
                    source_branch: "main".to_string(),
                    branch_name: "agent-branch-2".to_string(),
                    initial_branch: "agent-branch-2".to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: app
                        .engine
                        .paths
                        .worktrees_root
                        .to_string_lossy()
                        .to_string(),
                },
            ),
        });
        app.rebuild_left_items();
        app.selected_left = 1;
        app.focus = FocusPane::Left;
        open_fake_diff(&mut app);

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap();

        assert_eq!(app.selected_left, 2);
        assert!(matches!(app.center_mode, CenterMode::Agent));
    }

    #[test]
    fn left_move_up_closes_open_diff() {
        let mut app = test_app(default_bindings());
        app.selected_left = 1;
        app.focus = FocusPane::Left;
        open_fake_diff(&mut app);

        app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE))
            .unwrap();

        assert_eq!(app.selected_left, 0);
        assert!(matches!(app.center_mode, CenterMode::Agent));
    }

    #[test]
    fn mouse_click_different_left_row_closes_open_diff() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.selected_left = 1;
        open_fake_diff(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 2, 1));

        assert_eq!(app.selected_left, 0);
        assert!(matches!(app.center_mode, CenterMode::Agent));
    }

    #[test]
    fn mouse_click_same_left_row_preserves_open_diff() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.selected_left = 1;
        app.focus = FocusPane::Left;
        open_fake_diff(&mut app);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 2, 2));

        assert_eq!(app.selected_left, 1);
        assert!(matches!(app.center_mode, CenterMode::Diff { .. }));
    }

    #[test]
    fn mouse_click_commit_text_first_click_only_focuses_commit_input() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.commit_input = TextInput::with_text("hello world".to_string());
        app.focus = FocusPane::Center;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 80, 15));

        assert_eq!(app.focus, FocusPane::Files);
        assert_eq!(app.right_section, RightSection::CommitInput);
        assert_eq!(app.input_target, InputTarget::None);
    }

    #[test]
    fn mouse_click_commit_text_second_click_enters_edit_mode_and_moves_cursor() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.commit_input = TextInput::with_text("abc\ndef".to_string());
        app.commit_input.cursor = 0;

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 80, 16));
        assert_eq!(app.input_target, InputTarget::None);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 80, 16));

        assert_eq!(app.input_target, InputTarget::CommitMessage);
        assert!(app.commit_input.cursor > 0);
    }

    #[test]
    fn mouse_journey_commit_chrome_then_text_enters_editing() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.commit_input = TextInput::with_text("hello".to_string());
        app.focus = FocusPane::Center;

        // Click inside the commit block (below the border row that the divider
        // occupies) so that the first click focuses the commit section.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 80, 15));
        assert_eq!(app.focus, FocusPane::Files);
        assert_eq!(app.right_section, RightSection::CommitInput);
        assert_eq!(app.input_target, InputTarget::None);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 80, 16));
        assert_eq!(app.input_target, InputTarget::CommitMessage);
    }

    #[test]
    fn mouse_wheel_commit_text_scrolls_commit_viewport() {
        let mut app = test_app(default_bindings());
        install_mouse_layout(&mut app);
        app.commit_input = TextInput::with_text((0..20).fold(String::new(), |mut text, i| {
            let _ = writeln!(text, "line {i}");
            text
        }))
        .with_multiline(4);

        app.handle_mouse(mouse(MouseEventKind::ScrollDown, 80, 15));

        assert!(app.commit_input.scroll_offset() > 0);
        assert_eq!(app.right_section, RightSection::CommitInput);
    }

    /// The discard confirm must classify tracked-vs-untracked against LIVE git
    /// status at confirm time, not trust a flag snapshotted when the prompt
    /// opened. Here a file is untracked when the prompt opens but becomes
    /// tracked-and-clean before the user confirms: the confirm re-checks live
    /// status, finds nothing to discard, and leaves the file on disk.
    #[test]
    fn discard_confirm_reclassifies_live_and_does_not_delete_a_now_tracked_file() {
        let mut app = test_app(default_bindings());
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        )
        .to_path_buf();
        std::fs::create_dir_all(&worktree).expect("worktree dir");
        let git = |args: &[&str]| {
            dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(&worktree)
                .output()
                .expect("git");
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test User"]);
        // Seed one commit so HEAD exists.
        std::fs::write(worktree.join("seed.txt"), "seed\n").expect("seed");
        git(&["add", "seed.txt"]);
        git(&["commit", "-m", "initial"]);

        // A brand-new UNTRACKED file: this is what the changes pane shows as "?".
        std::fs::write(worktree.join("ghost.txt"), "ghost\n").expect("write ghost");
        app.engine.unstaged_files = vec![changed_file("ghost.txt", "?", 1, 0)];
        app.selected_left = 1;
        app.right_section = RightSection::Unstaged;
        app.files_index = 0;

        // Open the confirm prompt while the file is still untracked.
        app.confirm_discard_selected_file();
        assert!(matches!(app.prompt, PromptState::ConfirmDiscardFile { .. }));

        // The worktree changes between prompt-open and confirm: the file is now
        // committed (tracked and clean), so there is nothing to discard.
        git(&["add", "ghost.txt"]);
        git(&["commit", "-m", "track ghost"]);

        app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
        drain_until(&mut app, "busy status to settle", |app| {
            app.status.tone() != crate::statusline::StatusTone::Busy
        });

        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Error,
            "the live check refuses: {}",
            app.status.text()
        );
        assert!(
            worktree.join("ghost.txt").exists(),
            "a file that became tracked-and-clean between prompt-open and confirm must NOT be deleted by discard",
        );
    }

    /// Commit refuses an empty message via the shared core preflight (rendered
    /// with the TUI's own copy).
    #[test]
    fn execute_commit_refuses_an_empty_message() {
        let mut app = test_app(default_bindings());
        std::fs::create_dir_all(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        )
        .expect("worktree dir");
        app.selected_left = 1;
        app.commit_input.text = "   ".to_string();

        app.execute_commit().expect("execute_commit");

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(app.status.text().contains("Enter a commit message first"));
    }

    /// Commit reads LIVE git status for the nothing-staged refusal, not the cached
    /// `staged_files` list: a stale non-empty cache must not let the commit
    /// proceed to a failing `git commit`.
    #[test]
    fn execute_commit_refuses_nothing_staged_from_live_status_not_the_stale_cache() {
        let mut app = test_app(default_bindings());
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        )
        .to_path_buf();
        std::fs::create_dir_all(&worktree).expect("worktree dir");
        let git = |args: &[&str]| {
            dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(&worktree)
                .output()
                .expect("git");
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test User"]);
        std::fs::write(worktree.join("a.txt"), "seed\n").expect("seed");
        git(&["add", "a.txt"]);
        git(&["commit", "-m", "initial"]);
        // Worktree is now clean (nothing staged), but the in-memory cache is STALE
        // and still lists a staged file.
        app.engine.staged_files = vec![changed_file("a.txt", "M", 1, 0)];
        app.selected_left = 1;
        app.commit_input.text = "a real message".to_string();

        app.execute_commit().expect("execute_commit");
        // The live check runs on the commit's worker; its refusal is the final.
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        drain_until(&mut app, "busy status to settle", |app| {
            app.status.tone() != crate::statusline::StatusTone::Busy
        });

        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
        assert!(
            app.status
                .text()
                .contains("Nothing is staged, so there is nothing to commit."),
            "the live status check must refuse the commit despite the stale cache, got: {}",
            app.status.text(),
        );
        assert_eq!(
            app.commit_input.text, "a real message",
            "a refused commit keeps the typed message"
        );
    }

    /// While a commit runs on its worker the box stays editable, and a message
    /// typed for the NEXT commit is kept when the first one lands.
    #[test]
    fn a_message_typed_while_a_commit_runs_survives_its_final() {
        let mut app = test_app(default_bindings());
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        )
        .to_path_buf();
        std::fs::create_dir_all(&worktree).expect("worktree dir");
        let git = |args: &[&str]| {
            dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(&worktree)
                .output()
                .expect("git");
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test User"]);
        std::fs::write(worktree.join("a.txt"), "seed\n").expect("seed");
        git(&["add", "a.txt"]);
        app.selected_left = 1;
        app.commit_input.text = "the first commit".to_string();
        app.execute_commit().expect("execute_commit");
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        // The user starts writing the next message while the first commits.
        app.commit_input.text = "the second commit, half typed".to_string();
        drain_until(&mut app, "busy status to settle", |app| {
            app.status.tone() != crate::statusline::StatusTone::Busy
        });
        assert_eq!(
            app.commit_input.text, "the second commit, half typed",
            "the first commit's final wiped a message typed after it was sent"
        );
    }

    /// A commit runs on a worker: the busy goes up at once, and the typed
    /// message is cleared only when the final says the commit landed.
    #[test]
    fn execute_commit_clears_the_message_when_the_commit_lands() {
        let mut app = test_app(default_bindings());
        let worktree = std::path::Path::new(
            app.engine.sessions[0]
                .managed_worktree()
                .expect("managed test session"),
        )
        .to_path_buf();
        std::fs::create_dir_all(&worktree).expect("worktree dir");
        let git = |args: &[&str]| {
            dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(&worktree)
                .output()
                .expect("git");
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test User"]);
        std::fs::write(worktree.join("a.txt"), "seed\n").expect("seed");
        git(&["add", "a.txt"]);
        app.selected_left = 1;
        app.commit_input.text = "the first commit".to_string();

        app.execute_commit().expect("execute_commit");
        assert_eq!(app.status.tone(), crate::statusline::StatusTone::Busy);
        assert_eq!(
            app.commit_input.text, "the first commit",
            "kept until the commit lands"
        );
        drain_until(&mut app, "busy status to settle", |app| {
            app.status.tone() != crate::statusline::StatusTone::Busy
        });

        assert_eq!(
            app.status.tone(),
            crate::statusline::StatusTone::Info,
            "{}",
            app.status.text()
        );
        assert!(app.commit_input.text.is_empty(), "cleared once it landed");
        assert!(app.pending_commit.is_none());
    }

    #[test]
    fn clear_text_field_empties_the_commit_message_pane() {
        let mut app = test_app(default_bindings());
        app.commit_input.set_text("hello world".to_string());
        app.input_target = InputTarget::CommitMessage;

        let clear = clear_text_field_key(&app);
        app.handle_key(clear).expect("clear");

        assert_eq!(
            app.commit_input.text, "",
            "the commit pane is a full-text field and must answer the advertised key"
        );
        assert_eq!(app.commit_input.cursor, 0);
        assert_eq!(
            app.input_target,
            InputTarget::CommitMessage,
            "clearing must not leave the field"
        );
    }
    #[test]
    fn esc_clears_active_files_search() {
        let mut app = test_app(default_bindings());
        app.focus = FocusPane::Files;
        app.right_section = RightSection::Unstaged;
        app.engine.unstaged_files = vec![changed_file("src/main.rs", "M", 2, 1)];

        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE))
            .unwrap();
        for ch in ['m', 'a', 'i', 'n'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .unwrap();
        }

        assert!(app.files_search_active);
        assert_eq!(app.files_search.text, "main");

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();

        assert!(!app.files_search_active);
        assert!(app.files_search.is_empty());
    }

    /// `section`'s files.
    fn changes_section_files(app: &App, section: RightSection) -> &[crate::model::ChangedFile] {
        match section {
            RightSection::Staged => &app.engine.staged_files,
            _ => &app.engine.unstaged_files,
        }
    }

    /// A click on a row above the selection of a scrolled changes list selects
    /// the file drawn there without scrolling the rows under the pointer, and the
    /// keys still scroll the window far enough to keep the selected row on screen.
    /// Rendered rather than reasoned about: the row under the pointer has to be
    /// the one the frame buffer shows there.
    #[test]
    fn a_click_on_a_scrolled_changes_row_leaves_the_rows_where_they_are() {
        for section in [RightSection::Unstaged, RightSection::Staged] {
            let (mut app, list, y, drawn) = a_scrolled_changes_list(section);

            app.handle_mouse(mouse(
                MouseEventKind::Down(MouseButton::Left),
                list.x + 1,
                y,
            ));
            assert_eq!(app.right_section, section);
            assert_eq!(
                changes_section_files(&app, section)[app.files_index].path,
                format!("f{drawn}.txt"),
                "{section:?}: the click selects the file drawn on that row"
            );
            let after_rows = screen(&render_at(&mut app, 120, 40));
            let row = after_rows.lines().nth(usize::from(y)).unwrap_or_default();
            assert!(
                row.contains(&format!("f{drawn}.txt")),
                "{section:?}: the click leaves the rows where they were; row {y} now draws: {row}"
            );

            for _ in 0..3 {
                app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE))
                    .unwrap();
            }
            let moved_rows = screen(&render_at(&mut app, 120, 40));
            let list = drawn_changes_list(&app, section);
            let selected = changes_section_files(&app, section)[app.files_index]
                .path
                .clone();
            let visible = moved_rows
                .lines()
                .skip(usize::from(list.y))
                .take(usize::from(list.height));
            assert!(
                visible.clone().any(|row| row.contains(&selected)),
                "{section:?}: the keys keep {selected} on screen, which now draws: {visible:?}"
            );
        }
    }

    /// Double-clicking a row of a scrolled changes list opens the diff of the
    /// file drawn there, even when the row is above the selected one and a
    /// frame is drawn between the two clicks.
    #[test]
    fn mouse_double_click_on_a_scrolled_changes_row_opens_the_drawn_file() {
        for section in [RightSection::Unstaged, RightSection::Staged] {
            let (mut app, list, y, drawn) = a_scrolled_changes_list(section);
            let drawn_path = format!("f{drawn}.txt");
            init_git_repo_with_modified_file(&app, &drawn_path, "one\n", "two\n");

            app.handle_mouse(mouse(
                MouseEventKind::Down(MouseButton::Left),
                list.x + 1,
                y,
            ));
            render_at(&mut app, 120, 40);
            app.handle_mouse(mouse(
                MouseEventKind::Down(MouseButton::Left),
                list.x + 1,
                y,
            ));

            let CenterMode::Diff { rel_path, .. } = &app.center_mode else {
                panic!(
                    "{section:?}: a double click opens the diff, got {:?}",
                    app.center_mode
                );
            };
            assert_eq!(
                rel_path, &drawn_path,
                "{section:?}: the diff is for the file drawn under the click"
            );
        }
    }

    /// A folder delete dux stopped waiting for on a dead drive ends with the
    /// sentence about the drive, and keeps its turn in the worktree's lane
    /// until the work has really ended.
    #[test]
    fn a_given_up_folder_delete_keeps_its_turn_until_the_work_ends() {
        let app = test_app(default_bindings());
        let worktree = tempfile::tempdir().expect("worktree");
        let target = worktree.path().join("scratch");
        std::fs::create_dir_all(&target).expect("folder");
        let check = app.engine.destructive_check(&target);
        let ticket = dux_core::changes_lane::ticket(worktree.path());
        let (tx, rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (ended_tx, ended_rx) = mpsc::channel::<()>();
        spawn_folder_op(
            FolderOp::Delete,
            check,
            ticket,
            "delete-key".to_string(),
            tx,
            move |turn| {
                let _turn = turn;
                // Stands in for a delete stuck on the drive.
                let _ = release_rx.recv();
                let _ = ended_tx.send(());
                Ok(FolderOpDone::default())
            },
        );
        let dead = dux_core::folder_wait::silence(worktree.path());
        let deadline = Instant::now() + Duration::from_secs(15);
        let answered = loop {
            dead.pass_the_wait();
            if let Ok(answered) = rx.recv_timeout(Duration::from_millis(100)) {
                break answered;
            }
            assert!(Instant::now() < deadline, "the delete stayed busy");
        };
        drop(dead);
        let said = answered.expect_err("the drive died").to_string();
        assert!(said.contains("stopped answering"), "{said}");
        assert!(
            dux_core::changes_lane::try_turn(worktree.path()).is_none(),
            "the next change could start while the delete still ran"
        );

        release_tx.send(()).expect("the work waits");
        ended_rx
            .recv_timeout(Duration::from_secs(15))
            .expect("the work ended");
        let deadline = Instant::now() + Duration::from_secs(15);
        while dux_core::changes_lane::try_turn(worktree.path()).is_none() {
            assert!(Instant::now() < deadline, "the turn stayed taken");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The pane's own keys answer a terminal row or no selection in the card's
    /// words, never "session", and say what to select.
    #[test]
    fn the_pane_keys_answer_a_terminal_or_no_selection_in_the_cards_words() {
        let mut terminal_app = test_app(default_bindings());
        add_terminal(
            &mut terminal_app,
            "term-1",
            dux_core::model::TerminalOwner::Standalone,
        );
        terminal_app.reselect_left_terminal("term-1");
        let mut nothing_app = test_app(default_bindings());
        nothing_app.selected_left = nothing_app.left_items().len();

        let check = |mut app: App, expected: &str| {
            for key in ["stage", "commit", "push", "pull"] {
                app.set_info("");
                match key {
                    "stage" => app.toggle_stage_selected_file().expect("refusal"),
                    "commit" => app.execute_commit().expect("refusal"),
                    "push" => app.push_to_remote().expect("refusal"),
                    _ => app.pull_from_remote().expect("refusal"),
                }
                assert_eq!(app.status.tone(), crate::statusline::StatusTone::Error);
                assert_eq!(app.status.text(), expected, "{key}");
            }
        };
        check(
            terminal_app,
            "A terminal has no changes to show. Select an agent to see its changes.",
        );
        check(
            nothing_app,
            "No agent or terminal selected. Select an agent to see its changes.",
        );
    }
}
