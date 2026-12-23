use std::path::Path;

use anyhow::{Context, Result};
use ratatui::prelude::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use similar::{Change, ChangeTag, TextDiff};
use syntect::easy::HighlightLines;
use syntect::highlighting::{Color as SynColor, FontStyle, Style as SynStyle, ThemeSet};
use syntect::parsing::SyntaxSet;

use crate::app::components::wrap_lines::{char_display_width, display_width};
use crate::theme::Theme as AppTheme;
use dux_core::text::count_of;

/// Cached syntax highlighting resources to avoid reloading on every diff.
pub(crate) struct SyntaxCache {
    pub syntax_set: SyntaxSet,
    pub theme_set: ThemeSet,
}

impl SyntaxCache {
    pub(crate) fn new() -> Self {
        Self {
            syntax_set: SyntaxSet::load_defaults_newlines(),
            theme_set: ThemeSet::load_defaults(),
        }
    }
}

/// Pre-rendered diff ready for display.
pub(crate) struct DiffOutput {
    pub lines: Vec<Line<'static>>,
    /// Display-column width of the gutter (line numbers + separator + prefix).
    /// Zero when line numbers are disabled.
    pub gutter_width: usize,
}

/// Whether a rendered diff shows line numbers (`[ui] show_diff_line_numbers`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineNumbers {
    Shown,
    Hidden,
}
fn diff_line_number_width(text_diff: &TextDiff<'_, '_, str>, numbers: LineNumbers) -> usize {
    if numbers == LineNumbers::Hidden {
        return 0;
    }

    let mut maximum = 1;
    for hunk in text_diff.unified_diff().context_radius(3).iter_hunks() {
        for change in hunk.iter_changes() {
            maximum = maximum.max(change.old_index().map_or(0, |index| index + 1));
            maximum = maximum.max(change.new_index().map_or(0, |index| index + 1));
        }
    }
    maximum.to_string().len()
}

fn change_line_numbers(change: &Change<&str>, tag: ChangeTag, width: usize) -> String {
    let old = match tag {
        ChangeTag::Delete | ChangeTag::Equal => {
            format!("{:>width$}", change.old_index().unwrap_or(0) + 1)
        }
        ChangeTag::Insert => " ".repeat(width),
    };
    let new = match tag {
        ChangeTag::Insert | ChangeTag::Equal => {
            format!("{:>width$}", change.new_index().unwrap_or(0) + 1)
        }
        ChangeTag::Delete => " ".repeat(width),
    };
    format!("{old} {new} ")
}

struct ChangeRenderContext<'a> {
    theme: &'a AppTheme,
    cache: &'a SyntaxCache,
    show_line_numbers: bool,
    line_number_width: usize,
    tab_width: u16,
    /// False once the file is big enough that syntect's per-line cost dominates
    /// (see [`DiffSizeVerdict`]); the added/removed coloring stays either way.
    highlight: bool,
}

fn render_change_line<'a>(
    change: &Change<&str>,
    context: &ChangeRenderContext<'_>,
    old_highlighter: &mut HighlightLines<'a>,
    new_highlighter: &mut HighlightLines<'a>,
) -> Line<'static> {
    let theme = context.theme;
    let tag = change.tag();
    let (prefix, base_fg, background, highlighter) = match tag {
        ChangeTag::Delete => (
            "-",
            theme.diff_remove,
            Some(theme.diff_remove_bg),
            old_highlighter,
        ),
        ChangeTag::Insert => (
            "+",
            theme.diff_add,
            Some(theme.diff_add_bg),
            new_highlighter,
        ),
        ChangeTag::Equal => (" ", Color::Reset, None, new_highlighter),
    };
    let line_text = expand_tabs(change.value().trim_end_matches('\n'), context.tab_width);
    let mut spans = Vec::new();
    if context.show_line_numbers {
        spans.push(Span::styled(
            change_line_numbers(change, tag, context.line_number_width),
            Style::default().fg(theme.diff_line_number_fg),
        ));
        spans.push(Span::styled(
            "│",
            Style::default().fg(theme.diff_line_number_sep),
        ));
    }

    // A skipped highlight and an unparseable line share `None`, which renders
    // the line plainly.
    let highlighted_spans = if context.highlight {
        highlighter
            .highlight_line(&line_text, &context.cache.syntax_set)
            .ok()
    } else {
        None
    };

    match highlighted_spans {
        Some(ranges) if tag == ChangeTag::Equal => {
            spans.push(Span::styled(prefix, Style::default().fg(base_fg)));
            spans.extend(
                ranges
                    .into_iter()
                    .map(|(style, text)| Span::styled(text.to_string(), syntect_to_ratatui(style))),
            );
        }
        Some(ranges) => {
            let background = background.unwrap_or(Color::Reset);
            spans.push(Span::styled(
                prefix,
                Style::default().fg(base_fg).bg(background),
            ));
            spans.extend(ranges.into_iter().map(|(style, text)| {
                Span::styled(text.to_string(), syntect_to_ratatui(style).bg(background))
            }));
        }
        None => spans.push(Span::styled(
            format!("{prefix}{line_text}"),
            Style::default()
                .fg(base_fg)
                .bg(background.unwrap_or(Color::Reset)),
        )),
    }
    Line::from(spans)
}

/// Whether a diff reads a git working copy (against `HEAD`) or a file inside a
/// dux-created plain folder (all-added, with no git subprocess).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiffSource {
    Git,
    PlainFolder,
}

/// Everything that identifies one diff request, so an answer that arrives after
/// the user has moved on is recognised and dropped. `seq` separates two requests
/// that agree on file and render settings, as a plain refresh does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiffRequestKey {
    pub(crate) worktree_path: String,
    pub(crate) rel_path: String,
    pub(crate) source: DiffSource,
    pub(crate) show_line_numbers: bool,
    pub(crate) tab_width: u16,
    pub(crate) seq: u64,
}

/// A finished diff, tagged with the request that asked for it.
pub(crate) struct DiffAnswer {
    pub(crate) key: DiffRequestKey,
    /// The rendered diff, or the message the read failed with: "git could not
    /// answer" and "this file has no changes" are different facts.
    pub(crate) result: Result<DiffOutput, String>,
}

/// Compute one diff on a thread of its own and post the answer back: the only
/// way in to [`diff_file_from`], which is too slow to run on the run loop.
/// `confirm` runs first on that thread, and its refusal is the answer: for a
/// git diff it is git confirming the agent's folder is what dux believes.
pub(crate) fn spawn_diff_job(
    key: DiffRequestKey,
    theme: &AppTheme,
    cache: std::sync::Arc<SyntaxCache>,
    tx: std::sync::mpsc::Sender<DiffAnswer>,
    confirm: impl FnOnce() -> std::result::Result<(), String> + Send + 'static,
) {
    let theme = *theme;
    std::thread::spawn(move || {
        if let Err(refused) = confirm() {
            let _ = tx.send(DiffAnswer {
                key,
                result: Err(refused),
            });
            return;
        }
        let result = diff_file_from(
            key.source,
            Path::new(&key.worktree_path),
            &key.rel_path,
            &theme,
            &cache,
            if key.show_line_numbers {
                LineNumbers::Shown
            } else {
                LineNumbers::Hidden
            },
            key.tab_width,
        )
        .map_err(|error| format!("{error:#}"));
        let _ = tx.send(DiffAnswer { key, result });
    });
}

/// Combined size of the two versions, in bytes, above which the diff is
/// rendered with no syntax highlighting: a whole-file rewrite makes every line a
/// hunk line, and syntect's cost is per line.
pub(crate) const DIFF_PLAIN_ABOVE_BYTES: usize = 1 << 20;

/// Combined line count of the two versions above which the diff is rendered
/// with no syntax highlighting; bytes alone miss a file of many short lines.
pub(crate) const DIFF_PLAIN_ABOVE_LINES: usize = 20_000;

/// Combined size of the two versions, in bytes, above which dux says so
/// instead of diffing: `similar` is superlinear in the differing lines, so a
/// pair of multi-megabyte files can hold a worker thread for minutes.
pub(crate) const DIFF_REFUSE_ABOVE_BYTES: usize = 16 << 20;

/// Combined line count of the two versions above which dux says so instead of
/// diffing, the line-shaped twin of [`DIFF_REFUSE_ABOVE_BYTES`].
pub(crate) const DIFF_REFUSE_ABOVE_LINES: usize = 200_000;

