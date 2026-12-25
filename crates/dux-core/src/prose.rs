//! Sentences that mix constant words with names (a branch, a path, an agent or
//! project), kept as segments so each surface draws every name as a chip.
//!
//! [`Prose::plain`] is the plain-text spelling for logs and tests, with quoted
//! names in straight double quotes.
//!
//! The browser's twin is `crates/dux-web/web/src/lib/prose.tsx`; both surfaces'
//! sentences are pinned segment for segment by
//! `tests/fixtures/prose_cross_language.json`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One piece of a sentence: constant words, or a name.
///
/// Untagged JSON: a string for words, `{ "name", "quoted" }` for a name, the
/// same shape the browser's `Prose` has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ProseSegment {
    /// Constant words.
    Text(String),
    /// A name dux did not write, drawn as a chip.
    Name {
        /// The name's text, bidi controls removed.
        name: String,
        /// The plain-text spelling wraps this name in straight double quotes.
        quoted: bool,
    },
}

/// A sentence as segments; adjacent text merges as it is pushed, so equal words
/// are equal values however a builder splits them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Prose {
    segments: Vec<ProseSegment>,
}

impl Prose {
    /// An empty sentence.
    pub fn new() -> Self {
        Self::default()
    }

    /// Constant words.
    #[must_use]
    pub fn text(mut self, text: impl AsRef<str>) -> Self {
        self.push_text(text);
        self
    }

    /// A name the plain-text spelling leaves bare.
    #[must_use]
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.push_name(name);
        self
    }

    /// A name the plain-text spelling wraps in straight double quotes.
    #[must_use]
    pub fn quoted(mut self, name: impl Into<String>) -> Self {
        self.push_quoted(name);
        self
    }

    /// Another sentence, appended segment by segment.
    #[must_use]
    pub fn then(mut self, other: Prose) -> Self {
        for segment in other.segments {
            match segment {
                ProseSegment::Text(text) => self.push_text(text),
                name @ ProseSegment::Name { .. } => self.segments.push(name),
            }
        }
        self
    }

    /// This sentence or clause as a sentence of its own: its first word upper
    /// case, unless that is a name, dux's own or a command's that is typed in
    /// lower case, and a full stop at its end unless it has one.
    #[must_use]
    pub fn into_sentence(mut self) -> Self {
        const AS_TYPED: [&str; 3] = ["dux", "git", "gh"];
        if let Some(ProseSegment::Text(first)) = self.segments.first_mut()
            && !first
                .split(|c: char| !c.is_alphanumeric())
                .next()
                .is_some_and(|word| AS_TYPED.contains(&word))
            && let Some(letter) = first.chars().next()
        {
            *first = letter.to_uppercase().chain(first.chars().skip(1)).collect();
        }
        let ended = match self.segments.last() {
            Some(ProseSegment::Text(last)) => last.trim_end().ends_with(['.', '!', '?']),
            Some(ProseSegment::Name { .. }) | None => false,
        };
        if !ended && !self.segments.is_empty() {
            self.push_text(".");
        }
        self
    }

    /// Appends constant words, merging them into the text before.
    pub fn push_text(&mut self, text: impl AsRef<str>) {
        let text = text.as_ref();
        if text.is_empty() {
            return;
        }
        if let Some(ProseSegment::Text(last)) = self.segments.last_mut() {
            last.push_str(text);
        } else {
            self.segments.push(ProseSegment::Text(text.to_string()));
        }
    }

    /// Strips bidi controls from the name: a chip is drawn as one unit inside
    /// dux's own words, and an override inside it would reorder them.
    pub fn push_name(&mut self, name: impl Into<String>) {
        self.segments.push(ProseSegment::Name {
            name: crate::bidi::strip_bidi_controls(&name.into()),
            quoted: false,
        });
    }

    /// See [`Prose::push_name`].
    pub fn push_quoted(&mut self, name: impl Into<String>) {
        self.segments.push(ProseSegment::Name {
            name: crate::bidi::strip_bidi_controls(&name.into()),
            quoted: true,
        });
    }

    /// Appends `a`, `a and b`, or `a, b and c`, each as an unquoted name chip.
    pub fn push_names(&mut self, names: &[&str]) {
        for (index, name) in names.iter().enumerate() {
            if index > 0 {
                self.push_text(if index + 1 == names.len() {
                    " and "
                } else {
                    ", "
                });
            }
            self.push_name(*name);
        }
    }

    /// The segments, in order.
    pub fn segments(&self) -> &[ProseSegment] {
        &self.segments
    }

    /// Rebuild a sentence from segments (read off the wire, say), merging
    /// adjacent text the way the builders do.
    pub fn from_segments(segments: impl IntoIterator<Item = ProseSegment>) -> Self {
        let mut prose = Prose::new();
        for segment in segments {
            match segment {
                ProseSegment::Text(text) => prose.push_text(text),
                name @ ProseSegment::Name { .. } => prose.segments.push(name),
            }
        }
        prose
    }

    /// The segments, by value.
    pub fn into_segments(self) -> Vec<ProseSegment> {
        self.segments
    }

    /// Whether the sentence has no segments.
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// The plain-text spelling: quoted names in straight double quotes, bare
    /// names as they are.
    pub fn plain(&self) -> String {
        let mut out = String::new();
        for segment in &self.segments {
            match segment {
                ProseSegment::Text(text) => out.push_str(text),
                ProseSegment::Name { name, quoted: true } => {
                    out.push('"');
                    out.push_str(name);
                    out.push('"');
                }
                ProseSegment::Name {
                    name,
                    quoted: false,
                } => out.push_str(name),
            }
        }
        out
    }

    /// The shape the cross-language fixture records: a string for words,
    /// `{ "name", "quoted" }` for a name, matching the browser's `Prose`.
    ///
    /// # Panics
    ///
    /// Never in practice: the segments are strings and plain structs, which always serialize.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(&self.segments).expect("prose segments always serialize")
    }
}

