//! dux keeps a record of every agent and worktree for good, deleted ones
//! included, in `agent_records` and `worktree_records`. A deleted agent must stay
//! out of everything that lists, counts, restores, reopens or names agents, and it
//! does because none of that code reads the two tables: only
//! `crates/dux-core/src/storage/records.rs` names them in production code.
//!
//! Test code is exempt, as in `file_modes_guard.rs`. It reads text, so a table
//! name built at run time is beyond it.

use std::path::Path;

use test_code::{TestItems, test_only_files};

mod source_scan;
mod test_code;

/// The one production file that names the record tables, relative to `crates/`.
const RECORDS_FILE: &str = "dux-core/src/storage/records.rs";

/// Whether `code` holds a record table's name as a word of its own, which a view
/// named after a table also does.
fn names_a_record_table(code: &str) -> bool {
    let part_of_a_word = |c: char| c.is_alphanumeric() || c == '_';
    ["agent_records", "worktree_records"].iter().any(|table| {
        code.match_indices(table).any(|(at, _)| {
            let after = &code[at + table.len()..];
            !code[..at].ends_with(part_of_a_word)
                && (!after.starts_with(part_of_a_word) || after.starts_with("_now"))
        })
    })
}

#[test]
fn only_the_records_module_names_the_record_tables_outside_tests() {
    let sources = source_scan::sources();
    let test_files = test_only_files(&sources);
    let production = sources
        .iter()
        .filter(|s| !test_files.contains(Path::new(&s.file)));
    let mut test_items = TestItems::default();
    let mut in_records = 0;
    let mut elsewhere = Vec::new();
    for hit in source_scan::hits(production, names_a_record_table) {
        if test_items.hold(&hit) {
            continue;
        }
        if hit.file() == RECORDS_FILE {
            in_records += 1;
            continue;
        }
        elsewhere.push(format!(
            "  crates/{}:{}: {}",
            hit.file(),
            hit.line,
            hit.code
        ));
    }
    assert!(
        in_records > 0,
        "crates/{RECORDS_FILE} names neither record table, so this guard checks nothing"
    );
    assert!(
        elsewhere.is_empty(),
        "only crates/{RECORDS_FILE} may read or write the record tables; nothing that \
         lists, counts, restores, reopens or names agents may see a deleted agent:\n{}",
        elsewhere.join("\n")
    );
}