/// What the two versions' size says dux should do with them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiffSizeVerdict {
    Full,
    Plain,
    TooLarge,
}

/// Judge the two versions by both bytes and lines, taking the worse answer; the
/// two sides are summed because the work is done over both.
pub(crate) fn diff_size_verdict(old: &[u8], new: &[u8]) -> DiffSizeVerdict {
    let bytes = old.len() + new.len();
    let lines = count_lines(old) + count_lines(new);
    if bytes > DIFF_REFUSE_ABOVE_BYTES || lines > DIFF_REFUSE_ABOVE_LINES {
        DiffSizeVerdict::TooLarge
    } else if bytes > DIFF_PLAIN_ABOVE_BYTES || lines > DIFF_PLAIN_ABOVE_LINES {
        DiffSizeVerdict::Plain
    } else {
        DiffSizeVerdict::Full
    }
}

fn count_lines(bytes: &[u8]) -> usize {
    if bytes.is_empty() {
        return 0;
    }
    let newlines = memchr::memchr_iter(b'\n', bytes).count();
    if bytes.last() == Some(&b'\n') {
        newlines
    } else {
        newlines + 1
    }
}

fn syntax_for<'c>(cache: &'c SyntaxCache, rel_path: &str) -> &'c syntect::parsing::SyntaxReference {
    cache
        .syntax_set
        .find_syntax_by_extension(
            Path::new(rel_path)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or(""),
        )
        .unwrap_or_else(|| cache.syntax_set.find_syntax_plain_text())
}

fn file_header_lines(rel_path: &str, theme: &AppTheme) -> [Line<'static>; 2] {
    let style = Style::default()
        .fg(theme.diff_file_header)
        .add_modifier(Modifier::BOLD);
    [
        Line::from(Span::styled(format!("--- a/{rel_path}"), style)),
        Line::from(Span::styled(format!("+++ b/{rel_path}"), style)),
    ]
}

/// The working-tree side of a diff, read the way git sees the path: an absent
/// path or a parent that is no longer a folder reads as empty, a symlink as its
/// target text, and an unreadable file as an error, not a deletion.
fn working_tree_bytes(worktree_path: &Path, rel_path: &str) -> Result<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;

    let abs_path = worktree_path.join(rel_path);
    let mut parent = worktree_path.to_path_buf();
    let components: Vec<_> = Path::new(rel_path).components().collect();
    for component in components.iter().take(components.len().saturating_sub(1)) {
        parent.push(component);
        match std::fs::symlink_metadata(&parent) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(Vec::new()),
            Err(error) if is_absent(&error) => return Ok(Vec::new()),
            Err(error) => {
                return Err(error).with_context(|| format!("could not read {}", parent.display()));
            }
        }
    }
    let unreadable = |error: std::io::Error| {
        Err(error).with_context(|| format!("could not read {}", abs_path.display()))
    };
    let meta = match std::fs::symlink_metadata(&abs_path) {
        Ok(meta) => meta,
        Err(error) if is_absent(&error) => return Ok(Vec::new()),
        Err(error) => return unreadable(error),
    };
    if meta.is_dir() {
        return Ok(Vec::new());
    }
    if meta.file_type().is_symlink() {
        return match std::fs::read_link(&abs_path) {
            Ok(target) => Ok(target.as_os_str().as_bytes().to_vec()),
            Err(error) => unreadable(error),
        };
    }
    match std::fs::read(&abs_path) {
        Ok(bytes) => Ok(bytes),
        Err(error) if is_absent(&error) => Ok(Vec::new()),
        Err(error) => unreadable(error),
    }
}