impl From<&str> for Prose {
    fn from(text: &str) -> Self {
        Prose::new().text(text)
    }
}

impl From<String> for Prose {
    fn from(text: String) -> Self {
        Prose::new().text(text)
    }
}

impl Serialize for Prose {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.segments.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Prose {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<ProseSegment>::deserialize(deserializer).map(Prose::from_segments)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A chip draws a name as one unit inside dux's own sentence, so a name
    /// carrying an override would reorder the words around it. Every name
    /// enters a sentence through the name builders, which is where they go.
    #[test]
    fn a_name_arrives_without_bidi_controls() {
        let prose = Prose::new()
            .text("On ")
            .quoted("feat\u{202E}txt.exe\u{202C}")
            .text(" in ")
            .name("/src/\u{2066}x\u{2069}");
        assert_eq!(
            prose.segments(),
            &[
                ProseSegment::Text("On ".into()),
                ProseSegment::Name {
                    name: "feattxt.exe".into(),
                    quoted: true
                },
                ProseSegment::Text(" in ".into()),
                ProseSegment::Name {
                    name: "/src/x".into(),
                    quoted: false
                },
            ]
        );
        assert_eq!(prose.plain(), "On \"feattxt.exe\" in /src/x");
    }

    /// A clause that begins with a command's name keeps the name as it is
    /// typed; any other first word is upper case.
    #[test]
    fn a_sentence_keeps_a_leading_command_name_as_typed() {
        let sentence = |clause: &str| Prose::from(clause).into_sentence().plain();
        assert_eq!(sentence("git exited with 128"), "git exited with 128.");
        assert_eq!(sentence("gh is not installed"), "gh is not installed.");
        assert_eq!(sentence("dux's folder"), "dux's folder.");
        assert_eq!(sentence("ghost folders remain"), "Ghost folders remain.");
        assert_eq!(sentence("the folder is gone."), "The folder is gone.");
    }

    #[test]
    fn segments_read_back_from_their_json_shape() {
        let prose = Prose::new()
            .text("On ")
            .quoted("main")
            .text(" in ")
            .name("/src");
        let back: Vec<ProseSegment> = serde_json::from_value(prose.to_json()).unwrap();
        assert_eq!(Prose::from_segments(back), prose);
    }

    #[test]
    fn the_plain_spelling_quotes_only_the_names_built_quoted() {
        let prose = Prose::new()
            .text("Delete ")
            .quoted("feat/login")
            .text(" at ")
            .name("~/src/dux")
            .text("?");
        assert_eq!(prose.plain(), "Delete \"feat/login\" at ~/src/dux?");
    }

    #[test]
    fn adjacent_text_merges_so_equal_words_are_equal_values() {
        let split = Prose::new().text("one ").text("two ").name("x");
        let whole = Prose::new().text("one two ").name("x");
        assert_eq!(split, whole);
        assert_eq!(split.segments().len(), 2);
    }

    #[test]
    fn then_appends_and_merges_across_the_seam() {
        let prose = Prose::new()
            .name("a")
            .text(" and")
            .then(Prose::new().text(" more ").quoted("b"));
        assert_eq!(
            prose.segments(),
            &[
                ProseSegment::Name {
                    name: "a".into(),
                    quoted: false
                },
                ProseSegment::Text(" and more ".into()),
                ProseSegment::Name {
                    name: "b".into(),
                    quoted: true
                },
            ]
        );
    }

    #[test]
    fn empty_text_adds_no_segment() {
        assert!(Prose::new().text("").is_empty());
    }

    #[test]
    fn the_json_shape_matches_the_browsers_prose_type() {
        let prose = Prose::new().text("On ").quoted("main").text(".");
        assert_eq!(
            prose.to_json(),
            json!(["On ", { "name": "main", "quoted": true }, "."])
        );
    }

