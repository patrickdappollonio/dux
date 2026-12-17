//! Tells test code from production code in the workspace's Rust source, for the
//! guard tests in this directory: files under a `tests/` directory, files declared
//! as `#[cfg(test)] mod name;`, and the lines of an item compiled only for tests or
//! for tests and the `test-support` feature.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::source_scan::{Hit, Source, code_part};

/// Files, relative to `crates/`, that are compiled only for tests: those under a
/// `tests/` directory and those a parent declares as `#[cfg(test)] mod name;`.
pub(crate) fn test_only_files(sources: &[Source]) -> HashSet<PathBuf> {
    let mut out: HashSet<PathBuf> = sources
        .iter()
        .map(|source| PathBuf::from(&source.file))
        .filter(|f| f.components().any(|c| c.as_os_str() == "tests"))
        .collect();
    for source in sources {
        let file = Path::new(&source.file);
        let lines: Vec<&str> = source.text.lines().collect();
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
/// tests: from the item's first line to where it ends. A test-only attribute counts
/// for the one item under it, and that item is a declaration, a statement, a block, a
/// field, a variant, a parameter, a list element or a match arm; where it ends is
/// [`item_end`].
pub(crate) fn test_item_lines(text: &str) -> HashSet<usize> {
    let tokens = tokens(text);
    let mut inside = HashSet::new();
    let mut at = 0;
    while at < tokens.len() {
        if !starts_attribute(&tokens, at) {
            at += 1;
            continue;
        }
        let mut test_only = false;
        let mut next = at;
        while starts_attribute(&tokens, next) {
            let Some(close) = closing(&tokens, next + 1) else {
                break;
            };
            test_only |= is_test_attribute(&tokens[next..=close]);
            next = close + 1;
        }
        if test_only && let Some(last) = item_end(&tokens, next) {
            inside.extend(tokens[next].line..=tokens[last].end_line);
            at = last + 1;
        } else {
            at = next.max(at + 1);
        }
    }
    inside
}

/// Where the item that starts at token `from` ends: its last token, or `None` when
/// the item is empty. A declaration ends at its `;` or the brace that closes it, a
/// block at the brace that closes it unless an `else` follows, a `let`, `const` or
/// `static` at its `;`, and anything else, a field or an argument or a match arm, at
/// its `,` or `;`, at the brace that closes an arm written `=> {`, or before the
/// bracket that closes what holds it.
fn item_end(tokens: &[Token], from: usize) -> Option<usize> {
    let shape = shape_of(tokens, from);
    let mut depth = 0_usize;
    let mut arm_block = false;
    for (at, token) in tokens.iter().enumerate().skip(from) {
        let Kind::Punct(c) = token.kind else {
            continue;
        };
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                if depth == 0 {
                    return at.checked_sub(1).filter(|last| *last >= from);
                }
                depth -= 1;
                let ends = depth == 0
                    && c == '}'
                    && match shape {
                        Shape::Declaration => true,
                        Shape::Block => !is_word(tokens, at + 1, "else"),
                        Shape::Element => arm_block,
                        Shape::Statement => false,
                    };
                if ends {
                    return Some(at);
                }
            }
            ';' if depth == 0 => return Some(at),
            ',' if depth == 0 && shape == Shape::Element => return Some(at),
            '=' if depth == 0
                && shape == Shape::Element
                && is_punct(tokens, at + 1, '>')
                && is_punct(tokens, at + 2, '{') =>
            {
                arm_block = true;
            }
            _ => {}
        }
    }
    tokens.len().checked_sub(1)
}

/// What an item is, which decides where it ends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// `fn`, `mod`, `struct`, `enum`, `impl`, `trait`, `use`, `type`, `union`,
    /// `extern` or `macro_rules`.
    Declaration,
    /// A `{` block, or `if`, `match`, `for`, `while`, `loop`, `unsafe` or `async`
    /// over one.
    Block,
    /// `let`, `const` or `static`, which end at the `;` after their value.
    Statement,
    /// Anything else: a field, a variant, a parameter, a list element, a match arm,
    /// an expression statement.
    Element,
}