fn is_absent(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

enum LoadedDiffSides {
    Bytes(Vec<u8>, Vec<u8>),
    Early(DiffOutput),
}

fn load_diff_sides(
    source: DiffSource,
    worktree_path: &Path,
    rel_path: &str,
    theme: &AppTheme,
) -> Result<LoadedDiffSides> {
    match source {
        DiffSource::Git => {
            // The committed side is buffered whole below, so its size is asked
            // first, from the object header: a blob past the cap is a pair past
            // it whatever the working copy holds, and the pane shows the same
            // patch head it shows for any pair that large.
            let limit = u64::try_from(DIFF_REFUSE_ABOVE_BYTES).unwrap_or(u64::MAX);
            if let Some(head) = dux_core::git::blob_size_at_head(worktree_path, rel_path)?
                && head > limit
            {
                let new_size = std::fs::symlink_metadata(worktree_path.join(rel_path))
                    .map_or(0, |meta| meta.len());
                return Ok(LoadedDiffSides::Early(head_diff_output(
                    worktree_path,
                    rel_path,
                    usize::try_from(head).unwrap_or(usize::MAX),
                    usize::try_from(new_size).unwrap_or(usize::MAX),
                    theme,
                )));
            }
            Ok(LoadedDiffSides::Bytes(
                crate::git::file_bytes_at_head(worktree_path, rel_path)?.unwrap_or_default(),
                working_tree_bytes(worktree_path, rel_path)?,
            ))
        }
        DiffSource::PlainFolder => {
            let max_bytes = u64::try_from(DIFF_REFUSE_ABOVE_BYTES).unwrap_or(u64::MAX);
            match dux_core::diff::plain_file_bytes(worktree_path, rel_path, max_bytes) {
                Ok(bytes) => Ok(LoadedDiffSides::Bytes(Vec::new(), bytes)),
                Err(dux_core::diff::PlainFileDiffError::TooLarge { bytes, .. }) => {
                    Ok(LoadedDiffSides::Early(too_large_diff_output(
                        source,
                        rel_path,
                        0,
                        usize::try_from(bytes).unwrap_or(usize::MAX),
                        theme,
                    )))
                }
                Err(err) => Err(anyhow::anyhow!("{err}")),
            }
        }
    }
}

fn diff_file_from(
    source: DiffSource,
    worktree_path: &Path,
    rel_path: &str,
    theme: &AppTheme,
    cache: &SyntaxCache,
    numbers: LineNumbers,
    diff_tab_width: u16,
) -> Result<DiffOutput> {
    let (old_bytes, new_bytes) = match load_diff_sides(source, worktree_path, rel_path, theme)? {
        LoadedDiffSides::Bytes(old, new) => (old, new),
        LoadedDiffSides::Early(output) => return Ok(output),
    };

    if old_bytes == new_bytes {
        return Ok(DiffOutput {
            lines: vec![Line::from("No changes.")],
            gutter_width: 0,
        });
    }

    if !dux_core::diff::is_renderable_text(&old_bytes)
        || !dux_core::diff::is_renderable_text(&new_bytes)
    {
        return Ok(binary_diff_output(
            rel_path,
            old_bytes.len(),
            new_bytes.len(),
            theme,
        ));
    }

    let verdict = diff_size_verdict(&old_bytes, &new_bytes);
    if verdict == DiffSizeVerdict::TooLarge {
        return Ok(match source {
            DiffSource::Git => head_diff_output(
                worktree_path,
                rel_path,
                old_bytes.len(),
                new_bytes.len(),
                theme,
            ),
            DiffSource::PlainFolder => {
                too_large_diff_output(source, rel_path, 0, new_bytes.len(), theme)
            }
        });
    }

    let old_text = String::from_utf8(old_bytes).unwrap_or_default();
    let new_text = String::from_utf8(new_bytes).unwrap_or_default();

    let syn_theme = &cache.theme_set.themes["base16-ocean.dark"];

    let syntax = syntax_for(cache, rel_path);

    let text_diff = TextDiff::from_lines(&old_text, &new_text);
    let mut lines: Vec<Line<'static>> = Vec::new();

    let ln_width = diff_line_number_width(&text_diff, numbers);

    let gutter_style = Style::default().fg(theme.diff_line_number_fg);
    let sep_style = Style::default().fg(theme.diff_line_number_sep);
    let change_context = ChangeRenderContext {
        theme,
        cache,
        show_line_numbers: numbers == LineNumbers::Shown,
        line_number_width: ln_width,
        tab_width: diff_tab_width,
        highlight: verdict == DiffSizeVerdict::Full,
    };

    lines.extend(file_header_lines(rel_path, theme));

    for hunk in text_diff.unified_diff().context_radius(3).iter_hunks() {
        let mut hunk_spans: Vec<Span<'static>> = Vec::new();
        if numbers == LineNumbers::Shown {
            let blank = " ".repeat(ln_width);
            hunk_spans.push(Span::styled(format!("{blank} {blank} "), gutter_style));
            hunk_spans.push(Span::styled("│ ", sep_style));
        }
        hunk_spans.push(Span::styled(
            hunk.header().to_string(),
            Style::default().fg(theme.diff_hunk),
        ));
        lines.push(Line::from(hunk_spans));

        // Two highlighters, so removed lines are highlighted against the old
        // file and added ones against the new; one breaks across a multi-line
        // construct.
        let mut hl_old = HighlightLines::new(syntax, syn_theme);
        let mut hl_new = HighlightLines::new(syntax, syn_theme);

        for change in hunk.iter_changes() {
            lines.push(render_change_line(
                &change,
                &change_context,
                &mut hl_old,
                &mut hl_new,
            ));
        }
    }

    if lines.len() <= 2 {
        // Only headers, no actual hunks (e.g. binary file or mode change).
        lines.push(Line::from("No text diff available."));
    }

    // 2*ln_width + 4: the two line-number columns, the separator, the prefix.
    let gutter_width = if numbers == LineNumbers::Shown {
        2 * ln_width + 4
    } else {
        0
    };

    Ok(DiffOutput {
        lines,
        gutter_width,
    })
}

/// What the pane shows for a pair dux will not diff in process: the head of
/// git's own patch and its banner, with no syntax highlighting, since syntect's
/// per-line cost is why the in-process diff bowed out.
fn head_diff_output(
    worktree_path: &Path,
    rel_path: &str,
    old_size: usize,
    new_size: usize,
    theme: &AppTheme,
) -> DiffOutput {
    let head = match dux_core::diff::diff_head_via_git(worktree_path, rel_path) {
        Ok(head) => head,
        // The fallback is the only diff left for a file this size, so its
        // failure is reported with the refusal it replaced, git's words and all.
        Err(error) => {
            let mut output =
                too_large_diff_output(DiffSource::Git, rel_path, old_size, new_size, theme);
            output.lines.push(Line::from(format!(
                "git could not diff it either: {error:#}"
            )));
            return output;
        }
    };
    if head.binary {
        return binary_diff_output(rel_path, old_size, new_size, theme);
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    // The banner leads, so a reader learns the diff was cut before any of it.
    let banner = dux_core::diff::diff_head_banner(&head);
    if !banner.is_empty() {
        lines.push(Line::from(Span::styled(
            banner,
            Style::default().fg(theme.hint_dim_desc_fg),
        )));
    }
    // Header-ness is decided by position: before a file's first `@@` the lines
    // are git's own chrome, after it they are content.
    let mut in_header = true;
    for line in head.text.lines() {
        lines.push(patch_line(line, theme, &mut in_header));
    }
    DiffOutput {
        lines,
        gutter_width: 0,
    }
}

/// Style one line of a unified patch, tracking whether the walk is still in a
/// file's header: a removed line `-- foo` prints `--- foo`, so those spellings
/// mean a header only before the first `@@`.
fn patch_line(line: &str, theme: &AppTheme, in_header: &mut bool) -> Line<'static> {
    let header_style = Style::default()
        .fg(theme.diff_file_header)
        .add_modifier(Modifier::BOLD);
    let style = if line.starts_with("@@") {
        *in_header = false;
        Style::default().fg(theme.diff_hunk)
    } else if line.starts_with("diff --git ") {
        // The next file in a multi-file patch: back into its header.
        *in_header = true;
        header_style
    } else if *in_header {
        header_style
    } else if line.starts_with('+') {
        Style::default().fg(theme.diff_add).bg(theme.diff_add_bg)
    } else if line.starts_with('-') {
        Style::default()
            .fg(theme.diff_remove)
            .bg(theme.diff_remove_bg)
    } else if line.starts_with('\\') {
        // git's "\ No newline at end of file": about the patch, not content.
        Style::default().fg(theme.diff_hunk)
    } else {
        Style::default()
    };
    Line::from(Span::styled(line.to_string(), style))
}

/// What the pane shows when even the git fallback could not answer: the sizes
/// it judged, and what the user can still do.
fn too_large_diff_output(
    source: DiffSource,
    rel_path: &str,
    old_size: usize,
    new_size: usize,
    theme: &AppTheme,
) -> DiffOutput {
    let guidance = match source {
        DiffSource::Git => {
            "Comparing versions this large would hold dux up for minutes, so it does not \
             start. Open the file in your editor, or diff it with git directly."
        }
        DiffSource::PlainFolder => {
            "Reading a file this large would hold dux up for minutes, so it does not \
             start. Open the file in your editor instead."
        }
    };
    DiffOutput {
        lines: vec![
            Line::from(Span::styled(
                format!("--- a/{rel_path}"),
                Style::default()
                    .fg(theme.diff_file_header)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                format!("+++ b/{rel_path}"),
                Style::default()
                    .fg(theme.diff_file_header)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from("File too large to diff."),
            Line::from(format!("Old size: {}", count_of(old_size, "byte"))),
            Line::from(format!("New size: {}", count_of(new_size, "byte"))),
            Line::from(guidance),
        ],
        gutter_width: 0,
    }
}

fn binary_diff_output(
    rel_path: &str,
    old_size: usize,
    new_size: usize,
    theme: &AppTheme,
) -> DiffOutput {
    DiffOutput {
        lines: vec![
            Line::from(Span::styled(
                format!("--- a/{rel_path}"),
                Style::default()
                    .fg(theme.diff_file_header)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                format!("+++ b/{rel_path}"),
                Style::default()
                    .fg(theme.diff_file_header)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from("Binary file changed."),
            Line::from(format!("Old size: {}", count_of(old_size, "byte"))),
            Line::from(format!("New size: {}", count_of(new_size, "byte"))),
            Line::from("No text diff available for binary or non-UTF-8 content."),
        ],
        gutter_width: 0,
    }
}

fn syntect_to_ratatui(style: SynStyle) -> Style {
    let fg = syntect_color(style.foreground);
    let mut ratatui_style = Style::default();
    if let Some(c) = fg {
        ratatui_style = ratatui_style.fg(c);
    }
    if style.font_style.contains(FontStyle::BOLD) {
        ratatui_style = ratatui_style.add_modifier(Modifier::BOLD);
    }
    if style.font_style.contains(FontStyle::ITALIC) {
        ratatui_style = ratatui_style.add_modifier(Modifier::ITALIC);
    }
    if style.font_style.contains(FontStyle::UNDERLINE) {
        ratatui_style = ratatui_style.add_modifier(Modifier::UNDERLINED);
    }
    ratatui_style
}

/// Convert a syntect RGBA color to a ratatui `Color`, ignoring fully
/// transparent colors (which syntect uses to mean "inherit").
fn syntect_color(c: SynColor) -> Option<Color> {
    if c.a == 0 {
        None
    } else {
        Some(Color::Rgb(c.r, c.g, c.b))
    }
}

/// Expand tabs to spaces at stops of `tab_width` display columns, so a wide
/// glyph moves the next stop by two; a width of 0 leaves tabs as they are.
fn expand_tabs(line: &str, tab_width: u16) -> String {
    if tab_width == 0 || !line.contains('\t') {
        return line.to_string();
    }
    let tw = usize::from(tab_width);
    let mut out = String::with_capacity(line.len());
    let mut col: usize = 0;
    for ch in line.chars() {
        if ch == '\t' {
            let spaces = tw - (col % tw);
            for _ in 0..spaces {
                out.push(' ');
            }
            col += spaces;
        } else {
            out.push(ch);
            col += char_display_width(ch);
        }
    }
    out
}

/// Split spans after `col` display columns: a wide glyph straddling the boundary
/// goes wholly right, so the left part can be one column short but never over,
/// and a grapheme cluster can still split.
fn split_spans_at(spans: &[Span<'static>], col: usize) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
    let mut left: Vec<Span<'static>> = Vec::new();
    let mut right: Vec<Span<'static>> = Vec::new();
    let mut consumed: usize = 0;
    let mut past_split = false;

    for span in spans {
        if past_split {
            right.push(span.clone());
            continue;
        }

        let span_width = display_width(&span.content);
        if consumed + span_width <= col {
            left.push(span.clone());
            consumed += span_width;
            if consumed == col {
                past_split = true;
            }
            continue;
        }

        // One character at a time, so a double-width glyph is never cut in half.
        let mut left_text = String::new();
        let mut right_text = String::new();
        for ch in span.content.chars() {
            let width = char_display_width(ch);
            if !past_split && consumed + width <= col {
                left_text.push(ch);
                consumed += width;
            } else {
                past_split = true;
                right_text.push(ch);
            }
        }
        if !left_text.is_empty() {
            left.push(Span::styled(left_text, span.style));
        }
        if !right_text.is_empty() {
            right.push(Span::styled(right_text, span.style));
        }
        past_split = true;
    }

    (left, right)
}

/// Display columns of the first character, or 0 when there is none: a glyph
/// wider than the content column gets a row of its own rather than looping on a
/// cut that cannot advance.
fn first_char_width(spans: &[Span<'static>]) -> usize {
    spans
        .iter()
        .find_map(|span| span.content.chars().next())
        .map_or(0, char_display_width)
}

/// Build a continuation gutter from real gutter spans: every character becomes
/// a space except `│`, so the separator stays connected on wrapped lines.
fn blank_gutter_keeping_separator(gutter_spans: &[Span<'static>]) -> Vec<Span<'static>> {
    let mut out: Vec<Span<'static>> = Vec::with_capacity(gutter_spans.len());
    for span in gutter_spans {
        if span.content.contains('│') {
            let text: String = span
                .content
                .chars()
                .map(|c| if c == '│' { '│' } else { ' ' })
                .collect();
            out.push(Span::styled(text, span.style));
        } else {
            let blanked: String = " ".repeat(span.content.chars().count());
            out.push(Span::styled(blanked, span.style));
        }
    }
    out
}

/// Find the best soft break within the first `max_col` display columns of
/// `spans`: the column after the last space, so the space stays on this line,
/// or `None` when there is no space in the window.
fn find_soft_break(spans: &[Span<'static>], max_col: usize) -> Option<usize> {
    let mut last_space_end: Option<usize> = None;
    let mut col: usize = 0;
    for span in spans {
        for ch in span.content.chars() {
            let width = char_display_width(ch);
            if col + width > max_col {
                return last_space_end;
            }
            if ch == ' ' {
                last_space_end = Some(col + width);
            }
            col += width;
        }
    }
    last_space_end
}

/// Wrap pre-rendered diff lines so continuation lines align past the gutter; a
/// zero gutter is an ordinary case that wraps at the full width, not a bail-out.
pub(crate) fn wrap_diff_lines(
    lines: &[Line<'static>],
    total_width: usize,
    gutter_width: usize,
) -> Vec<Line<'static>> {
    if total_width == 0 || total_width <= gutter_width {
        return lines.to_vec();
    }

    let content_width = total_width - gutter_width;
    let mut out: Vec<Line<'static>> = Vec::with_capacity(lines.len());

    for line in lines {
        let line_width = line.width();
        if line_width <= total_width {
            out.push(line.clone());
            continue;
        }

        let (gutter_spans, content_spans) = split_spans_at(&line.spans, gutter_width);

        let continuation_gutter = blank_gutter_keeping_separator(&gutter_spans);

        let mut remaining = content_spans;
        let mut first = true;
        loop {
            let remaining_width: usize = remaining.iter().map(|s| display_width(&s.content)).sum();
            if remaining_width == 0 {
                break;
            }

            let take = if remaining_width > content_width {
                find_soft_break(&remaining, content_width).unwrap_or(content_width)
            } else {
                remaining_width
            };
            let (chunk, rest) = split_spans_at(&remaining, take);
            // A glyph wider than the content column would take nothing and loop
            // forever, so let it overflow by a cell on a row of its own.
            let (chunk, rest) = if chunk.is_empty() {
                split_spans_at(&remaining, first_char_width(&remaining))
            } else {
                (chunk, rest)
            };

            let mut row_spans: Vec<Span<'static>> = if first {
                gutter_spans.clone()
            } else {
                continuation_gutter.clone()
            };
            row_spans.extend(chunk);
            out.push(Line::from(row_spans));

            remaining = rest;
            first = false;
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;
    use tempfile::tempdir;

    /// A git diff through the same entry point the product uses, for tests that
    /// only care about what the rendered diff says.
    fn git_diff(
        worktree_path: &Path,
        rel_path: &str,
        theme: &AppTheme,
        cache: &SyntaxCache,
        numbers: LineNumbers,
        diff_tab_width: u16,
    ) -> Result<DiffOutput> {
        diff_file_from(
            DiffSource::Git,
            worktree_path,
            rel_path,
            theme,
            cache,
            numbers,
            diff_tab_width,
        )
    }

    #[test]
    fn binary_files_render_summary_instead_of_text_diff() {
        let dir = tempdir().unwrap();
        let repo = dir.path();

        dux_core::test_git::fixture_git()
            .args(["init", "-b", "main"])
            .current_dir(repo)
            .output()
            .unwrap();
        dux_core::test_git::fixture_git()
            .args(["config", "user.email", "test@example.com"])
            .current_dir(repo)
            .output()
            .unwrap();
        dux_core::test_git::fixture_git()
            .args(["config", "user.name", "Test User"])
            .current_dir(repo)
            .output()
            .unwrap();

        let file = repo.join("image.bin");
        std::fs::write(&file, [0_u8, 159, 146, 150]).unwrap();
        dux_core::test_git::fixture_git()
            .args(["add", "image.bin"])
            .current_dir(repo)
            .output()
            .unwrap();
        dux_core::test_git::fixture_git()
            .args(["commit", "-m", "initial"])
            .current_dir(repo)
            .output()
            .unwrap();

        std::fs::write(&file, [0_u8, 159, 146, 151, 152]).unwrap();

        let cache = SyntaxCache::new();
        let output = git_diff(
            repo,
            "image.bin",
            &AppTheme::default_dark(),
            &cache,
            LineNumbers::Hidden,
            4,
        )
        .unwrap();
        let rendered = output
            .lines
            .iter()
            .map(std::string::ToString::to_string)
            .collect::<Vec<_>>();

        assert!(
            rendered
                .iter()
                .any(|line| line.contains("Binary file changed."))
        );
        assert!(
            rendered
                .iter()
                .any(|line| line.contains("Old size: 4 bytes"))
        );
        assert!(
            rendered
                .iter()
                .any(|line| line.contains("New size: 5 bytes"))
        );
    }

    fn setup_text_repo(filename: &str, initial: &str, modified: &str) -> tempfile::TempDir {
        let dir = tempdir().unwrap();
        let repo = dir.path();

        dux_core::test_git::fixture_git()
            .args(["init", "-b", "main"])
            .current_dir(repo)
            .output()
            .unwrap();
        dux_core::test_git::fixture_git()
            .args(["config", "user.email", "test@example.com"])
            .current_dir(repo)
            .output()
            .unwrap();
        dux_core::test_git::fixture_git()
            .args(["config", "user.name", "Test User"])
            .current_dir(repo)
            .output()
            .unwrap();

        let file = repo.join(filename);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&file, initial).unwrap();
        dux_core::test_git::fixture_git()
            .args(["add", filename])
            .current_dir(repo)
            .output()
            .unwrap();
        dux_core::test_git::fixture_git()
            .args(["commit", "-m", "initial"])
            .current_dir(repo)
            .output()
            .unwrap();

        std::fs::write(&file, modified).unwrap();
        dir
    }

    #[test]
    fn unchanged_file_returns_the_quiet_message_without_a_gutter() {
        let dir = setup_text_repo("same.txt", "unchanged\n", "unchanged\n");
        let output = git_diff(
            dir.path(),
            "same.txt",
            &AppTheme::default_dark(),
            &SyntaxCache::new(),
            LineNumbers::Shown,
            4,
        )
        .unwrap();

        assert_eq!(output.lines, vec![Line::from("No changes.")]);
        assert_eq!(output.gutter_width, 0);
    }

    fn working_side(dir: &Path, rel_path: &str) -> Result<DiffOutput> {
        git_diff(
            dir,
            rel_path,
            &AppTheme::default_dark(),
            &SyntaxCache::new(),
            LineNumbers::Shown,
            4,
        )
    }

    fn shows_deletion_of_first(output: &DiffOutput) -> bool {
        output
            .lines
            .iter()
            .any(|line| line.to_string().contains("-first"))
    }

    #[test]
    fn a_file_replaced_by_a_folder_diffs_as_a_deletion() {
        let dir = setup_text_repo("swapped.txt", "first\n", "first\n");
        let path = dir.path().join("swapped.txt");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let output = working_side(dir.path(), "swapped.txt").expect("git says deleted");
        assert!(shows_deletion_of_first(&output));
    }

    #[test]
    fn a_file_under_a_folder_replaced_by_a_file_diffs_as_a_deletion() {
        let dir = setup_text_repo("a/b.txt", "first\n", "first\n");
        std::fs::remove_dir_all(dir.path().join("a")).unwrap();
        std::fs::write(dir.path().join("a"), "now a file\n").unwrap();
        let output = working_side(dir.path(), "a/b.txt").expect("git says deleted");
        assert!(shows_deletion_of_first(&output));
    }

    #[test]
    fn a_file_under_a_folder_replaced_by_a_symlink_diffs_as_a_deletion() {
        let dir = setup_text_repo("a/b.txt", "first\n", "first\n");
        let elsewhere = tempdir().unwrap();
        std::fs::write(elsewhere.path().join("b.txt"), "first\n").unwrap();
        std::fs::remove_dir_all(dir.path().join("a")).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), dir.path().join("a")).unwrap();
        let output = working_side(dir.path(), "a/b.txt").expect("git says deleted");
        assert!(shows_deletion_of_first(&output));
    }

    #[test]
    fn a_file_replaced_by_a_symlink_diffs_against_the_link_target_text() {
        let dir = setup_text_repo("y.txt", "first\n", "first\n");
        let elsewhere = tempdir().unwrap();
        let path = dir.path().join("y.txt");
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), &path).unwrap();
        let output = working_side(dir.path(), "y.txt").expect("a typechange diffs");
        let target = elsewhere.path().to_string_lossy().into_owned();
        assert!(shows_deletion_of_first(&output));
        assert!(
            output
                .lines
                .iter()
                .any(|line| line.to_string().contains(&format!("+{target}")))
        );
    }

    #[test]
    fn a_file_that_cannot_be_read_is_an_error_not_a_deletion() {
        use std::os::unix::fs::PermissionsExt;
        let dir = setup_text_repo("locked.txt", "first\n", "second\n");
        let path = dir.path().join("locked.txt");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        // A user that reads past permissions (root) cannot produce the failure.
        if std::fs::read(&path).is_ok() {
            return;
        }
        let result = working_side(dir.path(), "locked.txt");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(result.is_err());
    }

    #[test]
    fn missing_working_file_still_diffs_as_a_deletion() {
        let dir = setup_text_repo("removed.txt", "first\n", "first\n");
        std::fs::remove_file(dir.path().join("removed.txt")).unwrap();
        let output = git_diff(
            dir.path(),
            "removed.txt",
            &AppTheme::default_dark(),
            &SyntaxCache::new(),
            LineNumbers::Shown,
            4,
        )
        .unwrap();
        assert!(
            output
                .lines
                .iter()
                .any(|line| line.to_string().contains("-first"))
        );
    }

    #[test]
    fn deleted_text_file_keeps_the_old_side_and_line_number_gutter() {
        let dir = setup_text_repo("gone.txt", "first\nsecond\n", "");
        let output = git_diff(
            dir.path(),
            "gone.txt",
            &AppTheme::default_dark(),
            &SyntaxCache::new(),
            LineNumbers::Shown,
            4,
        )
        .unwrap();
        let rendered = output
            .lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();

        assert!(rendered.iter().any(|line| line.contains("-first")));
        assert!(rendered.iter().any(|line| line.contains("-second")));
        assert!(rendered.iter().any(|line| line.contains('│')));
        assert!(output.gutter_width > 0);
    }

    #[test]
    fn line_numbers_appear_when_enabled() {
        let dir = setup_text_repo("hello.txt", "aaa\nbbb\nccc\n", "aaa\nbbb\nXXX\nccc\n");
        let cache = SyntaxCache::new();
        let output = git_diff(
            dir.path(),
            "hello.txt",
            &AppTheme::default_dark(),
            &cache,
            LineNumbers::Shown,
            4,
        )
        .unwrap();
        let rendered: Vec<String> = output
            .lines
            .iter()
            .map(std::string::ToString::to_string)
            .collect();

        // Context line "aaa" should show both old and new line numbers.
        // Max line is 4, so ln_width is 1: numbers are right-aligned in 1 char.
        assert!(
            rendered
                .iter()
                .any(|l| l.contains('1') && l.contains("aaa")),
            "expected line number 1 for context line 'aaa', got: {rendered:?}"
        );

        // Inserted line "XXX" should show only the new line number.
        let insert_line = rendered
            .iter()
            .find(|l| l.contains("XXX") && l.contains('+'))
            .expect("expected an inserted line containing XXX");
        assert!(
            insert_line.contains('3'),
            "expected new line number 3 for inserted line, got: {insert_line}"
        );

        // Gutter separator should be present.
        assert!(
            rendered.iter().any(|l| l.contains('│')),
            "expected gutter separator │"
        );
    }

    #[test]
    fn line_numbers_absent_when_disabled() {
        let dir = setup_text_repo("hello.txt", "aaa\n", "aaa\nbbb\n");
        let cache = SyntaxCache::new();
        let output = git_diff(
            dir.path(),
            "hello.txt",
            &AppTheme::default_dark(),
            &cache,
            LineNumbers::Hidden,
            4,
        )
        .unwrap();
        let rendered: Vec<String> = output
            .lines
            .iter()
            .map(std::string::ToString::to_string)
            .collect();

        // No gutter separator should be present in any content line.
        let has_gutter = rendered.iter().any(|l| l.contains('│'));
        assert!(
            !has_gutter,
            "expected no gutter separator when line numbers are disabled"
        );
    }

    #[test]
    fn expand_tabs_column_aware() {
        assert_eq!(expand_tabs("a\tb", 4), "a   b");
        assert_eq!(expand_tabs("\t\t", 4), "        ");
        assert_eq!(expand_tabs("ab\tc", 4), "ab  c");
        assert_eq!(expand_tabs("abcd\te", 4), "abcd    e");
        assert_eq!(expand_tabs("no tabs", 4), "no tabs");
        assert_eq!(expand_tabs("\t", 0), "\t");
        assert_eq!(expand_tabs("漢\tb", 4), "漢  b");
    }

    #[test]
    fn tabs_expanded_to_spaces_in_diff() {
        let dir = setup_text_repo(
            "indent.rs",
            "fn main() {\n}\n",
            "fn main() {\n\t\tlet x = 1;\n}\n",
        );
        let cache = SyntaxCache::new();
        let output = git_diff(
            dir.path(),
            "indent.rs",
            &AppTheme::default_dark(),
            &cache,
            LineNumbers::Hidden,
            4,
        )
        .unwrap();
        let rendered: Vec<String> = output
            .lines
            .iter()
            .map(std::string::ToString::to_string)
            .collect();

        let insert_line = rendered
            .iter()
            .find(|l| l.contains("let x"))
            .expect("expected an inserted line containing 'let x'");
        // Two tabs at width 4 = 8 leading spaces.
        assert!(
            insert_line.contains("        let x"),
            "expected tabs expanded to 8 spaces, got: {insert_line}"
        );
        assert!(
            !insert_line.contains('\t'),
            "tab characters must not appear in rendered output"
        );
    }

    #[test]
    fn find_soft_break_returns_none_without_spaces() {
        let spans = vec![Span::raw("abcdefgh")];
        assert_eq!(find_soft_break(&spans, 5), None);
    }

    #[test]
    fn find_soft_break_returns_position_after_last_space() {
        let spans = vec![Span::raw("ab cd ef")];
        // max_col = 7 → chars 0..6: "ab cd e"
        // Spaces at col 2 and 5. Last space at col 5, so return 6.
        assert_eq!(find_soft_break(&spans, 7), Some(6));
    }

    #[test]
    fn find_soft_break_space_at_end_of_window() {
        let spans = vec![Span::raw("abcde fgh")];
        // max_col = 6 → chars 0..5: "abcde ": space at col 5, return 6.
        assert_eq!(find_soft_break(&spans, 6), Some(6));
    }

    #[test]
    fn find_soft_break_space_at_start() {
        let spans = vec![Span::raw(" abcdefgh")];
        // max_col = 5 → chars 0..4: " abcd": space at col 0, return 1.
        assert_eq!(find_soft_break(&spans, 5), Some(1));
    }

    #[test]
    fn find_soft_break_across_multiple_spans() {
        let spans = vec![Span::raw("ab "), Span::raw("cd "), Span::raw("efgh")];
        // Combined: "ab cd efgh". max_col = 8 → chars 0..7: "ab cd ef"
        // Spaces at col 2, 5. Return 6.
        assert_eq!(find_soft_break(&spans, 8), Some(6));
    }

    #[test]
    fn find_soft_break_only_spaces() {
        let spans = vec![Span::raw("     ")];
        // max_col = 3 → chars 0..2: "   ": last space at col 2, return 3.
        assert_eq!(find_soft_break(&spans, 3), Some(3));
    }

    #[test]
    fn find_soft_break_space_just_outside_window() {
        // Space at col 5, but max_col = 5 means we only see cols 0..4.
        let spans = vec![Span::raw("abcde fgh")];
        assert_eq!(find_soft_break(&spans, 5), None);
    }

    #[test]
    fn find_soft_break_with_multibyte_chars() {
        // "a│b cd", where │ is 1 char. Positions: a=0, │=1, b=2, ' '=3, c=4, d=5
        let spans = vec![Span::raw("a│b cd")];
        assert_eq!(find_soft_break(&spans, 5), Some(4));
    }

    #[test]
    fn split_spans_at_boundary() {
        let spans = vec![Span::raw("abc"), Span::raw("defgh")];

        // Split at span boundary (col 3).
        let (left, right) = split_spans_at(&spans, 3);
        let left_text: String = left.iter().map(|s| s.content.as_ref()).collect();
        let right_text: String = right.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(left_text, "abc");
        assert_eq!(right_text, "defgh");
    }

    #[test]
    fn split_spans_at_mid_span() {
        let spans = vec![Span::raw("abcdefgh")];

        // Split in the middle (col 5).
        let (left, right) = split_spans_at(&spans, 5);
        let left_text: String = left.iter().map(|s| s.content.as_ref()).collect();
        let right_text: String = right.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(left_text, "abcde");
        assert_eq!(right_text, "fgh");
    }

    #[test]
    fn split_spans_preserves_style() {
        let style = Style::default().fg(Color::Red);
        let spans = vec![Span::styled("abcdef", style)];

        let (left, right) = split_spans_at(&spans, 3);
        assert_eq!(left[0].style, style);
        assert_eq!(right[0].style, style);
        assert_eq!(left[0].content.as_ref(), "abc");
        assert_eq!(right[0].content.as_ref(), "def");
    }

    #[test]
    fn split_spans_with_multibyte_chars() {
        // │ is U+2502 (3 bytes, 1 display column when counted by chars).
        let spans = vec![Span::raw("a│b")];

        let (left, right) = split_spans_at(&spans, 2);
        let left_text: String = left.iter().map(|s| s.content.as_ref()).collect();
        let right_text: String = right.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(left_text, "a│");
        assert_eq!(right_text, "b");
    }

    #[test]
    fn wrap_diff_lines_no_wrap_needed() {
        let lines = vec![Line::from(vec![
            Span::raw("123 "),
            Span::raw("│"),
            Span::raw(" content"),
        ])];
        // Total width is "123 │ content" = 14 chars. Width of 20 means no wrap.
        let wrapped = wrap_diff_lines(&lines, 20, 5);
        assert_eq!(wrapped.len(), 1);
        assert_eq!(wrapped[0].to_string(), "123 │ content");
    }

    #[test]
    fn wrap_diff_lines_wraps_with_gutter_indent() {
        // Gutter = "12 " (3 cols), content = "abcdefghij" (10 cols), total = 13
        let lines = vec![Line::from(vec![Span::raw("12 "), Span::raw("abcdefghij")])];
        // Total width 8, gutter 3 → content width 5 → "abcde" + "fghij"
        let wrapped = wrap_diff_lines(&lines, 8, 3);
        assert_eq!(wrapped.len(), 2);
        assert_eq!(wrapped[0].to_string(), "12 abcde");
        assert_eq!(wrapped[1].to_string(), "   fghij");
    }

    #[test]
    fn wrap_diff_lines_multiple_wraps() {
        // Gutter = "G" (1 col), content = "abcdefghijkl" (12 cols)
        let lines = vec![Line::from(vec![Span::raw("G"), Span::raw("abcdefghijkl")])];
        // Total width 5, gutter 1 → content width 4 → 3 visual lines
        let wrapped = wrap_diff_lines(&lines, 5, 1);
        assert_eq!(wrapped.len(), 3);
        assert_eq!(wrapped[0].to_string(), "Gabcd");
        assert_eq!(wrapped[1].to_string(), " efgh");
        assert_eq!(wrapped[2].to_string(), " ijkl");
    }

    #[test]
    fn wrap_diff_lines_preserves_separator_on_continuation() {
        // Realistic gutter: "1 2 " (numbers) + "│" (sep) + "+content_that_is_long"
        let gutter_style = Style::default().fg(Color::Gray);
        let sep_style = Style::default().fg(Color::DarkGray);
        let lines = vec![Line::from(vec![
            Span::styled("1 2 ", gutter_style),
            Span::styled("│", sep_style),
            Span::raw("+abcdefghijklmno"),
        ])];
        // gutter_width = 6 (4 for numbers + 1 for │ + 1 for prefix)
        // total_width = 16, content_width = 10
        let wrapped = wrap_diff_lines(&lines, 16, 6);
        assert_eq!(wrapped.len(), 2);
        assert_eq!(wrapped[0].to_string(), "1 2 │+abcdefghij");
        // Continuation: blanked numbers, │ preserved, space for prefix
        assert_eq!(wrapped[1].to_string(), "    │ klmno");
        // Verify the │ span kept its style.
        let cont_spans = &wrapped[1].spans;
        let sep_span = cont_spans.iter().find(|s| s.content.contains('│')).unwrap();
        assert_eq!(sep_span.style, sep_style);
    }

    #[test]
    fn wrap_diff_lines_soft_wraps_at_spaces() {
        // Gutter = "G│" (2 cols), content = "+hello world foobar" (19 cols)
        let lines = vec![Line::from(vec![
            Span::raw("G"),
            Span::raw("│"),
            Span::raw("+hello world foobar"),
        ])];
        // total_width = 14, gutter = 2, content_width = 12
        // First 12 chars of content: "+hello world": last space is at col 6,
        // so soft break after it (col 7): "+hello " on first line,
        // "world foobar" (12 chars, fits) on continuation.
        let wrapped = wrap_diff_lines(&lines, 14, 2);
        assert_eq!(wrapped.len(), 2);
        assert_eq!(wrapped[0].to_string(), "G│+hello ");
        assert_eq!(wrapped[1].to_string(), " │world foobar");
    }

    #[test]
    fn wrap_diff_lines_soft_wraps_with_multibyte() {
        // Content has multi-byte │ mixed with spaces.
        // Gutter = "G" (1 col), content = "a│b cdef ghij" (13 chars)
        let lines = vec![Line::from(vec![Span::raw("G"), Span::raw("a│b cdef ghij")])];
        // total_width = 8, gutter = 1, content_width = 7
        // First 7 chars: "a│b cde": space at col 3, soft break → take 4
        // "a│b " on first line, remaining "cdef ghij" (9 chars)
        // Next 7 chars: "cdef gh": space at col 4, soft break → take 5
        // "cdef " second line, remaining "ghij" (4 chars, fits)
        let wrapped = wrap_diff_lines(&lines, 8, 1);
        assert_eq!(wrapped.len(), 3);
        assert_eq!(wrapped[0].to_string(), "Ga│b ");
        assert_eq!(wrapped[1].to_string(), " cdef ");
        assert_eq!(wrapped[2].to_string(), " ghij");
    }

    #[test]
    fn wrap_diff_lines_hard_breaks_without_spaces() {
        // No spaces in content → must hard-break.
        let lines = vec![Line::from(vec![Span::raw("G"), Span::raw("abcdefghijkl")])];
        let wrapped = wrap_diff_lines(&lines, 5, 1);
        assert_eq!(wrapped.len(), 3);
        assert_eq!(wrapped[0].to_string(), "Gabcd");
        assert_eq!(wrapped[1].to_string(), " efgh");
        assert_eq!(wrapped[2].to_string(), " ijkl");
    }

    /// The wrapper measured a line in display columns and then cut it by
    /// character count, so a CJK line came out at twice the width it was
    /// measured for: the rows overflowed, the renderer truncated them, and a
    /// third of the content was gone. Both paths, since they are one wrapper.
    #[test]
    fn wrap_diff_lines_cuts_wide_characters_by_display_columns() {
        let text: String = "漢".repeat(30);
        for (total_width, gutter_width) in [(20usize, 0usize), (26, 6)] {
            let line = if gutter_width > 0 {
                Line::from(vec![Span::raw("  1 │ "), Span::raw(text.clone())])
            } else {
                Line::from(text.clone())
            };
            let wrapped = wrap_diff_lines(&[line], total_width, gutter_width);

            assert_eq!(
                wrapped.len(),
                3,
                "sixty columns of content in twenty is three rows (gutter \
                 {gutter_width}): {:?}",
                wrapped
                    .iter()
                    .map(std::string::ToString::to_string)
                    .collect::<Vec<_>>()
            );
            for row in &wrapped {
                assert!(
                    row.width() <= total_width,
                    "a row measured {} columns in {total_width} (gutter \
                     {gutter_width}): {:?}",
                    row.width(),
                    row.to_string()
                );
            }
            let rejoined: String = wrapped
                .iter()
                .map(std::string::ToString::to_string)
                .collect::<String>()
                .replace("  1 │ ", "")
                .replace("    │ ", "");
            assert_eq!(
                rejoined, text,
                "nothing may be lost (gutter {gutter_width})"
            );
        }
    }

    #[test]
    fn wrap_diff_lines_with_zero_gutter_wraps_at_the_full_width() {
        let lines = vec![Line::from("abcdefghijklmno")];
        let wrapped = wrap_diff_lines(&lines, 5, 0);
        assert_eq!(wrapped.len(), 3);
        assert_eq!(wrapped[0].to_string(), "abcde");
        assert_eq!(wrapped[1].to_string(), "fghij");
        assert_eq!(wrapped[2].to_string(), "klmno");
    }

    /// The exact rows a long line produces with no gutter, recorded rather than
    /// described. One wrapper answers for both the paragraph's wrapping and the
    /// measure, and this is the answer.
    #[test]
    fn wrap_diff_lines_with_zero_gutter_pins_a_long_line_with_spaces() {
        let line = Line::from("    indented words here supercalifragilistic tail   ");
        let wrapped: Vec<String> = wrap_diff_lines(&[line], 16, 0)
            .iter()
            .map(std::string::ToString::to_string)
            .collect();
        assert_eq!(
            wrapped,
            vec![
                // Leading indent kept, break after the last space that fits.
                "    indented ",
                "words here ",
                // A word longer than the row has no space to break at, so it is
                // cut at the width.
                "supercalifragili",
                "stic tail   ",
            ]
        );
    }

    #[test]
    fn wrap_diff_lines_leaves_a_fitting_line_alone_with_zero_gutter() {
        let lines = vec![Line::from("short")];
        let wrapped = wrap_diff_lines(&lines, 10, 0);
        assert_eq!(wrapped.len(), 1);
        assert_eq!(wrapped[0].to_string(), "short");
    }

    #[test]
    fn gutter_width_matches_line_numbers() {
        let dir = setup_text_repo("gw.txt", "aaa\n", "aaa\nbbb\n");
        let cache = SyntaxCache::new();

        let with_ln = git_diff(
            dir.path(),
            "gw.txt",
            &AppTheme::default_dark(),
            &cache,
            LineNumbers::Shown,
            4,
        )
        .unwrap();
        // Max line is 2, so ln_width = 1. gutter_width = 2*1 + 4 = 6.
        assert_eq!(with_ln.gutter_width, 6);

        let without_ln = git_diff(
            dir.path(),
            "gw.txt",
            &AppTheme::default_dark(),
            &cache,
            LineNumbers::Hidden,
            4,
        )
        .unwrap();
        assert_eq!(without_ln.gutter_width, 0);
    }

    #[test]
    fn the_size_verdict_takes_the_worse_of_bytes_and_lines() {
        let small = b"one\ntwo\n".as_slice();
        assert_eq!(diff_size_verdict(small, small), DiffSizeVerdict::Full);

        // Over the byte threshold on one side alone, with almost no lines.
        let wide = vec![b'x'; DIFF_PLAIN_ABOVE_BYTES + 1];
        assert_eq!(diff_size_verdict(&wide, b""), DiffSizeVerdict::Plain);

        // Over the line threshold, comfortably under the byte one.
        let tall = b"x\n".repeat(DIFF_PLAIN_ABOVE_LINES + 1);
        assert!(tall.len() < DIFF_PLAIN_ABOVE_BYTES);
        assert_eq!(diff_size_verdict(&tall, b""), DiffSizeVerdict::Plain);

        // The two sides are summed, so neither alone has to cross the line.
        let half = b"x\n".repeat(DIFF_PLAIN_ABOVE_LINES / 2 + 1);
        assert_eq!(diff_size_verdict(&half, &half), DiffSizeVerdict::Plain);

        let huge = b"x\n".repeat(DIFF_REFUSE_ABOVE_LINES + 1);
        assert_eq!(diff_size_verdict(&huge, b""), DiffSizeVerdict::TooLarge);
    }

    #[test]
    fn a_last_line_with_no_newline_still_counts() {
        assert_eq!(count_lines(b""), 0);
        assert_eq!(count_lines(b"one\n"), 1);
        assert_eq!(count_lines(b"one"), 1);
        assert_eq!(count_lines(b"one\ntwo"), 2);
    }

    /// Below both thresholds the diff is highlighted, so a line of Rust comes
    /// back as several differently-styled spans rather than one.
    #[test]
    fn a_small_file_is_still_syntax_highlighted() {
        let dir = setup_text_repo("small.rs", "fn main() {}\n", "fn main() { let x = 1; }\n");
        let cache = SyntaxCache::new();

        let output = git_diff(
            dir.path(),
            "small.rs",
            &AppTheme::default_dark(),
            &cache,
            LineNumbers::Hidden,
            4,
        )
        .unwrap();

        let inserted = output
            .lines
            .iter()
            .find(|line| line.to_string().starts_with('+') && line.to_string().contains("let"))
            .expect("the added line");
        assert!(
            inserted.spans.len() > 2,
            "a highlighted line of Rust is split into token spans, got {:?}",
            inserted.spans
        );
    }

    /// Past the line threshold the token colors go away and the added/removed
    /// coloring stays: the line is one span carrying its `+` prefix.
    #[test]
    fn a_file_past_the_line_threshold_is_diffed_without_highlighting() {
        let base: String = "let value = 1;\n".repeat(DIFF_PLAIN_ABOVE_LINES / 2 + 10);
        let changed = format!("{base}let extra = 2;\n");
        assert!(
            base.len() + changed.len() < DIFF_PLAIN_ABOVE_BYTES,
            "this fixture must cross the LINE threshold and no other"
        );
        let dir = setup_text_repo("big.rs", &base, &changed);
        let cache = SyntaxCache::new();

        let output = git_diff(
            dir.path(),
            "big.rs",
            &AppTheme::default_dark(),
            &cache,
            LineNumbers::Hidden,
            4,
        )
        .unwrap();

        let inserted = output
            .lines
            .iter()
            .find(|line| line.to_string().starts_with("+let extra"))
            .expect("the added line");
        assert_eq!(
            inserted.spans.len(),
            1,
            "an unhighlighted line is one span, got {:?}",
            inserted.spans
        );
        assert_eq!(inserted.spans[0].content, "+let extra = 2;");
        assert_eq!(
            inserted.spans[0].style.fg,
            Some(AppTheme::default_dark().diff_add),
            "the added coloring survives losing the syntax highlighting"
        );
    }

    /// Past the hard cap dux says so in the pane rather than holding a worker
    /// thread for minutes on a diff nobody can read anyway.
    #[test]
    fn a_file_past_the_hard_cap_shows_the_head_and_the_banner() {
        // Both sides rewritten line for line, so the pair is past the hard cap
        // AND git's own patch is far longer than the head cap.
        let lines = DIFF_REFUSE_ABOVE_LINES / 2 + 1;
        let base = (0..lines).fold(String::new(), |mut text, i| {
            let _ = writeln!(text, "old {i}");
            text
        });
        // Every other line rewritten, so the patch interleaves its removals and
        // its additions rather than emitting one whole side before the other.
        let changed: String = (0..lines)
            .map(|i| {
                if i % 2 == 0 {
                    format!("old {i}\n")
                } else {
                    format!("new {i}\n")
                }
            })
            .collect();
        let dir = setup_text_repo("huge.txt", &base, &changed);
        let cache = SyntaxCache::new();

        let output = git_diff(
            dir.path(),
            "huge.txt",
            &AppTheme::default_dark(),
            &cache,
            LineNumbers::Hidden,
            4,
        )
        .unwrap();

        let rendered: Vec<String> = output
            .lines
            .iter()
            .map(std::string::ToString::to_string)
            .collect();
        assert!(
            !rendered
                .iter()
                .any(|line| line.contains("File too large to diff.")),
            "the pane shows the head instead of refusing, got {:?}",
            &rendered[..rendered.len().min(6)]
        );
        assert!(
            rendered.iter().any(|line| line.starts_with("-old ")),
            "the removed lines are there, got {:?}",
            &rendered[..rendered.len().min(12)]
        );
        assert!(
            rendered.iter().any(|line| line.starts_with("+new ")),
            "the added lines are there, got {:?}",
            &rendered[..rendered.len().min(12)]
        );
        assert_eq!(
            rendered.len(),
            dux_core::diff::DIFF_HEAD_MAX_LINES + 1,
            "the head plus its banner, and nothing else"
        );
        // The banner LEADS: nobody scrolls four thousand rows to find out the
        // diff was cut.
        let banner = rendered.first().expect("a banner line");
        assert!(
            banner.starts_with("Diff cut here: showing the first 4,000 of "),
            "got {banner:?}"
        );
        assert!(
            banner.ends_with("Open the file in your editor or run git diff to see the rest."),
            "got {banner:?}"
        );
        assert_eq!(output.gutter_width, 0);
    }

    /// A removed SQL comment is printed `--- foo`, which is exactly what the
    /// old-side file header looks like. Past the first `@@` it is content, and
    /// painting it as chrome loses the removal colour the reader is there for.
    #[test]
    fn a_removed_sql_comment_past_the_first_hunk_is_content_not_a_header() {
        let theme = AppTheme::default_dark();
        let mut in_header = true;
        let styles: Vec<Style> = [
            "diff --git a/q.sql b/q.sql",
            "--- a/q.sql",
            "+++ b/q.sql",
            "@@ -1,2 +1,2 @@",
            "--- the old comment",
            "+++ the new one",
        ]
        .iter()
        .map(|line| patch_line(line, &theme, &mut in_header).spans[0].style)
        .collect();

        let header = Style::default()
            .fg(theme.diff_file_header)
            .add_modifier(Modifier::BOLD);
        assert_eq!(styles[1], header, "the real old-side header");
        assert_eq!(styles[2], header, "the real new-side header");
        assert_eq!(
            styles[4],
            Style::default()
                .fg(theme.diff_remove)
                .bg(theme.diff_remove_bg),
            "a removed line, not a header"
        );
        assert_eq!(
            styles[5],
            Style::default().fg(theme.diff_add).bg(theme.diff_add_bg),
            "an added line, not a header"
        );
    }

    /// A file whose committed blob is already past [`DIFF_REFUSE_ABOVE_BYTES`] is
    /// judged by its object header, not by its content: here the blob has lost
    /// everything past the header, so a read of it cannot answer with content,
    /// and the pane still says which sizes it refused.
    #[test]
    fn a_committed_file_past_the_limit_is_judged_without_reading_its_blob() {
        use std::os::unix::fs::PermissionsExt;

        let dir = setup_text_repo("big.txt", "small\n", "small\n");
        let repo = dir.path();
        let git = |args: &[&str]| {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(repo)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let big = vec![b'a'; DIFF_REFUSE_ABOVE_BYTES + 1];
        std::fs::write(repo.join("big.txt"), &big).unwrap();
        git(&["add", "big.txt"]);
        git(&["commit", "-m", "big"]);
        let oid = git(&["rev-parse", "HEAD:big.txt"]);
        let object = repo
            .join(".git")
            .join("objects")
            .join(&oid[..2])
            .join(&oid[2..]);
        // The committed blob keeps only enough to hold its header: `cat-file -s`
        // still answers, while `cat-file -p` cannot produce the content.
        let head: Vec<u8> = std::fs::read(&object)
            .unwrap()
            .into_iter()
            .take(256)
            .collect();
        std::fs::set_permissions(&object, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::write(&object, head).unwrap();
        std::fs::remove_file(repo.join("big.txt")).unwrap();

        let output = git_diff(
            repo,
            "big.txt",
            &AppTheme::default_dark(),
            &SyntaxCache::new(),
            LineNumbers::Hidden,
            4,
        )
        .unwrap();

        let rendered: Vec<String> = output
            .lines
            .iter()
            .map(std::string::ToString::to_string)
            .collect();
        assert!(
            rendered
                .iter()
                .any(|line| line.contains("File too large to diff.")),
            "the pane must refuse it by size, got {:?}",
            &rendered[..rendered.len().min(6)]
        );
        assert!(
            rendered
                .iter()
                .any(|line| line.contains(&format!("Old size: {} bytes", big.len()))),
            "the refusal must carry the committed blob's size, got {:?}",
            &rendered[..rendered.len().min(6)]
        );
    }

    /// A pair past the cap whose patch still fits under the head cap shows the
    /// whole patch and no banner: the cut sentence is only true when it is.
    #[test]
    fn a_file_past_the_hard_cap_with_a_short_patch_gets_no_banner() {
        let base: String = "x\n".repeat(DIFF_REFUSE_ABOVE_LINES + 1);
        let changed = format!("{base}y\n");
        let dir = setup_text_repo("huge.txt", &base, &changed);
        let cache = SyntaxCache::new();

        let output = git_diff(
            dir.path(),
            "huge.txt",
            &AppTheme::default_dark(),
            &cache,
            LineNumbers::Hidden,
            4,
        )
        .unwrap();

        let rendered: Vec<String> = output
            .lines
            .iter()
            .map(std::string::ToString::to_string)
            .collect();
        assert!(
            rendered.iter().any(|line| line.starts_with("+y")),
            "got {rendered:?}"
        );
        assert!(
            !rendered.iter().any(|line| line.contains("Diff cut here")),
            "nothing was cut, so nothing says it was: {rendered:?}"
        );
    }

    /// The worker path is the only way in from the app, so it has to produce
    /// exactly what the direct call does, tagged with the request that asked.
    #[test]
    fn the_worker_posts_the_answer_back_tagged_with_its_request() {
        let dir = setup_text_repo("worker.txt", "aaa\n", "aaa\nbbb\n");
        let key = DiffRequestKey {
            worktree_path: dir.path().to_string_lossy().to_string(),
            rel_path: "worker.txt".to_string(),
            source: DiffSource::Git,
            show_line_numbers: true,
            tab_width: 4,
            seq: 7,
        };
        let (tx, rx) = std::sync::mpsc::channel();

        spawn_diff_job(
            key.clone(),
            &AppTheme::default_dark(),
            std::sync::Arc::new(SyntaxCache::new()),
            tx,
            || Ok(()),
        );

        let answer = rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the worker answers");
        assert_eq!(answer.key, key);
        let output = answer.result.expect("a diff");
        assert_eq!(output.gutter_width, 6);
        assert!(
            output
                .lines
                .iter()
                .any(|line| line.to_string().contains("+bbb"))
        );
    }

    #[test]
    fn size_lines_count_a_single_byte() {
        let theme = AppTheme::default_dark();
        let rendered: Vec<String> = binary_diff_output("image.bin", 1, 2, &theme)
            .lines
            .iter()
            .map(std::string::ToString::to_string)
            .collect();
        assert!(rendered.iter().any(|line| line == "Old size: 1 byte"));
        assert!(rendered.iter().any(|line| line == "New size: 2 bytes"));

        let rendered: Vec<String> =
            too_large_diff_output(DiffSource::Git, "image.bin", 1, 2, &theme)
                .lines
                .iter()
                .map(std::string::ToString::to_string)
                .collect();
        assert!(rendered.iter().any(|line| line == "Old size: 1 byte"));
        assert!(rendered.iter().any(|line| line == "New size: 2 bytes"));
    }
}