    /// The left-over folder dialog's sentences, for [`build`].
    fn build_leftover(sentence: &str, args: &Value) -> Prose {
        let s = |key: &str| args[key].as_str().expect(key).to_string();
        match sentence {
            "leftover_delete_body" => crate::leftover_folders::delete_dialog_body(
                &s("path"),
                leftover_folder_on_disk(args),
                if args["left_by_agent"].as_bool().expect("left_by_agent") {
                    crate::leftover_folders::LeftBy::Agent
                } else {
                    crate::leftover_folders::LeftBy::Manager
                },
            ),
            "leftover_branch_checkbox_label" => {
                let branches = strings(&args["branches"]);
                let branches: Vec<&str> = branches.iter().map(String::as_str).collect();
                crate::leftover_folders::branch_checkbox_label_prose(&branches)
            }
            "leftover_branch_fate" => {
                let branches = strings(&args["branches"]);
                let branches: Vec<&str> = branches.iter().map(String::as_str).collect();
                crate::leftover_folders::delete_dialog_branch_fate(
                    &branches,
                    if args["delete"].as_bool().expect("delete") {
                        crate::leftover_folders::BranchChoice::Delete
                    } else {
                        crate::leftover_folders::BranchChoice::Keep
                    },
                    leftover_folder_on_disk(args),
                )
            }
            "leftover_delete_title" => {
                Prose::new().text(crate::leftover_folders::delete_dialog_title(
                    leftover_folder_on_disk(args),
                    crate::numeric::u64_to_usize(
                        args["branch_count"].as_u64().expect("branch_count"),
                    ),
                ))
            }
            "leftover_kept_branch" => crate::leftover_folders::kept_branch_sentence(
                &s("name"),
                &match s("why").as_str() {
                    "no_commit" => crate::leftover_folders::BranchBlock::NoCommit,
                    "checked_out" => {
                        crate::leftover_folders::BranchBlock::CheckedOut { path: s("path") }
                    }
                    "moved" => crate::leftover_folders::BranchBlock::Moved,
                    "unchecked" => crate::leftover_folders::BranchBlock::Unchecked {
                        reason: s("reason"),
                    },
                    other => panic!("no such reason a branch is kept: {other}"),
                },
            ),
            other => panic!("not a left-over folder sentence: {other}"),
        }
    }

    fn leftover_folder_on_disk(args: &Value) -> crate::leftover_folders::FolderOnDisk {
        if args["folder_present"].as_bool().expect("folder_present") {
            crate::leftover_folders::FolderOnDisk::Present
        } else {
            crate::leftover_folders::FolderOnDisk::Gone
        }
    }

    fn build_attached_entry(args: &Value) -> Prose {
        use crate::attachments::{Surface, TargetKind};
        let s = |key: &str| args[key].as_str().expect(key).to_string();
        crate::attached_prose::attached_entry_prose(&crate::attached_prose::AttachedEntry {
            device: args["device"].as_str().map(str::to_string),
            surface: match s("surface").as_str() {
                "browser" => Surface::Browser,
                "terminal_ui" => Surface::TerminalUi,
                other => panic!("unknown surface {other}"),
            },
            address: args["address"].as_str().map(str::to_string),
            verified: args["verified"].as_bool().expect("verified"),
            driving: args["driving"].as_bool().expect("driving"),
            target_kind: match s("target_kind").as_str() {
                "tab" => TargetKind::Tab,
                "terminal" => TargetKind::Terminal,
                other => panic!("unknown target kind {other}"),
            },
            target_is_id: args["target_is_id"].as_bool().unwrap_or(false),
            target_label: s("target_label"),
            agent_label: args["agent_label"].as_str().map(str::to_string),
        })
    }

    fn build_plain_discard(sentence: &str, args: &Value) -> Prose {
        match sentence {
            "plain_discard_title" => {
                crate::plain_folder::discard_title_prose(plain_discard_target(args))
            }
            "plain_discard_body" => {
                crate::plain_folder::discard_body_prose(plain_discard_target(args))
            }
            "plain_discard_done" => {
                crate::plain_folder::discard_done_prose(plain_discard_target(args))
            }
            "plain_discard_refusal" => crate::plain_folder::discard_refusal_prose(),
            other => panic!("not a plain-discard sentence: {other}"),
        }
    }

    fn plain_discard_target(args: &Value) -> crate::plain_folder::PlainDiscardTarget<'_> {
        if let Some(name) = args.get("name").and_then(Value::as_str) {
            crate::plain_folder::PlainDiscardTarget::One(name)
        } else {
            crate::plain_folder::PlainDiscardTarget::Many {
                files: crate::numeric::u64_to_usize(args["files"].as_u64().unwrap_or(0)),
                folders: crate::numeric::u64_to_usize(args["folders"].as_u64().unwrap_or(0)),
            }
        }
    }

    fn strings(value: &Value) -> Vec<String> {
        value.as_array().map_or_default(|items| {
            items
                .iter()
                .map(|item| item.as_str().expect("a string").to_string())
                .collect()
        })
    }

    /// Merge adjacent strings, the normalization the fixture's note promises,
    /// so neither side is bound to the other's split of its constant words.
    fn merged(segments: &Value) -> Value {
        let mut out: Vec<Value> = Vec::new();
        for segment in segments.as_array().expect("segments are an array") {
            match (out.last_mut(), segment) {
                (Some(Value::String(last)), Value::String(next)) => last.push_str(next),
                _ => out.push(segment.clone()),
            }
        }
        Value::Array(out)
    }

