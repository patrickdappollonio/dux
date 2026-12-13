//! A status sentence never wraps a name in quotation marks it wrote by hand.
//!
//! A name inside a sentence (a branch, a path, a file, a command, an agent, a
//! project, a provider) is a chip on both surfaces. The sentence is built from
//! parts, with `status_text!` (`q(..)` or `n(..)`), `Prose` or a type that holds
//! one, so the chip is drawn from the part and the plain spelling adds the
//! quotation marks itself. A `format!` or `bail!` text with `"{name}"` or
//! `'{name}'` in it shows those marks verbatim around plain words on both.
//!
//! This reads the production source of the three crates that build statuses
//! (dux-core, dux-web, dux-tui) and fails on every string literal that holds a
//! placeholder between a pair of `\"` or directly inside `'..'`, unless it is
//! accounted for. A literal is accounted for when:
//!
//! - its statement only logs, prints to the terminal dux was started from,
//!   panics or documents (`logger::`, `println!`, `eprintln!`, `panic!`,
//!   `assert`, `.expect(`, `unreachable!`, `#[doc`): none of those is a status;
//! - a `// quote-ok: <reason>` comment sits in its statement or on the lines
//!   just above it, saying why the quoted text is not a name of a kind the rule
//!   lists, or where the text goes instead;
//! - its whole file is in [`ALLOWED_FILES`], with the reason.
//!
//! What it cannot see: a name quoted by text dux did not write (a provider's
//! output, a `git` or `gh` error); quotation marks assembled at runtime or
//! split across two literals; and a marked or allowlisted literal that later
//! starts reaching a status. It reads text and does not follow values, so the
//! marker's reason is what review checks.

use std::path::{Path, PathBuf};

/// Whole files whose literals are still to be rebuilt, each with the reason.
const ALLOWED_FILES: &[(&str, &str)] = &[
    (
        "dux-tui/src/app/pull_requests.rs",
        "terminal UI statuses still written with quotation marks, rebuilt in the second part",
    ),
    (
        "dux-tui/src/app/project_actions.rs",
        "terminal UI statuses still written with quotation marks, rebuilt in the second part",
    ),
    (
        "dux-tui/src/app/sessions.rs",
        "terminal UI statuses still written with quotation marks, rebuilt in the second part",
    ),
    (
        "dux-tui/src/app/workers.rs",
        "terminal UI statuses still written with quotation marks, rebuilt in the second part",
    ),
    (
        "dux-tui/src/app/worktree_manager.rs",
        "terminal UI statuses still written with quotation marks, rebuilt in the second part",
    ),
    (
        "dux-tui/src/app/standalone_chooser.rs",
        "terminal UI statuses still written with quotation marks, rebuilt in the second part",
    ),
    (
        "dux-tui/src/app/project_browser.rs",
        "terminal UI statuses still written with quotation marks, rebuilt in the second part",
    ),
    (
        "dux-tui/src/app/render.rs",
        "terminal UI statuses still written with quotation marks, rebuilt in the second part",
    ),
    (
        "dux-tui/src/config_cli.rs",
        "command-line output still written with quotation marks, rebuilt in the second part",
    ),
    (
        "dux-core/src/start_check_fixtures.rs",
        "TOML test fixtures: the quoted placeholders are test inputs",
    ),
    (
        "dux-core/src/reaped_leader_group_tests.rs",
        "a test module declared under a compound cfg, which the scan does not read as test-only",
    ),
    (
        "dux-tui/src/config.rs",
        "writes config.toml text, whose quoted values are TOML and not sentences",
    ),
    (
        "dux-tui/src/app/background_server.rs",
        "its one quoted placeholder is a setting value, not a listed kind of name",
    ),
    (
        "dux-tui/src/app/scrollback.rs",
        "its quoted placeholders are key labels, and a key is not a listed kind of name",
    ),
    (
        "dux-tui/src/app/center.rs",
        "its quoted placeholders are key labels, and a key is not a listed kind of name",
    ),
    (
        "dux-tui/src/app/sidebar.rs",
        "its quoted placeholders are key labels, and a key is not a listed kind of name",
    ),
    (
        "dux-tui/src/theme.rs",
        "its quoted placeholders are theme names, which are not a listed kind of name",
    ),
];

