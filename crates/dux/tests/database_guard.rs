//! Only the process holding `dux.lock` opens `sessions.sqlite3`. The command
//! line is a client: everything the database holds it reads and changes
//! through a running dux. This test holds that line by reading the sources the
//! command line's dispatch runs, so a branch no other test exercises is held
//! to it too.
//!
//! It reads three things:
//!
//! - the command line's own code (the dispatch in `main`, the command tree,
//!   the client commands and `dux_core::client`), which must name nothing that
//!   opens a database;
//! - every item outside that code it reaches, which must be one of [`VETTED`],
//!   each entry read and recorded as never opening the database. Reaching
//!   anything new fails until someone has read it and added it;
//! - the source of every vetted entry (a whole module, a function's body, or
//!   a type's `impl` blocks), which must name nothing that opens a database
//!   either.
//!
//! It looks one step past the client's own code; a vetted function that starts
//! calling something which opens the database is caught only where that call
//! names it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// What opens a database, or reaches the code that does: the store types,
/// the SQLite crate, and the modules whose work opens the session database.
const OPENS_A_DATABASE: &[&str] = &[
    "SessionStore",
    "WebSessionStore",
    "rusqlite",
    "Connection::",
    "storage::",
    "web_sessions::",
    "process_sessions::",
    "destructive::",
];

/// What the command line's own code must not name on top of that: the
/// database's path, which nothing but opening it needs.
const NAMES_THE_DATABASE: &[&str] = &["sessions_db_path"];

