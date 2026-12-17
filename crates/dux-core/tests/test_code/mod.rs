//! Tells test code from production code in the workspace's Rust source, for the
//! guard tests in this directory: files under a `tests/` directory, files declared
//! as `#[cfg(test)] mod name;`, and the lines of an item compiled only for tests or
//! for tests and the `test-support` feature.

use std::collections::HashSet;
use std::path::PathBuf;

use super::source_scan::code_part;

/// Files that are compiled only for tests: those under a `tests/` directory and
/// those a parent declares as `#[cfg(test)] mod name;`.
pub(crate) fn test_only_files(files: &[PathBuf]) -> HashSet<PathBuf> {
    let mut out: HashSet<PathBuf> = files
        .iter()
        .filter(|f| f.components().any(|c| c.as_os_str() == "tests"))
        .cloned()
        .collect();
    for file in files {
        let text = std::fs::read_to_string(file).expect("readable source");
        let lines: Vec<&str> = text.lines().collect();
        for (at, line) in lines.iter().enumerate() {
            let Some(name) = declared_module(code_part(line)) else {
                continue;
            };
            let above = &lines[at.saturating_sub(3)..at];
            if !above.iter().any(|l| code_part(l).contains("#[cfg(test)]")) {
                continue;
            }
            let dir = file.parent().expect("file has a directory");
            let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let base = if matches!(stem, "mod" | "lib" | "main") {
                dir.to_path_buf()
            } else {
                dir.join(stem)
            };
            out.insert(base.join(format!("{name}.rs")));
            out.insert(base.join(name).join("mod.rs"));
        }
    }
    out
}

/// The module name of a `mod name;` declaration.
fn declared_module(code: &str) -> Option<&str> {
    let rest = code.trim();
    let rest = rest
        .strip_prefix("pub(crate) ")
        .or_else(|| rest.strip_prefix("pub "))
        .unwrap_or(rest);
    let name = rest.strip_prefix("mod ")?.strip_suffix(';')?.trim();
    name.chars()
        .all(|c| c.is_alphanumeric() || c == '_')
        .then_some(name)
}

/// The attributes of an item compiled only for tests.
const TEST_ONLY: &[&str] = &[
    "#[cfg(test)]",
    "#[cfg(any(test, feature = \"test-support\"))]",
];

/// The 1-based line numbers of `text` that belong to an item compiled only for
/// tests: from the item's first line to where its braces close, or to its `;` when
/// it has none. A test-only attribute counts for the item under it alone.
pub(crate) fn test_item_lines(text: &str) -> HashSet<usize> {
    let mut inside = HashSet::new();
    let mut depth: i64 = 0;
    let mut attribute_seen = false;
    let mut attribute_open = 0;
    let mut item: Option<TestItem> = None;
    let braces = braces_per_line(text);
    for ((at, line), (opened, closed)) in text.lines().enumerate().zip(braces) {
        let code = code_part(line);
        if item.is_none() {
            if TEST_ONLY.iter().any(|attribute| code.contains(attribute)) {
                attribute_seen = true;
            }
            if declares_something(code, &mut attribute_open) {
                if attribute_seen {
                    item = Some(TestItem {
                        depth,
                        braced: false,
                    });
                }
                attribute_seen = false;
            }
        }
        if item.is_some() {
            inside.insert(at + 1);
        }
        depth += opened - closed;
        if let Some(test_item) = &mut item {
            test_item.braced |= opened > 0;
            let ended = if test_item.braced {
                depth <= test_item.depth
            } else {
                code.trim_end().ends_with(';')
            };
            if ended {
                item = None;
            }
        }
    }
    inside
}

/// An item compiled only for tests, being read.
struct TestItem {
    /// The brace depth its first line starts at.
    depth: i64,
    /// Whether a brace of its own has opened.
    braced: bool,
}

