//! Every permission dux sets on a file is decided in
//! `crates/dux-core/src/file_modes.rs`. A production line elsewhere that calls
//! `set_permissions`, builds a mode with `from_mode(`, or calls `chmod` (as a
//! function or as a command) must be in the allowlist below with its reason.
//!
//! Test code is exempt: files under a `tests/` directory, files declared as
//! `#[cfg(test)] mod name;`, and the lines of an item compiled only for tests or for
//! tests and the `test-support` feature.
//! It reads text: a mode set through another API (`OpenOptionsExt::mode`, a
//! `libc` call) is beyond it.

use std::path::Path;

use test_code::{TestItems, test_only_files};

mod source_scan;
mod test_code;

/// The file that decides modes, relative to `crates/`.
const MODES_FILE: &str = "dux-core/src/file_modes.rs";

/// Production lines outside `file_modes.rs` that set a mode, each with how many
/// times its exact text may appear in its file and why it is allowed.
const ALLOWED: &[(&str, &str, usize, &str)] = &[
    (
        "dux-core/src/config_write.rs",
        "fs::set_permissions(tmp.path(), fs::Permissions::from_mode(CONFIG_FILE_MODE))",
        1,
        "the config's temporary file takes `file_modes::PRIVATE_FILE_MODE`, imported as \
         `CONFIG_FILE_MODE`, so the mode is still decided in file_modes.rs",
    ),
    (
        "dux-core/src/agent_folders.rs",
        "rustix::fs::fchmod(dir, mode | Mode::RWXU).ok()?;",
        1,
        "deleting a folder dux created gives a read-only directory inside it the owner's \
         write and search bits so its entries can be removed: a deletion's need, not a \
         mode dux keeps on a file of its own",
    ),
    (
        "dux-core/src/agent_folders.rs",
        "&& let Err(err) = rustix::fs::fchmod(dir, mode)",
        1,
        "a deletion that stops part way gives each directory it made writable its old mode \
         back",
    ),
    (
        "dux-core/src/git.rs",
        "file.set_permissions(metadata.permissions())?;",
        1,
        "copying a file into a worktree gives the copy its source's own mode: user data, \
         not a file dux keeps for itself",
    ),
];

fn sets_a_mode(code: &str) -> bool {
    code.contains("set_permissions")
        || code.contains("from_mode(")
        || code.contains("chmod(")
        || code.contains("\"chmod\"")
}

#[test]
fn only_file_modes_rs_sets_a_mode_outside_tests() {
    let sources = source_scan::sources();
    let test_files = test_only_files(&sources);
    let production = sources
        .iter()
        .filter(|s| !test_files.contains(Path::new(&s.file)));
    let mut test_items = TestItems::default();
    let mut found = Vec::new();
    for hit in source_scan::hits(production, sets_a_mode) {
        if hit.file() == MODES_FILE {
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
            "crates/{file} sets a mode with `{line}` {seen} times; it is allowed {times}"
        );
    }
    assert!(
        unexplained.is_empty(),
        "every mode dux sets is decided in crates/{MODES_FILE}; call it instead of \
         setting a mode here:\n{}",
        unexplained.join("\n")
    );
    for (file, line, _, _) in ALLOWED {
        assert!(
            found
                .iter()
                .any(|h| h.file() == *file && h.code.starts_with(line)),
            "the allowance for crates/{file} `{line}` matches nothing: remove it"
        );
    }
}