#[derive(Clone, Copy)]
enum Vetted {
    /// A whole module: its file, read whole.
    Module(&'static str),
    /// A function: the file it is defined in and its name; its body is read.
    Function(&'static str, &'static str),
    /// A type: the file it is defined in and its name; its `impl` blocks are
    /// read.
    Type(&'static str, &'static str),
    /// A method of `KnownCli`: the file it is defined in and its name; its body is
    /// read, and so is the `name` of every CLI in `KnownCli::ALL`, which must be a
    /// string literal.
    ListedNames(&'static str, &'static str),
    /// A constant or a plain data type with no code of its own.
    Data,
    /// Opens the database on purpose, for the reason given beside it.
    Exception,
}

/// Every item outside the command line's own code that it reaches, with what
/// was read to vet it. A path is covered by an entry that is the path itself
/// or a module above it.
const VETTED: &[(&str, Vetted, &str)] = &[
    (
        "dux_core::branch_history::BranchAnswersWire",
        Vetted::Type("crates/dux-core/src/branch_history.rs", "BranchAnswersWire"),
        "both delete-dialog boxes' answers as a request carries them, and their validation",
    ),
    (
        "dux_core::branch_history::BranchOffer",
        Vetted::Type("crates/dux-core/src/branch_history.rs", "BranchOffer"),
        "the branches a delete dialog offers and what each box loses, asked the dialogs' questions",
    ),
    (
        "dux_core::branch_history::BranchOrigin",
        Vetted::Type("crates/dux-core/src/branch_history.rs", "BranchOrigin"),
        "who made a branch the delete dialog offers, and whether dux vouches for it",
    ),
    (
        "dux_core::branch_history::Unchecked",
        Vetted::Data,
        "why a delete-dialog box pinned nothing; it has no code of its own",
    ),
    (
        "dux_core::delete_agent_prose",
        Vetted::Module("crates/dux-core/src/delete_agent_prose.rs"),
        "the delete dialog's sentences, built as prose from what it is given",
    ),
    (
        "dux_core::branch_history::BoxWire",
        Vetted::Data,
        "one delete-dialog box's answer; it has no code of its own",
    ),
    (
        "dux_core::branch_history::PinnedBranch",
        Vetted::Data,
        "a branch name and the commit it was read at",
    ),
    (
        "dux_core::branch_history::OfferedBranch",
        Vetted::Data,
        "a branch the delete dialog offers, as a server answers with it",
    ),
    (
        "dux_core::wire::PullRequestSort",
        Vetted::Type("crates/dux-core/src/wire.rs", "PullRequestSort"),
        "the order a pull-request sort asks for, and the order it means",
    ),
    (
        "dux_core::wire::PullRequestMove",
        Vetted::Type("crates/dux-core/src/wire.rs", "PullRequestMove"),
        "where a pull-request move goes, and the place it means",
    ),
    (
        "dux_core::wire::PullRequestMoveNamed",
        Vetted::Data,
        "the named places a pull-request move goes; it has no code of its own",
    ),
    (
        "dux_core::viewmodel::PrHiddenReason",
        Vetted::Data,
        "why a hidden pull request is hidden, as a server answers with it; it has no code of its own",
    ),
    (
        "dux_core::viewmodel::ProvidersView",
        Vetted::Data,
        "the provider set a server lists, with each one's uses; it has no code of its own",
    ),
    (
        "dux_core::viewmodel::ProviderEntryView",
        Vetted::Data,
        "one provider a server lists, with its uses; it has no code of its own",
    ),
    (
        "dux_core::wire::WireProviderEntry",
        Vetted::Data,
        "one provider as a whole-set save sends it; it has no code of its own",
    ),
    (
        "dux_core::wire::WireProviderSettings",
        Vetted::Type("crates/dux-core/src/viewmodel.rs", "WireProviderSettings"),
        "a provider's settings as a save sends them, made from a listing's by copying fields",
    ),
    (
        "dux_core::engine::check_provider_change",
        Vetted::Function(
            "crates/dux-core/src/engine/providers_save.rs",
            "check_provider_change",
        ),
        "runs a provider save's rules on a set built in memory from a listing; it reads and \
         writes no file",
    ),
    (
        "dux_core::engine::DefaultRemoved",
        Vetted::Type(
            "crates/dux-core/src/engine/providers_save.rs",
            "DefaultRemoved",
        ),
        "the refusal of removing the default provider without naming the next; it only formats",
    ),
    (
        "dux_core::pr_reference::parse_typed_reference",
        Vetted::Function(
            "crates/dux-core/src/pr_reference.rs",
            "parse_typed_reference",
        ),
        "reads typed text as the repository and pull request it names; it parses a string \
         and nothing else, and the module it calls into names no database",
    ),
    (
        "dux_core::pr_reference::TypedReference",
        Vetted::Type("crates/dux-core/src/pr_reference.rs", "TypedReference"),
        "the host, repository and number typed text names",
    ),
    (
        "dux_core::engine::FolderMadeBy",
        Vetted::Data,
        "whether a standalone agent's folder was chosen by the user or created by dux; it has no code of its own",
    ),
    (
        "dux_core::engine::standalone_agent_refusal_in_folder",
        Vetted::Function(
            "crates/dux-core/src/engine/mod.rs",
            "standalone_agent_refusal_in_folder",
        ),
        "formats the sentence a standalone agent is refused a branch feature with, naming who made its folder",
    ),
    (
        "dux_core::engine::STANDALONE_ADD_AS_PROJECT_REMEDY",
        Vetted::Data,
        "the remedy sentence a standalone agent's refusals end with",
    ),
    (
        "dux_core::engine::rename_branch_note_prose",
        Vetted::Function(
            "crates/dux-core/src/engine/rename.rs",
            "rename_branch_note_prose",
        ),
        "the note under the rename dialog's branch box, built as prose from what it is given",
    ),
    (
        "dux_core::engine::BranchPushed",
        Vetted::Data,
        "whether a branch has a pushed copy; it has no code of its own",
    ),
    (
        "dux_core::engine::BranchRename",
        Vetted::Data,
        "whether a rename also moves the git branch; it has no code of its own",
    ),
    (
        "dux_core::provider::provider_not_configured",
        Vetted::Function("crates/dux-core/src/provider.rs", "provider_not_configured"),
        "formats the one refusal for a provider name that has no [providers] block",
    ),
    (
        "dux_core::engine::pull_requests::PR_BRANCHES_FEATURE",
        Vetted::Data,
        "the words a standalone agent's pull-request branch-list refusal names the feature with",
    ),
    (
        "dux_core::engine::pull_requests::standalone_bare_pr_number_refusal",
        Vetted::Function(
            "crates/dux-core/src/engine/pull_requests.rs",
            "standalone_bare_pr_number_refusal",
        ),
        "formats the prose refusal when a bare pull-request number is given for a standalone agent",
    ),
    (
        "dux_core::engine::tab_status::TabStatus",
        Vetted::Type("crates/dux-core/src/engine/tab_status.rs", "TabStatus"),
        "a tab's working, needs-you and failed-turn facts, and how two tabs' facts roll up",
    ),
    (
        "dux_core::engine::tab_status::TurnFailure",
        Vetted::Data,
        "whether somebody has looked at a failed turn; it has no code of its own",
    ),
    (
        "dux_core::engine::pull_requests::hidden_move_refusal",
        Vetted::Function(
            "crates/dux-core/src/engine/pull_requests.rs",
            "hidden_move_refusal",
        ),
        "formats the refusal for moving a hidden pull request",
    ),
    (
        "dux_core::engine::pull_requests::position_out_of_range_refusal",
        Vetted::Function(
            "crates/dux-core/src/engine/pull_requests.rs",
            "position_out_of_range_refusal",
        ),
        "formats the refusal for a move to a position the agent does not show",
    ),
    (
        "dux_core::git::BranchDeletion",
        Vetted::Type("crates/dux-core/src/git.rs", "BranchDeletion"),
        "what became of a branch a removal tried to delete, and git's reason for refusing",
    ),
    (
        "dux_core::worktree_manager::BranchOutcome",
        Vetted::Data,
        "a branch's name and what became of it; it has no code of its own",
    ),
    (
        "dux_core::worktree_manager::removal_report",
        Vetted::Function("crates/dux-core/src/worktree_manager.rs", "removal_report"),
        "words the sentence for a finished worktree removal and its branch",
    ),
    (
        "dux_core::git::UnpushedCommits",
        Vetted::Data,
        "a count of commits a server answers with; it has no code of its own",
    ),
    (
        "dux_tui::run_config",
        Vetted::Exception,
        "dux config: edits config.toml on this machine. Only `dux config reset --all` opens \
         the database, and only while holding dux.lock with dux stopped, to stop the programs \
         dux left running and keep the welcome-seen note",
    ),
    (
        "dux_core::reload_signal",
        Vetted::Module("crates/dux-core/src/reload_signal.rs"),
        "installs the SIGUSR1 handler and reads who holds dux.lock",
    ),
    (
        "dux_core::lockfile",
        Vetted::Module("crates/dux-core/src/lockfile.rs"),
        "reads dux.lock's text",
    ),
    (
        "dux_core::config::DuxPaths",
        Vetted::Type("crates/dux-core/src/config.rs", "DuxPaths"),
        "where dux keeps its files; naming the database's path does not open it",
    ),
    (
        "dux_core::config::ServerCliOverrides",
        Vetted::Data,
        "the listener flags of `dux server`",
    ),
    (
        "dux_core::config::ScrollForwarding",
        Vetted::Type("crates/dux-core/src/config.rs", "ScrollForwarding"),
        "where a provider's scrolling goes, and its bool and its word",
    ),
    (
        "dux_core::config::load_config",
        Vetted::Function("crates/dux-core/src/config.rs", "load_config"),
        "reads config.toml",
    ),
    (
        "dux_core::config::load_config_file",
        Vetted::Function("crates/dux-core/src/config.rs", "load_config_file"),
        "reads config.toml",
    ),
    (
        "dux_core::config::DEFAULT_CLI_WAIT_TIMEOUT_SECONDS",
        Vetted::Data,
        "the command line's default wait",
    ),
    (
        "dux_core::control_socket::current_uid",
        Vetted::Function("crates/dux-core/src/control_socket.rs", "current_uid"),
        "this process's user id, which the control socket's other end must have",
    ),
    (
        "dux_core::config::check_global_env_var",
        Vetted::Function("crates/dux-core/src/config.rs", "check_global_env_var"),
        "checks a variable's name",
    ),
    (
        "dux_core::known_cli::KnownCli::by_name",
        Vetted::ListedNames("crates/dux-core/src/known_cli/mod.rs", "by_name"),
        "matches a word against the literal name of each CLI in the list",
    ),
    (
        "dux_core::known_cli::KnownCli::ALL",
        Vetted::Data,
        "the list of CLIs dux knows, a constant that points at each one's answers",
    ),
    (
        "dux_core::known_cli::KnownCli::as_str",
        Vetted::ListedNames("crates/dux-core/src/known_cli/mod.rs", "as_str"),
        "answers the CLI's literal name",
    ),
    (
        "dux_core::answer::Reason",
        Vetted::Type("crates/dux-core/src/answer.rs", "Reason"),
        "why a dux answered with something other than a 2xx: its header token, its HTTP status, and the reason a token names",
    ),
    (
        "dux_core::answer::Subject",
        Vetted::Type("crates/dux-core/src/answer.rs", "Subject"),
        "what kind of thing an answer is about: its header token and the subject a token names",
    ),
    (
        "dux_core::answer::DonePart",
        Vetted::Type("crates/dux-core/src/answer.rs", "DonePart"),
        "a non-field part a partial change applied: its x-dux-done token and the part a token names",
    ),
    (
        "dux_core::answer::Refused",
        Vetted::Type("crates/dux-core/src/answer.rs", "Refused"),
        "a change dux will not make, with the reason, subject and field a route answers it by",
    ),
    (
        "dux_core::answer::REASON_HEADER",
        Vetted::Data,
        "the name of the header that carries an answer's reason",
    ),
    (
        "dux_core::answer::SUBJECT_HEADER",
        Vetted::Data,
        "the name of the header that carries an answer's subject",
    ),
    (
        "dux_core::answer::NOT_SENT_ADVICE",
        Vetted::Data,
        "the sentence a person is told after a request that never reached the engine",
    ),
    (
        "dux_core::bidi",
        Vetted::Module("crates/dux-core/src/bidi.rs"),
        "strips bidirectional control characters from text dux did not write",
    ),
    (
        "dux_core::prose",
        Vetted::Module("crates/dux-core/src/prose.rs"),
        "a sentence as parts, and its plain-text spelling",
    ),
    (
        "dux_core::project_prose::persons_worktrees_stay_prose",
        Vetted::Function(
            "crates/dux-core/src/project_prose.rs",
            "persons_worktrees_stay_prose",
        ),
        "the sentence naming the worktrees the person made that a project delete keeps, \
         its paths shortened against the home folder",
    ),
    (
        "dux_core::project_prose::project_lost_commits_prose",
        Vetted::Function(
            "crates/dux-core/src/project_prose.rs",
            "project_lost_commits_prose",
        ),
        "the sentence for the commits a project delete loses with an agent's branches, or why \
         dux could not count them; it only formats",
    ),
    (
        "dux_core::worktree_manager::DirtyState",
        Vetted::Type("crates/dux-core/src/worktree_manager.rs", "DirtyState"),
        "what git said of a worktree's uncommitted files, and whether that means work to lose",
    ),
    (
        "dux_core::worktree_manager::unknown_maker_removal_prose",
        Vetted::Function(
            "crates/dux-core/src/worktree_manager.rs",
            "unknown_maker_removal_prose",
        ),
        "the question before removing a worktree dux cannot tell it made, built from its path, \
         branch and uncommitted files",
    ),
    (
        "dux_core::worktree_manager::gone_folder_removal_prose",
        Vetted::Function(
            "crates/dux-core/src/worktree_manager.rs",
            "gone_folder_removal_prose",
        ),
        "the question before unregistering a worktree whose folder is gone, built from its \
         path and branch",
    ),
    (
        "dux_core::status_text::ReviewCopyOutlook",
        Vetted::Data,
        "the data a server answers with about a review copy; it has no code of its own",
    ),
    (
        "dux_core::gh::GithubHosts",
        Vetted::Type("crates/dux-core/src/gh.rs", "GithubHosts"),
        "the hosts an address is read as GitHub's on, a plain list with a lookup",
    ),
    (
        "dux_core::clone_project::clone_dir_name",
        Vetted::Function("crates/dux-core/src/clone_project.rs", "clone_dir_name"),
        "the folder name at the end of a clone address",
    ),
    (
        "dux_core::agent_job::review_copy_how",
        Vetted::Function("crates/dux-core/src/agent_job.rs", "review_copy_how"),
        "the sentence that says how to agree to a review copy",
    ),
    (
        "dux_core::agent_job::AgreementChannel",
        Vetted::Data,
        "where the user agrees to a review copy, a plain enum with no code of its own",
    ),
    (
        "dux_core::agent_job::typed_copy_review_outlook",
        Vetted::Function(
            "crates/dux-core/src/agent_job.rs",
            "typed_copy_review_outlook",
        ),
        "tells whether a typed agent name is spelled like a review copy of a branch",
    ),
    (
        "dux_core::project_browser::same_directory",
        Vetted::Function("crates/dux-core/src/project_browser.rs", "same_directory"),
        "whether two paths name one directory on disk",
    ),
    (
        "dux_core::project_browser::worktree_unavailable_caption",
        Vetted::Function(
            "crates/dux-core/src/project_browser.rs",
            "worktree_unavailable_caption",
        ),
        "the sentence under a worktree row that no agent may start in, built as prose from the reason",
    ),
    (
        "dux_core::worker::WorktreeUnavailable",
        Vetted::Data,
        "why no agent may start in a worktree, with the holder's name or the doubt about its maker; it has no code of its own",
    ),
    (
        "dux_core::config_keys::NOT_SHOWN",
        Vetted::Data,
        "the placeholder printed for a hidden value",
    ),
    (
        "dux_core::config_keys::HeldBack",
        Vetted::Data,
        "whether a printer shows what it holds back by default, as --show asks",
    ),
    (
        "dux_core::config_resources",
        Vetted::Module("crates/dux-core/src/config_resources.rs"),
        "macros, providers, keys, themes and env as config.toml holds them",
    ),
    (
        "dux_core::attachments",
        Vetted::Module("crates/dux-core/src/attachments.rs"),
        "how an attachment and a connection are described",
    ),
    (
        "dux_core::file_follow",
        Vetted::Module("crates/dux-core/src/file_follow.rs"),
        "reads and follows the server log file",
    ),
    (
        "dux_core::logger::server_log_file",
        Vetted::Function("crates/dux-core/src/logger.rs", "server_log_file"),
        "where the server log is",
    ),
    (
        "dux_core::background_serve::TUI_DEVICE_LABEL",
        Vetted::Data,
        "the terminal UI's device label",
    ),
    (
        "dux_core::device_label",
        Vetted::Module("crates/dux-core/src/device_label.rs"),
        "shortens a browser's device label",
    ),
    (
        "dux_core::agent_tabs",
        Vetted::Module("crates/dux-core/src/agent_tabs.rs"),
        "labels an agent's tabs",
    ),
    (
        "dux_core::file_modes",
        Vetted::Module("crates/dux-core/src/file_modes.rs"),
        "owner-only files and folders",
    ),
    (
        "dux_core::io_retry",
        Vetted::Module("crates/dux-core/src/io_retry.rs"),
        "retries an interrupted system call",
    ),
    (
        "dux_core::numeric",
        Vetted::Module("crates/dux-core/src/numeric.rs"),
        "converts a number from one integer or float type to another",
    ),
    (
        "dux_core::tailscale",
        Vetted::Module("crates/dux-core/src/tailscale.rs"),
        "tells a Tailscale address apart",
    ),
    (
        "dux_core::display_version",
        Vetted::Function("crates/dux-core/src/lib.rs", "display_version"),
        "the version this binary prints",
    ),
    (
        "dux_tui::install_canonical_renderer",
        Vetted::Function("crates/dux-tui/src/config.rs", "install_canonical_renderer"),
        "registers how config.toml is written",
    ),
    (
        "dux_tui::read_sign_in_password",
        Vetted::Function("crates/dux-tui/src/config_cli.rs", "read_sign_in_password"),
        "asks for a password, or reads it from stdin",
    ),
    (
        "dux_tui::SecretInput",
        Vetted::Data,
        "says whether a secret comes from stdin or a prompt",
    ),
    (
        "dux_tui::read_env_value",
        Vetted::Function("crates/dux-tui/src/config_cli.rs", "read_env_value"),
        "asks for a variable's value, or reads it from stdin",
    ),
    (
        "dux_core::flat_list::FlatSortMode",
        Vetted::Data,
        "the order the sidebar sorts its rows by; it has no code of its own",
    ),
    (
        "dux_core::flat_list::FlatRow",
        Vetted::Data,
        "one row of the sidebar, an agent or a terminal; it has no code of its own",
    ),
    (
        "dux_core::flat_list::TerminalRowFacts",
        Vetted::Data,
        "a terminal row as the ordering decision reads it; it has no code of its own",
    ),
    (
        "dux_core::flat_list::AgentRowFacts",
        Vetted::Type("crates/dux-core/src/flat_list.rs", "AgentRowFacts"),
        "what a surface knows about each agent for the ordering decision, and nothing that reads state",
    ),
    (
        "dux_core::flat_list::agent_is_hot",
        Vetted::Function("crates/dux-core/src/flat_list.rs", "agent_is_hot"),
        "whether an agent floats under the activity sort, from its status facts",
    ),
    (
        "dux_core::flat_list::order_rows",
        Vetted::Function("crates/dux-core/src/flat_list.rs", "order_rows"),
        "orders the agents and terminal rows by the chosen sort mode",
    ),
    (
        "dux_core::wire::SidebarPlacement",
        Vetted::Data,
        "where one project or standalone terminal row sits in the sidebar's hand-placed order; it \
         has no code of its own",
    ),
    (
        "dux_core::model::AgentSession",
        Vetted::Type("crates/dux-core/src/model.rs", "AgentSession"),
        "an agent as dux holds it, read only for its name, state and timestamps",
    ),
    (
        "dux_core::model::AgentWorkspace",
        Vetted::Type("crates/dux-core/src/model.rs", "AgentWorkspace"),
        "where an agent lives, a managed working copy or a folder",
    ),
    (
        "dux_core::model::BranchProvenance",
        Vetted::Type("crates/dux-core/src/model.rs", "BranchProvenance"),
        "who made an agent's branch",
    ),
    (
        "dux_core::model::ExternalWorkspace",
        Vetted::Data,
        "an agent in the person's own worktree: its fields; it has no code of its own",
    ),
    (
        "dux_core::model::FolderWorkspace",
        Vetted::Type("crates/dux-core/src/model.rs", "FolderWorkspace"),
        "a standalone agent's folder",
    ),
    (
        "dux_core::model::ManagedWorkspace",
        Vetted::Data,
        "a managed working copy's fields; it has no code of its own",
    ),
    (
        "dux_core::model::ProviderKind",
        Vetted::Type("crates/dux-core/src/model.rs", "ProviderKind"),
        "a provider's name",
    ),
    (
        "dux_core::model::SessionStatus",
        Vetted::Type("crates/dux-core/src/model.rs", "SessionStatus"),
        "an agent's lifecycle state",
    ),
    (
        "dux_core::config_effective::effective_agent_sort",
        Vetted::Function(
            "crates/dux-core/src/config_effective.rs",
            "effective_agent_sort",
        ),
        "the sort mode a configured value names, falling back to active",
    ),
];

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the workspace root")
}