/// Whether `code` holds more than attributes: the start of the item an attribute
/// above it applies to. `open` counts the brackets of an attribute still open from
/// the lines before, and is left counting those this line leaves open.
fn declares_something(code: &str, open: &mut usize) -> bool {
    let mut rest = code.trim();
    loop {
        if *open > 0 {
            let mut closed_at = None;
            for (at, c) in rest.char_indices() {
                match c {
                    '[' => *open += 1,
                    ']' => {
                        *open -= 1;
                        if *open == 0 {
                            closed_at = Some(at);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let Some(at) = closed_at else {
                return false;
            };
            rest = rest[at + 1..].trim_start();
        } else if let Some(attribute) = rest.strip_prefix("#[") {
            *open = 1;
            rest = attribute;
        } else {
            return !rest.is_empty();
        }
    }
}

/// How many braces each line of `text` opens and closes in code, leaving out those
/// in comments, strings and character literals.
fn braces_per_line(text: &str) -> Vec<(i64, i64)> {
    let mut lines = vec![(0, 0)];
    let mut chars = text.chars().peekable();
    let mut state = Lexed::Code;
    while let Some(c) = chars.next() {
        if c == '\n' {
            lines.push((0, 0));
            if state == Lexed::LineComment {
                state = Lexed::Code;
            }
            continue;
        }
        let line = lines.last_mut().expect("a line");
        state = match state {
            Lexed::Code => match c {
                '{' => {
                    line.0 += 1;
                    Lexed::Code
                }
                '}' => {
                    line.1 += 1;
                    Lexed::Code
                }
                '"' => Lexed::Text,
                '\'' => {
                    skip_character_literal(&mut chars);
                    Lexed::Code
                }
                '/' if chars.next_if_eq(&'/').is_some() => Lexed::LineComment,
                '/' if chars.next_if_eq(&'*').is_some() => Lexed::BlockComment(1),
                c if c.is_alphanumeric() || c == '_' => {
                    let mut word = String::from(c);
                    while let Some(c) = chars.next_if(|c| c.is_alphanumeric() || *c == '_') {
                        word.push(c);
                    }
                    let raw = matches!(word.as_str(), "r" | "br" | "cr");
                    let mut hashes = 0;
                    while raw && chars.next_if_eq(&'#').is_some() {
                        hashes += 1;
                    }
                    if raw && chars.next_if_eq(&'"').is_some() {
                        Lexed::RawText(hashes)
                    } else {
                        Lexed::Code
                    }
                }
                _ => Lexed::Code,
            },
            Lexed::Text => match c {
                '\\' => {
                    chars.next_if(|c| *c != '\n');
                    Lexed::Text
                }
                '"' => Lexed::Code,
                _ => Lexed::Text,
            },
            Lexed::RawText(hashes) => {
                if c == '"' && (0..hashes).all(|_| chars.next_if_eq(&'#').is_some()) {
                    Lexed::Code
                } else {
                    Lexed::RawText(hashes)
                }
            }
            Lexed::LineComment => Lexed::LineComment,
            Lexed::BlockComment(depth) => match c {
                '*' if chars.next_if_eq(&'/').is_some() => {
                    if depth == 1 {
                        Lexed::Code
                    } else {
                        Lexed::BlockComment(depth - 1)
                    }
                }
                '/' if chars.next_if_eq(&'*').is_some() => Lexed::BlockComment(depth + 1),
                _ => Lexed::BlockComment(depth),
            },
        };
    }
    lines
}

/// Where the reader of [`braces_per_line`] is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lexed {
    Code,
    Text,
    /// A raw string closed by a quote and this many `#`.
    RawText(usize),
    LineComment,
    /// A block comment nested this deep.
    BlockComment(usize),
}

/// Skip the rest of a character literal after its opening quote; a lifetime or a
/// label is left as it is.
fn skip_character_literal(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    let mut ahead = chars.clone();
    match ahead.next() {
        Some('\\') => {
            while let Some(c) = chars.next() {
                if c == '\'' || c == '\n' {
                    break;
                }
                if c == '\\' {
                    chars.next();
                }
            }
        }
        Some(_) if ahead.next() == Some('\'') => {
            chars.next();
            chars.next();
        }
        _ => {}
    }
}