    /// The "delete project?" description; `worktrees` null is git not having
    /// answered, and a list it leaves out is empty.
    fn delete_project_description(args: &Value) -> Prose {
        let worktrees = &args["worktrees"];
        let worktrees = (!worktrees.is_null()).then(|| crate::project_prose::ProjectWorktrees {
            removed: strings(&worktrees["removed"]),
            holding: strings(&worktrees["holding"]),
            persons: strings(&worktrees["persons"]),
            holding_others: strings(&worktrees["holding_others"]),
        });
        crate::project_prose::delete_project_description_prose(
            args["project_name"].as_str(),
            crate::numeric::u64_to_usize(args["agent_count"].as_u64().expect("agent_count")),
            worktrees.as_ref(),
        )
    }

    /// What a project delete loses in commits with one agent's branches.
    fn delete_project_lost_commits(args: &Value) -> Prose {
        crate::project_prose::project_lost_commits_prose(
            args["agent"].as_str().expect("agent"),
            &fixture_unpushed(&args["lost"]).expect("a count or a failure"),
        )
        .unwrap_or_default()
    }

    /// The confirmation of a worktree whose maker dux cannot tell.
    fn unknown_maker_removal(args: &Value) -> Prose {
        use crate::worktree_manager::DirtyState;
        let dirty = &args["dirty"];
        let dirty = match dirty["state"].as_str().expect("state") {
            "clean" => DirtyState::Clean,
            "dirty" => DirtyState::Dirty {
                files: dirty["files"]
                    .as_u64()
                    .map(|files| u32::try_from(files).expect("a count")),
            },
            "unchecked" => DirtyState::Unchecked(dirty["reason"].as_str().expect("reason").into()),
            "no_folder" => DirtyState::NoFolder,
            other => panic!("no such dirty state: {other}"),
        };
        crate::worktree_manager::unknown_maker_removal_prose(
            args["path"].as_str().expect("path"),
            args["branch"].as_str(),
            &dirty,
        )
    }

    /// The caption of a worktree row that cannot take an agent.
    fn worktree_unavailable_caption(args: &Value) -> Prose {
        use crate::worker::{MakerDoubt, WorktreeHolder, WorktreeUnavailable};
        let name = || args["name"].as_str().expect("name").to_string();
        let reason = match args["kind"].as_str().expect("kind") {
            "project_checkout" => WorktreeUnavailable::ProjectCheckout,
            "other_project_checkout" => WorktreeUnavailable::OtherProjectCheckout { name: name() },
            "main_working_tree" => WorktreeUnavailable::MainWorkingTree,
            "held_by_agent" => WorktreeUnavailable::HeldByAgent(WorktreeHolder {
                session_id: "s1".to_string(),
                name: name(),
            }),
            "outside_project_folder" => WorktreeUnavailable::OutsideProjectFolder,
            "maker_unknown" => WorktreeUnavailable::MakerUnknown(
                serde_json::from_value::<MakerDoubt>(args["doubt"].clone()).expect("doubt"),
            ),
            "folder_gone" => WorktreeUnavailable::FolderGone,
            "no_branch" => WorktreeUnavailable::NoBranch,
            other => panic!("no such reason a worktree cannot take an agent: {other}"),
        };
        crate::project_browser::worktree_unavailable_caption(&reason)
    }

    fn rename_branch_note(args: &Value) -> Prose {
        let pushed = if args["pushed"].as_bool().expect("pushed") {
            crate::engine::BranchPushed::Pushed
        } else {
            crate::engine::BranchPushed::NotPushed
        };
        let branch = args["branch"].as_str().expect("branch");
        crate::engine::rename_branch_note_prose(branch, args["open_pr"].as_u64(), pushed)
    }

    /// The delete-agent dialog's branch-box sentences.
    const DELETE_AGENT_BOX_SENTENCES: &[&str] = &[
        "delete_current_branch_label",
        "delete_other_branches_label",
        "delete_current_branch_warning",
        "delete_other_branches_warning",
        "delete_branches_checking",
        "delete_branches_checked",
        "delete_branches_check_failed",
        "delete_current_branch_check_failed",
        "unpushed_count_failure",
        "delete_protected_branches",
        "delete_branch_loss",
        "delete_worktree_files_checking",
        "delete_worktree_files",
        "delete_folder_label",
        "delete_folder_kept_for_agent",
        "delete_folder_files",
    ];

    fn other_branches_warning_case(args: &Value) -> Prose {
        let others: Vec<(String, crate::branch_history::BranchOrigin)> = args["others"]
            .as_array()
            .expect("others")
            .iter()
            .map(|other| {
                (
                    other["name"].as_str().expect("name").to_string(),
                    fixture_origin(&other["origin"]),
                )
            })
            .collect();
        let others: Vec<(&str, crate::branch_history::BranchOrigin)> = others
            .iter()
            .map(|(name, origin)| (name.as_str(), *origin))
            .collect();
        crate::delete_agent_prose::other_branches_warning_prose(
            &others,
            if args["ticked"].as_bool().expect("ticked") {
                crate::delete_agent_prose::BoxState::Ticked
            } else {
                crate::delete_agent_prose::BoxState::Unticked
            },
        )
    }