/// Calls whose message is never a status, and the doc attribute.
const NOT_A_STATUS: &[&str] = &[
    "#[doc",
    "logger::",
    "println!",
    "eprintln!",
    "panic!",
    "assert",
    ".expect(",
    "unreachable!",
];

const MARKER: &str = "quote-ok:";

/// How a literal writes a double quote inside its text.
#[derive(Clone, Copy)]
enum Escaping {
    /// A plain string: `\"`.
    Plain,
    /// A raw string: `"`.
    Raw,
}

/// Whether a literal's text wraps a placeholder in quotation marks: a
/// placeholder between a pair of double quotes (`\"` in a plain string, `"` in a
/// raw one, paired in reading order), or directly inside single quotes.
fn hand_quoted(body: &str, kind: Escaping) -> bool {
    let bytes = body.as_bytes();
    let mut placeholders = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match (bytes[i], bytes.get(i + 1)) {
            (b'{', Some(b'{')) | (b'}', Some(b'}')) => i += 2,
            (b'{', _) => {
                let close = body[i..].find('}').map_or(bytes.len(), |n| i + n);
                placeholders.push((i, close));
                i = close + 1;
            }
            _ => i += 1,
        }
    }
    let marks: Vec<usize> = (0..bytes.len())
        .filter(|&at| {
            if matches!(kind, Escaping::Raw) {
                bytes[at] == b'"'
            } else {
                bytes[at] == b'"' && at > 0 && bytes[at - 1] == b'\\'
            }
        })
        .collect();
    let between = marks.as_chunks::<2>().0.iter().any(|pair| {
        placeholders
            .iter()
            .any(|&(open, _)| pair[0] < open && open < pair[1])
    });
    let single = placeholders.iter().any(|&(open, close)| {
        open > 0
            && bytes[open - 1] == b'\''
            && bytes.get(close + 1) == Some(&b'\'')
            && !(open > 1 && bytes[open - 2].is_ascii_alphanumeric())
    });
    between || single
}

/// One string literal: where it starts and ends (byte offsets, quotes
/// included) and whether its text wraps a placeholder in quotation marks.
struct Literal {
    start: usize,
    end: usize,
    quoted: bool,
}

/// The source with every comment and literal blanked to spaces (newlines
/// kept, same byte length), and the string literals found on the way.
fn lex(source: &str) -> (Vec<u8>, Vec<Literal>) {
    let bytes = source.as_bytes();
    let mut code = bytes.to_vec();
    let mut literals = Vec::new();
    let blank = |code: &mut Vec<u8>, from: usize, to: usize| {
        for byte in &mut code[from..to] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0;
    while i < bytes.len() {
        let next = bytes.get(i + 1).copied();
        match bytes[i] {
            b'/' if next == Some(b'/') => {
                let end = source[i..].find('\n').map_or(bytes.len(), |n| i + n);
                blank(&mut code, i, end);
                i = end;
            }
            b'/' if next == Some(b'*') => {
                let mut depth = 0usize;
                let mut j = i;
                while j < bytes.len() {
                    if bytes[j..].starts_with(b"/*") {
                        depth += 1;
                        j += 2;
                    } else if bytes[j..].starts_with(b"*/") {
                        depth -= 1;
                        j += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        j += 1;
                    }
                }
                blank(&mut code, i, j);
                i = j;
            }
            b'r' | b'b' if i == 0 || !ident(bytes[i - 1]) => {
                // b"..", r"..", r#".."#, br#".."#
                let mut j = i + 1;
                if bytes[i] == b'b' && bytes.get(j) == Some(&b'r') {
                    j += 1;
                }
                let raw = bytes[i] == b'r' || j == i + 2;
                let hashes = bytes[j..].iter().take_while(|&&b| b == b'#').count();
                if bytes.get(j + hashes) == Some(&b'"') && (raw || hashes == 0) {
                    let body = j + hashes + 1;
                    let end = if raw {
                        let close: Vec<u8> = std::iter::once(b'"')
                            .chain(std::iter::repeat_n(b'#', hashes))
                            .collect();
                        find(bytes, body, &close).map_or(bytes.len(), |n| n + close.len())
                    } else {
                        string_end(bytes, body)
                    };
                    literals.push(Literal {
                        start: i,
                        end,
                        quoted: hand_quoted(
                            &source[body..end],
                            if raw { Escaping::Raw } else { Escaping::Plain },
                        ),
                    });
                    blank(&mut code, i, end);
                    i = end;
                } else {
                    i += 1;
                }
            }
            b'"' => {
                let end = string_end(bytes, i + 1);
                literals.push(Literal {
                    start: i,
                    end,
                    quoted: hand_quoted(&source[i + 1..end], Escaping::Plain),
                });
                blank(&mut code, i, end);
                i = end;
            }
            b'\'' => {
                // A char literal ('x', '\n', '\u{..}', a multi-byte char) or a
                // lifetime ('a), which has no closing quote.
                let end = if next == Some(b'\\') {
                    source[i + 2..]
                        .find('\'')
                        .map_or(bytes.len(), |n| i + 2 + n + 1)
                } else {
                    let width = source[i + 1..].chars().next().map_or(1, char::len_utf8);
                    if bytes.get(i + 1 + width) == Some(&b'\'') {
                        i + 2 + width
                    } else {
                        i + 1
                    }
                };
                blank(&mut code, i, end);
                i = end.max(i + 1);
            }
            _ => i += 1,
        }
    }
    (code, literals)
}

/// Where a plain (escaping) string whose body starts at `from` ends, past its
/// closing quote.
fn string_end(bytes: &[u8], from: usize) -> usize {
    let mut j = from;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => j += 2,
            b'"' => return j + 1,
            _ => j += 1,
        }
    }
    bytes.len()
}

