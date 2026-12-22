//! What an agent may be called, and the branch and folder names derived from
//! what it is called.
//!
//! A name is free text: spaces, quotes, slashes, emoji and any script. Only
//! characters that break a line or hide in it are refused, and the length is
//! capped. A branch or a folder that must follow from a name is derived here, so
//! the name itself never has to be one git or a file system accepts.
//!
//! The browser's `lib/agentName.ts` is the twin, pinned by
//! `tests/fixtures/agent_name_rules_cross_language.json`.

use crate::prose::Prose;

/// The most characters an agent name may have, counted after normalizing.
pub const AGENT_NAME_MAX_CHARS: usize = 120;

/// The most characters a branch derived from a name may have.
const DERIVED_BRANCH_MAX_CHARS: usize = 60;

/// The most a standalone agent's folder name may measure, counting an ASCII
/// character as 1 and any other as 4, which covers Linux's 255 bytes and the
/// decomposed spelling macOS measures.
const FOLDER_NAME_MAX_UNITS: usize = 200;

/// Why a name was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentNameRefusal {
    /// It holds a character that breaks a line, hides, or reorders text.
    Control,
    /// It has more than [`AGENT_NAME_MAX_CHARS`] characters once normalized.
    TooLong {
        /// How many characters it has.
        chars: usize,
    },
}

impl AgentNameRefusal {
    /// The sentence a refusal is said with.
    pub fn prose(self) -> Prose {
        match self {
            Self::Control => Prose::new().text(
                "An agent name cannot hold line breaks, tabs or other invisible control \
                 characters. Remove them and try again.",
            ),
            Self::TooLong { chars } => Prose::new().text(format!(
                "An agent name can be at most {AGENT_NAME_MAX_CHARS} characters, and this one \
                 has {chars}. Shorten it and try again."
            )),
        }
    }
}

/// Whether `ch` may never be in an agent name: control characters (C0, DEL
/// and C1, so tabs and line breaks), the line and paragraph separators, the
/// bidirectional controls, the zero-width space and the byte order mark.
fn never_in_a_name(ch: char) -> bool {
    ch.is_control()
        || matches!(ch, '\u{2028}' | '\u{2029}' | '\u{200B}' | '\u{FEFF}')
        || crate::bidi::is_bidi_control(ch)
}

/// `raw` without surrounding whitespace and with each inner run of whitespace
/// turned into one plain space. An empty result means the agent has no name.
pub fn normalize_agent_name(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Why `raw` cannot be an agent name, or `None` when it can.
///
/// Characters are checked before normalizing, so a trailing line break is
/// refused rather than trimmed; the length is counted after.
pub fn agent_name_refusal(raw: &str) -> Option<AgentNameRefusal> {
    if raw.chars().any(never_in_a_name) {
        return Some(AgentNameRefusal::Control);
    }
    let chars = normalize_agent_name(raw).chars().count();
    (chars > AGENT_NAME_MAX_CHARS).then_some(AgentNameRefusal::TooLong { chars })
}

/// The branch an agent called `name` gets when nobody types one, or `None`
/// when nothing in the name can be used in a branch name.
///
/// A name git already accepts as a branch is its own branch, unchanged.
/// Otherwise letters and digits of any script and `- _ . /` are kept, every
/// other run of characters becomes one `-`, each part between slashes is
/// repaired to one git accepts, and the result is cut to
/// [`DERIVED_BRANCH_MAX_CHARS`] at a dash where one is in reach.
pub fn derive_branch_name(name: &str) -> Option<String> {
    let name = normalize_agent_name(name);
    if crate::git::is_valid_agent_name(&name) {
        return Some(name);
    }
    let built = repair_parts(&separators_to_dashes(&name));
    let cut = repair_parts(&cut_at_dash(&built));
    crate::git::is_valid_agent_name(&cut).then_some(cut)
}

/// `text` keeping letters, digits, `_`, `.` and `/`, with each run of any
/// other characters and dashes turned into one `-`.
fn separators_to_dashes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_separator = false;
    for ch in text.chars() {
        if ch.is_alphanumeric() || matches!(ch, '_' | '.' | '/') {
            out.push(ch);
            in_separator = false;
        } else if !in_separator {
            out.push('-');
            in_separator = true;
        }
    }
    out
}