    fn build_delete_agent_box(sentence: &str, args: &Value) -> Prose {
        let s = |key: &str| args[key].as_str().expect(key).to_string();
        match sentence {
            "delete_current_branch_label" => {
                crate::delete_agent_prose::current_branch_label_prose(&s("branch"))
            }
            "delete_other_branches_label" => {
                let branches = strings(&args["branches"]);
                let branches: Vec<&str> = branches.iter().map(String::as_str).collect();
                crate::delete_agent_prose::other_branches_label_prose(&branches)
            }
            "delete_current_branch_warning" => {
                crate::delete_agent_prose::current_branch_warning_prose(fixture_origin(
                    &args["origin"],
                ))
                .unwrap_or_default()
            }
            "delete_branch_loss" => {
                let branches = strings(&args["branches"]);
                let branches: Vec<&str> = branches.iter().map(String::as_str).collect();
                let lost = fixture_unpushed(&args["lost"]).expect("a count or a failure");
                crate::delete_agent_prose::branch_loss_prose(&branches, &lost).unwrap_or_default()
            }
            "delete_other_branches_warning" => other_branches_warning_case(args),
            "delete_branches_checking" => crate::delete_agent_prose::branches_checking_prose(),
            "delete_worktree_files_checking" => {
                crate::delete_agent_prose::worktree_files_checking_prose(&s("agent"))
            }
            "delete_folder_label" => {
                crate::delete_agent_prose::folder_box_label_prose(&s("folder"))
            }
            "delete_folder_kept_for_agent" => {
                crate::delete_agent_prose::folder_kept_for_agent_prose(&s("folder"), &s("agent"))
            }
            "delete_folder_files" => {
                let files: crate::agent_folders::FolderFiles =
                    serde_json::from_value(args["files"].clone()).expect("files");
                crate::delete_agent_prose::folder_files_prose(&files).unwrap_or_default()
            }
            "delete_worktree_files" => {
                let files = &args["files"];
                let answer = match (files["failed"].as_str(), files.get("unlooked")) {
                    (Some(reason), _) => Err(reason.to_string().into()),
                    (None, Some(unlooked)) => {
                        Err(crate::delete_agent_prose::NotCounted::NotLooked(
                            serde_json::from_value(unlooked.clone()).expect("unlooked"),
                        ))
                    }
                    (None, None) => Ok(
                        u32::try_from(files["count"].as_u64().expect("count")).expect("a count")
                    ),
                };
                crate::delete_agent_prose::worktree_files_prose(&s("agent"), &answer)
                    .unwrap_or_default()
            }
            "delete_branches_checked" => {
                let lost = |key: &str| fixture_unpushed(&args[key]).expect(key);
                let others = strings(&args["others"]);
                let others: Vec<&str> = others.iter().map(String::as_str).collect();
                crate::delete_agent_prose::branches_checked_prose(
                    args["current"].as_str(),
                    &lost("current_lost"),
                    &others,
                    &lost("others_lost"),
                    &lost("both_lost"),
                )
                .map_or_else(
                    |failed| failed,
                    |said| said.expect("a fixture case says something").prose,
                )
            }
            "delete_branches_check_failed" => {
                crate::delete_agent_prose::branches_check_failed_prose(&s("reason"))
            }
            "delete_current_branch_check_failed" => {
                crate::delete_agent_prose::current_branch_check_failed_prose(
                    &s("branch"),
                    &s("reason"),
                )
            }
            "unpushed_count_failure" => {
                let branches = strings(&args["branches"]);
                let branches: Vec<&str> = branches.iter().map(String::as_str).collect();
                crate::delete_agent_prose::unpushed_count_failure_prose(&branches, &s("reason"))
            }
            "delete_protected_branches" => {
                let branches = strings(&args["branches"]);
                let branches: Vec<&str> = branches.iter().map(String::as_str).collect();
                crate::delete_agent_prose::protected_branches_prose(&branches)
            }
            other => panic!("not a delete-agent box sentence: {other}"),
        }
    }

    /// Build one fixture case's sentence the way the terminal UI does.
    fn build_close_terminal(args: &Value) -> Prose {
        crate::terminal_prose::close_terminal_prose(
            args["label"].as_str().expect("label"),
            crate::numeric::u64_to_usize(args["tabs"].as_u64().expect("tabs")),
        )
    }

    fn build_terminal_running(args: &Value) -> Prose {
        crate::terminal_prose::terminal_running_prose(
            args["command"].as_str().expect("command"),
            args["tab"].as_str(),
        )
    }