fn read(path: &str) -> String {
    let full = workspace().join(path);
    std::fs::read_to_string(&full).unwrap_or_else(|e| panic!("read {}: {e}", full.display()))
}

/// `text` without its unit tests and its comments: what runs. A test module
/// is left out from its `#[cfg(test)]` to its closing brace (or its `;`), and
/// whatever follows it is read.
fn code_of(text: &str) -> String {
    let mut code = String::new();
    for line in text.lines() {
        let without_comment = match line.find("//") {
            // A `//` inside a string ("http://…") is not a comment.
            Some(at) if line[..at].matches('"').count() % 2 == 0 => &line[..at],
            _ => line,
        };
        code.push_str(without_comment);
        code.push('\n');
    }
    without_test_modules(&code)
}

/// `code` with every `#[cfg(test)]` module taken out, its body included.
fn without_test_modules(code: &str) -> String {
    let mut kept = String::new();
    let mut rest = code;
    while let Some(at) = rest.find("#[cfg(test)]") {
        let after = &rest[at + "#[cfg(test)]".len()..];
        let module = after.trim_start();
        if !module.starts_with("mod ") {
            kept.push_str(&rest[..at + "#[cfg(test)]".len()]);
            rest = after;
            continue;
        }
        kept.push_str(&rest[..at]);
        let start = rest.len() - module.len();
        let end = match (module.find(';'), module.find('{')) {
            (Some(semi), Some(open)) if semi < open => start + semi + 1,
            (Some(semi), None) => start + semi + 1,
            _ => {
                let end = block_end(&rest[start..])
                    .expect("a test module's closing brace, so what follows it is read");
                start + end
            }
        };
        rest = &rest[end..];
    }
    kept.push_str(rest);
    kept
}