fn find(haystack: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|n| from + n)
}

/// The byte ranges of every item marked `#[cfg(test)]` (an inline test
/// module, a test-only helper): from the attribute to the end of the item, a
/// `;` or the brace that closes its body.
fn test_items(code: &[u8]) -> Vec<(usize, usize)> {
    let attribute = b"#[cfg(test)]";
    let mut items = Vec::new();
    let mut from = 0;
    while let Some(at) = find(code, from, attribute) {
        let mut depth = 0usize;
        let mut end = code.len();
        for (n, &b) in code.iter().enumerate().skip(at + attribute.len()) {
            match b {
                b'{' => depth += 1,
                b'}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        end = n + 1;
                        break;
                    }
                }
                b';' if depth == 0 => {
                    end = n + 1;
                    break;
                }
                _ => {}
            }
        }
        items.push((at, end));
        from = end;
    }
    items
}

/// The 1-based lines of every literal wrapping a placeholder in quotation
/// marks that is not accounted for.
fn unaccounted(source: &str) -> Vec<usize> {
    let (code, literals) = lex(source);
    let tests = test_items(&code);
    let line_of = |at: usize| source[..at].matches('\n').count() + 1;
    let mut found = Vec::new();
    for literal in literals.iter().filter(|literal| literal.quoted) {
        if tests
            .iter()
            .any(|&(from, to)| (from..to).contains(&literal.start))
        {
            continue;
        }
        // The statement runs back to the nearest `;`, `{` or `}` in code; the
        // comments between that and the statement belong to it.
        let start = code[..literal.start]
            .iter()
            .rposition(|&b| matches!(b, b';' | b'{' | b'}'))
            .map_or(0, |n| n + 1);
        let statement_code = String::from_utf8_lossy(&code[start..literal.end]);
        if NOT_A_STATUS
            .iter()
            .any(|call| statement_code.contains(call))
        {
            continue;
        }
        // The rest of the statement, to its end, for a marker written after
        // the literal (inside a `match` arm, say).
        let rest_end = code[literal.end..]
            .iter()
            .position(|&b| matches!(b, b';' | b'{' | b'}'))
            .map_or(source.len(), |n| literal.end + n);
        if source[start..rest_end].contains(MARKER) {
            continue;
        }
        found.push(line_of(literal.start));
    }
    found
}