    /// The stopped-tab card's sentences, the close-tab and create dialogs' last
    /// ones, and the end of the sentences this test can build.
    fn build_tab_sentence(sentence: &str, args: &Value) -> Prose {
        match sentence {
            "tab_blocked" => build_tab_blocked(args),
            "tab_ending" => build_tab_ending(args),
            "copy_uncommitted_label" => crate::agent_job::copy_uncommitted_label(
                args["files"]
                    .as_u64()
                    .map(|files| u32::try_from(files).expect("a count")),
            ),
            "close_tab_conversation" => crate::conversation::close_tab_conversation_prose(
                if args["command_shown"].as_bool().expect("command_shown") {
                    crate::conversation::ConversationOnClose::CommandShown
                } else {
                    crate::conversation::ConversationOnClose::CliHistoryOnly
                },
            ),
            closing if CLOSING_SENTENCES.contains(&closing) => build_closing(closing, args),
            empty if CHANGES_EMPTY_SENTENCES.contains(&empty) => build_changes_empty(empty, args),
            other => panic!("the fixture names a sentence this test cannot build: {other}"),
        }
    }

    fn build_tab_blocked(args: &Value) -> Prose {
        let reason = match args["reason"].as_str().expect("reason") {
            "folder_has_another" => crate::conversation::BlockReason::FolderHasAnother,
            "open_in_another_tab" => crate::conversation::BlockReason::OpenInAnotherTab,
            other => panic!("no such block reason: {other}"),
        };
        crate::conversation::Blocked {
            reason,
            session_id: "session".to_string(),
            tab_id: "tab".to_string(),
            agent_label: args["agent_label"]
                .as_str()
                .expect("agent_label")
                .to_string(),
        }
        .sentence()
    }

    fn build_tab_ending(args: &Value) -> Prose {
        use crate::conversation::MissingWording;
        use crate::tab_verdict::TabRunEnding;
        let ending = match args["ending"].as_str().expect("ending") {
            "conversation_missing" => TabRunEnding::ConversationMissing {
                wording: match args["wording"].as_str().expect("wording") {
                    "gone" => MissingWording::Gone,
                    "open_elsewhere" => MissingWording::OpenElsewhere,
                    "did_not_open" => MissingWording::DidNotOpen,
                    other => panic!("no such wording: {other}"),
                },
            },
            "exited" => TabRunEnding::ExitedWithStatus {
                status: u32::try_from(args["status"].as_u64().expect("status")).expect("status"),
            },
            "exited_unknown" => TabRunEnding::ExitedUnknownStatus,
            "launch_failed" => TabRunEnding::LaunchFailed {
                error: args["error"].as_str().expect("error").to_string(),
            },
            "rapid_clean_exit" => TabRunEnding::RapidCleanExit,
            other => panic!("no such ending: {other}"),
        };
        crate::tab_verdict::ending_prose(&ending, args["seconds_ago"].as_u64().expect("seconds"))
    }

    /// The sentences of the "delete project?" dialog.
    fn build_delete_project(sentence: &str, args: &Value) -> Prose {
        match sentence {
            "delete_project_description" => delete_project_description(args),
            "delete_project_asking_git" => crate::project_prose::delete_project_asking_git_prose(),
            "delete_project_still_asking" => {
                crate::project_prose::delete_project_still_asking_prose()
            }
            "delete_project_plan_failed" => {
                crate::project_prose::delete_project_plan_failed_prose()
            }
            "delete_project_lost_commits" => delete_project_lost_commits(args),
            other => panic!("no such sentence: {other}"),
        }
    }