/// The command line's own code, file by file, with the crate `crate::`
/// means in each.
fn client_sources() -> Vec<(String, &'static str, String)> {
    let mut sources = Vec::new();
    // In `main`, only `fn main` is the dispatch: the terminal UI and the
    // server it also starts are dux itself, which takes dux.lock.
    let main = code_of(&read("crates/dux/src/main.rs"));
    let dispatch = body_of(&main, "fn main()").expect("fn main in main.rs");
    sources.push(("crates/dux/src/main.rs".to_string(), "dux", dispatch));
    for file in [
        "crates/dux/src/commands.rs",
        "crates/dux/src/client_commands.rs",
    ] {
        sources.push((file.to_string(), "dux", code_of(&read(file))));
    }
    let client = workspace().join("crates/dux-core/src/client");
    let mut files = Vec::new();
    rust_files_under(&client, &mut files);
    files.sort();
    for path in files {
        let name = path
            .strip_prefix(&client)
            .expect("a listed file is under the client folder")
            .to_string_lossy()
            .into_owned();
        // A fake dux for the client's own unit tests; `mod.rs` declares it
        // under `#[cfg(test)]`.
        if name == "test_server.rs" {
            continue;
        }
        let shown = format!("crates/dux-core/src/client/{name}");
        sources.push((
            shown,
            "dux_core",
            code_of(&std::fs::read_to_string(&path).expect("read a client source")),
        ));
    }
    sources
}

