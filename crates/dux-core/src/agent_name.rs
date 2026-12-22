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

use unicode_segmentation::UnicodeSegmentation as _;

use crate::prose::Prose;

/// The most characters an agent name may have, counted after normalizing.
pub const AGENT_NAME_MAX_CHARS: usize = 120;

/// The most characters a branch rebuilt or cut from a name may have.
const DERIVED_BRANCH_MAX_CHARS: usize = 60;

/// The fewest characters a cut at a dash keeps; with less, the cut is at the
/// limit instead, so a long word after an early dash is not dropped whole.
const DERIVED_BRANCH_MIN_KEPT_CHARS: usize = DERIVED_BRANCH_MAX_CHARS / 2;

/// The most bytes a file name may have on Linux; macOS allows at least as many.
const FILE_NAME_MAX_BYTES: usize = 255;

/// The most bytes one part of a branch between slashes may have: git writes a
/// ref to a file named after its last part, and while it writes it the file
/// name has `.lock` after it.
const BRANCH_PART_MAX_BYTES: usize = FILE_NAME_MAX_BYTES - ".lock".len();

/// What a branch that would be `HEAD`, which git refuses as a branch name, gets
/// after it.
const AFTER_HEAD: &str = "-agent";

/// The waving black flag, which tag characters after it turn into the flag of
/// a subdivision such as Scotland.
const BLACK_FLAG: char = '\u{1F3F4}';

/// The tag character that ends a subdivision flag.
const CANCEL_TAG: char = '\u{E007F}';

/// Why a name was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentNameRefusal {
    /// It holds a character that breaks a line or reorders text.
    Control,
    /// It holds a character that shows nothing, so it could look blank or the
    /// same as another name.
    Invisible,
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
                "An agent name cannot hold line breaks, tabs or other control characters. \
                 Remove them and try again.",
            ),
            Self::Invisible => Prose::new().text(
                "An agent name cannot hold characters that do not show, such as a zero-width \
                 space. Type the name again without them.",
            ),
            Self::TooLong { chars } => Prose::new().text(format!(
                "An agent name can be at most {AGENT_NAME_MAX_CHARS} characters, and this one \
                 has {chars}. Shorten it and try again."
            )),
        }
    }
}

/// Whether `ch` may never be in an agent name: control characters (C0, DEL
/// and C1, so tabs and line breaks), the line and paragraph separators and the
/// bidirectional controls.
fn never_in_a_name(ch: char) -> bool {
    ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') || crate::bidi::is_bidi_control(ch)
}

