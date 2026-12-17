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

use std::collections::HashSet;
use std::path::PathBuf;

use test_code::{test_item_lines, test_only_files};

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
fn a_test_item_is_found_by_its_attribute_and_braces() {
    let text = "fn a() {}\n#[cfg(test)]\nmod tests {\n    fn b() {\n    }\n}\nfn c() {}\n";
    let lines = test_item_lines(text);
    assert_eq!(lines, HashSet::from([3, 4, 5, 6]));
    let support =
        "#[cfg(any(test, feature = \"test-support\"))]\npub mod scripts {\n}\nfn c() {}\n";
    assert_eq!(test_item_lines(support), HashSet::from([2, 3]));
    let after_a_test_function =
        "#[cfg(test)]\nfn b(\n) {\n}\nmod later {\n}\n#[cfg(test)]\nuse a::b;\nfn c() {}\n";
    assert_eq!(
        test_item_lines(after_a_test_function),
        HashSet::from([2, 3, 4, 8])
    );
    let under_more_attributes =
        "#[cfg(test)]\n#[expect(\n    unused,\n    reason = \"x\"\n)]\nmod tests {\n}\n";
    assert_eq!(
        test_item_lines(under_more_attributes),
        HashSet::from([6, 7])
    );
}

#[test]
fn only_file_modes_rs_sets_a_mode_outside_tests() {
    let files = source_scan::rust_files();
    let test_files = test_only_files(&files);
    let production: Vec<PathBuf> = files
        .into_iter()
        .filter(|f| !test_files.contains(f))
        .collect();
    let mut found = Vec::new();
    for hit in source_scan::hits(&production, sets_a_mode) {
        if hit.file == MODES_FILE {
            continue;
        }
        let text = std::fs::read_to_string(source_scan::crates_dir().join(&hit.file))
            .expect("readable source");
        if test_item_lines(&text).contains(&hit.line) {
            continue;
        }
        found.push(hit);
    }
    let mut unexplained = Vec::new();
    for hit in &found {
        let allowed = ALLOWED
            .iter()
            .find(|(file, line, _, _)| hit.file == *file && hit.code.starts_with(line));
        let Some((file, line, times, _)) = allowed else {
            unexplained.push(format!("  crates/{}:{}: {}", hit.file, hit.line, hit.code));
            continue;
        };
        let seen = found
            .iter()
            .filter(|h| h.file == *file && h.code.starts_with(line))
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
                .any(|h| h.file == *file && h.code.starts_with(line)),
            "the allowance for crates/{file} `{line}` matches nothing: remove it"
        );
    }
}