/// `text` with each part between slashes made one git accepts: no empty part,
/// no `..`, no leading or trailing `.` or `-`, and no part ending in `.lock`.
fn repair_parts(text: &str) -> String {
    text.split('/')
        .filter_map(|part| {
            let mut part = part.to_owned();
            while part.contains("..") {
                part = part.replace("..", ".");
            }
            let mut part = part.trim_matches(['.', '-']).to_owned();
            if let Some(stem) = part.strip_suffix(".lock") {
                part = format!("{stem}-lock");
            }
            (!part.is_empty()).then_some(part)
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// `text` cut to [`DERIVED_BRANCH_MAX_CHARS`] characters, before the last dash
/// that leaves no more than that, or at the limit when no dash does.
fn cut_at_dash(text: &str) -> String {
    if text.chars().count() <= DERIVED_BRANCH_MAX_CHARS {
        return text.to_owned();
    }
    // A dash right after the limit ends a whole run, so one character past it
    // is looked at too.
    let reach: Vec<char> = text.chars().take(DERIVED_BRANCH_MAX_CHARS + 1).collect();
    let end = reach
        .iter()
        .rposition(|&ch| ch == '-')
        .unwrap_or(DERIVED_BRANCH_MAX_CHARS);
    reach[..end].iter().collect()
}

/// The folder a new standalone agent called `name` gets inside the agents
/// folder, or the sentence that says no folder name can be made from it.
///
/// A name git accepts as a branch keeps the folder it always had, with `/` as
/// `-`; any other name goes through [`derive_branch_name`] first. The result
/// is one path component that never starts with a dot, cut to fit a file name.
///
/// # Errors
///
/// When nothing in the name can be used in a folder name.
pub fn standalone_folder_name(name: &str) -> Result<String, Prose> {
    let flat = derive_branch_name(name)
        .map(|branch| branch.replace('/', "-"))
        .ok_or_else(no_folder_name_refusal)?;
    let mut used = 0;
    let kept: String = flat
        .chars()
        .take_while(|ch| {
            used += if ch.is_ascii() { 1 } else { 4 };
            used <= FOLDER_NAME_MAX_UNITS
        })
        .collect();
    let kept = kept.trim_end_matches(['-', '.']);
    if kept.is_empty() || kept.starts_with('.') {
        return Err(no_folder_name_refusal());
    }
    Ok(kept.to_owned())
}

fn no_folder_name_refusal() -> Prose {
    Prose::new().text(
        "dux names the folder after the agent, and nothing in this name can be used in a \
         folder name. Use letters or digits.",
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Stdio;

    use serde::Deserialize;

    use super::*;

    #[derive(Deserialize)]
    struct Fixture {
        max_chars: usize,
        names: Vec<NameCase>,
        branches: Vec<BranchCase>,
        folders: Vec<FolderCase>,
    }

    #[derive(Deserialize)]
    struct NameCase {
        raw: String,
        normalized: Option<String>,
        refused: Option<String>,
        chars: Option<usize>,
    }

    #[derive(Deserialize)]
    struct BranchCase {
        name: String,
        branch: Option<String>,
    }

    #[derive(Deserialize)]
    struct FolderCase {
        name: String,
        folder: Option<String>,
    }

    #[derive(Deserialize)]
    struct BranchFixture {
        cases: Vec<BranchFixtureCase>,
    }

    #[derive(Deserialize)]
    struct BranchFixtureCase {
        name: String,
        valid: bool,
    }

    fn read<T: serde::de::DeserializeOwned>(file: &str) -> T {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(file);
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn fixture() -> Fixture {
        read("agent_name_rules_cross_language.json")
    }

    #[test]
    fn names_normalize_and_refuse_as_the_shared_fixture_says() {
        let fixture = fixture();
        assert_eq!(fixture.max_chars, AGENT_NAME_MAX_CHARS);
        for case in fixture.names {
            let expected = match (case.refused.as_deref(), case.chars) {
                (None, _) => None,
                (Some("control"), _) => Some(AgentNameRefusal::Control),
                (Some("too_long"), Some(chars)) => Some(AgentNameRefusal::TooLong { chars }),
                (other, chars) => panic!("unknown refusal {other:?} {chars:?}"),
            };
            assert_eq!(agent_name_refusal(&case.raw), expected, "{:?}", case.raw);
            if let Some(normalized) = case.normalized {
                assert_eq!(
                    normalize_agent_name(&case.raw),
                    normalized,
                    "{:?}",
                    case.raw
                );
            }
        }
    }

    #[test]
    fn a_too_long_name_is_told_its_length() {
        let refusal = agent_name_refusal(&"é".repeat(121)).unwrap();
        assert_eq!(
            refusal.prose().plain(),
            "An agent name can be at most 120 characters, and this one has 121. Shorten it \
             and try again."
        );
    }

    /// Every derived branch is also put to git itself, inside a repository as a
    /// branch create would be, and counts as accepted only when git prints it
    /// back unchanged.
    #[test]
    fn names_derive_the_shared_fixtures_branches_and_git_accepts_each() {
        let repo = tempfile::tempdir().unwrap();
        let init = crate::git::test_support::git_command()
            .args(["init", "--quiet"])
            .current_dir(repo.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(init.status.success());
        for case in fixture().branches {
            let derived = derive_branch_name(&case.name);
            assert_eq!(derived, case.branch, "{:?}", case.name);
            let Some(branch) = derived else { continue };
            assert!(!branch.starts_with('-'), "{branch:?}");
            let out = crate::git::test_support::git_command()
                .args(["check-ref-format", "--branch", &branch])
                .current_dir(repo.path())
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .unwrap();
            assert!(
                out.status.success() && out.stdout.strip_suffix(b"\n") == Some(branch.as_bytes()),
                "git refuses {branch:?}, derived from {:?}",
                case.name
            );
        }
    }

    #[test]
    fn every_name_git_accepts_as_a_branch_is_its_own_branch() {
        let fixture: BranchFixture = read("agent_name_cross_language.json");
        for case in fixture.cases.into_iter().filter(|case| case.valid) {
            assert_eq!(
                derive_branch_name(&case.name).as_deref(),
                Some(case.name.as_str())
            );
        }
    }

    #[test]
    fn new_standalone_folders_are_named_as_the_shared_fixture_says() {
        for case in fixture().folders {
            let folder = standalone_folder_name(&case.name).ok();
            assert_eq!(folder, case.folder, "{:?}", case.name);
        }
    }

    /// Whatever the name, the folder is one component inside the agents folder,
    /// is not hidden, and fits a file name on Linux and macOS.
    #[test]
    fn a_new_standalone_folder_never_leaves_the_agents_folder_or_hides() {
        let fixture = fixture();
        let names = fixture
            .names
            .iter()
            .map(|case| case.raw.as_str())
            .chain(fixture.branches.iter().map(|case| case.name.as_str()))
            .chain(fixture.folders.iter().map(|case| case.name.as_str()))
            .chain(["..", ".", "/", "./x", "x/..", "a/./b", "...", ".git", "~/x"]);
        for name in names {
            match standalone_folder_name(name) {
                Ok(folder) => {
                    let root = Path::new("/agents");
                    let path = root.join(&folder);
                    assert_eq!(path.parent(), Some(root), "{name:?} gives {folder:?}");
                    assert!(!folder.starts_with('.'), "{name:?} gives {folder:?}");
                    assert!(!folder.contains('/'), "{name:?} gives {folder:?}");
                    let decomposed_units: usize = folder
                        .chars()
                        .map(|ch| if ch.is_ascii() { 1 } else { 4 })
                        .sum();
                    assert!(folder.len() <= 255, "{name:?} gives {folder:?}");
                    assert!(decomposed_units <= 200, "{name:?} gives {folder:?}");
                }
                Err(prose) => assert_eq!(
                    prose.plain(),
                    "dux names the folder after the agent, and nothing in this name can be \
                     used in a folder name. Use letters or digits."
                ),
            }
        }
    }
}