    fn build(sentence: &str, args: &Value) -> Prose {
        let s = |key: &str| args[key].as_str().expect(key).to_string();
        match sentence {
            "detach_confirm" => {
                let label = s("label");
                let grace = args["grace_seconds"].as_u64().expect("grace_seconds");
                let tabs =
                    crate::numeric::u64_to_usize(args["live_tabs"].as_u64().expect("live_tabs"));
                crate::engine::detach_confirm_prose(&label, grace, tabs)
            }
            "recreate_confirm" => {
                let worktree = std::path::PathBuf::from(s("worktree_label"));
                let running = crate::working_copy::RunningTabs {
                    follows: strings(&args["running"]["follows"]),
                    restartable: strings(&args["running"]["restartable"]),
                    left_running: strings(&args["running"]["left_running"]),
                };
                let resume = if args["conversation_resumes"].as_bool().expect("resumes") {
                    crate::working_copy::ConversationResume::Resumes
                } else {
                    crate::working_copy::ConversationResume::StartsFresh
                };
                let (branch, source) = (s("branch_name"), s("source_branch"));
                crate::working_copy::recreate_confirm_prose(
                    &worktree, &branch, &source, resume, &running,
                )
            }
            leftover if leftover.starts_with("leftover_") => build_leftover(leftover, args),
            "recreate_restart_checkbox" => {
                crate::working_copy::recreate_restart_checkbox_prose(&strings(&args["restartable"]))
            }
            "checkout_default_branch_confirm" => {
                let project = s("project_name");
                let base = args["stored_base"].as_str();
                crate::engine::checkout_default_branch_confirm_prose(&project, base)
            }
            "change_base_branch_confirm" => crate::engine::change_base_branch_confirm_prose(
                &s("project_name"),
                args["from"].as_str(),
                &s("to"),
            ),
            "add_project_branch_warning" => crate::add_project_prose::branch_warning_prose(
                &s("current_branch"),
                args["default_branch"].as_str(),
            ),
            "add_project_worktree_base" => {
                crate::add_project_prose::worktree_base_note_prose(&s("branch"))
            }
            "add_project_heuristic_note" => crate::add_project_prose::heuristic_branch_note_prose(),
            project if project.starts_with("delete_project_") => {
                build_delete_project(project, args)
            }
            "remove_project_confirm" => crate::project_prose::remove_project_confirm_prose(
                args["project_name"].as_str(),
                crate::numeric::u64_to_usize(args["agent_count"].as_u64().expect("agent_count")),
            ),
            "rename_branch_note" => rename_branch_note(args),
            "pr_clone_offer" => crate::pr_reference::pr_clone_offer_prose(
                &s("repository"),
                s("number").parse().expect("number"),
            ),
            "pr_clone_offer_incomplete" => crate::pr_reference::pr_clone_offer_incomplete_prose(
                &s("repository"),
                s("number").parse().expect("number"),
                &s("summary"),
            ),
            "pr_add_existing_offer" => crate::pr_reference::pr_add_existing_offer_prose(
                &s("folder"),
                &s("repository"),
                s("number").parse().expect("number"),
            ),
            "use_existing_branch_body" => crate::use_existing_branch_prose::attach_body_prose(
                &s("branch"),
                match s("location").as_str() {
                    "local" => crate::git::BranchLocation::Local,
                    "remote" => crate::git::BranchLocation::Remote,
                    other => panic!("no such branch location: {other}"),
                },
            ),
            plain if plain.starts_with("plain_discard_") => build_plain_discard(plain, args),
            delete_box if DELETE_AGENT_BOX_SENTENCES.contains(&delete_box) => {
                build_delete_agent_box(delete_box, args)
            }
            "close_terminal_confirm" => build_close_terminal(args),
            held if held.starts_with("held_back_") => build_held_back(held, args),
            "terminal_running_confirm" => build_terminal_running(args),
            "attached_lead" => crate::attached_prose::attached_lead_prose(),
            "external_worktree_note" => crate::project_browser::external_worktree_note_prose(
                &s("path"),
                &s("branch"),
                args["startup_command"].as_str(),
            ),
            "attached_entry" => build_attached_entry(args),
            "unknown_maker_removal" => unknown_maker_removal(args),
            "worktree_unavailable_caption" => worktree_unavailable_caption(args),
            "persons_worktree_stays" => crate::delete_agent_prose::persons_worktree_stays_prose(
                &s("worktree"),
                &s("branch"),
            ),
            other => build_tab_sentence(other, args),
        }
    }

    /// The sentences of the Changes pane with no agent behind it, from
    /// `crate::changes_empty_prose`.
    const CHANGES_EMPTY_SENTENCES: &[&str] = &["changes_empty_title", "changes_empty_hint"];

    fn build_changes_empty(sentence: &str, args: &Value) -> Prose {
        use crate::changes_empty_prose::{self, ChangesEmpty};
        match sentence {
            "changes_empty_title" => changes_empty_prose::changes_empty_title(
                match args["kind"].as_str().expect("kind") {
                    "nothing" => ChangesEmpty::Nothing,
                    "terminal" => ChangesEmpty::Terminal,
                    other => panic!("no such empty Changes pane: {other}"),
                },
            ),
            "changes_empty_hint" => changes_empty_prose::changes_empty_hint(),
            other => panic!("no such Changes pane sentence: {other}"),
        }
    }

    /// The sentences about a terminal or tab a person closed whose program has
    /// not exited yet, from `crate::closing_prose`.
    const CLOSING_SENTENCES: &[&str] = &[
        "closing_card",
        "already_closing",
        "force_stop_terminal_confirm",
        "force_stop_terminal_note",
        "row_closing_tabs_note",
        "force_stop_tab_confirm",
        "force_stop_tab_note",
    ];

    fn build_closing(sentence: &str, args: &Value) -> Prose {
        use crate::closing_prose::{self, ClosingKind};
        let s = |key: &str| args[key].as_str().expect(key).to_string();
        let count = |key: &str| crate::numeric::u64_to_usize(args[key].as_u64().expect(key));
        let kind = || match args["kind"].as_str().expect("kind") {
            "terminal" => ClosingKind::Terminal,
            "tab" => ClosingKind::Tab,
            other => panic!("no such closing kind: {other}"),
        };
        match sentence {
            "closing_card" => closing_prose::closing_prose(kind(), &s("label")),
            "already_closing" => closing_prose::already_closing_prose(kind(), &s("label")),
            "force_stop_terminal_confirm" => {
                closing_prose::force_stop_terminal_prose(&s("label"), count("tabs"))
            }
            "force_stop_terminal_note" => closing_prose::force_stop_terminal_note(),
            "row_closing_tabs_note" => closing_prose::row_closing_tabs_note(count("closing")),
            "force_stop_tab_confirm" => closing_prose::force_stop_tab_prose(&s("tab"), &s("agent")),
            "force_stop_tab_note" => closing_prose::force_stop_tab_note(),
            other => panic!("no such closing sentence: {other}"),
        }
    }