fn shape_of(tokens: &[Token], from: usize) -> Shape {
    let mut at = from;
    if is_word(tokens, at, "pub") {
        at += 1;
        if is_punct(tokens, at, '(') {
            at = closing(tokens, at).map_or(at, |close| close + 1);
        }
    }
    loop {
        if ["unsafe", "async", "default"]
            .iter()
            .any(|word| is_word(tokens, at, word))
        {
            if is_punct(tokens, at + 1, '{') || is_word(tokens, at + 1, "move") {
                return Shape::Block;
            }
            at += 1;
        } else if is_word(tokens, at, "const") {
            if ["fn", "unsafe", "async", "extern"]
                .iter()
                .any(|word| is_word(tokens, at + 1, word))
            {
                at += 1;
            } else {
                return if is_punct(tokens, at + 1, '{') {
                    Shape::Block
                } else {
                    Shape::Statement
                };
            }
        } else {
            break;
        }
    }
    match tokens.get(at).map(|token| &token.kind) {
        Some(Kind::Punct('{')) => Shape::Block,
        Some(Kind::Word(word)) => match word.as_str() {
            "fn" | "mod" | "struct" | "enum" | "impl" | "trait" | "use" | "type" | "union"
            | "extern" | "macro_rules" => Shape::Declaration,
            "let" | "static" => Shape::Statement,
            "if" | "match" | "for" | "while" | "loop" => Shape::Block,
            _ if is_braced_macro_call(tokens, at) => Shape::Block,
            _ => Shape::Element,
        },
        _ => Shape::Element,
    }
}

/// Whether a macro called by a name or a path, over braces, starts at token `at`.
fn is_braced_macro_call(tokens: &[Token], mut at: usize) -> bool {
    while is_punct(tokens, at + 1, ':') && is_punct(tokens, at + 2, ':') {
        at += 3;
    }
    is_punct(tokens, at + 1, '!') && is_punct(tokens, at + 2, '{')
}

fn is_punct(tokens: &[Token], at: usize, c: char) -> bool {
    tokens
        .get(at)
        .is_some_and(|token| token.kind == Kind::Punct(c))
}

fn is_word(tokens: &[Token], at: usize, word: &str) -> bool {
    tokens
        .get(at)
        .is_some_and(|token| matches!(&token.kind, Kind::Word(w) if w == word))
}

/// Whether an attribute starts at token `at`.
fn starts_attribute(tokens: &[Token], at: usize) -> bool {
    is_punct(tokens, at, '#') && is_punct(tokens, at + 1, '[')
}