/// Whether `ch` shows nothing on its own: the zero-width space, the byte order
/// mark, the word joiner and the invisible operators, the soft hyphen, the
/// combining grapheme joiner, the Hangul fillers and the tag characters.
fn shows_nothing(ch: char) -> bool {
    matches!(
        ch,
        '\u{200B}'
            | '\u{FEFF}'
            | '\u{2060}'..='\u{2064}'
            | '\u{00AD}'
            | '\u{034F}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{3164}'
            | '\u{FFA0}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

/// How many characters at the start of `after_flag` are the tags of a
/// subdivision flag: one or more tag letters, digits or signs, then the
/// cancel tag. Zero when they are not.
fn flag_tags_len(after_flag: &[char]) -> usize {
    let spec = after_flag
        .iter()
        .take_while(|&&ch| ('\u{E0020}'..='\u{E007E}').contains(&ch))
        .count();
    if spec > 0 && after_flag.get(spec) == Some(&CANCEL_TAG) {
        spec + 1
    } else {
        0
    }
}

/// `text` without the characters that show nothing, and whether it held any.
/// The tags of a subdivision flag are part of the flag, so they stay.
fn without_invisible(text: &str) -> (String, bool) {
    let chars: Vec<char> = text.chars().collect();
    let mut kept = String::with_capacity(text.len());
    let mut held_any = false;
    let mut at = 0;
    while let Some(&ch) = chars.get(at) {
        if ch == BLACK_FLAG {
            let end = at + 1 + flag_tags_len(&chars[at + 1..]);
            kept.extend(&chars[at..end]);
            at = end;
            continue;
        }
        if shows_nothing(ch) {
            held_any = true;
        } else {
            kept.push(ch);
        }
        at += 1;
    }
    (kept, held_any)
}

/// `raw` without the characters that show nothing, without surrounding
/// whitespace, and with each inner run of whitespace turned into one plain
/// space. An empty result means the agent has no name.
pub fn normalize_agent_name(raw: &str) -> String {
    without_invisible(raw)
        .0
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Why `raw` cannot be an agent name, or `None` when it can.
///
/// Control characters are checked before normalizing, so a trailing line
/// break is refused rather than trimmed. A name of nothing but whitespace and
/// characters that show nothing is no name, not a refused one. The length is
/// counted after normalizing.
pub fn agent_name_refusal(raw: &str) -> Option<AgentNameRefusal> {
    if raw.chars().any(never_in_a_name) {
        return Some(AgentNameRefusal::Control);
    }
    let (visible, held_invisible) = without_invisible(raw);
    let chars = visible
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .count();
    if chars == 0 {
        return None;
    }
    if held_invisible {
        return Some(AgentNameRefusal::Invisible);
    }
    (chars > AGENT_NAME_MAX_CHARS).then_some(AgentNameRefusal::TooLong { chars })
}

/// The branch an agent called `name` gets when nobody types one, or `None`
/// when the name is refused or nothing in it can be used in a branch name.
///
/// A name git accepts as a branch is its own branch, unchanged, while git can
/// write it: each part between slashes fits a file name with `.lock` after it.
/// Otherwise a name git accepts is cut, and any other name is rebuilt: letters
/// and digits of any script and `- _ . /` are kept, every other run of
/// characters becomes one `-`, and each part between slashes is repaired to
/// one git accepts. A rebuilt or cut branch has at most
/// [`DERIVED_BRANCH_MAX_CHARS`] characters, so at most 240 bytes. A branch that
/// would be `HEAD` gets [`AFTER_HEAD`] after it, so any name with a letter or a
/// digit in it has a branch.
pub fn derive_branch_name(name: &str) -> Option<String> {
    if agent_name_refusal(name).is_some() {
        return None;
    }
    let name = normalize_agent_name(name);
    let accepted = crate::git::is_valid_agent_name(&name);
    if accepted && fits_in_ref_files(&name) {
        return Some(name);
    }
    let built = if accepted {
        name
    } else {
        repair_parts(&separators_to_dashes(&name))
    };
    let mut cut = repair_parts(cut_to_length(&built));
    if cut == "HEAD" {
        cut.push_str(AFTER_HEAD);
    }
    crate::git::is_valid_agent_name(&cut).then_some(cut)
}

/// Whether git can write `branch` as a loose ref.
fn fits_in_ref_files(branch: &str) -> bool {
    branch
        .split('/')
        .all(|part| part.len() <= BRANCH_PART_MAX_BYTES)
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

/// `text` cut to [`DERIVED_BRANCH_MAX_CHARS`] characters at a whole grapheme:
/// before the last dash that leaves no more than that and at least
/// [`DERIVED_BRANCH_MIN_KEPT_CHARS`], else after the last grapheme that fits.
fn cut_to_length(text: &str) -> &str {
    if text.chars().count() <= DERIVED_BRANCH_MAX_CHARS {
        return text;
    }
    let mut chars_before = 0;
    let mut at_dash = None;
    let mut at_limit = 0;
    for (index, grapheme) in text.grapheme_indices(true) {
        // A dash right after the limit ends a whole run, so it is looked at too.
        if chars_before > DERIVED_BRANCH_MAX_CHARS {
            break;
        }
        if grapheme == "-" && chars_before >= DERIVED_BRANCH_MIN_KEPT_CHARS {
            at_dash = Some(index);
        }
        chars_before += grapheme.chars().count();
        if chars_before <= DERIVED_BRANCH_MAX_CHARS {
            at_limit = index + grapheme.len();
        }
    }
    &text[..at_dash.unwrap_or(at_limit)]
}

/// The folder a new standalone agent called `name` gets inside the agents
/// folder, or the sentence that says why no folder name can be made from it.
///
/// A name git accepts as a branch keeps the folder
/// [`crate::agent_folders::folder_name_for`] gives it, `/` as `-`; any other
/// name gets its [`derive_branch_name`] branch with `/` as `-`. A folder name
/// longer than a file name allows is cut as a derived branch is. Either way
/// the folder is one path component that never starts with a dot.
///
/// # Errors
///
/// When the name is refused, or nothing in it can be used in a folder name.
pub fn standalone_folder_name(name: &str) -> Result<String, Prose> {
    if let Some(refusal) = agent_name_refusal(name) {
        return Err(refusal.prose());
    }
    let name = normalize_agent_name(name);
    let folder = if crate::git::is_valid_agent_name(&name) {
        crate::agent_folders::folder_name_for(&name)
    } else {
        derive_branch_name(&name)
            .ok_or_else(no_folder_name_refusal)?
            .replace('/', "-")
    };
    if folder.len() <= FILE_NAME_MAX_BYTES {
        Ok(folder)
    } else {
        Ok(repair_parts(cut_to_length(&folder)))
    }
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
                (Some("invisible"), _) => Some(AgentNameRefusal::Invisible),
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

    fn git(repo: &Path, args: &[&str]) -> std::process::Output {
        crate::git::test_support::git_command()
            .args(args)
            .current_dir(repo)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    /// Every derived branch is also put to git itself: git must print it back
    /// unchanged as a branch name, and must create it as a branch in a real
    /// repository, which writes a ref file named after each part.
    #[test]
    fn names_derive_the_shared_fixtures_branches_and_git_creates_each() {
        let repo = tempfile::tempdir().unwrap();
        let repo = repo.path();
        assert!(git(repo, &["init", "--quiet"]).status.success());
        let commit = git(
            repo,
            &[
                "-c",
                "user.name=dux",
                "-c",
                "user.email=dux@example.invalid",
                "commit",
                "--allow-empty",
                "--quiet",
                "-m",
                "start",
            ],
        );
        assert!(commit.status.success());
        let head = git(repo, &["rev-parse", "--verify", "HEAD"]);
        let oid = String::from_utf8(head.stdout).unwrap();
        let oid = oid.trim();
        for case in fixture().branches {
            let derived = derive_branch_name(&case.name);
            assert_eq!(derived, case.branch, "{:?}", case.name);
            let Some(branch) = derived else { continue };
            let out = git(repo, &["check-ref-format", "--branch", &branch]);
            assert!(
                out.status.success() && out.stdout.strip_suffix(b"\n") == Some(branch.as_bytes()),
                "git refuses {branch:?}, derived from {:?}",
                case.name
            );
            let refname = format!("refs/heads/{branch}");
            let created = git(repo, &["update-ref", "--", &refname, oid]);
            assert!(
                created.status.success(),
                "git cannot create {branch:?}, derived from {:?}: {}",
                case.name,
                String::from_utf8_lossy(&created.stderr)
            );
            assert!(
                git(repo, &["update-ref", "-d", "--", &refname])
                    .status
                    .success()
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

    /// Whatever the name, the folder is one plain component inside the agents
    /// folder, is not hidden, and can be created.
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
        let root = tempfile::tempdir().unwrap();
        for name in names {
            let Ok(folder) = standalone_folder_name(name) else {
                continue;
            };
            let mut components = Path::new(&folder).components();
            assert!(
                matches!(
                    (components.next(), components.next()),
                    (Some(std::path::Component::Normal(_)), None)
                ),
                "{name:?} gives {folder:?}"
            );
            assert!(!folder.starts_with('.'), "{name:?} gives {folder:?}");
            let path = root.path().join(&folder);
            if !path.exists() {
                std::fs::create_dir(&path)
                    .unwrap_or_else(|err| panic!("{name:?} gives {folder:?}: {err}"));
            }
        }
    }
}