    /// The held-back variables dialog's sentences.
    fn build_held_back(sentence: &str, args: &Value) -> Prose {
        match sentence {
            "held_back_nothing_running" => crate::agent_environment::nothing_running_prose(),
            "held_back_from_tab" => crate::agent_environment::held_back_from_tab_prose(
                args["tab"].as_str().expect("tab"),
                &strings(&args["held"]),
            ),
            "held_back_pass_one_on" => crate::agent_environment::pass_one_on_prose(),
            other => panic!("no such held-back sentence: {other}"),
        }
    }

    fn fixture_origin(value: &Value) -> crate::branch_history::BranchOrigin {
        serde_json::from_value(value.clone()).expect("a branch origin")
    }

    fn fixture_unpushed(value: &Value) -> Option<crate::delete_agent_prose::UnpushedAnswer> {
        if value.is_null() {
            return None;
        }
        if let Some(reason) = value["failed"].as_str() {
            return Some(Err(reason.to_string()));
        }
        Some(Ok(crate::git::UnpushedCommits {
            count: u32::try_from(value["count"].as_u64().expect("count")).expect("a count"),
            has_remote_refs: value["has_remote_refs"].as_bool().expect("has_remote_refs"),
        }))
    }

    /// The other half of the pin in the browser's `prose.test.tsx`. Both read
    /// `tests/fixtures/prose_cross_language.json`, so a sentence passes only
    /// when the terminal UI and the web say the same words and mark the same
    /// names.
    #[test]
    fn the_two_surfaces_build_every_shared_sentence_from_the_same_segments() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/prose_cross_language.json");
        let raw = std::fs::read_to_string(&path).expect("fixture must be readable");
        let fixture: Value = serde_json::from_str(&raw).expect("fixture must parse");
        let cases = fixture["cases"].as_array().expect("cases");
        assert!(cases.len() >= 10, "the fixture has lost its cases");
        for case in cases {
            let what = case["what"].as_str().expect("what");
            let sentence = case["sentence"].as_str().expect("sentence");
            let prose = build(sentence, &case["args"]);
            assert_eq!(
                merged(&prose.to_json()),
                merged(&case["segments"]),
                "{what}: the terminal UI's segments differ from the fixture"
            );
        }
    }

    /// The fixture's case of a project delete's count that ran out of time
    /// says what dux says then: the sentence built with the reason
    /// [`crate::git::did_not_finish_looking`] gives at the count's limit has
    /// the fixture's segments.
    #[test]
    fn the_fixtures_out_of_time_count_says_what_dux_says() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/prose_cross_language.json");
        let raw = std::fs::read_to_string(&path).expect("fixture must be readable");
        let fixture: Value = serde_json::from_str(&raw).expect("fixture must parse");
        let case = fixture["cases"]
            .as_array()
            .expect("cases")
            .iter()
            .find(|case| {
                case["what"]
                    == "the commits a project delete loses when dux did not finish looking in time"
            })
            .expect("the fixture's out-of-time case");

        let said = crate::project_prose::project_lost_commits_prose(
            case["args"]["agent"].as_str().expect("agent"),
            &Err(crate::git::did_not_finish_looking(
                crate::branch_history::PROJECT_DELETE_LIMIT,
            )),
        )
        .expect("a sentence");

        assert_eq!(merged(&said.to_json()), merged(&case["segments"]));
    }

    /// Whether the branch check warns is read off the answer, never off its
    /// words, and the browser's `prose.test.tsx` pins its twin to the same
    /// `loses_commits` in the fixture.
    #[test]
    fn the_two_surfaces_agree_on_which_branch_checks_lose_commits() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/prose_cross_language.json");
        let raw = std::fs::read_to_string(&path).expect("fixture must be readable");
        let fixture: Value = serde_json::from_str(&raw).expect("fixture must parse");
        let cases: Vec<&Value> = fixture["cases"]
            .as_array()
            .expect("cases")
            .iter()
            .filter(|case| case.get("loses_commits").is_some())
            .collect();
        assert!(cases.len() >= 2, "the fixture has lost its loss cases");
        for case in cases {
            let args = &case["args"];
            let lost = |key: &str| fixture_unpushed(&args[key]).expect(key);
            let others = strings(&args["others"]);
            let others: Vec<&str> = others.iter().map(String::as_str).collect();
            let answer = crate::delete_agent_prose::branches_checked_prose(
                args["current"].as_str(),
                &lost("current_lost"),
                &others,
                &lost("others_lost"),
                &lost("both_lost"),
            )
            .expect("a counted answer")
            .expect("an offered branch");
            assert_eq!(
                answer.loses_commits,
                case["loses_commits"].as_bool().expect("a bool"),
                "{}",
                case["what"]
            );
        }
    }
}