/// The token that closes the bracket opened at token `open`.
fn closing(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0_usize;
    for (at, token) in tokens.iter().enumerate().skip(open) {
        match token.kind {
            Kind::Punct('(' | '[' | '{') => depth += 1,
            Kind::Punct(')' | ']' | '}') => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
    }
    None
}

/// Whether an attribute, as its tokens, is one of [`TEST_ONLY`].
fn is_test_attribute(attribute: &[Token]) -> bool {
    let written: String = attribute.iter().map(Token::written).collect();
    TEST_ONLY.iter().any(|only| {
        let only: String = only.split_whitespace().collect();
        written == only
    })
}

/// The lines of each file that belong to a test-only item, found once for a file
/// when a hit in it first asks.
#[derive(Default)]
pub(crate) struct TestItems(HashMap<String, HashSet<usize>>);

impl TestItems {
    /// Whether `hit` is on a line of a test-only item.
    pub(crate) fn hold(&mut self, hit: &Hit<'_>) -> bool {
        self.0
            .entry(hit.file().to_string())
            .or_insert_with(|| test_item_lines(&hit.source.text))
            .contains(&hit.line)
    }
}

/// A word, a punctuation character or a literal of the source, with the lines it
/// spans; comments and whitespace are left out.
struct Token {
    line: usize,
    end_line: usize,
    kind: Kind,
}

#[derive(PartialEq, Eq)]
enum Kind {
    Word(String),
    Punct(char),
    /// A string or a character literal, as written.
    Literal(String),
}

impl Token {
    fn written(&self) -> String {
        match &self.kind {
            Kind::Word(text) | Kind::Literal(text) => text.clone(),
            Kind::Punct(c) => c.to_string(),
        }
    }
}

/// The tokens of `text`, leaving out comments, whitespace and the quote of a
/// lifetime or a label.
fn tokens(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut line = 1;
    let mut at = 0;
    while at < chars.len() {
        let start = at;
        let first_line = line;
        let kind = match chars[at] {
            '\n' => {
                line += 1;
                at += 1;
                continue;
            }
            c if c.is_whitespace() => {
                at += 1;
                continue;
            }
            '/' if chars.get(at + 1) == Some(&'/') => {
                while chars.get(at).is_some_and(|c| *c != '\n') {
                    at += 1;
                }
                continue;
            }
            '/' if chars.get(at + 1) == Some(&'*') => {
                at = after_block_comment(&chars, at, &mut line);
                continue;
            }
            '"' => {
                at = after_text(&chars, at + 1, &mut line);
                Kind::Literal(chars[start..at].iter().collect())
            }
            '\'' => {
                let Some(end) = after_character_literal(&chars, at) else {
                    at += 1;
                    continue;
                };
                at = end;
                Kind::Literal(chars[start..at].iter().collect())
            }
            c if c.is_alphanumeric() || c == '_' => {
                while chars
                    .get(at)
                    .is_some_and(|c| c.is_alphanumeric() || *c == '_')
                {
                    at += 1;
                }
                let word: String = chars[start..at].iter().collect();
                let mut quote = at;
                while chars.get(quote) == Some(&'#') {
                    quote += 1;
                }
                if matches!(word.as_str(), "r" | "br" | "cr") && chars.get(quote) == Some(&'"') {
                    at = after_raw_text(&chars, quote + 1, quote - at, &mut line);
                    Kind::Literal(chars[start..at].iter().collect())
                } else {
                    Kind::Word(word)
                }
            }
            c => {
                at += 1;
                Kind::Punct(c)
            }
        };
        out.push(Token {
            line: first_line,
            end_line: line,
            kind,
        });
    }
    out
}

/// Where the block comment that starts at `at` ends, counting the lines it spans.
fn after_block_comment(chars: &[char], mut at: usize, line: &mut usize) -> usize {
    let mut depth = 0_usize;
    while at < chars.len() {
        match (chars[at], chars.get(at + 1)) {
            ('/', Some('*')) => {
                depth += 1;
                at += 2;
            }
            ('*', Some('/')) => {
                depth -= 1;
                at += 2;
                if depth == 0 {
                    break;
                }
            }
            (c, _) => {
                *line += usize::from(c == '\n');
                at += 1;
            }
        }
    }
    at
}

/// Where the string whose opening quote is before `at` ends, counting the lines it
/// spans.
fn after_text(chars: &[char], mut at: usize, line: &mut usize) -> usize {
    while let Some(&c) = chars.get(at) {
        at += 1;
        match c {
            '"' => break,
            '\\' if chars.get(at).is_some_and(|next| *next != '\n') => at += 1,
            '\n' => *line += 1,
            _ => {}
        }
    }
    at
}

/// Where the raw string, closed by a quote and `hashes` `#`, whose opening quote is
/// before `at` ends, counting the lines it spans.
fn after_raw_text(chars: &[char], mut at: usize, hashes: usize, line: &mut usize) -> usize {
    while let Some(&c) = chars.get(at) {
        at += 1;
        match c {
            '"' if chars.len() - at >= hashes
                && chars[at..at + hashes].iter().all(|c| *c == '#') =>
            {
                return at + hashes;
            }
            '\n' => *line += 1,
            _ => {}
        }
    }
    at
}

/// Where the character literal whose quote is at `at` ends, or `None` when the
/// quote starts a lifetime or a label.
fn after_character_literal(chars: &[char], at: usize) -> Option<usize> {
    match chars.get(at + 1)? {
        '\\' => {
            let mut end = at + 1;
            while let Some(&c) = chars.get(end) {
                end += 1;
                match c {
                    '\'' | '\n' => break,
                    '\\' => end += 1,
                    _ => {}
                }
            }
            Some(end)
        }
        _ if chars.get(at + 2) == Some(&'\'') => Some(at + 3),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::source_scan::sources;
    use super::*;

    /// The 1-based line numbers of `text` that continue a string or character literal
    /// begun on an earlier line, whose indentation is the text's own.
    fn text_continuation_lines(text: &str) -> HashSet<usize> {
        tokens(text)
            .iter()
            .filter(|token| matches!(token.kind, Kind::Literal(_)))
            .flat_map(|token| token.line + 1..=token.end_line)
            .collect()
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

    /// The lines a test-only attribute covers in `text`, where the attribute stands over
    /// the one thing under it.
    fn covered(text: &str) -> Vec<usize> {
        let mut lines: Vec<usize> = test_item_lines(text).into_iter().collect();
        lines.sort_unstable();
        lines
    }

    #[test]
    fn an_attribute_covers_the_one_thing_under_it() {
        let cases: &[(&str, &str, &[usize])] = &[
            (
                "a field",
                "struct S {\n    #[cfg(test)]\n    a: Vec<u8>,\n    b: u8,\n}\n",
                &[3],
            ),
            (
                "a last field with no comma",
                "struct S {\n    b: u8,\n    #[cfg(test)]\n    a: u8\n}\n",
                &[4],
            ),
            (
                "a field of a struct literal with a braced value",
                "let s = S {\n    #[cfg(test)]\n    a: Foo {\n        x: 1,\n    },\n    b: 2,\n};\n",
                &[3, 4, 5],
            ),
            (
                "a variant",
                "enum E {\n    #[cfg(test)]\n    A { x: u8 },\n    B,\n}\n",
                &[3],
            ),
            (
                "a match arm",
                "match x {\n    #[cfg(test)]\n    A => 1,\n    B => 2,\n}\n",
                &[3],
            ),
            (
                "a match arm of a block",
                "match x {\n    #[cfg(test)]\n    A => {\n        f();\n    }\n    B => 2,\n}\n",
                &[3, 4, 5],
            ),
            (
                "a match arm of a call over lines",
                "match x {\n    #[cfg(test)]\n    A => call(\n        1,\n    ),\n    B => 2,\n}\n",
                &[3, 4, 5],
            ),
            (
                "a macro over braces called by a path",
                "#[cfg(test)]\nstatic_macro::task_local! {\n    static A: ();\n}\nfn g() {}\n",
                &[2, 3, 4],
            ),
            (
                "a parameter",
                "fn f(\n    #[cfg(test)] a: u8,\n    b: u8,\n) {}\n",
                &[2],
            ),
            (
                "a list element",
                "let v = [\n    #[cfg(test)]\n    1,\n    2,\n];\n",
                &[3],
            ),
            (
                "a let",
                "fn f() {\n    #[cfg(test)]\n    let a: HashMap<A, B> = make();\n    let b = 2;\n}\n",
                &[3],
            ),
            (
                "a call",
                "fn f() {\n    #[cfg(test)]\n    run();\n    run();\n}\n",
                &[3],
            ),
            (
                "a block",
                "fn f() {\n    #[cfg(test)]\n    {\n        run();\n    }\n    run();\n}\n",
                &[3, 4, 5],
            ),
            (
                "an if with an else",
                "fn f() {\n    #[cfg(test)]\n    if a {\n        x();\n    } else {\n        y();\n    }\n    z();\n}\n",
                &[3, 4, 5, 6, 7],
            ),
            (
                "a function with generics over lines",
                "#[cfg(test)]\nfn f<A, B>(\n    a: A,\n) -> B {\n}\nfn g() {}\n",
                &[2, 3, 4, 5],
            ),
            (
                "a const with brackets",
                "#[cfg(test)]\nconst A: [u8; 2] = [1, 2];\nconst B: u8 = 1;\n",
                &[2],
            ),
            (
                "a use over lines",
                "#[cfg(test)]\nuse a::{\n    b,\n    c,\n};\nuse d;\n",
                &[2, 3, 4, 5],
            ),
            (
                "braces in a string, a character and a comment",
                "#[cfg(test)]\nfn f() {\n    let a = \"}\"; // }\n    let b = '{';\n    /* } */\n}\nfn g() {}\n",
                &[2, 3, 4, 5, 6],
            ),
            (
                "an attribute that is not a test's",
                "#[derive(Debug)]\nstruct S {\n}\n",
                &[],
            ),
        ];
        for (what, text, lines) in cases {
            assert_eq!(covered(text), *lines, "{what}");
        }
    }

    /// The text of a line without its indentation, and that indentation's width.
    fn indentation(line: &str) -> (usize, &str) {
        let rest = line.trim_start();
        (line.len() - rest.len(), rest)
    }

    /// Whether a line at an item's own indentation goes on with the item and starts no
    /// neighbour: it closes something, opens its block, or is a comment, a `where`
    /// clause or an `else`.
    fn goes_on_with_the_item(rest: &str) -> bool {
        rest.is_empty()
            || ["}", ")", "]", "{", "//", "where", "else"]
                .iter()
                .any(|start| rest.starts_with(start))
    }

    /// rustfmt puts each element of a list on a line of its own at the same indentation,
    /// so the lines a test-only attribute covers hold no second element at the first
    /// line's indentation: such a line would be a neighbour that production code needs
    /// the guards to read.
    #[test]
    fn no_test_item_in_the_workspace_covers_a_neighbour() {
        let mut neighbours = Vec::new();
        for source in sources() {
            let hidden = test_item_lines(&source.text);
            let in_text = text_continuation_lines(&source.text);
            let mut first_indent = None;
            for (at, line) in source.text.lines().enumerate() {
                if !hidden.contains(&(at + 1)) {
                    first_indent = None;
                    continue;
                }
                if in_text.contains(&(at + 1)) {
                    continue;
                }
                let (indent, rest) = indentation(line);
                match first_indent {
                    None if rest.is_empty() => {}
                    None => first_indent = Some(indent),
                    Some(first) if indent == first && !goes_on_with_the_item(rest) => {
                        neighbours.push(format!("  crates/{}:{}: {rest}", source.file, at + 1));
                    }
                    Some(_) => {}
                }
            }
        }
        assert!(
            neighbours.is_empty(),
            "a test-only attribute covers more than the one thing under it:\n{}",
            neighbours.join("\n")
        );
    }
}