/// Every `.rs` file in `folder` and the folders below it, which hold the
/// submodules of the files beside them.
fn rust_files_under(folder: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).expect("list a client folder") {
        let path = entry.expect("read an entry of a client folder").path();
        if path.is_dir() {
            rust_files_under(&path, files);
        } else if path.extension().is_some_and(|e| e == "rs") {
            files.push(path);
        }
    }
}

/// The text between the braces that follow the first `start` in `code`.
fn body_of(code: &str, start: &str) -> Option<String> {
    let at = code.find(start)?;
    let open = at + code[at..].find('{')?;
    block_end(&code[open..]).map(|end| code[open..open + end].to_string())
}

/// Where the block opened by the first `{` in `code` ends: the index just past
/// its closing brace.
fn block_end(code: &str) -> Option<usize> {
    let open = code.find('{')?;
    let mut depth = 0usize;
    let mut chars = code[open..].char_indices().peekable();
    let mut in_string = false;
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' if in_string => {
                chars.next();
            }
            '"' => in_string = !in_string,
            '\'' if !in_string => {
                // A brace as a character literal: '{' or '}'.
                let rest = &code[open + i..];
                if rest.starts_with("'{'") || rest.starts_with("'}'") {
                    chars.next();
                    chars.next();
                }
            }
            '{' if !in_string => depth += 1,
            '}' if !in_string => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// The body of `name` in the `Cli` impl of every CLI in `KnownCli::ALL`, which