/// The files of `src` that only a `#[cfg(test)] mod name;` declares, and
/// everything below them: test code, which builds no status anyone sees.
fn test_only_files(files: &[PathBuf]) -> Vec<PathBuf> {
    let mut test_only = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(file).expect("read source");
        let lines: Vec<&str> = source.lines().collect();
        let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let parent = file.parent().expect("a source file sits in a directory");
        let dir = if matches!(stem, "mod" | "lib" | "main") {
            parent.to_path_buf()
        } else {
            file.with_extension("")
        };
        for (n, line) in lines.iter().enumerate() {
            if line.trim() != "#[cfg(test)]" {
                continue;
            }
            let mut path_attr = None;
            for next in lines.iter().skip(n + 1).take(4) {
                let next = next.trim();
                if let Some(rest) = next.strip_prefix("#[path = \"") {
                    path_attr = rest.strip_suffix("\"]").map(str::to_string);
                    continue;
                }
                if next.starts_with("#[") {
                    continue;
                }
                let declared = next
                    .trim_start_matches("pub(crate) ")
                    .trim_start_matches("pub ")
                    .strip_prefix("mod ")
                    .and_then(|rest| rest.strip_suffix(';'));
                if let Some(name) = declared {
                    if let Some(path) = &path_attr {
                        test_only.push(parent.join(path));
                    } else {
                        test_only.push(dir.join(format!("{name}.rs")));
                        test_only.push(dir.join(name));
                    }
                }
                break;
            }
        }
    }
    test_only
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn no_status_sentence_wraps_a_name_in_quotation_marks_it_wrote_by_hand() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut offenders = Vec::new();
    let mut allowed_seen = Vec::new();
    for krate in ["dux-core", "dux-web", "dux-tui"] {
        let src = crates.join(krate).join("src");
        let mut files = Vec::new();
        rust_files(&src, &mut files);
        let test_only = test_only_files(&files);
        for file in &files {
            if test_only
                .iter()
                .any(|skip| file == skip || file.starts_with(skip))
            {
                continue;
            }
            let name = file
                .strip_prefix(crates)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let under_allowed = ALLOWED_FILES.iter().find(|(allowed, _)| {
                name == *allowed || name.starts_with(&allowed.replace(".rs", "/"))
            });
            if let Some((allowed, _)) = under_allowed {
                allowed_seen.push(*allowed);
                continue;
            }
            let source = std::fs::read_to_string(file).expect("read source");
            for line in unaccounted(&source) {
                offenders.push(format!("{name}:{line}"));
            }
        }
    }
    for (allowed, _) in ALLOWED_FILES {
        assert!(
            allowed_seen.contains(allowed),
            "{allowed} is allowlisted but no longer exists; drop it from ALLOWED_FILES"
        );
    }
    assert!(
        offenders.is_empty(),
        "these literals wrap a placeholder in quotation marks written by hand: a name in a \
         sentence is a chip, so build the sentence with status_text! and pass the name as \
         q(..), or with Prose and its quoted(..), and let the plain spelling add the marks; \
         or, when the quoted text is not a name of a kind the rule lists or never reaches a \
         status, say so with `// quote-ok: <reason>`:\n{}",
        offenders.join("\n")
    );
}

/// The scanner on the shapes it must tell apart.
#[test]
fn the_scan_finds_hand_quoted_placeholders_in_literals_and_nowhere_else() {
    let cases: &[(&str, &[usize])] = &[
        (
            "let s = format!(\"Project \\\"{name}\\\" is gone\");\n",
            &[1],
        ),
        ("let s = format!(\"run \\\"dux x {}\\\" now\", n);\n", &[1]),
        ("let s = format!(\"'{branch}' is not valid\");\n", &[1]),
        ("let s = r#\"The \"{}\" name\"#;\n", &[1]),
        ("let s = \"a placeholder {name} and \\\"words\\\"\";\n", &[]),
        ("let s = \"{x}'s folder isn't {y}\";\n", &[]),
        ("let s = \"json {{\\\"a\\\":1}} {x}\";\n", &[]),
        (
            "let s = \"Project \\\"a\\\" and {x} and \\\"b\\\"\";\n",
            &[],
        ),
        ("// a \"{name}\" comment\nlet s = \"plain\";\n", &[]),
        ("logger::warn(&format!(\"\\\"{x}\\\"\"));\n", &[]),
        (
            "let a = 1;\n// quote-ok: a macro name.\nlet s = format!(\"\\\"{x}\\\"\");\n",
            &[],
        ),
        (
            "// quote-ok: only the first.\nlet a = format!(\"\\\"{x}\\\"\");\nlet b = format!(\"\\\"{y}\\\"\");\n",
            &[3],
        ),
        (
            "fn f() {}\n#[cfg(test)]\nmod tests {\n    const S: &str = \"\\\"{x}\\\"\";\n}\n",
            &[],
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(unaccounted(source), *expected, "{source}");
    }
}
