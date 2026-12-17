//! Reads the workspace's Rust source for the guard tests in this directory.
//!
//! It reads text, line by line, and cuts a `//` comment from each line. A `//`
//! inside a string literal also cuts the line there, and a block comment is
//! read as code.

use std::path::{Path, PathBuf};

/// A Rust source file, read once.
#[derive(Debug)]
pub(crate) struct Source {
    /// The file, relative to `crates/`.
    pub(crate) file: String,
    pub(crate) text: String,
}

/// One line of source that matched, with the comment cut off.
#[derive(Debug)]
pub(crate) struct Hit<'a> {
    pub(crate) source: &'a Source,
    pub(crate) line: usize,
    pub(crate) code: String,
}

impl Hit<'_> {
    /// The file, relative to `crates/`.
    pub(crate) fn file(&self) -> &str {
        &self.source.file
    }
}

/// The workspace's `crates/` directory.
pub(crate) fn crates_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("dux-core sits inside crates/")
        .to_path_buf()
}

/// Every `.rs` file under `crates/`, skipping build output and the browser UI.
pub(crate) fn sources() -> Vec<Source> {
    let mut files = Vec::new();
    walk(&crates_dir(), &mut files);
    files.sort();
    files
        .into_iter()
        .map(|path| Source {
            file: relative(&path),
            text: std::fs::read_to_string(&path).expect("readable source"),
        })
        .collect()
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("directory entry").path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if !matches!(name, "target" | "node_modules" | "web") {
                walk(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// The text of `line` before any `//` comment.
pub(crate) fn code_part(line: &str) -> &str {
    line.find("//").map_or(line, |at| &line[..at])
}

fn relative(path: &Path) -> String {
    path.strip_prefix(crates_dir())
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// Every line of every file whose code (comments cut) satisfies `matches`.
pub(crate) fn hits<'a>(
    sources: impl IntoIterator<Item = &'a Source>,
    matches: impl Fn(&str) -> bool,
) -> Vec<Hit<'a>> {
    let mut out = Vec::new();
    for source in sources {
        for (at, line) in source.text.lines().enumerate() {
            let code = code_part(line);
            if matches(code) {
                out.push(Hit {
                    source,
                    line: at + 1,
                    code: code.trim().to_string(),
                });
            }
        }
    }
    out
}