/// `file` defines: each entry `<module>::CLI` is followed to `<module>.rs` beside
/// `file`, to the type of the value its `CLI` constant points at, and to that type's `name`,
/// whose body must be one string literal.
fn listed_cli_names(file: &str) -> Result<Vec<String>, String> {
    let code = code_of(&read(file));
    let list = code
        .split_once("const ALL")
        .and_then(|(_, rest)| rest.split_once("];"))
        .map(|(list, _)| list)
        .ok_or("KnownCli::ALL was not found")?;
    let modules: Vec<&str> = list
        .match_indices("::CLI")
        .map(|(at, _)| {
            let before = &list[..at];
            let start = before
                .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
                .map_or(0, |at| at + 1);
            &before[start..]
        })
        .collect();
    if modules.is_empty() {
        return Err("KnownCli::ALL names no CLI".to_string());
    }
    let folder = Path::new(file)
        .parent()
        .expect("the list's file is in a folder");
    let mut names = Vec::new();
    for module in modules {
        let path = folder.join(format!("{module}.rs"));
        let cli_code = code_of(&read(&path.to_string_lossy()));
        let ty = cli_code
            .split_once("const CLI: KnownCli = KnownCli::new(&")
            .and_then(|(_, rest)| {
                rest.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .next()
            })
            .filter(|ty| !ty.is_empty())
            .ok_or_else(|| format!("{} has no CLI constant", path.display()))?;
        let bodies: Vec<String> = impl_bodies(&cli_code, ty)
            .iter()
            .flat_map(|body| function_bodies(body, "name"))
            .collect();
        let [name] = bodies.as_slice() else {
            return Err(format!("{} gives {ty} no one name", path.display()));
        };
        let literal = name
            .trim()
            .strip_prefix('{')
            .and_then(|inner| inner.strip_suffix('}'))
            .map(str::trim)
            .filter(|inner| {
                inner.len() > 1
                    && inner.starts_with('"')
                    && inner.ends_with('"')
                    && inner.matches('"').count() == 2
            });
        if literal.is_none() {
            return Err(format!(
                "the name {ty} gives in {} is not a string literal",
                path.display()
            ));
        }
        names.push(name.clone());
    }
    Ok(names)
}

