//! Everything dux does differently for one CLI it knows is that CLI's answer in
//! `crates/dux-core/src/known_cli/`. A production line elsewhere that names a known
//! CLI's module (`known_cli::codex`, `codex::`) or its word in quotes (`"codex"`)
//! must be in an allowlist below with its reason.
//!
//! Test code is exempt, found as `file_modes_guard.rs` finds it. It reads text: a
//! name built at run time, or a CLI's display name in a sentence, is beyond it.

use dux_core::known_cli::KnownCli;
use std::path::Path;

use test_code::{TestItems, test_only_files};

mod source_scan;
mod test_code;

/// The folder whose files answer for the CLIs, relative to `crates/`.
const KNOWN_CLI_FOLDER: &str = "dux-core/src/known_cli/";

/// The reason Codex's follow state may name Codex where it stands.
const CODEX_FOLLOW_STATE: &str = "Codex's follow state, what dux learns from its titles and \
     files over a launch, is still the engine's; it moves behind the CLI's answers as its \
     own change";

/// Files outside [`KNOWN_CLI_FOLDER`] that may name a known CLI anywhere, each with why.
const ALLOWED_FILES: &[(&str, &str)] = &[(
    "dux-core/src/engine/conversations/codex.rs",
    CODEX_FOLLOW_STATE,
)];

/// Production lines outside [`KNOWN_CLI_FOLDER`] that name a known CLI, each with
/// how many times its exact text may appear in its file and why it is allowed.
const ALLOWED: &[(&str, &str, usize, &str)] = &[
    (
        "dux-core/src/config.rs",
        "provider: \"claude\".to_string(),",
        1,
        "the provider a new config.toml makes the default is dux's choice, not an answer \
         of the CLI's",
    ),
    (
        "dux-core/src/config.rs",
        "pub const FALLBACK_PROVIDER: &str = \"claude\";",
        1,
        "the provider dux falls back to is dux's choice, not an answer of the CLI's",
    ),
    (
        "dux-core/src/engine/conversations.rs",
        "codex: codex::CodexTabs,",
        1,
        CODEX_FOLLOW_STATE,
    ),
    (
        "dux-core/src/engine/conversations.rs",
        "codex: Option<crate::known_cli::codex::TitleFollow>,",
        1,
        CODEX_FOLLOW_STATE,
    ),
    (
        "dux-core/src/engine/conversations.rs",
        "if cli == crate::known_cli::codex::CLI {",
        1,
        CODEX_FOLLOW_STATE,
    ),
    (
        "dux-core/src/engine/conversations.rs",
        "codex: (cli == crate::known_cli::codex::CLI)",
        1,
        CODEX_FOLLOW_STATE,
    ),
    (
        "dux-core/src/engine/conversations.rs",
        "if launch.cli == crate::known_cli::codex::CLI {",
        1,
        CODEX_FOLLOW_STATE,
    ),
    (
        "dux-core/src/worker.rs",
        "outcome: crate::known_cli::codex::TitleOutcome,",
        1,
        CODEX_FOLLOW_STATE,
    ),
    (
        "dux-core/src/worker.rs",
        "settled: crate::known_cli::codex::Settled,",
        1,
        CODEX_FOLLOW_STATE,
    ),
    (
        "dux-core/src/engine/tab_status.rs",
        "Some(cli) if cli == crate::known_cli::opencode::CLI => OwnRecord::Conversation,",
        1,
        "which of an OpenCode tab's status records speaks for it belongs to the status \
         engine, which another change brings behind the CLI's answers",
    ),
];

/// Whether `code` names the CLI called `name`: its module, or its word in quotes.
fn names_cli(code: &str, name: &str) -> bool {
    if code.contains(&format!("\"{name}\"")) {
        return true;
    }
    let path = format!("{name}::");
    code.match_indices(&path).any(|(at, _)| {
        !code[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
    })
}

fn names_a_cli(code: &str) -> bool {
    if !code.contains('"') && !code.contains("::") {
        return false;
    }
    KnownCli::ALL
        .iter()
        .any(|cli| names_cli(code, cli.as_str()))
}

#[test]
fn a_cli_is_named_by_its_module_or_its_quoted_word() {
    assert!(names_cli(
        "use crate::known_cli::codex::{self, Settled};",
        "codex"
    ));
    assert!(names_cli("codex::read_title(text)", "codex"));
    assert!(names_cli("cli.as_str() == \"codex\"", "codex"));
    assert!(!names_cli("opencode_tui::write(path)", "opencode"));
    assert!(!names_cli("self.follow_codex_title(tab, text)", "codex"));
    assert!(!names_cli("\"codex-cli\"", "codex"));
}

#[test]
fn only_known_cli_names_a_cli_outside_tests() {
    let sources = source_scan::sources();
    let test_files = test_only_files(&sources);
    let production = sources
        .iter()
        .filter(|s| !test_files.contains(Path::new(&s.file)));
    let mut test_items = TestItems::default();
    let mut found = Vec::new();
    let mut in_allowed_files = Vec::new();
    for hit in source_scan::hits(production, names_a_cli) {
        if hit.file().starts_with(KNOWN_CLI_FOLDER) {
            continue;
        }
        if ALLOWED_FILES.iter().any(|(file, _)| hit.file() == *file) {
            in_allowed_files.push(hit.file().to_string());
            continue;
        }
        if test_items.hold(&hit) {
            continue;
        }
        found.push(hit);
    }
    let mut unexplained = Vec::new();
    for hit in &found {
        let allowed = ALLOWED
            .iter()
            .find(|(file, line, _, _)| hit.file() == *file && hit.code.starts_with(line));
        let Some((file, line, times, _)) = allowed else {
            unexplained.push(format!(
                "  crates/{}:{}: {}",
                hit.file(),
                hit.line,
                hit.code
            ));
            continue;
        };
        let seen = found
            .iter()
            .filter(|h| h.file() == *file && h.code.starts_with(line))
            .count();
        assert_eq!(
            seen, *times,
            "crates/{file} names a CLI with `{line}` {seen} times; it is allowed {times}"
        );
    }
    assert!(
        unexplained.is_empty(),
        "what dux does for one CLI is that CLI's answer in crates/{KNOWN_CLI_FOLDER}; \
         ask the CLI through `KnownCli` instead of naming it here:\n{}",
        unexplained.join("\n")
    );
    for (file, _) in ALLOWED_FILES {
        assert!(
            in_allowed_files.iter().any(|hit| hit == file),
            "the allowance for crates/{file} matches nothing: remove it"
        );
    }
    for (file, line, _, _) in ALLOWED {
        assert!(
            found
                .iter()
                .any(|h| h.file() == *file && h.code.starts_with(line)),
            "the allowance for crates/{file} `{line}` matches nothing: remove it"
        );
    }
}