/// Every `fn name` definition's body in `code` (a name defined in more than
/// one `impl` is read in each).
fn function_bodies(code: &str, name: &str) -> Vec<String> {
    let mut bodies = Vec::new();
    let needle = format!("fn {name}");
    let mut from = 0;
    while let Some(found) = code[from..].find(&needle) {
        let at = from + found;
        let after = code[at + needle.len()..].chars().next();
        if matches!(after, Some('(' | '<')) {
            bodies.extend(body_of(&code[at..], &needle));
        }
        from = at + needle.len();
    }
    bodies
}

/// The bodies of every `impl` block for `ty` in `code`, trait impls included.
fn impl_bodies(code: &str, ty: &str) -> Vec<String> {
    let mut bodies = Vec::new();
    for (at, _) in code.match_indices("impl") {
        let header_end = match code[at..].find('{') {
            Some(end) => at + end,
            None => continue,
        };
        let header = &code[at..header_end];
        let names_type = header
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|word| word == ty);
        let starts_item = code[..at]
            .chars()
            .last()
            .is_none_or(|c| c == '\n' || c == ' ');
        if names_type && starts_item && !header.contains(';') {
            bodies.extend(body_of(&code[at..], "impl"));
        }
    }
    bodies
}

/// Every `use` tree in `code`, expanded to the paths it imports, and the
/// code with the `use` statements taken out.
fn split_uses(code: &str) -> (Vec<String>, String) {
    let mut paths = Vec::new();
    let mut rest = String::new();
    let mut remaining = code;
    while let Some(at) = find_use(remaining) {
        rest.push_str(&remaining[..at]);
        let after = &remaining[at..];
        let end = after.find(';').expect("a use statement ends");
        let tree = tidy(&after["use".len()..end]);
        expand(&tree, "", &mut paths);
        remaining = &after[end + 1..];
    }
    rest.push_str(remaining);
    (paths, rest)
}

/// Where the next `use` statement starts: `use` (or `pub use`) as a whole
/// word followed by whitespace.
fn find_use(code: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(found) = code[from..].find("use ") {
        let at = from + found;
        let before = code[..at].chars().last();
        if before.is_none_or(|c| c == '\n' || c == ' ' || c == '{' || c == ';') {
            return Some(at);
        }
        from = at + 4;
    }
    None
}

/// A `use` tree on one line, with no space but the one in ` as `.
fn tidy(tree: &str) -> String {
    let mut one_line = tree.split_whitespace().collect::<Vec<_>>().join(" ");
    for mark in ["{", "}", ",", "::"] {
        one_line = one_line
            .replace(&format!(" {mark}"), mark)
            .replace(&format!("{mark} "), mark);
    }
    one_line
}

fn expand(tree: &str, prefix: &str, out: &mut Vec<String>) {
    let join = |segment: &str| {
        if prefix.is_empty() {
            segment.to_string()
        } else {
            format!("{prefix}::{segment}")
        }
    };
    let Some(open) = tree.find('{') else {
        let path = tree.split(" as ").next().unwrap_or(tree);
        match path {
            "self" => out.push(prefix.to_string()),
            "*" => out.push(join("*")),
            _ => out.push(join(path)),
        }
        return;
    };
    let head = tree[..open].trim_end_matches("::");
    let prefix = if head.is_empty() {
        prefix.to_string()
    } else {
        join(head)
    };
    let inner = &tree[open + 1..tree.len() - 1];
    let mut depth = 0;
    let mut start = 0;
    for (i, c) in inner.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ',' if depth == 0 => {
                if !inner[start..i].is_empty() {
                    expand(&inner[start..i], &prefix, out);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    if !inner[start..].is_empty() {
        expand(&inner[start..], &prefix, out);
    }
}

/// The names the command line's code calls this workspace's crates by: every
/// dependency in `crates/dux/Cargo.toml` that is a crate of this workspace,
/// under the name its key gives it, a renamed one included.
fn workspace_crates() -> Vec<String> {
    let manifest = read("crates/dux/Cargo.toml");
    let mut names = Vec::new();
    let mut in_dependencies = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_dependencies = line == "[dependencies]";
            continue;
        }
        if !in_dependencies {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().trim_end_matches(".workspace").trim();
        let package = value
            .split_once("package")
            .and_then(|(_, rest)| rest.split('"').nth(1))
            .unwrap_or(key);
        if workspace()
            .join("crates")
            .join(package)
            .join("Cargo.toml")
            .is_file()
        {
            names.push(key.replace('-', "_"));
        }
    }
    names
}

/// Every path rooted at `crate` or at one of `crates` that `code` names
/// outside its `use` statements.
fn inline_paths(code: &str, crates: &[String]) -> Vec<String> {
    let mut paths = Vec::new();
    let roots =
        std::iter::once("crate::".to_string()).chain(crates.iter().map(|c| format!("{c}::")));
    for root in roots {
        for (at, _) in code.match_indices(root.as_str()) {
            let before = code[..at].chars().last();
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == ':') {
                continue;
            }
            let path: String = code[at..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':')
                .collect();
            paths.push(path.trim_end_matches(':').to_string());
        }
    }
    paths
}

/// `path` with `crate` replaced by the crate it means, or `None` for a path
/// inside the command line's own code or outside this workspace's `crates`.
fn outside(path: &str, krate: &str, crates: &[String]) -> Option<String> {
    let path = match path.strip_prefix("crate::") {
        Some(rest) => format!("{krate}::{rest}"),
        None => path.to_string(),
    };
    let first = path.split("::").next().unwrap_or_default();
    let own = path == "dux_core::client"
        || path.starts_with("dux_core::client::")
        || first == "dux"
        || !crates.iter().any(|name| name == first);
    (!own).then_some(path)
}

fn vetted_for(path: &str) -> Option<&'static (&'static str, Vetted, &'static str)> {
    VETTED
        .iter()
        .find(|(entry, _, _)| path == *entry || path.starts_with(&format!("{entry}::")))
}

fn named(code: &str, tokens: &[&str]) -> Vec<String> {
    tokens
        .iter()
        .filter(|token| code.contains(**token))
        .map(std::string::ToString::to_string)
        .collect()
}

#[test]
fn the_command_line_never_opens_the_session_database() {
    let mut problems = Vec::new();
    let mut reached = BTreeSet::new();
    let crates = workspace_crates();
    for expected in ["dux_core", "dux_tui", "dux_web"] {
        assert!(
            crates.iter().any(|name| name == expected),
            "{expected} is not among the workspace crates read from crates/dux/Cargo.toml: \
             {crates:?}"
        );
    }

    for (file, krate, code) in client_sources() {
        let forbidden: Vec<&str> = OPENS_A_DATABASE
            .iter()
            .chain(NAMES_THE_DATABASE)
            .copied()
            .collect();
        for token in named(&code, &forbidden) {
            problems.push(format!("{file} names {token}"));
        }
        if code.contains("super::super") {
            problems.push(format!(
                "{file} reaches out of its module through super::super; name the item by its \
                 crate path so it can be vetted"
            ));
        }
        let (uses, rest) = split_uses(&code);
        for path in uses.iter().chain(inline_paths(&rest, &crates).iter()) {
            if let Some(path) = outside(path, krate, &crates) {
                match vetted_for(&path) {
                    Some((entry, _, _)) => {
                        reached.insert(*entry);
                    }
                    None => problems.push(format!(
                        "{file} reaches {path}, which nobody has vetted: read it and everything \
                         it calls, and if none of it opens sessions.sqlite3 add it to VETTED \
                         with what it does"
                    )),
                }
            }
        }
    }

    for (entry, vetted, _) in VETTED {
        if !reached.contains(entry) {
            problems.push(format!(
                "{entry} is vetted but the command line no longer reaches it; take it out of \
                 VETTED"
            ));
        }
        let read_code = |file: &str| code_of(&read(file));
        let bodies = match *vetted {
            Vetted::Module(file) => vec![read_code(file)],
            Vetted::Function(file, name) => function_bodies(&read_code(file), name),
            Vetted::Type(file, name) => impl_bodies(&read_code(file), name),
            Vetted::ListedNames(file, name) => {
                let mut bodies = function_bodies(&read_code(file), name);
                match listed_cli_names(file) {
                    Ok(names) => bodies.extend(names),
                    Err(problem) => problems.push(format!("{entry}: {problem}")),
                }
                bodies
            }
            Vetted::Data | Vetted::Exception => continue,
        };
        if bodies.is_empty() {
            problems.push(format!(
                "{entry}'s source was not found where VETTED says it is"
            ));
        }
        for body in bodies {
            for token in named(&body, OPENS_A_DATABASE) {
                problems.push(format!(
                    "{entry}, which the command line reaches, names {token}"
                ));
            }
        }
    }

    assert!(
        problems.is_empty(),
        "only the process holding dux.lock opens sessions.sqlite3; the command line reaches it \
         only through a running dux:\n  {}",
        problems.join("\n  ")
    );
}

#[test]
fn code_after_a_test_module_is_still_read() {
    let text = "fn before() {}\n#[cfg(test)]\nmod tests {\n    fn inside() { let s = \"}\"; }\n}\nfn after() {}\n";
    let code = code_of(text);
    assert!(code.contains("fn before"), "{code}");
    assert!(!code.contains("fn inside"), "{code}");
    assert!(code.contains("fn after"), "{code}");
    let declared = code_of("#[cfg(test)]\nmod tests;\nfn after() {}\n");
    assert!(declared.contains("fn after"), "{declared}");
}
