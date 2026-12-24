use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};

use crate::config::{self, Config, DuxPaths};
use crate::config_spec::{config_flags, has_flag};
use crate::git;
use crate::keybindings::RuntimeBindings;
use crate::logger;
use crate::storage::SessionStore;
use dux_core::text::{count_of, count_of_with};

// CLI dispatch

/// Whether the arguments after `dux config` ask for help: `-h` or `--help`
/// anywhere, except after a literal `--`, where words are a value's.
pub(crate) fn asks_for_help(args: &[String]) -> bool {
    args.iter()
        .take_while(|a| a.as_str() != "--")
        .any(|a| a == "-h" || a == "--help")
}

/// Whether `dux config regenerate` or `restore-docs` writes the file or only
/// previews what it would write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConfigRewrite {
    /// Show the diff and say how to apply it.
    Preview,
    /// `--yes`: write the file.
    Apply,
}

/// How much `dux config reset` removes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResetScope {
    /// The config, logs and remotes only.
    ConfigOnly,
    /// `--all`: the agent data too.
    Everything,
}

/// What `dux config diff` prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiffForm {
    /// The structural summary that is safe to paste.
    Summary,
    /// `--raw`: the whole file.
    Raw,
}

/// Standard output, or any writer, carrying a config command's result; a write
/// it cannot make fails with [`PrintFailed`], which [`finish_config`] reports as a print failure.
pub(crate) struct ResultOut<W>(pub(crate) W);

impl<W: std::io::Write> std::io::Write for ResultOut<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf).map_err(PrintFailed::wrap)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush().map_err(PrintFailed::wrap)
    }
}

/// The marker inside a write error [`ResultOut`] returns: the result could not
/// be printed.
#[derive(Debug)]
struct PrintFailed(std::io::Error);

impl PrintFailed {
    /// `error`, of the same kind, marked as a failure to print the result.
    fn wrap(error: std::io::Error) -> std::io::Error {
        std::io::Error::new(error.kind(), Self(error))
    }
}

impl std::fmt::Display for PrintFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for PrintFailed {}

/// How a config command ends: a print failure whose reader went away (`| head`)
/// ends quietly, any other print failure is said and fails, and every other error is the command's own.
pub(crate) fn finish_config(result: Result<()>) -> Result<()> {
    let Err(error) = result else {
        return Ok(());
    };
    let printed = error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
        .find(|io| {
            io.get_ref()
                .is_some_and(<dyn std::error::Error + Send + Sync>::is::<PrintFailed>)
        });
    match printed {
        Some(io) => match dux_core::client::print_failure(io) {
            None => Ok(()),
            Some(failed) => Err(failed.into()),
        },
        None => Err(error),
    }
}

pub(crate) fn run(args: &[String], paths: &DuxPaths) -> Result<()> {
    let mut out = ResultOut(std::io::stdout());
    let sub = args.first().map_or("", std::string::String::as_str);
    match sub {
        "reset" => {
            let all = has_flag("reset", &args[1..], "--all");
            reject_unknown_flags(&args[1..], config_flags(sub))?;
            run_reset(
                paths,
                if all {
                    ResetScope::Everything
                } else {
                    ResetScope::ConfigOnly
                },
                &mut ResetReport::terminal(),
            )
        }
        "diff" => {
            let raw = has_flag("diff", &args[1..], "--raw");
            reject_unknown_flags(&args[1..], config_flags(sub))?;
            run_diff(
                paths,
                if raw {
                    DiffForm::Raw
                } else {
                    DiffForm::Summary
                },
                &mut out,
            )
        }
        "regenerate" => {
            let yes = has_flag("regenerate", &args[1..], "--yes");
            let held_back = if has_flag("regenerate", &args[1..], "--show") {
                dux_core::config_keys::HeldBack::Shown
            } else {
                dux_core::config_keys::HeldBack::Masked
            };
            reject_unknown_flags(&args[1..], config_flags(sub))?;
            run_regenerate(
                paths,
                if yes {
                    ConfigRewrite::Apply
                } else {
                    ConfigRewrite::Preview
                },
                held_back,
                &mut out,
            )
        }
        "restore-docs" => {
            let yes = has_flag("restore-docs", &args[1..], "--yes");
            let held_back = if has_flag("restore-docs", &args[1..], "--show") {
                dux_core::config_keys::HeldBack::Shown
            } else {
                dux_core::config_keys::HeldBack::Masked
            };
            reject_unknown_flags(&args[1..], config_flags(sub))?;
            run_restore_docs(
                paths,
                if yes {
                    ConfigRewrite::Apply
                } else {
                    ConfigRewrite::Preview
                },
                held_back,
                &mut out,
            )
        }
        "path" => {
            writeln!(out, "{}", paths.config_path.display())?;
            Ok(())
        }
        "get" => crate::config_cli::run_get(&args[1..], paths, &mut out, &mut std::io::stderr()),
        "set" => crate::config_cli::run_set(
            &args[1..],
            paths,
            &mut crate::config_cli::TerminalSecrets,
            &mut out,
        ),
        "" | "--help" | "-h" => print_config_help(&mut out),
        other => bail!("unknown config subcommand: {other}\nRun `dux config --help` for usage."),
    }
}

fn reject_unknown_flags(args: &[String], known: &[&str]) -> Result<()> {
    for arg in args {
        if arg.starts_with('-') && !known.contains(&arg.as_str()) {
            bail!("unknown flag: {arg}");
        }
    }
    Ok(())
}

/// `dux config --help`: the description of `dux config` and then of each of
/// its subcommands in full, so one help holds every flag and warning.
fn print_config_help(out: &mut dyn std::io::Write) -> Result<()> {
    let mut command = crate::config_spec::config_command();
    command.build();
    let about = command.get_about().map_or_default(ToString::to_string);
    let mut about = about.chars();
    let lowered: String = about
        .next()
        .map_or_default(|first| first.to_lowercase().chain(about).collect());
    let root = command
        .clone()
        .help_template("{usage-heading} {usage}\n\n{all-args}")
        .render_long_help()
        .to_string();
    write!(out, "dux config: {lowered}\n\n{}", root.trim_end())?;
    for sub in command.get_subcommands_mut() {
        write!(out, "\n\n{}", sub.render_long_help().to_string().trim_end())?;
    }
    writeln!(out)?;
    Ok(())
}

// dux config reset

/// A folder or program in the way of the factory reset, and why.
#[derive(Debug)]
struct ResetLeftover {
    path: PathBuf,
    reason: String,
    /// Where another filesystem is mounted in `path`, when that is what stopped
    /// the reset.
    mounted: Option<PathBuf>,
}

/// Why `reset --all` deleted nothing: something still runs, or a check had no
/// answer. Carried as the command's error, so it prints once and exits 1.
#[derive(Debug, Default)]
struct ResetRefused {
    running: Vec<ResetLeftover>,
    /// The whole reason, way forward included, when the refusal is not about
    /// a program found running.
    unknown: Option<String>,
}

impl ResetRefused {
    fn unknown(reason: impl std::fmt::Display) -> Self {
        Self {
            running: Vec::new(),
            unknown: Some(format!(
                "could not check which programs are still running: {reason}. Fix that and run \
                 the reset again, or delete the files yourself."
            )),
        }
    }

    /// The folder `silent` of an agent or project did not answer, and no run of dux
    /// learned where it leads, so it may lead into any folder the reset would remove.
    fn unheard_folder(silent: &Path) -> Self {
        Self {
            running: Vec::new(),
            unknown: Some(format!(
                "the folder {} did not answer, and dux has never learned where it leads, so it \
                 may lead into a folder the reset would remove. Check that the drive or network \
                 share it is on is connected, then run the reset again.",
                silent.display()
            )),
        }
    }

    /// The session database could not say which folders under the worktrees root
    /// are the user's; deleting it by hand is the way past once the root holds nothing of the user's.
    fn unreadable_records(
        problem: impl std::fmt::Display,
        paths: &DuxPaths,
        error: impl std::fmt::Display,
    ) -> Self {
        let db = paths.sessions_db_path.display();
        let worktrees = paths.worktrees_root.display();
        Self {
            running: Vec::new(),
            unknown: Some(format!(
                "{problem}, so dux cannot tell which folders under {worktrees} are yours \
                 ({error}). To reset anyway, quit dux and anything it started, move anything of \
                 yours out of {worktrees} (a project kept inside it would be removed with it), \
                 delete {db} yourself, and run the reset again."
            )),
        }
    }
}

impl std::fmt::Display for ResetRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(reason) = &self.unknown {
            return write!(f, "dux config reset --all deleted nothing: {reason}");
        }
        write!(
            f,
            "dux config reset --all deleted nothing: something is still running. Stop what is \
             listed, then run the reset again."
        )?;
        for program in &self.running {
            write!(f, "\n  {}: {}", program.path.display(), program.reason)?;
        }
        Ok(())
    }
}

impl std::error::Error for ResetRefused {}

/// Why `reset --all` stopped part-way: a folder could not be removed, and
/// nothing after it, the database and the config included, was touched.
#[derive(Debug)]
struct ResetFailed {
    removed: Vec<PathBuf>,
    failed: ResetLeftover,
}

impl std::fmt::Display for ResetFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "dux config reset --all stopped part-way: {} could not be removed ({}). The \
             database and the config were kept.",
            self.failed.path.display(),
            self.failed.reason
        )?;
        if self.removed.is_empty() {
            write!(f, " Nothing was removed before it.")?;
        } else {
            write!(f, " Already removed:")?;
            for path in &self.removed {
                write!(f, "\n  {}", path.display())?;
            }
        }
        if let Some(mounted) = &self.failed.mounted {
            let at = if mounted.as_os_str().is_empty() {
                self.failed.path.clone()
            } else {
                self.failed.path.join(mounted)
            };
            write!(
                f,
                "\nUnmount the filesystem mounted at {}, then run the reset again.",
                at.display()
            )?;
        } else {
            write!(
                f,
                "\nSomething may still be using it: stop whatever is running there, then delete it \
                 yourself (if git still lists it as a worktree of its project, run `git worktree \
                 remove --force -- {}` in that project's folder) and run the reset again.",
                self.failed.path.display()
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for ResetFailed {}

/// Where `dux config reset` reports as it goes: what it removed on `out`, its
/// warnings on `err`.
struct ResetReport {
    out: Box<dyn std::io::Write>,
    err: Box<dyn std::io::Write>,
}

impl ResetReport {
    fn terminal() -> Self {
        Self {
            out: Box::new(std::io::stdout()),
            err: Box::new(std::io::stderr()),
        }
    }

    /// A line of the report. One that cannot be written is dropped: a closed
    /// pipe must not stop a reset half-way through removing things.
    fn say(&mut self, line: std::fmt::Arguments<'_>) {
        let _ = writeln!(self.out, "{line}");
    }

    /// A warning, dropped the same way when standard error is gone.
    fn warn(&mut self, line: std::fmt::Arguments<'_>) {
        let _ = writeln!(self.err, "{line}");
    }
}

/// Says that a log the reset would otherwise remove was kept because it is
/// not plainly inside the config folder.
fn report_left_outside(path: &Path, root: &Path, report: &mut ResetReport) {
    report.say(format_args!(
        "left {} alone: it is outside the config folder {}, or reached through a \
         symlinked folder, so dux does not delete it. Remove it yourself if you want it gone",
        path.display(),
        root.display()
    ));
}

fn run_reset(paths: &DuxPaths, scope: ResetScope, report: &mut ResetReport) -> Result<()> {
    let (log_path, server_log_path) = resolve_reset_log_paths(paths);

    if scope == ResetScope::Everything {
        reset_agent_data(paths, report)?;
    }

    // Only from inside the config folder: a log path that leaves it, by an
    // absolute name, a `..` or a symlinked folder, is the user's to delete.
    if is_plainly_inside(&log_path, &paths.root) {
        if let Err(error) = remove_file_with_message(&log_path, report) {
            report.warn(format_args!("warning: {error}"));
        }
        prune_empty_ancestors(&log_path, &paths.root)?;
    } else {
        report_left_outside(&log_path, &paths.root, report);
    }
    if is_plainly_inside(&server_log_path, &paths.root) {
        // A log that will not go is a warning, never a reason to keep the config.
        for copy in logger::rotated_copies_of(&server_log_path)
            .into_iter()
            .chain([server_log_path.clone()])
        {
            if let Err(error) = remove_file_with_message(&copy, report) {
                report.warn(format_args!("warning: {error}"));
            }
        }
        prune_empty_ancestors(&server_log_path, &paths.root)?;
    } else {
        report_left_outside(&server_log_path, &paths.root, report);
    }
    remove_file_with_message(&paths.root.join("remotes.toml"), report)?;
    remove_file_with_message(&paths.root.join("remotes.toml.lock"), report)?;
    // Unlinking a config kept in a dotfiles repository leaves the file it
    // points at, with its password hash and `[env]` values, where it was.
    let linked_config = fs::read_link(&paths.config_path).ok();
    remove_file_with_message(&paths.config_path, report)?;
    if let Some(linked_config) = linked_config {
        report.say(format_args!(
            "left {} alone: {} was a symbolic link to it, and dux removed only the link. \
             Remove it yourself if you want it gone",
            linked_config.display(),
            paths.config_path.display()
        ));
    }
    prune_empty_ancestors(&paths.config_path, &paths.root)?;

    // The lockfile (`dux.lock`) stays: unlinking it while holding the flock would
    // orphan the inode, so a new process could flock a fresh file at the same path and break single-instance.
    remove_root_if_empty_with_message(&paths.root, report)?;
    report.say(format_args!("reset complete"));
    Ok(())
}

// dux config diff

/// Refuse when config.toml is a symlink to a file that is gone: that is not "no
/// config file yet", and reading it as one would answer wrongly about the user's config.
fn refuse_dangling_config_link(paths: &DuxPaths) -> Result<()> {
    if let Some(target) = dux_core::config::dangling_link_target(&paths.config_path) {
        bail!(
            "{} is a symbolic link to {}, which does not exist, so there is no config file to \
             read; nothing was changed. Restore {} or point the link at your config file.",
            paths.config_path.display(),
            target.display(),
            target.display()
        );
    }
    Ok(())
}

fn run_diff(paths: &DuxPaths, form: DiffForm, out: &mut dyn std::io::Write) -> Result<()> {
    refuse_dangling_config_link(paths)?;
    if !paths.config_path.exists() {
        writeln!(
            out,
            "no config file found at {}",
            paths.config_path.display()
        )?;
        return Ok(());
    }

    let current_raw =
        fs::read_to_string(&paths.config_path).with_context_path(&paths.config_path)?;
    let mut current: Config = toml::from_str(&current_raw).map_err(|e| {
        anyhow!(
            "{}: {}",
            paths.config_path.display(),
            dux_core::config::describe_toml_error(&current_raw, &e)
        )
    })?;
    // The text it was read from, so a name the summary may not print is
    // placed by its line.
    current.source_text = dux_core::config::SourceText::of(&current_raw);
    // An unset path default and the path a first start writes for it are the
    // same setting.
    config::resolve_path_defaults(&mut current, paths);
    let baseline = config::first_config(paths);

    if form == DiffForm::Raw {
        run_diff_raw(&current, &baseline, out)
    } else {
        run_diff_summary(&current, &baseline, out)
    }
}

fn run_diff_raw(current: &Config, baseline: &Config, out: &mut dyn std::io::Write) -> Result<()> {
    write!(out, "{}", raw_diff_text_against(current, baseline))?;
    Ok(())
}

/// What `dux config diff --raw` prints for `current` against the defaults.
#[cfg(test)]
pub(crate) fn raw_diff_text(current: &Config) -> String {
    raw_diff_text_against(current, &Config::default())
}

fn raw_diff_text_against(current: &Config, baseline: &Config) -> String {
    let bindings = RuntimeBindings::from_keys_config(&current.keys);
    let default_rendered =
        config::render_config_with(baseline, &RuntimeBindings::from_keys_config(&baseline.keys));
    // Re-render current config to normalize it before diffing.
    let current_rendered = render_config_for_diff(current, &bindings);
    if current_rendered == default_rendered {
        return "config matches defaults, so there are no differences\n".to_string();
    }
    unified_diff("default", "current", &default_rendered, &current_rendered)
}

fn run_diff_summary(
    current: &Config,
    baseline: &Config,
    out: &mut dyn std::io::Write,
) -> Result<()> {
    let changes = collect_config_changes_against(current, baseline);
    if changes.is_empty() {
        writeln!(out, "config matches defaults, so there are no differences")?;
    } else {
        for line in &changes {
            writeln!(out, "  {line}")?;
        }
    }
    Ok(())
}

/// Every setting whose current value differs from [`Config::default()`].
#[cfg(test)]
pub(crate) fn collect_config_changes(current: &Config) -> Vec<String> {
    collect_config_changes_against(current, &Config::default())
}

/// Every setting whose current value differs from `baseline`, as display lines,
/// with `env` and `projects` summarized so their values never reach the output.
/// Compares `serde_json` projections (TOML omits `None` fields) of the parsed file, not a normalized load.
fn collect_config_changes_against(current: &Config, baseline: &Config) -> Vec<String> {
    let (Ok(default_json), Ok(current_json)) = (
        serde_json::to_value(baseline),
        serde_json::to_value(current),
    ) else {
        return Vec::new();
    };

    // Every path is printed through the one formatter against the file's own text,
    // so the summary, meant to be pasted, never carries a name that is not a setting name.
    let raw = current.source_text.as_str().unwrap_or_default();
    let mut found: Vec<(String, String)> = Vec::new();
    let mut path: Vec<String> = Vec::new();
    diff_node(raw, &mut found, &mut path, &default_json, &current_json);

    // Map iteration order differs by container, so sort here; sorting on the
    // structural path, not the rendered line, keeps the order a property of the setting.
    found.sort();
    found.into_iter().map(|(_, line)| line).collect()
}

/// What the differ does with one subtree. A setting dux reads and never reports
/// is silent drift, so a sensitive subtree is summarized, never ignored.
enum Policy {
    /// An ordinary settings subtree: descend and report the leaves that differ.
    Recurse,
    /// Report that the subtree changed, never descend, never format its values.
    Summarize(Summary),
}

/// How a summarized subtree describes itself.
enum Summary {
    /// `env: changed`. The bare fact, with no shape to it at all.
    Changed,
    /// `macros: 2 macros configured`, for the given singular and plural nouns.
    Count(&'static str, &'static str),
}

/// How a key present on only one side is reported.
enum MissingStyle {
    /// `providers.foo: (added)` / `(removed)`, for entries that are whole
    /// settings blocks where printing one would be noise.
    Marker,
    /// `keys.quit: (new) -> [ctrl-q]` / `keys.quit: [ctrl-q] -> (removed)`.
    Valued,
}

/// The policy for the subtree at `path`.
fn policy_for(path: &[String]) -> Policy {
    use dux_core::config_keys::SensitiveAuthSetting;
    let segments: Vec<&str> = path.iter().map(String::as_str).collect();
    match segments.as_slice() {
        // Holds API tokens. The value must never reach the terminal, a log, or a
        // pasted bug report, so this reports the fact and nothing else.
        ["env"] => Policy::Summarize(Summary::Changed),
        // An array index is not a stable identity and `ProjectConfig::id` can be generated
        // at deserialize time, so there is no honest per-project path; a project's `env` stays hidden.
        ["projects"] => Policy::Summarize(Summary::Count("project", "projects")),
        // A macro body is arbitrary user prose, often long and multi-line, so count them.
        ["macros"] => Policy::Summarize(Summary::Count("macro", "macros")),
        // The auth settings no summary prints, the list the previews read too.
        _ => match dux_core::config_keys::sensitive_auth_setting(path) {
            Some(SensitiveAuthSetting::PasswordHash) => Policy::Summarize(Summary::Changed),
            Some(SensitiveAuthSetting::BlockedAddresses) => {
                Policy::Summarize(Summary::Count("address", "addresses"))
            }
            None => Policy::Recurse,
        },
    }
}

/// How a key missing from one side of the subtree at `path` is reported.
fn missing_style_for(path: &[String]) -> MissingStyle {
    let segments: Vec<&str> = path.iter().map(String::as_str).collect();
    match segments.as_slice() {
        ["providers"] => MissingStyle::Marker,
        _ => MissingStyle::Valued,
    }
}

fn diff_node(
    raw: &str,
    found: &mut Vec<(String, String)>,
    path: &mut Vec<String>,
    default: &serde_json::Value,
    current: &serde_json::Value,
) {
    if default == current {
        return;
    }

    match policy_for(path) {
        Policy::Summarize(summary) => {
            let dotted = dux_core::config::shown_path(raw, path);
            let line = match summary {
                Summary::Changed => format!("{dotted}: changed"),
                Summary::Count(singular, plural) => {
                    format!(
                        "{dotted}: {} configured",
                        dux_core::text::count_of_with(collection_len(current), singular, plural)
                    )
                }
            };
            found.push((dotted, line));
        }
        Policy::Recurse => {
            if let (
                serde_json::Value::Object(default_map),
                serde_json::Value::Object(current_map),
            ) = (default, current)
            {
                let style = missing_style_for(path);
                let names: BTreeSet<&String> =
                    default_map.keys().chain(current_map.keys()).collect();
                for name in names {
                    path.push(name.clone());
                    match (default_map.get(name), current_map.get(name)) {
                        (Some(d), Some(c)) => diff_node(raw, found, path, d, c),
                        (Some(d), None) => {
                            push_missing(raw, found, path, &style, Side::DefaultOnly, d);
                        }
                        (None, Some(c)) => {
                            push_missing(raw, found, path, &style, Side::CurrentOnly, c);
                        }
                        (None, None) => {}
                    }
                    path.pop();
                }
            } else {
                // Every other shape, arrays included, is one value: `terminal.args` and
                // `server.allowed_hosts` are settings in their own right, not parents of an index.
                let dotted = dux_core::config::shown_path(raw, path);
                let line = format!(
                    "{dotted}: {} -> {}",
                    format_value(raw, path, default),
                    format_value(raw, path, current)
                );
                found.push((dotted, line));
            }
        }
    }
}

/// Which side of the comparison holds a key the other side lacks.
enum Side {
    DefaultOnly,
    CurrentOnly,
}

fn push_missing(
    raw: &str,
    found: &mut Vec<(String, String)>,
    path: &[String],
    style: &MissingStyle,
    side: Side,
    value: &serde_json::Value,
) {
    let dotted = dux_core::config::shown_path(raw, path);
    let line = match (style, side) {
        (MissingStyle::Marker, Side::CurrentOnly) => format!("{dotted}: (added)"),
        (MissingStyle::Marker, Side::DefaultOnly) => format!("{dotted}: (removed)"),
        (MissingStyle::Valued, Side::CurrentOnly) => {
            format!("{dotted}: (new) -> {}", format_value(raw, path, value))
        }
        (MissingStyle::Valued, Side::DefaultOnly) => {
            format!("{dotted}: {} -> (removed)", format_value(raw, path, value))
        }
    };
    found.push((dotted, line));
}

fn collection_len(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::Array(items) => items.len(),
        serde_json::Value::Object(map) => map.len(),
        _ => 0,
    }
}

/// Render one value the way the summary shows it: through the one value printer,
/// so a value under a key the formatter does not name is never printed.
fn format_value(raw: &str, path: &[String], value: &serde_json::Value) -> String {
    use dux_core::config_keys::{NOT_SHOWN, ValueForm, printed_value};
    if dux_core::config::path_is_hidden(path) {
        return NOT_SHOWN.to_string();
    }
    let rendered = match value {
        serde_json::Value::Null => "(unset)".to_string(),
        value => toml::Value::try_from(value)
            .ok()
            .and_then(|value| printed_value(raw, path, &value, ValueForm::Summary))
            .unwrap_or_else(|| NOT_SHOWN.to_string()),
    };
    truncate_display(&rendered, 40)
}

// dux config regenerate

#[expect(
    deprecated,
    reason = "blessed sync-direct: `dux config regenerate` is a CLI-only, one-shot boot tool"
)]
fn run_regenerate(
    paths: &DuxPaths,
    rewrite: ConfigRewrite,
    held_back: dux_core::config_keys::HeldBack,
    out: &mut dyn std::io::Write,
) -> Result<()> {
    let fresh = config::render_first_config(paths);

    if rewrite == ConfigRewrite::Preview {
        refuse_dangling_config_link(paths)?;
        if paths.config_path.exists() {
            let current =
                fs::read_to_string(&paths.config_path).with_context_path(&paths.config_path)?;
            if current == fresh {
                writeln!(
                    out,
                    "config already matches defaults, so there is nothing to do"
                )?;
                return Ok(());
            }
            write!(out, "{}", regenerate_preview(&current, &fresh, held_back))?;
            if let Some(note) = regenerate_password_note(&current) {
                writeln!(out, "\n{note}")?;
            }
            writeln!(
                out,
                "\nRun `dux config regenerate --yes` to overwrite with these defaults."
            )?;
        } else {
            writeln!(
                out,
                "no config file exists; regenerate --yes will create one at:"
            )?;
            writeln!(out, "  {}", paths.config_path.display())?;
        }
        return Ok(());
    }

    let note = fs::read_to_string(&paths.config_path)
        .ok()
        .and_then(|current| regenerate_password_note(&current));
    paths.ensure_dirs()?;
    dux_core::config_write::write_config_secure(&paths.config_path, &fresh)
        .with_context_path(&paths.config_path)?;
    writeln!(out, "config regenerated at {}", paths.config_path.display())?;
    if let Some(note) = note {
        writeln!(out, "{note}")?;
    }
    Ok(())
}

/// Fresh defaults have no password, so a config with one would open the web UI to
/// anyone who can reach it; the note also catches a hash dux cannot load, or a file that is not TOML.
fn regenerate_password_note(current: &str) -> Option<&'static str> {
    let loaded = dux_core::config::auth_section_of(current).is_ok_and(|auth| auth.has_password());
    let written = current.lines().any(|line| {
        let Some(at) = line.find("password_hash") else {
            return false;
        };
        let Some(value) = line[at + "password_hash".len()..]
            .trim_start()
            .strip_prefix('=')
        else {
            return false;
        };
        let value = value.trim();
        !value.is_empty() && !value.starts_with("\"\"") && !value.starts_with("''")
    });
    (loaded || written).then_some(()).map(|()| {
        "Note: this removes the web UI password (server.auth.password_hash). Set it again \
             afterwards with `dux config set server.auth.password`."
    })
}

// dux config restore-docs

/// Re-applies the commented template keeping every value; `--yes` commits, and the
/// default is a preview. An unparseable config is refused, never defaulted.
fn run_restore_docs(
    paths: &DuxPaths,
    rewrite: ConfigRewrite,
    held_back: dux_core::config_keys::HeldBack,
    out: &mut dyn std::io::Write,
) -> Result<()> {
    refuse_dangling_config_link(paths)?;
    if !paths.config_path.exists() {
        writeln!(
            out,
            "no config file found at {}",
            paths.config_path.display()
        )?;
        writeln!(
            out,
            "dux writes a fully commented config the first time it starts."
        )?;
        return Ok(());
    }

    let raw = fs::read_to_string(&paths.config_path).with_context_path(&paths.config_path)?;

    // Refuse an unparseable config: falling through to a defaults rewrite would destroy
    // the projects, macros, provider commands and env values this command exists to protect.
    let restored = config::restore_documentation(&raw).map_err(|e| {
        anyhow!(
            "{e:#}\n\n\
             Your config.toml has NOT been modified.\n\
             Fix the syntax error at {} and run this again. If you would rather \
             start over from defaults and lose your current settings, that is \
             `dux config regenerate --yes`.",
            paths.config_path.display()
        )
    })?;

    if restored.is_noop(&raw) {
        writeln!(
            out,
            "config documentation is already up to date, so there is nothing to do"
        )?;
        return Ok(());
    }

    if rewrite == ConfigRewrite::Preview {
        write!(
            out,
            "{}",
            restore_docs_preview(&raw, &restored.text, held_back)
        )?;
        print_restore_report(&restored, out)?;
        writeln!(
            out,
            "\nRun `dux config restore-docs --yes` to apply this (a timestamped backup"
        )?;
        writeln!(out, "of your current config is written first).")?;
        return Ok(());
    }

    // The config file exists, so its folder does; tighten it before the write
    // lock, the backup and the new file are created in it.
    dux_core::file_modes::create_private_dir_all(&paths.root)?;

    // Back up before committing: the atomic writer protects against a torn file,
    // not against the wrong result, and both happen under the write lock on the file as it is now.
    let (backup_path, restored) =
        dux_core::config_write::replace_config_file(&paths.config_path, |current| {
            let current = current.ok_or_else(|| {
                anyhow!(
                    "{} disappeared; nothing was written",
                    paths.config_path.display()
                )
            })?;
            let restored = config::restore_documentation(current)?;
            let backup_path = backup_config(&paths.config_path, current)?;
            Ok((restored.text.clone(), (backup_path, restored)))
        })
        .with_context_path(&paths.config_path)?;

    writeln!(
        out,
        "documentation restored in {}",
        paths.config_path.display()
    )?;
    writeln!(
        out,
        "backup of the previous config: {}",
        backup_path.display()
    )?;
    print_restore_report(&restored, out)?;
    Ok(())
}

/// Print what the restore changed beyond adding comments. A dropped section is
/// reported even though its data was inert: a silent drop is still data loss.
fn print_restore_report(
    restored: &config::RestoredConfig,
    out: &mut dyn std::io::Write,
) -> Result<()> {
    if !restored.dropped.is_empty() {
        writeln!(out, "\nRemoved (dux no longer reads these):")?;
        for path in &restored.dropped {
            writeln!(out, "  [{path}]")?;
        }
    }
    if !restored.preserved.is_empty() {
        writeln!(
            out,
            "\nKept as-is (not settings dux knows, carried over unchanged):"
        )?;
        for path in &restored.preserved {
            writeln!(out, "  {path}")?;
        }
    }
    // Unreachable through any config the canonical renderer produces, and printed
    // anyway: a key that could not be placed is data loss, and worse is losing it quietly.
    if !restored.unplaceable.is_empty() {
        writeln!(
            out,
            "\nCOULD NOT BE KEPT (this is a dux bug, please report it, and \
             recover these from the backup above):"
        )?;
        for path in &restored.unplaceable {
            writeln!(out, "  {path}")?;
        }
    }
    Ok(())
}

/// Writes `raw` beside the config as `config.toml.backup-<UTC timestamp>`, never
/// overwriting an earlier backup, and owner-only 0600 because it holds the same secrets.
fn backup_config(config_path: &Path, raw: &str) -> Result<PathBuf> {
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
    let base = config_path.file_name().map_or_else(
        || "config.toml".to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let dir = config_path
        .parent()
        .ok_or_else(|| anyhow!("config path {} has no parent", config_path.display()))?;

    let mut candidate = dir.join(format!("{base}.backup-{stamp}"));
    let mut counter = 2;
    while candidate.exists() {
        candidate = dir.join(format!("{base}.backup-{stamp}-{counter}"));
        counter += 1;
    }

    // Called inside the config write lock (see `run_restore_docs`); 0600.
    dux_core::config_write::write_beside_config_locked(&candidate, raw)
        .with_context_path(&candidate)?;
    Ok(candidate)
}

// Diff helpers

/// Truncate a display string, replacing the end with "..." if too long.
fn truncate_display(s: &str, max: usize) -> String {
    let first_line = s.lines().next().unwrap_or(s);
    if first_line.chars().count() > max {
        let truncated: String = first_line.chars().take(max).collect();
        format!("{truncated}...")
    } else if s.contains('\n') {
        format!("{first_line}...")
    } else {
        s.to_string()
    }
}

fn render_config_for_diff(config: &Config, bindings: &RuntimeBindings) -> String {
    // The same renderer as the default side, so the two outputs are comparable.
    config::render_config_with(config, bindings)
}

fn unified_diff(label_a: &str, label_b: &str, a: &str, b: &str) -> String {
    let diff = similar::TextDiff::from_lines(a, b);
    let mut out = format!("--- {label_a}\n+++ {label_b}\n");
    for hunk in diff.unified_diff().context_radius(3).iter_hunks() {
        let _ = writeln!(out, "{hunk}");
    }
    out
}

/// The user's file `raw` as a preview may print it: every line through the one
/// value printer, so no plaintext password appears and, while masking, nothing under a hidden key.
fn shown_for_preview(raw: &str, held_back: dux_core::config_keys::HeldBack) -> Result<String> {
    dux_core::config_keys::shown_file_text(raw, held_back, &crate::config::binding_is_understood)
}

/// The diff of `a` against `b`, each shown as a printer may show it; when
/// either is not TOML, only why nothing of it is shown.
fn preview(
    label_a: &str,
    label_b: &str,
    a: &str,
    b: &str,
    held_back: dux_core::config_keys::HeldBack,
) -> String {
    match (
        shown_for_preview(a, held_back),
        shown_for_preview(b, held_back),
    ) {
        (Ok(a), Ok(b)) => unified_diff(label_a, label_b, &a, &b),
        (Err(error), _) | (_, Err(error)) => format!("{error:#}\n"),
    }
}

/// What `dux config regenerate` previews: the user's file against the
/// fresh default, each side shown as a printer may show it.
pub(crate) fn regenerate_preview(
    current: &str,
    fresh: &str,
    held_back: dux_core::config_keys::HeldBack,
) -> String {
    preview("current", "default", current, fresh, held_back)
}

/// What `dux config restore-docs` previews: the user's file against the
/// documented one, each side shown as a printer may show it.
pub(crate) fn restore_docs_preview(
    raw: &str,
    restored: &str,
    held_back: dux_core::config_keys::HeldBack,
) -> String {
    preview("current", "restored", raw, restored, held_back)
}

// Agent data reset

/// What the reset reads from the session database before deleting anything.
struct ResetRecords {
    occupied_folders: Vec<PathBuf>,
    recorded_folders: Vec<PathBuf>,
    sessions: Vec<dux_core::model::AgentSession>,
    recorded: Vec<dux_core::process_sessions::StoredSession>,
    kept_with_leftovers: Vec<(PathBuf, dux_core::leftover_folders::LeftoverFolderRecord)>,
    histories: BranchHistories,
    project_records: Vec<(String, String)>,
    pending_folders: Vec<dux_core::storage::PendingFolderRemoval>,
}

fn load_reset_records(paths: &DuxPaths) -> Result<ResetRecords> {
    // Folders a standalone agent occupies: the sweep below is otherwise
    // indiscriminate, and a user may point a standalone agent inside dux's managed area.
    let mut occupied_folders: Vec<PathBuf> = Vec::new();
    // The same folders as recorded (never resolved), for the link rule: a
    // link in the root is kept when one of these is at or through it.
    let mut recorded_folders: Vec<PathBuf> = Vec::new();
    let mut sessions: Vec<dux_core::model::AgentSession> = Vec::new();
    // What dux recorded starting, this boot only: a session from another boot
    // is void.
    let mut recorded: Vec<dux_core::process_sessions::StoredSession> = Vec::new();
    // Branches kept with left-over folders, with the repository each lives
    // in: they outlive the agent rows they came from.
    let mut kept_with_leftovers: Vec<(PathBuf, dux_core::leftover_folders::LeftoverFolderRecord)> =
        Vec::new();
    let mut histories = BranchHistories::new();
    // Every project as its name and repository path, for the occupancy rule.
    let mut project_records: Vec<(String, String)> = Vec::new();
    // Folders dux created for agents already deleted with them, whose
    // deletion had not finished.
    let mut pending_folders: Vec<dux_core::storage::PendingFolderRemoval> = Vec::new();
    if paths.sessions_db_path.exists() {
        let db = paths.sessions_db_path.display();
        let store = SessionStore::open(&paths.sessions_db_path).map_err(|error| {
            ResetRefused::unreadable_records(
                format_args!("the session database {db} could not be opened"),
                paths,
                error,
            )
        })?;
        // Where earlier runs learned each folder leads, for a folder that does not answer now.
        dux_core::engine::RealFolders::recall_earlier_answers(&store);
        sessions = store.load_sessions().map_err(|error| {
            ResetRefused::unreadable_records(
                format_args!("the agents recorded in {db} could not be read"),
                paths,
                error,
            )
        })?;
        // A standalone agent's folder and a worktree the person made are never
        // removed, even one under dux's managed root.
        for session in &sessions {
            if session.workspace.as_managed().is_none() {
                occupied_folders.push(PathBuf::from(session.directory()));
                recorded_folders.push(PathBuf::from(session.directory()));
            }
        }
        // A project's repository is the user's too: a worktree that holds one
        // (a clone made inside it) is kept.
        let projects = store.load_projects().map_err(|error| {
            ResetRefused::unreadable_records(
                format_args!("the projects recorded in {db} could not be read"),
                paths,
                error,
            )
        })?;
        occupied_folders.extend(projects.iter().map(|project| PathBuf::from(&project.path)));
        recorded_folders.extend(projects.iter().map(|project| PathBuf::from(&project.path)));
        project_records = projects
            .iter()
            .map(|project| {
                (
                    project.name.clone().unwrap_or_else(|| project.path.clone()),
                    project.path.clone(),
                )
            })
            .collect();
        pending_folders = store.load_pending_folder_removals().map_err(|error| {
            ResetRefused::unreadable_records(
                format_args!("the folders waiting to be deleted in {db} could not be read"),
                paths,
                error,
            )
        })?;
        // A folder no run of dux heard from may lead anywhere, so nothing goes.
        if let Some(silent) =
            dux_core::folder_wait::unanswered_among(occupied_folders.iter().map(PathBuf::as_path))
                .into_iter()
                .find(|folder| dux_core::folder_wait::known(folder).is_none())
        {
            return Err(ResetRefused::unheard_folder(&silent).into());
        }
        kept_with_leftovers = branches_kept_with_leftovers(&store, &projects, paths)?;
        histories = branch_histories(&store, &sessions);
        recorded = store
            .load_process_registry_strict()
            .map_err(|error| ResetRefused::unknown(format_args!("{error}")))?
            .into_iter()
            .filter(|entry| entry.session.is_this_boot())
            .collect();
    }
    Ok(ResetRecords {
        occupied_folders,
        recorded_folders,
        sessions,
        recorded,
        kept_with_leftovers,
        histories,
        project_records,
        pending_folders,
    })
}

fn reset_agent_data(paths: &DuxPaths, report: &mut ResetReport) -> Result<()> {
    let seen_welcome = last_seen_welcome(paths);
    let ResetRecords {
        occupied_folders,
        recorded_folders,
        sessions,
        recorded,
        kept_with_leftovers,
        histories,
        project_records,
        pending_folders,
    } = load_reset_records(paths)?;

    // The folders dux created for standalone agents go with the reset, as the
    // worktrees it created do; a folder the user chose stays.
    let mut kept_folders = Vec::new();
    let created_folders = created_folders_reset_removes(
        &sessions,
        &pending_folders,
        &project_records,
        &mut kept_folders,
        report,
    );
    // Nothing is deleted until everything dux started has stopped and one last
    // look finds nothing left in the way.
    let mut removing = folders_reset_removes(paths, &sessions, &occupied_folders);
    removing.extend(created_folders.iter().map(|(path, _)| path.clone()));
    stop_recorded_programs(paths, &recorded, report)?;
    ensure_nothing_runs(&recorded, &removing)?;

    let mut removed: Vec<PathBuf> = Vec::new();
    for session in &sessions {
        let Some(managed) = session.workspace.as_managed() else {
            continue;
        };
        let plan = dux_core::branch_history::unasked_plan(
            managed,
            session.created_at,
            histories.get(&session.id).map_or(&[][..], Vec::as_slice),
        );
        match remove_session_worktree(paths, managed, &plan, &occupied_folders, report) {
            SessionWorktreeReset::Removed => removed.push(PathBuf::from(&managed.worktree_path)),
            SessionWorktreeReset::Skipped => {}
            SessionWorktreeReset::Left(failed) => {
                record_reset_removals(paths, &removed, report);
                return Err(ResetFailed { removed, failed }.into());
            }
        }
    }
    report.say(format_args!("{}", removed_worktrees_line(removed.len())));
    say_persons_worktrees_kept(&sessions, report);
    remove_created_folders(&created_folders, &mut kept_folders, report);

    // What the loop above could not account for goes with the root, except a folder
    // a standalone agent occupies; it stops at the first entry it cannot remove.
    if let Err(stopped) = sweep_worktrees_root(
        &paths.worktrees_root,
        &SweepKeeps {
            occupied: &occupied_folders,
            recorded: &recorded_folders,
            repositories: &reset_repositories(&sessions, &project_records),
        },
        &mut removed,
        report,
    ) {
        record_reset_removals(paths, &stopped.removed, report);
        return Err(stopped.into());
    }
    delete_branches_kept_with_leftovers(&kept_with_leftovers, report);
    // A connection another process holds keeps SQLite's write-ahead files beside the
    // database. Once the log is written into the database they go first, so a reset that
    // stops at the database leaves it whole with no log beside it; a log that could not be
    // written in goes only after the database, which needs it while it stays.
    let folded = log_written_into_database(paths, report);
    if folded {
        remove_write_ahead_files(paths, report);
    }
    if let Err(kept) = remove_file_with_message(&paths.sessions_db_path, report) {
        record_reset_removals(paths, &removed, report);
        return Err(kept);
    }
    if !folded {
        remove_write_ahead_files(paths, report);
    }
    // No record names them any more, so they are the person's.
    for (path, mark) in &kept_folders {
        dux_core::agent_folders::let_go(path, *mark);
    }
    // The welcome screen was already seen, and a reset does not make it new
    // again: the fresh database starts with that one record.
    if let Some(version) = seen_welcome {
        let kept = SessionStore::open(&paths.sessions_db_path)
            .and_then(|store| store.set_last_seen_version(&version));
        if let Err(error) = kept {
            report.warn(format_args!(
                "warning: could not keep the record that you saw the welcome screen, so it \
                 opens again on the next start: {error}"
            ));
        }
    }
    Ok(())
}

/// Writes the session database's write-ahead log into the database, answering whether every
/// change got there; a failure is said as a warning.
fn log_written_into_database(paths: &DuxPaths, report: &mut ResetReport) -> bool {
    if !paths.sessions_db_path.exists() {
        return true;
    }
    let folded = SessionStore::open_live(&paths.sessions_db_path)
        .and_then(|store| store.checkpoint_write_ahead_log());
    match folded {
        Ok(true) => true,
        Ok(false) => {
            report.warn(format_args!(
                "warning: another program was reading the session database, so not every \
                 change in its write-ahead log could be written into it; the log is removed \
                 after the database"
            ));
            false
        }
        Err(error) => {
            report.warn(format_args!(
                "warning: {error:#}; the log is removed after the database"
            ));
            false
        }
    }
}

/// Removes the session database's write-ahead log and shared-memory index; one that cannot be
/// removed is said as a warning.
fn remove_write_ahead_files(paths: &DuxPaths, report: &mut ResetReport) {
    for suffix in ["-wal", "-shm"] {
        let mut companion = paths.sessions_db_path.clone().into_os_string();
        companion.push(suffix);
        if let Err(error) = remove_file_with_message(Path::new(&companion), report) {
            report.warn(format_args!("warning: {error:#}; remove it yourself"));
        }
    }
}

/// Records in the database a reset that stopped keeps that it removed `removed`
/// and every worktree inside them; a failure is said as a warning.
fn record_reset_removals(paths: &DuxPaths, removed: &[PathBuf], report: &mut ResetReport) {
    if removed.is_empty() || !paths.sessions_db_path.exists() {
        return;
    }
    let recorded = SessionStore::open_live(&paths.sessions_db_path)
        .and_then(|store| store.worktrees_removed_by_reset(removed));
    if let Err(error) = recorded {
        report.warn(format_args!(
            "warning: could not record in the session database which worktrees the reset \
             removed: {error:#}"
        ));
    }
}

/// The folders dux created for standalone agents, still recorded or pending
/// deletion; one another agent's folder or a project's repository is, or is inside, is kept.
fn created_folders_reset_removes(
    sessions: &[dux_core::model::AgentSession],
    pending: &[dux_core::storage::PendingFolderRemoval],
    projects: &[(String, String)],
    kept: &mut Vec<(PathBuf, Option<dux_core::model::FolderMark>)>,
    report: &mut ResetReport,
) -> Vec<(PathBuf, dux_core::model::DirectoryIdentity)> {
    let recorded =
        sessions
            .iter()
            .filter_map(|session| match session.workspace.folder_removal_right() {
                dux_core::model::FolderRemovalRight::CreatedByDux { path, identity } => {
                    Some((session.id.as_str(), PathBuf::from(path), identity))
                }
                dux_core::model::FolderRemovalRight::ChosenByUser { .. }
                | dux_core::model::FolderRemovalRight::ExternalWorktree { .. }
                | dux_core::model::FolderRemovalRight::NotAFolder => None,
            });
    let deleted = pending.iter().map(|row| {
        (
            row.session_id.as_str(),
            PathBuf::from(&row.path),
            row.identity,
        )
    });
    let mut removing = Vec::new();
    for (owner, path, identity) in recorded.chain(deleted) {
        match dux_core::engine::created_folder_occupant(&path, owner, sessions, projects) {
            Some(reason) => {
                report.warn(format_args!(
                    "warning: kept the standalone agent folder {}: {reason}",
                    path.display()
                ));
                kept.push((path, identity.mark));
            }
            None => removing.push((path, identity)),
        }
    }
    removing
}

/// Delete the folders dux created for standalone agents, each only while it is
/// still that directory; one that cannot be fully deleted is warned about and kept.
fn remove_created_folders(
    folders: &[(PathBuf, dux_core::model::DirectoryIdentity)],
    kept: &mut Vec<(PathBuf, Option<dux_core::model::FolderMark>)>,
    report: &mut ResetReport,
) {
    let mut removed = 0_usize;
    for (path, identity) in folders {
        // Asked again just before the deletion: the reset's first look was
        // before the worktrees were removed.
        if let Some(reason) = dux_core::engine::program_working_in(path) {
            report.warn(format_args!(
                "warning: kept the standalone agent folder {}: {reason}",
                path.display()
            ));
            kept.push((path.clone(), identity.mark));
            continue;
        }
        if let Some(inside) = dux_core::leftover_folders::worktree_inside(
            path,
            None,
            dux_core::leftover_folders::OwnGitFile::IsInside,
        ) {
            report.warn(format_args!(
                "warning: kept the standalone agent folder {}: {}",
                path.display(),
                worktree_inside_reason(&inside)
            ));
            kept.push((path.clone(), identity.mark));
            continue;
        }
        match dux_core::agent_folders::remove_created_folder(path, *identity) {
            Ok(_) => removed += 1,
            Err(folder_kept) => {
                report.warn(format_args!(
                    "warning: {} the standalone agent folder {}: {}",
                    if folder_kept.deleted_some {
                        "deleted only part of"
                    } else {
                        "kept"
                    },
                    path.display(),
                    folder_kept.reason.message()
                ));
                kept.push((path.clone(), identity.mark));
            }
        }
    }
    report.say(format_args!(
        "removed {}",
        count_of_with(
            removed,
            "standalone agent folder dux created",
            "standalone agent folders dux created"
        )
    ));
}

/// Every left-over folder record, with the repository its project lives in.
fn branches_kept_with_leftovers(
    store: &SessionStore,
    projects: &[dux_core::config::ProjectConfig],
    paths: &DuxPaths,
) -> Result<Vec<(PathBuf, dux_core::leftover_folders::LeftoverFolderRecord)>> {
    let db = paths.sessions_db_path.display();
    Ok(store
        .load_all_leftover_folders()
        .map_err(|error| {
            ResetRefused::unreadable_records(
                format_args!("the left-over worktree folders recorded in {db} could not be read"),
                paths,
                error,
            )
        })?
        .into_iter()
        .filter_map(|record| {
            projects
                .iter()
                .find(|project| project.id == record.project_id)
                .map(|project| (PathBuf::from(&project.path), record))
        })
        .collect())
}

/// Delete the branches left-over folders kept, by the rule every unasked delete
/// applies: only a branch dux created, still at its recorded commit; a survivor is a warning.
fn delete_branches_kept_with_leftovers(
    kept: &[(PathBuf, dux_core::leftover_folders::LeftoverFolderRecord)],
    report: &mut ResetReport,
) {
    for (repo, record) in kept {
        for branch in &record.branches {
            // Each kept branch by its own provenance: a record a later
            // removal recorded again holds branches of more than one agent.
            if !branch
                .provenance
                .is_some_and(|provenance| provenance.dux_may_delete_branch())
            {
                continue;
            }
            let why = match git::delete_kept_branch(repo, branch) {
                Ok(git::KeptBranchDeletion::Deleted | git::KeptBranchDeletion::AlreadyGone) => {
                    continue;
                }
                Ok(git::KeptBranchDeletion::Moved) => {
                    "it changed since its folder was left behind".to_string()
                }
                Ok(git::KeptBranchDeletion::Refused { reason }) => {
                    format!("git refused to delete it ({reason})")
                }
                Ok(git::KeptBranchDeletion::Unverifiable) => {
                    "no commit was recorded for it".to_string()
                }
                Err(error) => dux_core::format_whole!("git could not check it ({error:#})"),
            };
            report.warn(format_args!(
                "warning: kept branch {} in {}: {why}",
                branch.name,
                repo.display()
            ));
        }
    }
}

/// The release whose welcome screen was last seen, read before the database
/// is deleted. Absent when there is no database or it holds no such record.
fn last_seen_welcome(paths: &DuxPaths) -> Option<String> {
    if !paths.sessions_db_path.exists() {
        return None;
    }
    let store = SessionStore::open(&paths.sessions_db_path).ok()?;
    store.last_seen_version().ok().flatten()
}

/// Every folder the reset will remove: each managed worktree under the worktrees
/// root that holds nothing the user owns, and each such entry of the root itself.
fn folders_reset_removes(
    paths: &DuxPaths,
    sessions: &[dux_core::model::AgentSession],
    occupied: &[PathBuf],
) -> Vec<PathBuf> {
    let holds_something = |folder: &Path| {
        occupied
            .iter()
            .any(|kept| dux_core::worktree_ops::folder_contains(folder, kept))
    };
    let mut removing: Vec<PathBuf> = sessions
        .iter()
        .filter_map(|session| session.workspace.as_managed())
        .map(|managed| PathBuf::from(&managed.worktree_path))
        .filter(|worktree| git::is_under(&paths.worktrees_root, worktree))
        .filter(|worktree| !holds_something(worktree))
        .collect();
    // Each entry at its own LEXICAL path. A link entry is only unlinked, so
    // it removes no folder: nothing working in its target is ever ended.
    if let Ok(entries) = fs::read_dir(&paths.worktrees_root) {
        removing.extend(
            entries
                .flatten()
                .filter(|entry| !entry.file_type().is_ok_and(|kind| kind.is_symlink()))
                .map(|entry| entry.path())
                .filter(|entry| !holds_something(entry)),
        );
    }
    // A managed worktree that is itself a link is only unlinked too.
    removing.retain(|folder| {
        !fs::symlink_metadata(folder).is_ok_and(|meta| meta.file_type().is_symlink())
    });
    removing
}

/// The grace a factory reset gives each process before forcing it; a config dux
/// cannot load falls back to the default rather than stopping the reset.
fn reset_grace(paths: &DuxPaths, report: &mut ResetReport) -> std::time::Duration {
    let timeout_seconds = match dux_core::config::load_config(paths) {
        Ok(config) => config.shutdown_timeout_seconds,
        Err(error) => {
            report.warn(format_args!(
                "warning: could not read config.toml, so processes get the default grace \
                 period before they are forced to stop: {error}"
            ));
            dux_core::config::Config::default().shutdown_timeout_seconds
        }
    };
    dux_core::config::shutdown_grace(timeout_seconds)
}

/// Stop every program dux recorded starting this boot, by its recorded identity, as an
/// agent delete does; an unreadable process list or a program that survives refuses the reset.
fn stop_recorded_programs(
    paths: &DuxPaths,
    recorded: &[dux_core::process_sessions::StoredSession],
    report: &mut ResetReport,
) -> std::result::Result<(), ResetRefused> {
    use dux_core::process_sessions as ps;
    if recorded.is_empty() {
        return Ok(());
    }
    let grace = reset_grace(paths, report);
    let mut running: Vec<ResetLeftover> = Vec::new();
    for entry in recorded {
        let table = ps::read_process_table_strict().map_err(ResetRefused::unknown)?;
        let members = ps::members(
            &table,
            &[entry.session],
            &entry.survivors,
            std::process::id(),
        );
        if members.is_empty() {
            continue;
        }
        let left = ps::end_exactly_with(&members, grace, &ps::read_process_table_strict)
            .map_err(ResetRefused::unknown)?;
        if !left.is_empty() {
            running.push(ResetLeftover {
                path: entry.folder.clone(),
                reason: format!("{} that dux started would not stop", ps::describe(&left)),
                mounted: None,
            });
        }
    }
    if running.is_empty() {
        Ok(())
    } else {
        Err(ResetRefused {
            running,
            ..Default::default()
        })
    }
}

/// The last look before anything is deleted: nothing dux recorded still runs, forked
/// children included, and no program of this user works in a folder about to go.
fn ensure_nothing_runs(
    recorded: &[dux_core::process_sessions::StoredSession],
    removing: &[PathBuf],
) -> std::result::Result<(), ResetRefused> {
    use dux_core::process_sessions as ps;
    let table = ps::read_process_table_strict().map_err(ResetRefused::unknown)?;
    let mut running: Vec<ResetLeftover> = Vec::new();
    for entry in recorded {
        let members = ps::members(
            &table,
            &[entry.session],
            &entry.survivors,
            std::process::id(),
        );
        if !members.is_empty() {
            running.push(ResetLeftover {
                path: entry.folder.clone(),
                reason: format!(
                    "{} that dux started is still running",
                    ps::describe(&members)
                ),
                mounted: None,
            });
        }
    }
    if !removing.is_empty() {
        for who in ps::occupants_of(&table, removing).map_err(ResetRefused::unknown)? {
            running.push(ResetLeftover {
                path: who.cwd,
                reason: format!("process {} ({}) is working there", who.pid, who.command),
                mounted: None,
            });
        }
    }
    if running.is_empty() {
        Ok(())
    } else {
        Err(ResetRefused {
            running,
            ..Default::default()
        })
    }
}

/// What the sweep of the worktrees root keeps an entry for.
struct SweepKeeps<'a> {
    /// Folders the person's agents and projects occupy.
    occupied: &'a [PathBuf],
    /// The same folders as recorded, for the link rule.
    recorded: &'a [PathBuf],
    /// Every repository dux knows, whose registered worktrees are kept.
    repositories: &'a [PathBuf],
}

/// Every repository the reset knows of, from its projects and its agents.
fn reset_repositories(
    sessions: &[dux_core::model::AgentSession],
    project_records: &[(String, String)],
) -> Vec<PathBuf> {
    let mut repositories: Vec<PathBuf> = project_records
        .iter()
        .map(|(_, path)| PathBuf::from(path))
        .chain(
            sessions
                .iter()
                .filter_map(|session| session.workspace.project_path().map(PathBuf::from)),
        )
        .collect();
    repositories.sort();
    repositories.dedup();
    repositories
}

/// Why the reset keeps a folder with `inside` in it, the person's next step
/// included.
fn worktree_inside_reason(inside: &dux_core::leftover_folders::WorktreeInside) -> String {
    match inside {
        dux_core::leftover_folders::WorktreeInside::Listed(_)
        | dux_core::leftover_folders::WorktreeInside::Marked(_) => format!(
            "{}; move that worktree out with git worktree move or remove it with git worktree \
             remove, then reset again",
            inside.plain()
        ),
        dux_core::leftover_folders::WorktreeInside::Undecided { .. } => {
            format!("{}, so it stays", inside.plain())
        }
    }
}

/// Why the reset keeps `folder`: a worktree git lists for one of
/// `repositories` is `folder` or inside it, or git could not tell, or a
/// worktree's `.git` file lies in it, whatever repository it belongs to. A
/// repository that is gone lists nothing.
fn registered_worktree_keeps(repositories: &[PathBuf], folder: &Path) -> Option<String> {
    let listed = repositories
        .iter()
        .filter(|repository| repository.exists())
        .find_map(|repository| {
            match dux_core::leftover_folders::registered_worktrees_within(repository, folder) {
                Ok(within) => within.first().map(|inner| {
                    format!(
                        "git lists the worktree at {} in it, and removing this would delete \
                         it; move that worktree out with git worktree move or remove it with \
                         git worktree remove, then reset again",
                        inner.display()
                    )
                }),
                Err(error) => Some(format!(
                    "git could not list the worktrees of {} to tell whether one is in it \
                     ({error})",
                    repository.display()
                )),
            }
        });
    listed.or_else(|| {
        dux_core::leftover_folders::worktree_inside(
            folder,
            None,
            dux_core::leftover_folders::OwnGitFile::IsInside,
        )
        .map(|inside| worktree_inside_reason(&inside))
    })
}

/// Clear the worktrees root, keeping every entry that contains or canonically is a
/// standalone agent's folder or a worktree git lists, and never deleting inside
/// another filesystem mounted in an entry; stops at the first failure, with
/// `removed` extended so far.
fn sweep_worktrees_root(
    root: &Path,
    keeps: &SweepKeeps<'_>,
    removed: &mut Vec<PathBuf>,
    report: &mut ResetReport,
) -> std::result::Result<(), ResetFailed> {
    if !root.exists() {
        return Ok(());
    }
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) => {
            return Err(ResetFailed {
                removed: std::mem::take(removed),
                failed: ResetLeftover {
                    path: root.to_path_buf(),
                    reason: format!("its contents could not be read: {error}"),
                    mounted: None,
                },
            });
        }
    };
    let mut kept = 0usize;
    for entry in entries.flatten() {
        // Every entry is judged at its own lexical path: a link is only unlinked,
        // so it is kept only when something is recorded at or through the link itself.
        let path = entry.path();
        let link = entry.file_type().is_ok_and(|kind| kind.is_symlink());
        let keep = if link {
            keeps
                .recorded
                .iter()
                .any(|folder| dux_core::engine::recorded_at_or_through_link(&path, folder))
        } else if keeps
            .occupied
            .iter()
            .any(|folder| dux_core::worktree_ops::folder_contains(&path, folder))
        {
            true
        } else if let Some(reason) = registered_worktree_keeps(keeps.repositories, &path) {
            report.warn(format_args!(
                "warning: keeping {}: {reason}",
                path.display()
            ));
            true
        } else {
            false
        };
        if keep {
            kept += 1;
            continue;
        }
        // A link is removed as a link, whatever it points at; a folder stops at
        // another filesystem mounted anywhere in it, found before anything there
        // is deleted, and names the folder it found. A managed worktree is
        // checked the same way before git is let loose on it.
        let gone = if !link && path.is_dir() {
            dux_core::agent_folders::mount_inside(&path)
                .and_then(|()| dux_core::agent_folders::remove_tree_without_crossing_mounts(&path))
                .map_err(|kept| ResetLeftover {
                    path: path.clone(),
                    reason: kept.reason.message().to_string(),
                    mounted: kept.mounted,
                })
        } else {
            fs::remove_file(&path).map_err(|error| ResetLeftover {
                path: path.clone(),
                reason: error.to_string(),
                mounted: None,
            })
        };
        match gone {
            Ok(()) => removed.push(path),
            Err(failed) => {
                return Err(ResetFailed {
                    removed: std::mem::take(removed),
                    failed,
                });
            }
        }
    }
    if kept > 0 {
        report.say(format_args!(
            "reset {} but kept {kept} entr{} holding a standalone agent's folder, a git worktree \
             or a project's repository",
            root.display(),
            if kept == 1 { "y" } else { "ies" }
        ));
    } else if remove_dir_if_empty(root).unwrap_or(false) {
        report.say(format_args!("removed {}", root.display()));
    }
    Ok(())
}

/// Whether a managed worktree must be left standing because it is, or contains,
/// a folder a standalone agent occupies, compared canonically; one strictly inside it is not spared.
fn worktree_holds_occupied_folder(worktree: &Path, occupied: &[PathBuf]) -> bool {
    occupied
        .iter()
        .any(|folder| dux_core::worktree_ops::folder_contains(worktree, folder))
}

/// Name each worktree the person made that an agent ran in, which the reset
/// keeps with its branch, once each.
fn say_persons_worktrees_kept(
    sessions: &[dux_core::model::AgentSession],
    report: &mut ResetReport,
) {
    let mut kept: Vec<&str> = sessions
        .iter()
        .filter_map(|session| session.workspace.persons_worktree())
        .collect();
    kept.sort_unstable();
    kept.dedup();
    for path in kept {
        report.say(format_args!(
            "kept {path}, a worktree you made, and its branch: dux never removes either"
        ));
    }
}

/// The factory reset's stdout summary, counting the worktrees it removed.
fn removed_worktrees_line(removed: usize) -> String {
    format!("removed {}", count_of(removed, "session worktree"))
}

/// Every branch each managed agent's worktree was on, by agent.
type BranchHistories =
    std::collections::HashMap<String, Vec<dux_core::branch_history::BranchHistoryEntry>>;

/// Every branch each managed agent's worktree was on, which decides what the
/// reset may delete; an unreadable list falls back to the agent's recorded branches.
fn branch_histories(
    store: &SessionStore,
    sessions: &[dux_core::model::AgentSession],
) -> BranchHistories {
    sessions
        .iter()
        .filter(|session| session.workspace.as_managed().is_some())
        .map(|session| {
            (
                session.id.clone(),
                store.load_branch_history(&session.id).unwrap_or_default(),
            )
        })
        .collect()
}

/// What the reset did with one agent's managed worktree.
enum SessionWorktreeReset {
    Removed,
    /// Deliberately left alone, and already said why.
    Skipped,
    /// It could not be removed; reported with the rest at the end.
    Left(ResetLeftover),
}

/// What a factory reset does with `managed`'s worktree when it is not the one dux made, as the
/// session database at `paths` records it, or its folder is not there, having said why; `None`
/// while it is dux's to remove.
fn kept_unless_duxs(
    paths: &DuxPaths,
    managed: &dux_core::model::ManagedWorkspace,
    plan: &dux_core::branch_history::BranchPlan,
    report: &mut ResetReport,
) -> Option<SessionWorktreeReset> {
    let worktree = Path::new(&managed.worktree_path);
    match dux_core::worktree_manager::worktree_to_remove(&paths.sessions_db_path, worktree) {
        dux_core::worktree_manager::WorktreeToRemove::Duxs => return None,
        dux_core::worktree_manager::WorktreeToRemove::Kept(why) => report.warn(format_args!(
            "warning: keeping {}: {}",
            managed.worktree_path,
            why.plain()
        )),
        dux_core::worktree_manager::WorktreeToRemove::Replaced => report.warn(format_args!(
            "warning: keeping {}: dux cannot confirm the folder there is the one it made, so it \
             left the folder and its branch as they are",
            managed.worktree_path
        )),
        dux_core::worktree_manager::WorktreeToRemove::FolderGone => {
            reset_with_folder_gone(managed, worktree, plan, report);
        }
    }
    Some(SessionWorktreeReset::Skipped)
}

/// What a factory reset does for one agent's worktree whose folder is not there: git's
/// registration of whatever worktree it has at that path stays, `plan` deletes only the
/// branches git shows dux created for the agent and no registered worktree has checked out,
/// and the report says so.
fn reset_with_folder_gone(
    managed: &dux_core::model::ManagedWorkspace,
    worktree: &Path,
    plan: &dux_core::branch_history::BranchPlan,
    report: &mut ResetReport,
) {
    let Some(project_path) = managed.project_path.as_deref() else {
        report.warn(format_args!(
            "warning: the folder of the worktree at {} is not there, and its project is not \
             known, so dux left git's registration of it and its branches as they are",
            managed.worktree_path
        ));
        return;
    };
    match dux_core::branch_history::remove_branches_with_folder_gone(
        Path::new(project_path),
        worktree,
        plan,
    ) {
        Ok(gone) => report.warn(format_args!(
            "warning: {}",
            dux_core::worktree_manager::folder_gone_prose(
                worktree,
                &gone,
                dux_core::worktree_manager::UnregisterFrom::Git,
            )
            .plain()
        )),
        Err(err) => {
            let said = dux_core::format_whole!("{err:#}");
            report.warn(format_args!(
                "warning: the folder of the worktree at {} is not there, and git could not list \
                 the worktrees of {project_path}, so dux left git's registration of it and its \
                 branches as they are: {said}",
                managed.worktree_path
            ));
        }
    }
}

/// Removes one agent's managed worktree during a factory reset. Takes a
/// [`ManagedWorkspace`], not a session, and skips a worktree that is or holds an occupied folder,
/// and one that is no longer the one dux made, with its branch.
fn remove_session_worktree(
    paths: &DuxPaths,
    managed: &dux_core::model::ManagedWorkspace,
    plan: &dux_core::branch_history::BranchPlan,
    occupied: &[PathBuf],
    report: &mut ResetReport,
) -> SessionWorktreeReset {
    let worktree = Path::new(&managed.worktree_path);
    // Nothing at the path is no worktree to remove, wherever it lay.
    if matches!(
        fs::symlink_metadata(worktree),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound
    ) {
        reset_with_folder_gone(managed, worktree, plan, report);
        return SessionWorktreeReset::Skipped;
    }
    if !git::is_under(&paths.worktrees_root, worktree) {
        report.warn(format_args!(
            "warning: skipping worktree outside of managed root: {}",
            managed.worktree_path
        ));
        return SessionWorktreeReset::Skipped;
    }
    if worktree_holds_occupied_folder(worktree, occupied) {
        report.warn(format_args!(
            "warning: keeping {}: a standalone agent's folder, a worktree you made or a \
             project's repository is in that directory or one inside it, and dux never removes a \
             folder it did not make",
            managed.worktree_path
        ));
        return SessionWorktreeReset::Skipped;
    }
    // git's list of the repository when it is still there, then the folder
    // itself, which finds a worktree of any repository.
    let repository = managed
        .project_path
        .as_deref()
        .map(PathBuf::from)
        .filter(|repository| repository.exists());
    if let Some(inside) = dux_core::leftover_folders::worktree_inside(
        worktree,
        repository.as_deref(),
        dux_core::leftover_folders::OwnGitFile::IsItself,
    ) {
        report.warn(format_args!(
            "warning: keeping {}: {}",
            managed.worktree_path,
            worktree_inside_reason(&inside)
        ));
        return SessionWorktreeReset::Skipped;
    }
    if let Some(kept) = kept_unless_duxs(paths, managed, plan, report) {
        return kept;
    }
    // Git deletes the folder tree itself, so a mount anywhere inside it is
    // found before anything is removed, git's own deletion included.
    if let Err(kept) = dux_core::agent_folders::mount_inside(worktree) {
        return SessionWorktreeReset::Left(ResetLeftover {
            path: worktree.to_path_buf(),
            reason: kept.reason.message().to_string(),
            mounted: kept.mounted,
        });
    }

    // Through the shared core removal: it uses the right `-C <repo>`, prunes the
    // registration, and deletes the branch afterwards; the reset presses on past a single failure.
    if let Some(project_path) = managed.project_path.as_deref() {
        // The same no-dialog plan the engine's unasked delete runs: only the branch
        // dux made, and only while git can prove it is still that branch, so `develop` is never deleted.
        let remove = || {
            dux_core::branch_history::remove_worktree_with_plan(
                Path::new(project_path),
                worktree,
                plan,
                managed.branch_provenance,
            )
            .map(|_| ())
        };
        let first = remove();
        // The factory reset guarantees the directory is gone even when git could not
        // remove it; core removal never deletes files itself, so this is the CLI's last resort.
        if let Some(leftover) = remove_leftover_folder(worktree) {
            return leftover;
        }
        // A folder git let go of keeps the branches it was asked to delete;
        // with the folder now gone, the reset deletes them as it would have.
        if let Some(leftover) = first
            .as_ref()
            .err()
            .and_then(|err| err.downcast_ref::<git::LeftoverWorktreeFolder>())
        {
            git::delete_kept_branches_after_folder(Path::new(project_path), leftover);
        }
        // git refused while the worktree was still registered; with the folder gone, the
        // same call forgets this one registration and deletes what provenance allows.
        if first
            .as_ref()
            .err()
            .is_some_and(|err| err.downcast_ref::<git::RemovalWorthRetrying>().is_some())
            && let Err(err) = remove()
        {
            let said = dux_core::format_whole!("{err:#}");
            report.warn(format_args!(
                "warning: removed {} but could not forget its registration in {project_path}: \
                 {said}",
                worktree.display()
            ));
        }
        return SessionWorktreeReset::Removed;
    }

    // An orphan with no `project_path`: no repository to drive git.
    if let Some(leftover) = remove_leftover_folder(worktree) {
        return leftover;
    }
    SessionWorktreeReset::Removed
}

/// Delete what is left of a worktree folder, the reset's last resort, never
/// entering another filesystem mounted in it; the leftover when it cannot.
fn remove_leftover_folder(worktree: &Path) -> Option<SessionWorktreeReset> {
    if worktree.exists()
        && let Err(kept) = dux_core::agent_folders::remove_tree_without_crossing_mounts(worktree)
    {
        return Some(SessionWorktreeReset::Left(ResetLeftover {
            path: worktree.to_path_buf(),
            reason: kept.reason.message().to_string(),
            mounted: kept.mounted,
        }));
    }
    None
}

// File / directory helpers

/// Where the config says `dux.log` and `server.log` are, or where they are by
/// default when there is no config or it does not parse.
fn resolve_reset_log_paths(paths: &DuxPaths) -> (PathBuf, PathBuf) {
    let config = if paths.config_path.exists() {
        fs::read_to_string(&paths.config_path)
            .ok()
            .and_then(|raw| toml::from_str::<config::Config>(&raw).ok())
            .unwrap_or_default()
    } else {
        config::Config::default()
    };
    (
        logger::resolve_log_path(&config.logging, paths),
        logger::resolve_server_log_path(&config.server, paths),
    )
}

/// Whether `path` reaches under `root` by plain folders, with no `..` and no symlinked
/// folder on the way; the last name may be a symlink, which removing only unlinks.
fn is_plainly_inside(path: &Path, root: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let names: Vec<_> = relative.components().collect();
    if names.is_empty() {
        return false;
    }
    let mut walked = root.to_path_buf();
    for (index, name) in names.iter().enumerate() {
        let std::path::Component::Normal(name) = name else {
            return false;
        };
        walked.push(name);
        let is_folder_on_the_way = index + 1 < names.len();
        if is_folder_on_the_way
            && fs::symlink_metadata(&walked).is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return false;
        }
    }
    true
}

fn remove_file_with_message(path: &Path, report: &mut ResetReport) -> Result<()> {
    if remove_file_if_present(path)? {
        report.say(format_args!("removed {}", path.display()));
    }
    Ok(())
}

fn remove_root_if_empty_with_message(path: &Path, report: &mut ResetReport) -> Result<()> {
    if remove_dir_if_empty(path)? {
        report.say(format_args!("removed {}", path.display()));
    }
    Ok(())
}

fn remove_file_if_present(path: &Path) -> Result<bool> {
    #[cfg(test)]
    if tests::removal_refused(path) {
        return Err(anyhow!(
            "failed to remove {}: the test refused it",
            path.display()
        ));
    }
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(anyhow!("failed to remove {}: {error}", path.display())),
    }
}

fn remove_dir_if_empty(path: &Path) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let mut entries = fs::read_dir(path)
        .map_err(|error| anyhow!("failed to inspect {}: {error}", path.display()))?;
    if entries.next().is_some() {
        return Ok(false);
    }
    fs::remove_dir(path)
        .map_err(|error| anyhow!("failed to remove {}: {error}", path.display()))?;
    Ok(true)
}

fn prune_empty_ancestors(path: &Path, root: &Path) -> Result<()> {
    let Ok(relative) = path.strip_prefix(root) else {
        return Ok(());
    };
    if relative.as_os_str().is_empty() {
        return Ok(());
    }

    let mut current = path.parent();
    while let Some(dir) = current {
        if dir == root {
            break;
        }
        if !remove_dir_if_empty(dir)? {
            break;
        }
        current = dir.parent();
    }
    Ok(())
}

// Convenience extension for anyhow context on paths

trait WithContextPath<T> {
    fn with_context_path(self, path: &Path) -> Result<T>;
}

/// The whole cause chain is printed; every error routed here is free of parser
/// text, which is described by position and kind before it gets this far.
impl<T, E: std::fmt::Display> WithContextPath<T> for std::result::Result<T, E> {
    fn with_context_path(self, path: &Path) -> Result<T> {
        self.map_err(|e| anyhow!("{}: {e:#}", path.display()))
    }
}

// Tests

#[cfg(test)]
impl ResetReport {
    /// A report nobody reads, for the tests that drive a reset.
    fn discarding() -> Self {
        Self {
            out: Box::new(std::io::sink()),
            err: Box::new(std::io::sink()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use chrono::Utc;
    use tempfile::TempDir;

    use super::*;

    /// The paths of a config whose every file lives under `root`.
    fn paths_under(root: &std::path::Path) -> DuxPaths {
        DuxPaths {
            root: root.to_path_buf(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
        }
    }

    /// A writer that refuses every write with its kind.
    struct Refusing(std::io::ErrorKind);

    impl std::io::Write for Refusing {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(self.0, "refused"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// One of a report's two streams, kept in memory so a test can read it.
    #[derive(Clone, Default)]
    struct Said(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

    impl Said {
        fn text(&self) -> String {
            String::from_utf8(self.0.borrow().clone()).expect("utf-8 report")
        }
    }

    impl std::io::Write for Said {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A report a test can read afterwards, with each stream as it was written.
    fn reading_report() -> (ResetReport, Said, Said) {
        let (out, err) = (Said::default(), Said::default());
        let report = ResetReport {
            out: Box::new(out.clone()),
            err: Box::new(err.clone()),
        };
        (report, out, err)
    }

    #[test]
    fn a_config_result_whose_reader_went_away_ends_quietly_and_any_other_print_failure_is_said() {
        let mut printed = Vec::new();
        print_config_help(&mut ResultOut(&mut printed)).expect("printed");
        let help = String::from_utf8(printed).expect("text");
        assert!(
            help.starts_with("dux config: manage the dux configuration file\n"),
            "{help}"
        );
        for needle in [
            "This prints the WHOLE config, [env] values included: redact it before sharing",
            "asked for twice without echo, with a strength meter",
            "Remove config, logs and saved remotes (keeps agents and worktrees)",
        ] {
            assert!(help.contains(needle), "missing {needle}:\n{help}");
        }

        let gone = print_config_help(&mut ResultOut(Refusing(std::io::ErrorKind::BrokenPipe)));
        assert!(finish_config(gone).is_ok());

        let full = print_config_help(&mut ResultOut(Refusing(std::io::ErrorKind::StorageFull)));
        let failed = finish_config(full)
            .unwrap_err()
            .downcast::<dux_core::client::CliError>()
            .unwrap();
        assert_eq!(
            failed,
            dux_core::client::CliError::new(
                dux_core::client::Exit::Failed,
                "could not print the result: refused"
            )
        );

        let own = finish_config(Err(anyhow!("unknown flag: --nope"))).unwrap_err();
        assert_eq!(own.to_string(), "unknown flag: --nope");
    }

    /// The agents folder a first start writes, and an unset one, are both the
    /// default.
    #[test]
    fn config_diff_reports_no_agents_folder_for_a_fresh_install_or_an_unset_one() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        crate::config::ensure_config(&paths).expect("first start");
        let unset = fs::read_to_string(&paths.config_path)
            .unwrap()
            .lines()
            .filter(|line| !line.starts_with("standalone_agents_directory"))
            .collect::<Vec<_>>()
            .join("\n");
        for text in [fs::read_to_string(&paths.config_path).unwrap(), unset] {
            fs::write(&paths.config_path, &text).unwrap();
            for form in [DiffForm::Summary, DiffForm::Raw] {
                let mut out = Vec::new();
                run_diff(&paths, form, &mut out).expect("diff");
                let said = String::from_utf8(out).unwrap();
                assert!(!said.contains("standalone_agents_directory"), "{said}");
            }
        }
    }

    #[test]
    fn config_regenerate_and_restore_docs_have_nothing_to_do_on_a_fresh_install() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        crate::config::ensure_config(&paths).expect("first start");
        let held_back = dux_core::config_keys::HeldBack::Masked;
        let mut out = Vec::new();
        run_regenerate(&paths, ConfigRewrite::Preview, held_back, &mut out).expect("regenerate");
        let said = String::from_utf8(out).unwrap();
        assert!(said.contains("nothing to do"), "{said}");
        let mut out = Vec::new();
        run_restore_docs(&paths, ConfigRewrite::Preview, held_back, &mut out).expect("restore");
        let said = String::from_utf8(out).unwrap();
        assert!(said.contains("nothing to do"), "{said}");
    }

    /// A config.toml that is a link to a file that is gone is not "no config
    /// file": the commands that read it say what the link points at.
    #[test]
    fn a_dangling_config_link_is_named_rather_than_read_as_no_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        std::os::unix::fs::symlink(tmp.path().join("gone.toml"), &paths.config_path).expect("link");
        let held_back = dux_core::config_keys::HeldBack::Masked;
        let outcomes = [
            run_diff(&paths, DiffForm::Summary, &mut Vec::new()),
            run_restore_docs(&paths, ConfigRewrite::Preview, held_back, &mut Vec::new()),
            run_regenerate(&paths, ConfigRewrite::Preview, held_back, &mut Vec::new()),
        ];
        for outcome in outcomes {
            let said = outcome.expect_err("refused").to_string();
            assert!(said.contains("gone.toml"), "{said}");
        }
        assert!(
            fs::symlink_metadata(&paths.config_path).is_ok_and(|meta| meta.is_symlink()),
            "the link is left alone"
        );
    }

    #[test]
    fn a_help_flag_asks_for_help_until_a_literal_double_dash() {
        let args = |a: &[&str]| {
            a.iter()
                .map(std::string::ToString::to_string)
                .collect::<Vec<_>>()
        };
        assert!(asks_for_help(&args(&["get", "--help"])));
        assert!(asks_for_help(&args(&["set", "k", "v", "-h"])));
        assert!(!asks_for_help(&args(&["set", "k", "--", "--help"])));
        assert!(!asks_for_help(&args(&["set", "k", "v"])));
    }
    use crate::config::{self, Config};
    use crate::keybindings::RuntimeBindings;
    use crate::model::{AgentSession, ProviderKind, SessionStatus};

    /// A factory reset still runs on a config.toml dux cannot load: the grace
    /// it gives each process falls back to the default instead of stopping the
    /// reset, and a loadable file's own setting is honoured.
    #[test]
    fn a_reset_grace_falls_back_to_the_default_when_the_config_will_not_load() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let default_grace = dux_core::config::shutdown_grace(
            dux_core::config::Config::default().shutdown_timeout_seconds,
        );
        fs::write(&paths.config_path, "this is [not toml\n").expect("write");
        assert!(dux_core::config::load_config(&paths).is_err());
        assert_eq!(
            reset_grace(&paths, &mut ResetReport::discarding()),
            default_grace
        );

        fs::write(&paths.config_path, "shutdown_timeout_seconds = 3\n").expect("write");
        assert_eq!(
            reset_grace(&paths, &mut ResetReport::discarding()),
            dux_core::config::shutdown_grace(3),
            "a loadable file's own grace is used",
        );
    }

    /// A startup command's job that dux left running (recorded in
    /// the saved process registry for agent m1, in m1's worktree) is still
    /// running when `dux config reset --all` runs. The reset ends it first and
    /// then removes everything, so nothing is left running in a folder that
    /// is gone.
    #[test]
    fn factory_reset_ends_a_recorded_dux_job_before_removing_its_worktree() {
        use std::os::unix::process::CommandExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let worktree = paths.worktrees_root.join("proj").join("feat");
        fs::create_dir_all(&worktree).expect("worktree");
        let mut command = std::process::Command::new("sleep");
        command.arg("60").current_dir(&worktree);
        // SAFETY: the hook runs in the forked child before exec and calls only
        // `setsid`, which is async-signal-safe and touches no Rust state.
        unsafe {
            command.pre_exec(|| {
                rustix::process::setsid().map_err(std::io::Error::from)?;
                Ok(())
            });
        }
        let mut job = command.spawn().expect("spawn the job");
        let session = dux_core::process_sessions::ProcessSession::started_now(job.id());
        let now = Utc::now();
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_session(&AgentSession {
                id: "m1".to_string(),
                slot_tab_id: "m1-slot".to_string(),
                provider: ProviderKind::new("claude"),
                workspace: dux_core::model::AgentWorkspace::Managed(
                    dux_core::model::ManagedWorkspace {
                        project_id: "p1".to_string(),
                        project_path: None,
                        source_branch: "main".to_string(),
                        branch_name: "feat".to_string(),
                        initial_branch: "feat".to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: worktree.to_string_lossy().to_string(),
                    },
                ),
                title: None,
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
            })
            .expect("upsert managed");
        store
            .replace_process_registry(&[dux_core::process_sessions::StoredSession {
                owner: Some("m1".to_string()),
                session,
                folder: worktree.clone(),
                standalone: false,
                survivors: Vec::new(),
                label: Some("an agent's startup command".into()),
            }])
            .expect("save the registry");
        drop(store);

        run_reset(
            &paths,
            ResetScope::Everything,
            &mut ResetReport::discarding(),
        )
        .expect("reset");

        let still_running = job.try_wait().expect("try_wait").is_none();
        let _ = job.kill();
        let _ = job.wait();
        assert!(
            !still_running,
            "the recorded dux job (pid {}) was left running",
            job.id()
        );
        assert!(
            !worktree.exists(),
            "its worktree is removed once it stopped"
        );
        assert!(!paths.sessions_db_path.exists(), "the database goes too");
    }

    /// A project whose repository lives under the worktrees root is KEPT by
    /// the reset (a project's repository is the user's), but the project
    /// terminal's program recorded there is still stopped: the reset stops
    /// everything dux started.
    #[test]
    fn a_factory_reset_stops_a_project_terminals_program_in_a_kept_repository() {
        use std::os::unix::process::CommandExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let project_repo = paths.worktrees_root.join("vendor");
        fs::create_dir_all(&project_repo).expect("project dir");
        fs::write(project_repo.join("keep.txt"), "mine\n").expect("seed");
        let mut command = std::process::Command::new("sleep");
        command.arg("60").current_dir(&project_repo);
        // SAFETY: the hook runs in the forked child before exec and calls only
        // `setsid`, which is async-signal-safe and touches no Rust state.
        unsafe {
            command.pre_exec(|| {
                rustix::process::setsid().map_err(std::io::Error::from)?;
                Ok(())
            });
        }
        let mut job = command.spawn().expect("spawn the job");
        let session = dux_core::process_sessions::ProcessSession::started_now(job.id());
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_project(&dux_core::config::ProjectConfig {
                id: "p2".to_string(),
                path: project_repo.to_string_lossy().into_owned(),
                name: Some("vendor".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::default(),
            })
            .expect("upsert project");
        store
            .replace_process_registry(&[dux_core::process_sessions::StoredSession {
                owner: Some(dux_core::process_sessions::UNOWNED_PTYS.to_string()),
                session,
                folder: project_repo.clone(),
                standalone: false,
                survivors: Vec::new(),
                label: Some("a project terminal".into()),
            }])
            .expect("save the registry");
        drop(store);

        let _ = reset_agent_data(&paths, &mut ResetReport::discarding());

        let alive = job.try_wait().expect("try_wait").is_none();
        let _ = job.kill();
        let _ = job.wait();
        assert!(
            project_repo.join("keep.txt").exists(),
            "the repository is kept"
        );
        assert!(
            !alive,
            "the project terminal's job (pid {}) working in the project's repository {} \
             was left running",
            job.id(),
            project_repo.display()
        );
    }

    /// A project terminal's session (started at the project's repository,
    /// outside the worktrees root) has two processes: one job working in agent
    /// m1's worktree, and another working in the repository itself. Both are
    /// stopped, wherever they work.
    #[test]
    fn a_factory_reset_stops_a_terminal_job_working_outside_the_worktrees() {
        use std::os::unix::process::CommandExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).expect("repo");
        let worktree = paths.worktrees_root.join("proj").join("feat");
        fs::create_dir_all(&worktree).expect("worktree");
        // The leader works in the repository; its child in the worktree.
        let mut command = std::process::Command::new("sh");
        command
            .arg("-c")
            .arg(format!(
                "(cd '{}' && exec sleep 61) & exec sleep 62",
                worktree.display()
            ))
            .current_dir(&repo);
        // SAFETY: the hook runs in the forked child before exec and calls only
        // `setsid`, which is async-signal-safe and touches no Rust state.
        unsafe {
            command.pre_exec(|| {
                rustix::process::setsid().map_err(std::io::Error::from)?;
                Ok(())
            });
        }
        let mut job = command.spawn().expect("spawn the job");
        let session = dux_core::process_sessions::ProcessSession::started_now(job.id());
        std::thread::sleep(std::time::Duration::from_millis(300));
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .replace_process_registry(&[dux_core::process_sessions::StoredSession {
                owner: Some(dux_core::process_sessions::UNOWNED_PTYS.to_string()),
                session,
                folder: repo.clone(),
                standalone: false,
                survivors: Vec::new(),
                label: Some("a project terminal".into()),
            }])
            .expect("save the registry");
        drop(store);

        let _ = reset_agent_data(&paths, &mut ResetReport::discarding());

        let repo_job_alive = job.try_wait().expect("try_wait").is_none();
        // End the whole group we started, whatever the reset did.
        let _ = rustix::process::kill_process_group(
            rustix::process::Pid::from_raw(job.id().cast_signed()).unwrap(),
            rustix::process::Signal::KILL,
        );
        let _ = job.kill();
        let _ = job.wait();
        assert!(
            !repo_job_alive,
            "a job a project terminal left working in the repository {} (pid {}) was left \
             running",
            repo.display(),
            job.id()
        );
    }

    /// A project terminal's session (recorded under the unowned key, started
    /// at the project's repository, OUTSIDE the worktrees root) left a job
    /// running whose working directory is agent m1's worktree. The reset looks
    /// at where each job works, not only at sessions started under the
    /// worktrees root, so it ends this job or keeps the folder it works in.
    #[test]
    fn factory_reset_never_removes_a_worktree_a_recorded_terminal_job_works_in() {
        use std::os::unix::process::CommandExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).expect("repo");
        let worktree = paths.worktrees_root.join("proj").join("feat");
        fs::create_dir_all(&worktree).expect("worktree");
        let mut command = std::process::Command::new("sleep");
        command.arg("60").current_dir(&worktree);
        // SAFETY: the hook runs in the forked child before exec and calls only
        // `setsid`, which is async-signal-safe and touches no Rust state.
        unsafe {
            command.pre_exec(|| {
                rustix::process::setsid().map_err(std::io::Error::from)?;
                Ok(())
            });
        }
        let mut job = command.spawn().expect("spawn the job");
        let session = dux_core::process_sessions::ProcessSession::started_now(job.id());
        let now = Utc::now();
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_session(&AgentSession {
                id: "m1".to_string(),
                slot_tab_id: "m1-slot".to_string(),
                provider: ProviderKind::new("claude"),
                workspace: dux_core::model::AgentWorkspace::Managed(
                    dux_core::model::ManagedWorkspace {
                        project_id: "p1".to_string(),
                        project_path: None,
                        source_branch: "main".to_string(),
                        branch_name: "feat".to_string(),
                        initial_branch: "feat".to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: worktree.to_string_lossy().to_string(),
                    },
                ),
                title: None,
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
            })
            .expect("upsert managed");
        store
            .replace_process_registry(&[dux_core::process_sessions::StoredSession {
                owner: Some(dux_core::process_sessions::UNOWNED_PTYS.to_string()),
                session,
                folder: repo.clone(),
                standalone: false,
                survivors: Vec::new(),
                label: Some("a project terminal".into()),
            }])
            .expect("save the registry");
        drop(store);

        let _ = reset_agent_data(&paths, &mut ResetReport::discarding());

        let still_running = job.try_wait().expect("try_wait").is_none();
        let _ = job.kill();
        let _ = job.wait();
        assert!(
            worktree.exists() || !still_running,
            "the reset removed {} while the dux job recorded by a project terminal (pid {}) was still working in it",
            worktree.display(),
            job.id()
        );
    }

    /// A process a standalone agent's run left running is stopped like every
    /// other recorded one, and the reset then goes on; the agent's folder is
    /// the user's and stays.
    #[test]
    fn a_factory_reset_stops_a_recorded_standalone_process_and_keeps_its_folder() {
        struct Kill(std::process::Child);
        impl Drop for Kill {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        use std::os::unix::process::CommandExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(&tmp.path().join("dux"));
        fs::create_dir_all(&paths.root).expect("root");
        let folder = tmp.path().join("my-notes");
        fs::create_dir_all(&folder).expect("folder");
        let mut command = std::process::Command::new("sleep");
        command.arg("60").current_dir(&folder);
        // SAFETY: the hook runs in the forked child before exec and calls only
        // `setsid`, which is async-signal-safe and touches no Rust state.
        unsafe {
            command.pre_exec(|| {
                rustix::process::setsid().map_err(std::io::Error::from)?;
                Ok(())
            });
        }
        let mut job = Kill(command.spawn().expect("spawn the job"));
        let session = dux_core::process_sessions::ProcessSession::started_now(job.0.id());
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .replace_process_registry(&[dux_core::process_sessions::StoredSession {
                owner: Some("s1".to_string()),
                session,
                folder: folder.clone(),
                standalone: true,
                survivors: Vec::new(),
                label: None,
            }])
            .expect("save the registry");
        drop(store);

        run_reset(
            &paths,
            ResetScope::Everything,
            &mut ResetReport::discarding(),
        )
        .expect("reset");

        assert!(
            job.0.try_wait().expect("try_wait").is_some(),
            "the standalone agent's process was stopped"
        );
        assert!(folder.exists(), "its folder is kept");
        assert!(!paths.sessions_db_path.exists(), "the database goes");
    }

    /// If dux cannot read what it recorded starting, it cannot know nothing is
    /// running, so the reset deletes nothing and says why.
    #[test]
    fn a_factory_reset_deletes_nothing_when_the_recorded_programs_cannot_be_read() {
        // A body that is not text, and a text body that is not a registry.
        for body in ["x'ff'", "'this is not json'"] {
            let harness = ResetHarness::new();
            harness.write_config_with_log_path("logs/custom.log");
            let worktree = harness.create_session("agent-1");
            let store = SessionStore::open(&harness.paths.sessions_db_path).expect("store");
            store.replace_process_registry(&[]).expect("registry row");
            drop(store);
            let conn = rusqlite::Connection::open(&harness.paths.sessions_db_path).expect("raw");
            conn.execute(
                &format!("update process_registry set body = {body} where id = 1"),
                [],
            )
            .expect("make the body unreadable");
            drop(conn);

            let refusal = run_reset(
                &harness.paths,
                ResetScope::Everything,
                &mut ResetReport::discarding(),
            )
            .expect_err("the reset refuses");

            let message = format!("{refusal:#}");
            assert!(
                message.contains("could not check which programs are still running"),
                "{body}: {message}"
            );
            assert!(message.contains("deleted nothing"), "{body}: {message}");
            assert!(worktree.exists(), "{body}");
            assert!(harness.paths.config_path.exists(), "{body}");
            assert!(harness.paths.sessions_db_path.exists(), "{body}");
        }
    }

    /// Without the project or agent records dux cannot tell which folders under
    /// the worktrees root are a user's, so the reset deletes nothing and says
    /// how to get past the unreadable record.
    #[test]
    fn a_factory_reset_deletes_nothing_when_its_records_cannot_be_read() {
        // An unreadable agent row already stops the database from opening.
        for (what, failed, corrupt) in [
            (
                "the projects recorded in",
                "read",
                "insert into projects (id, path, created_at, updated_at) \
                 values ('p', x'ff', 'now', 'now')",
            ),
            (
                "the session database",
                "opened",
                "update agent_sessions set created_at = x'ff'",
            ),
        ] {
            let harness = ResetHarness::new();
            harness.write_config_with_log_path("logs/custom.log");
            let worktree = harness.create_session("agent-1");
            let conn = rusqlite::Connection::open(&harness.paths.sessions_db_path).expect("raw");
            conn.execute(corrupt, []).expect("an unreadable row");
            drop(conn);

            let refusal = run_reset(
                &harness.paths,
                ResetScope::Everything,
                &mut ResetReport::discarding(),
            )
            .expect_err("the reset refuses");

            let message = format!("{refusal:#}");
            let db = harness.paths.sessions_db_path.display();
            let worktrees = harness.paths.worktrees_root.display();
            let head = format!(
                "dux config reset --all deleted nothing: {what} {db} could not be {failed}, so \
                 dux cannot tell which folders under {worktrees} are yours ("
            );
            let tail = format!(
                "). To reset anyway, quit dux and anything it started, move anything of yours \
                 out of {worktrees} (a project kept inside it would be removed with it), delete \
                 {db} yourself, and run the reset again."
            );
            assert!(message.starts_with(&head), "{what}: {message}");
            assert!(message.ends_with(&tail), "{what}: {message}");
            assert!(worktree.exists(), "{what}");
            assert!(harness.paths.config_path.exists(), "{what}");
            assert!(harness.paths.sessions_db_path.exists(), "{what}");
        }
    }

    /// A factory reset removes the folder dux created for a standalone agent,
    /// with everything in it, and keeps a folder the user chose.
    #[test]
    fn a_factory_reset_removes_the_folders_dux_created_and_keeps_chosen_ones() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let created =
            dux_core::agent_folders::create_agent_folder(&tmp.path().join("agents"), "otter")
                .expect("created");
        fs::write(created.path.join("notes.txt"), "agent wrote this\n").expect("seed");
        let chosen = tmp.path().join("my-notes");
        fs::create_dir_all(&chosen).expect("chosen dir");
        fs::write(chosen.join("notes.txt"), "mine\n").expect("seed");

        let now = Utc::now();
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        for (id, workspace) in [
            (
                "made",
                dux_core::model::FolderWorkspace {
                    folder_path: created.path.to_string_lossy().into_owned(),
                    origin: dux_core::model::FolderOrigin::CreatedByDux(created.identity),
                },
            ),
            (
                "picked",
                dux_core::model::FolderWorkspace::chosen(chosen.to_string_lossy().to_string()),
            ),
        ] {
            store
                .upsert_session(&AgentSession {
                    id: id.to_string(),
                    slot_tab_id: format!("{id}-slot"),
                    provider: ProviderKind::new("claude"),
                    workspace: dux_core::model::AgentWorkspace::Folder(workspace),
                    title: Some(id.to_string()),
                    started_providers: Vec::new(),
                    desired_running: false,
                    auto_reopen_enabled: false,
                    status: SessionStatus::Detached,
                    created_at: now,
                    updated_at: now,
                    last_focused_tab: None,
                })
                .expect("upsert");
        }
        drop(store);

        reset_agent_data(&paths, &mut ResetReport::discarding()).expect("reset");

        assert!(!created.path.exists(), "the folder dux created goes");
        assert_eq!(
            fs::read_to_string(chosen.join("notes.txt")).expect("kept"),
            "mine\n",
            "the folder the user chose stays"
        );
    }

    /// A project whose repository IS a folder dux created for a standalone
    /// agent keeps that folder through a factory reset.
    #[test]
    fn a_factory_reset_keeps_a_created_folder_that_is_a_projects_repository() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let created =
            dux_core::agent_folders::create_agent_folder(&tmp.path().join("agents"), "otter")
                .expect("created");
        fs::write(created.path.join("notes.txt"), "project work\n").expect("seed");
        let now = Utc::now();
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_session(&AgentSession {
                id: "made".to_string(),
                slot_tab_id: "made-slot".to_string(),
                provider: ProviderKind::new("claude"),
                workspace: dux_core::model::AgentWorkspace::Folder(
                    dux_core::model::FolderWorkspace {
                        folder_path: created.path.to_string_lossy().into_owned(),
                        origin: dux_core::model::FolderOrigin::CreatedByDux(created.identity),
                    },
                ),
                title: Some("otter".to_string()),
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
            })
            .expect("upsert");
        store
            .upsert_project(&dux_core::config::ProjectConfig {
                id: "p1".to_string(),
                path: created.path.to_string_lossy().into_owned(),
                name: Some("otter".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::default(),
            })
            .expect("upsert project");
        drop(store);

        reset_agent_data(&paths, &mut ResetReport::discarding()).expect("reset");

        assert_eq!(
            fs::read_to_string(created.path.join("notes.txt")).expect("kept"),
            "project work\n"
        );
        assert!(
            !created
                .path
                .join(dux_core::agent_folders::MARKER_FILE_NAME)
                .exists(),
            "a folder the reset keeps is let go of"
        );
    }

    #[derive(Clone, Default)]
    struct Heard(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

    impl std::io::Write for Heard {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A program that starts working in a folder dux created after the reset's
    /// first look keeps that folder.
    #[test]
    fn a_factory_reset_keeps_a_created_folder_a_program_is_working_in() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let created =
            dux_core::agent_folders::create_agent_folder(&tmp.path().join("agents"), "otter")
                .expect("created");
        let mut working = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(&created.path)
            .spawn()
            .expect("a program working in the folder");
        let warnings = Heard::default();
        let mut report = ResetReport {
            out: Box::new(std::io::sink()),
            err: Box::new(warnings.clone()),
        };
        let mut kept = Vec::new();

        remove_created_folders(
            &[(created.path.clone(), created.identity)],
            &mut kept,
            &mut report,
        );
        let _ = working.kill();
        let _ = working.wait();

        assert!(created.path.is_dir(), "the folder is kept");
        assert_eq!(kept, vec![(created.path.clone(), created.identity.mark)]);
        let heard = String::from_utf8(warnings.0.borrow().clone()).unwrap();
        assert!(
            heard.contains(&format!(
                "warning: kept the standalone agent folder {}: sleep (pid {}) is working in it",
                created.path.display(),
                working.id()
            )),
            "{heard}"
        );
    }

    /// A git worktree inside a folder dux created keeps the folder through a
    /// factory reset, whatever repository it belongs to.
    #[test]
    fn a_factory_reset_keeps_a_created_folder_holding_a_git_worktree() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let created =
            dux_core::agent_folders::create_agent_folder(&tmp.path().join("agents"), "otter")
                .expect("created");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        let git = |args: &[&str]| {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(&repo)
                .output()
                .expect("git");
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        git(&["init", "-b", "main"]);
        git(&[
            "-c",
            "user.email=t@example.com",
            "-c",
            "user.name=t",
            "commit",
            "--allow-empty",
            "-m",
            "init",
        ]);
        let inner = created.path.join("checkout");
        git(&["worktree", "add", "-b", "mine", inner.to_str().unwrap()]);
        fs::write(inner.join("work.txt"), "mine").expect("seed");
        let warnings = Heard::default();
        let mut report = ResetReport {
            out: Box::new(std::io::sink()),
            err: Box::new(warnings.clone()),
        };
        let mut kept = Vec::new();

        remove_created_folders(
            &[(created.path.clone(), created.identity)],
            &mut kept,
            &mut report,
        );

        assert!(
            inner.join("work.txt").is_file(),
            "the worktree inside is kept"
        );
        assert_eq!(kept, vec![(created.path.clone(), created.identity.mark)]);
        let heard = String::from_utf8(warnings.0.borrow().clone()).unwrap();
        assert!(
            heard.contains(&format!("the worktree at {} is inside it", inner.display())),
            "{heard}"
        );
    }

    /// When an agent's repository is gone, git cannot list its worktrees, and
    /// the reset looks in the agent's worktree itself: a worktree there keeps it.
    #[test]
    fn a_factory_reset_keeps_a_worktree_holding_one_when_its_repository_is_gone() {
        let tempdir = TempDir::new().expect("tempdir");
        let repo = tempdir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        let git = |args: &[&str]| {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(&repo)
                .output()
                .expect("git");
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        git(&["init", "-b", "main"]);
        git(&[
            "-c",
            "user.email=t@example.com",
            "-c",
            "user.name=t",
            "commit",
            "--allow-empty",
            "-m",
            "init",
        ]);
        let paths = paths_under(tempdir.path());
        let worktree = paths.worktrees_root.join("proj").join("wt");
        git(&["worktree", "add", "-b", "wt", worktree.to_str().unwrap()]);
        let inner = worktree.join("mine");
        git(&["worktree", "add", "-b", "mine", inner.to_str().unwrap()]);
        fs::write(inner.join("work.txt"), "mine").expect("seed");
        fs::rename(&repo, tempdir.path().join("repo-moved")).expect("move the repository");
        let managed = dux_core::model::ManagedWorkspace {
            project_id: "proj".to_string(),
            project_path: Some(repo.to_string_lossy().to_string()),
            source_branch: "main".to_string(),
            branch_name: "wt".to_string(),
            initial_branch: "wt".to_string(),
            branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
            worktree_path: worktree.to_string_lossy().to_string(),
        };
        let warnings = Heard::default();
        let mut report = ResetReport {
            out: Box::new(std::io::sink()),
            err: Box::new(warnings.clone()),
        };

        let outcome = remove_session_worktree(
            &paths,
            &managed,
            &dux_core::branch_history::unasked_plan(&managed, Utc::now(), &[]),
            &[],
            &mut report,
        );

        assert!(matches!(outcome, SessionWorktreeReset::Skipped));
        assert!(
            inner.join("work.txt").is_file(),
            "the worktree inside is kept"
        );
        let heard = String::from_utf8(warnings.0.borrow().clone()).unwrap();
        assert!(
            heard.contains(&format!("the worktree at {} is inside it", inner.display())),
            "{heard}"
        );
    }

    /// A folder whose agent was deleted with it, and whose deletion had not
    /// finished, goes with a factory reset too.
    #[test]
    fn a_factory_reset_finishes_deleting_a_folder_whose_agent_is_gone() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let created =
            dux_core::agent_folders::create_agent_folder(&tmp.path().join("agents"), "otter")
                .expect("created");
        fs::write(created.path.join("notes.txt"), "agent wrote this\n").expect("seed");
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .delete_session_with_folder_removal(
                "gone",
                Some(&dux_core::storage::PendingFolderRemoval {
                    session_id: "gone".to_string(),
                    label: "otter".to_string(),
                    path: created.path.to_string_lossy().into_owned(),
                    identity: created.identity,
                }),
            )
            .expect("written down");
        drop(store);

        reset_agent_data(&paths, &mut ResetReport::discarding()).expect("reset");

        assert!(!created.path.exists());
    }

    /// A database another connection still holds when the reset deletes it has its
    /// write-ahead log and shared-memory index beside it, and they go with it.
    #[test]
    fn a_factory_reset_removes_the_databases_write_ahead_files_with_it() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        drop(SessionStore::open(&paths.sessions_db_path).expect("store"));
        let holder = rusqlite::Connection::open(&paths.sessions_db_path).expect("holder");
        holder
            .execute_batch(
                "PRAGMA wal_autocheckpoint=0; CREATE TABLE stale (x); INSERT INTO stale VALUES (1);",
            )
            .expect("a change not yet written back");
        let companions = [
            tmp.path().join("sessions.sqlite3-wal"),
            tmp.path().join("sessions.sqlite3-shm"),
        ];
        assert!(
            companions.iter().all(|file| file.exists()),
            "{companions:?}"
        );

        reset_agent_data(&paths, &mut ResetReport::discarding()).expect("reset");

        let left: Vec<_> = companions.iter().filter(|file| file.exists()).collect();
        drop(holder);
        assert!(left.is_empty(), "the reset left {left:?}");
    }

    thread_local! {
        /// The files whose removal fails on this test's thread, as if the file system refused it.
        static REFUSED_REMOVALS: std::cell::RefCell<Vec<PathBuf>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Whether a test refused the removal of `path` on this thread.
    pub(super) fn removal_refused(path: &Path) -> bool {
        REFUSED_REMOVALS.with_borrow(|refused| refused.iter().any(|file| file == path))
    }

    /// The database a connection holds, with a change still in its write-ahead log, and
    /// the paths of its write-ahead log and shared-memory index, which both exist.
    fn database_with_write_ahead_files(paths: &DuxPaths) -> (rusqlite::Connection, [PathBuf; 2]) {
        let holder = rusqlite::Connection::open(&paths.sessions_db_path).expect("holder");
        holder
            .execute_batch(
                "PRAGMA wal_autocheckpoint=0; CREATE TABLE stale (x); INSERT INTO stale VALUES (1);",
            )
            .expect("a change not yet written back");
        let companions = ["-wal", "-shm"].map(|suffix| {
            let mut companion = paths.sessions_db_path.clone().into_os_string();
            companion.push(suffix);
            PathBuf::from(companion)
        });
        assert!(
            companions.iter().all(|file| file.exists()),
            "{companions:?}"
        );
        (holder, companions)
    }

    /// The write-ahead files go before the database, so a reset that stops at the
    /// database leaves no log beside it.
    #[test]
    fn a_factory_reset_that_cannot_remove_the_database_has_removed_its_write_ahead_files() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        drop(SessionStore::open(&paths.sessions_db_path).expect("store"));
        let (holder, companions) = database_with_write_ahead_files(&paths);
        REFUSED_REMOVALS.with_borrow_mut(|refused| refused.push(paths.sessions_db_path.clone()));

        let outcome = reset_agent_data(&paths, &mut ResetReport::discarding());

        let left: Vec<_> = companions.iter().filter(|file| file.exists()).collect();
        drop(holder);
        assert!(outcome.is_err(), "the refused database stops the reset");
        assert!(paths.sessions_db_path.exists());
        assert!(
            left.is_empty(),
            "the reset left {left:?} beside the database"
        );
    }

    /// A reset that stops at the database leaves it with the changes its write-ahead log held,
    /// read from the database file alone.
    #[test]
    fn a_factory_reset_that_cannot_remove_the_database_leaves_it_whole() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        drop(SessionStore::open(&paths.sessions_db_path).expect("store"));
        let (holder, _) = database_with_write_ahead_files(&paths);
        REFUSED_REMOVALS.with_borrow_mut(|refused| refused.push(paths.sessions_db_path.clone()));

        let outcome = reset_agent_data(&paths, &mut ResetReport::discarding());

        // Immutable: SQLite reads the file as it is, with no lock and no write-ahead log.
        let file_alone = rusqlite::Connection::open_with_flags(
            format!("file:{}?immutable=1", paths.sessions_db_path.display()),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
        )
        .expect("the database file");
        let kept: Result<i64, _> =
            file_alone.query_row("SELECT x FROM stale", [], |row| row.get(0));
        drop(holder);
        assert!(outcome.is_err(), "the refused database stops the reset");
        assert_eq!(kept.ok(), Some(1));
    }

    /// A reader that keeps the log from being written in is said in one sentence.
    #[test]
    fn a_factory_reset_says_in_one_sentence_that_a_reader_kept_the_log_from_the_database() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        drop(SessionStore::open(&paths.sessions_db_path).expect("store"));
        let (_writer, _) = database_with_write_ahead_files(&paths);
        let reader = rusqlite::Connection::open(&paths.sessions_db_path).expect("reader");
        reader
            .execute_batch("BEGIN; SELECT count(*) FROM stale;")
            .expect("a read in progress");
        let warnings = Heard::default();
        let mut report = ResetReport {
            out: Box::new(std::io::sink()),
            err: Box::new(warnings.clone()),
        };

        let folded = log_written_into_database(&paths, &mut report);

        let heard = String::from_utf8(warnings.0.borrow().clone()).unwrap();
        assert!(!folded, "the reader keeps part of the log out");
        assert!(
            heard.starts_with("warning: another program was reading the session database"),
            "{heard}"
        );
        assert!(!heard.contains("  "), "{heard:?}");
    }

    /// A write-ahead file the reset cannot remove is said, and the reset still removes
    /// the rest and lets go of the folders it keeps.
    #[test]
    fn a_factory_reset_says_which_write_ahead_file_it_could_not_remove_and_goes_on() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let created =
            dux_core::agent_folders::create_agent_folder(&tmp.path().join("agents"), "otter")
                .expect("created");
        let now = Utc::now();
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_session(&AgentSession {
                id: "made".to_string(),
                slot_tab_id: "made-slot".to_string(),
                provider: ProviderKind::new("claude"),
                workspace: dux_core::model::AgentWorkspace::Folder(
                    dux_core::model::FolderWorkspace {
                        folder_path: created.path.to_string_lossy().into_owned(),
                        origin: dux_core::model::FolderOrigin::CreatedByDux(created.identity),
                    },
                ),
                title: Some("otter".to_string()),
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
            })
            .expect("upsert");
        store
            .upsert_project(&dux_core::config::ProjectConfig {
                id: "p1".to_string(),
                path: created.path.to_string_lossy().into_owned(),
                name: Some("otter".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::default(),
            })
            .expect("upsert project");
        drop(store);
        let (holder, [wal, shm]) = database_with_write_ahead_files(&paths);
        REFUSED_REMOVALS.with_borrow_mut(|refused| refused.push(wal.clone()));
        let (mut report, _, warnings) = reading_report();

        let outcome = reset_agent_data(&paths, &mut report);

        let shm_left = shm.exists();
        drop(holder);
        outcome.expect("a write-ahead file left behind does not stop the reset");
        let warnings = warnings.text();
        assert!(
            warnings.contains(&format!("failed to remove {}", wal.display())),
            "{warnings}"
        );
        assert!(!shm_left, "the reset stopped at the write-ahead log");
        assert!(!paths.sessions_db_path.exists());
        assert!(
            !created
                .path
                .join(dux_core::agent_folders::MARKER_FILE_NAME)
                .exists(),
            "the reset stopped before it let go of the folder it keeps"
        );
    }

    /// A factory reset must not remove a STANDALONE agent's folder, even when
    /// the user pointed that agent at a directory inside dux's own managed
    /// area. The per-session loop already skips it; the sweep of the whole
    /// worktrees root afterwards did not, so the guard held for one line and
    /// then the directory went anyway.
    ///
    /// Nothing refuses a folder under the managed root at creation, so this is
    /// reachable, not theoretical.
    #[test]
    fn a_factory_reset_keeps_a_standalone_agents_folder_inside_the_managed_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        // A managed worktree dux made, and a standalone folder the user chose
        // that happens to live beside it under the same root.
        let managed = paths.worktrees_root.join("proj").join("feat");
        let occupied = paths.worktrees_root.join("my-notes");
        fs::create_dir_all(&managed).expect("managed dir");
        fs::create_dir_all(&occupied).expect("occupied dir");
        fs::write(occupied.join("notes.txt"), "mine\n").expect("seed a file");

        let now = Utc::now();
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_session(&AgentSession {
                id: "sa1".to_string(),
                slot_tab_id: "sa1-slot".to_string(),
                provider: ProviderKind::new("claude"),
                workspace: dux_core::model::AgentWorkspace::Folder(
                    dux_core::model::FolderWorkspace::chosen(
                        occupied.to_string_lossy().to_string(),
                    ),
                ),
                title: Some("my-notes".to_string()),
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
            })
            .expect("upsert standalone");
        drop(store);

        reset_agent_data(&paths, &mut ResetReport::discarding()).expect("reset");

        assert!(
            occupied.exists(),
            "a standalone agent's folder is the user's and survives a factory reset"
        );
        assert_eq!(
            fs::read_to_string(occupied.join("notes.txt")).expect("the file survives"),
            "mine\n",
            "and so does everything in it"
        );
        assert!(
            !managed.exists(),
            "dux's own managed worktree is still reset: it made that one"
        );
    }

    /// The other door into the same data loss: the folder is not beside the
    /// managed worktrees, it is INSIDE one. The removal of that worktree ends in
    /// an unconditional `remove_dir_all`, so it took the user's folder with it,
    /// and which of the two rows the loader returned first decided whether it
    /// happened at all.
    ///
    /// Reachable: point a standalone agent at an empty directory under the
    /// managed root, then create a managed agent whose worktree lands on it.
    #[test]
    fn a_factory_reset_keeps_a_standalone_folder_inside_a_managed_worktree() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let managed_worktree = paths.worktrees_root.join("proj").join("feat");
        let occupied = managed_worktree.join("notes");
        fs::create_dir_all(&occupied).expect("occupied dir");
        fs::write(occupied.join("notes.txt"), "mine\n").expect("seed a file");

        let now = Utc::now();
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        // The MANAGED row first, so the loader's order is the hostile one even
        // without relying on how it sorts.
        store
            .upsert_session(&AgentSession {
                id: "m1".to_string(),
                slot_tab_id: "m1-slot".to_string(),
                provider: ProviderKind::new("claude"),
                workspace: dux_core::model::AgentWorkspace::Managed(
                    dux_core::model::ManagedWorkspace {
                        project_id: "p1".to_string(),
                        // No owning repo, so the removal is dux's own and no
                        // git subprocess runs.
                        project_path: None,
                        source_branch: "main".to_string(),
                        branch_name: "feat".to_string(),
                        initial_branch: "feat".to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: managed_worktree.to_string_lossy().to_string(),
                    },
                ),
                title: None,
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
            })
            .expect("upsert managed");
        store
            .upsert_session(&AgentSession {
                id: "sa1".to_string(),
                slot_tab_id: "sa1-slot".to_string(),
                provider: ProviderKind::new("claude"),
                workspace: dux_core::model::AgentWorkspace::Folder(
                    dux_core::model::FolderWorkspace::chosen(
                        occupied.to_string_lossy().to_string(),
                    ),
                ),
                title: Some("notes".to_string()),
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
            })
            .expect("upsert standalone");
        drop(store);

        reset_agent_data(&paths, &mut ResetReport::discarding()).expect("reset");

        assert_eq!(
            fs::read_to_string(occupied.join("notes.txt")).expect("the folder survives"),
            "mine\n",
            "a standalone agent's folder survives even when a managed worktree encloses it"
        );
    }

    /// A standalone agent recorded at `folder`, as the reset's tests write one.
    fn standalone_at(store: &SessionStore, id: &str, folder: &std::path::Path) {
        let now = Utc::now();
        store
            .upsert_session(&AgentSession {
                id: id.to_string(),
                slot_tab_id: format!("{id}-slot"),
                provider: ProviderKind::new("claude"),
                workspace: dux_core::model::AgentWorkspace::Folder(
                    dux_core::model::FolderWorkspace::chosen(folder.to_string_lossy().to_string()),
                ),
                title: Some(id.to_string()),
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
            })
            .expect("upsert standalone");
    }

    /// The reset of `paths` on a thread of its own, or `None` when it has not
    /// ended within 20 seconds; the drive then answers again so it can end.
    fn reset_while_silent(
        paths: &DuxPaths,
        silenced: dux_core::folder_wait::Silenced,
    ) -> Option<Result<()>> {
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let paths = paths.clone();
        let worker = std::thread::spawn(move || {
            let reset = reset_agent_data(&paths, &mut ResetReport::discarding());
            let _ = done_tx.send(());
            reset
        });
        let ended = done_rx
            .recv_timeout(std::time::Duration::from_secs(20))
            .is_ok();
        drop(silenced);
        let reset = worker.join().expect("the reset ends");
        ended.then_some(reset)
    }

    /// A standalone agent works in a folder on a drive that is dead when the
    /// person resets. An earlier run of dux learned where that folder leads: the
    /// reset ends and removes dux's own worktrees. With nothing learned, the
    /// folder may lead into any of them, so the reset deletes nothing and says
    /// which folder did not answer.
    #[test]
    fn a_factory_reset_beside_a_dead_drive_goes_by_what_dux_learned() {
        for learned in [true, false] {
            let tmp = tempfile::tempdir().expect("tempdir");
            let paths = paths_under(tmp.path());
            let managed = paths.worktrees_root.join("proj").join("feat");
            let far = tmp.path().join("drive").join("notes");
            for folder in [&managed, &far] {
                fs::create_dir_all(folder).expect("folder");
            }
            let store = SessionStore::open(&paths.sessions_db_path).expect("store");
            standalone_at(&store, "sa1", &far);
            drop(store);
            if learned {
                rusqlite::Connection::open(&paths.sessions_db_path)
                    .expect("db")
                    .execute(
                        "insert into app_state (key, value) values (?1, ?2)",
                        [
                            format!("real_folder:{}", far.display()),
                            far.canonicalize().expect("real").display().to_string(),
                        ],
                    )
                    .expect("learned");
            }
            let silenced = dux_core::folder_wait::silence(&far);
            let _waiting = dux_core::folder_wait::look(&far);
            silenced.pass_the_wait();

            let reset = reset_while_silent(&paths, silenced)
                .expect("the reset waited for the silent folder");
            assert!(far.exists(), "the standalone agent's folder went");
            if learned {
                reset.expect("the reset ends");
                assert!(!managed.exists(), "dux's own worktree stayed");
            } else {
                let refused = reset
                    .expect_err("nothing learned, nothing goes")
                    .to_string();
                assert!(refused.contains("notes"), "{refused}");
                assert!(refused.contains("never learned"), "{refused}");
                assert!(managed.exists(), "a folder went though the reset refused");
            }
        }
    }

    /// A dux project's repository inside a managed worktree survives a
    /// factory reset: the project is the user's, like a standalone folder.
    #[test]
    fn a_factory_reset_keeps_a_projects_repository_inside_a_managed_worktree() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let managed_worktree = paths.worktrees_root.join("proj").join("feat");
        let project_repo = managed_worktree.join("vendor");
        fs::create_dir_all(&project_repo).expect("project dir");
        fs::write(project_repo.join("keep.txt"), "mine\n").expect("seed a file");
        let now = Utc::now();
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_session(&AgentSession {
                id: "m1".to_string(),
                slot_tab_id: "m1-slot".to_string(),
                provider: ProviderKind::new("claude"),
                workspace: dux_core::model::AgentWorkspace::Managed(
                    dux_core::model::ManagedWorkspace {
                        project_id: "p1".to_string(),
                        project_path: None,
                        source_branch: "main".to_string(),
                        branch_name: "feat".to_string(),
                        initial_branch: "feat".to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: managed_worktree.to_string_lossy().to_string(),
                    },
                ),
                title: None,
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
            })
            .expect("upsert managed");
        store
            .upsert_project(&dux_core::config::ProjectConfig {
                id: "p2".to_string(),
                path: project_repo.to_string_lossy().into_owned(),
                name: Some("vendor".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::default(),
            })
            .expect("upsert project");
        drop(store);

        reset_agent_data(&paths, &mut ResetReport::discarding()).expect("reset");

        assert!(
            project_repo.join("keep.txt").exists(),
            "a project's repository survives a reset even when a managed worktree encloses it"
        );
    }

    /// The skip rule itself, on the four ways two paths can overlap. Only the
    /// two where removing the worktree would take the user's folder with it are
    /// spared.
    #[test]
    fn the_reset_skip_rule_spares_a_worktree_that_is_or_holds_an_occupied_folder() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let worktree = root.join("wt");
        fs::create_dir_all(worktree.join("inner")).expect("dirs");
        fs::create_dir_all(root.join("elsewhere")).expect("dirs");

        // Equal: the standalone agent is running in the worktree itself.
        assert!(worktree_holds_occupied_folder(
            &worktree,
            std::slice::from_ref(&worktree)
        ));
        // The worktree CONTAINS the folder: removing it recursively takes the
        // folder with it.
        assert!(worktree_holds_occupied_folder(
            &worktree,
            &[worktree.join("inner")]
        ));
        // The folder CONTAINS the worktree: dux made the worktree, so it goes,
        // and the user's folder is still there around it.
        assert!(!worktree_holds_occupied_folder(
            &worktree.join("inner"),
            std::slice::from_ref(&worktree)
        ));
        // Disjoint.
        assert!(!worktree_holds_occupied_folder(
            &worktree,
            &[root.join("elsewhere")]
        ));
        // Nothing occupied at all is the ordinary reset.
        assert!(!worktree_holds_occupied_folder(&worktree, &[]));
    }

    #[test]
    fn config_diff_reports_nothing_for_a_default_config() {
        assert!(
            collect_config_changes(&Config::default()).is_empty(),
            "{:#?}",
            collect_config_changes(&Config::default())
        );
    }

    #[test]
    fn config_diff_reports_the_first_load_screen_opt_outs() {
        // Both keys must appear in the summary; a key the differ misses is one
        // `dux config diff` silently ignores.
        let mut config = Config::default();
        config.ui.disable_automated_welcome_screen = true;
        config.ui.disable_release_notes = true;

        // Match the EXACT rendered line, not a substring of the key: a
        // `contains("ui.disable_release_notes")` check also matches a typo'd
        // `ui.disable_release_notes_xyz`, which makes the test useless as a guard.
        let changes = collect_config_changes(&config);
        assert!(
            changes.contains(&"ui.disable_automated_welcome_screen: false -> true".to_string()),
            "{changes:#?}"
        );
        assert!(
            changes.contains(&"ui.disable_release_notes: false -> true".to_string()),
            "{changes:#?}"
        );
        assert_eq!(changes.len(), 2, "nothing else should have changed");
    }

    // dux config diff (summary)

    /// A string no default value contains, so its presence in the output can
    /// only have come from the fixture that planted it.
    const SENTINEL: &str = "sentinel-do-not-print-me-9f3a";

    /// Every path the differ must be able to report, discovered by walking the
    /// serialized default config rather than by anyone listing them.
    ///
    /// Returns `(dotted path, config with exactly that leaf mutated)`.
    fn mutated_leaf_fixtures() -> Vec<(String, Config)> {
        let default = serde_json::to_value(Config::default()).expect("serialize default config");
        assert_eq!(
            serde_json::from_value::<Config>(default.clone()).expect("round-trip default config"),
            Config::default(),
            "the differ compares a JSON projection, so the projection must be lossless"
        );

        let mut fixtures = Vec::new();
        let mut path = Vec::new();
        walk_default_leaves(&default, &default, &mut path, &mut fixtures);
        assert!(
            fixtures.len() > 40,
            "the walk found only {} leaves; the config is much bigger than that",
            fixtures.len()
        );
        fixtures
    }

    /// Top-level subtrees the differ deliberately summarizes instead of
    /// descending into. They are covered by their own fixtures below, because
    /// their reported line is not a leaf path.
    const SUMMARIZED_SUBTREES: &[&str] = &["env", "projects", "macros"];

    fn walk_default_leaves(
        root: &serde_json::Value,
        node: &serde_json::Value,
        path: &mut Vec<String>,
        out: &mut Vec<(String, Config)>,
    ) {
        if path.len() == 1 && SUMMARIZED_SUBTREES.contains(&path[0].as_str()) {
            return;
        }
        match node {
            serde_json::Value::Object(map) => {
                assert!(
                    !map.is_empty(),
                    "no mutation policy for the empty object at {}: decide whether it \
                     recurses or is summarized, then teach this walk about it",
                    path.join(".")
                );
                for (name, child) in map {
                    path.push(name.clone());
                    walk_default_leaves(root, child, path, out);
                    path.pop();
                }
            }
            other => {
                let dotted = path.join(".");
                let mutated = mutate_leaf(root, path, other).unwrap_or_else(|| {
                    panic!(
                        "no candidate mutation for the leaf at {dotted} ({other}); \
                         add one so this exhaustiveness check keeps working"
                    )
                });
                out.push((dotted, mutated));
            }
        }
    }

    /// Replace the leaf at `path` with a different value of the same shape and
    /// deserialize the result. `None` when nothing produced a valid `Config`.
    fn mutate_leaf(
        root: &serde_json::Value,
        path: &[String],
        leaf: &serde_json::Value,
    ) -> Option<Config> {
        let candidates: Vec<serde_json::Value> = match leaf {
            serde_json::Value::Bool(b) => vec![serde_json::Value::Bool(!b)],
            serde_json::Value::Number(n) => {
                let raised = n.as_u64().map(|v| serde_json::json!(v + 1));
                let lowered = n
                    .as_u64()
                    .and_then(|v| v.checked_sub(1))
                    .map(|v| serde_json::json!(v));
                raised.into_iter().chain(lowered).collect()
            }
            // Settings that validate their string (an enum, a password hash)
            // refuse the appended form, so a few values that pass each kind of
            // check follow it.
            serde_json::Value::String(s) => vec![
                serde_json::json!(format!("{s}-mutated")),
                serde_json::json!("tailnet"),
                serde_json::json!("always"),
                serde_json::json!(a_valid_password_hash()),
            ],
            serde_json::Value::Array(items) => ["dux-diff-probe", "192.0.2.1"]
                .into_iter()
                .map(|probe| {
                    let mut grown = items.clone();
                    grown.push(serde_json::json!(probe));
                    serde_json::Value::Array(grown)
                })
                .collect(),
            // A null carries no type, so try each shape an `Option` field can take.
            serde_json::Value::Null => vec![
                serde_json::json!("dux-diff-probe"),
                serde_json::json!(4321),
                serde_json::json!(true),
                serde_json::json!(["dux-diff-probe"]),
            ],
            serde_json::Value::Object(_) => Vec::new(),
        };

        for candidate in candidates {
            let mut document = root.clone();
            let mut cursor = &mut document;
            for segment in path {
                cursor = cursor
                    .get_mut(segment)
                    .expect("path exists in the default document");
            }
            *cursor = candidate;
            if let Ok(config) = serde_json::from_value::<Config>(document) {
                return Some(config);
            }
        }
        None
    }

    #[test]
    fn config_diff_reports_the_tailscale_mode() {
        // The exhaustiveness walk below covers this structurally, but the walk
        // mutates a string by appending to it, and this particular setting has a
        // lenient deserializer that also accepts a boolean. Naming it here proves
        // the leaf is genuinely reachable and reported as a value change rather
        // than being quietly rejected on the way in.
        let mut config = Config::default();
        config.server.tailscale = "no".to_string();
        assert_eq!(
            collect_config_changes(&config),
            vec!["server.tailscale: auto -> no".to_string()]
        );
    }

    fn a_valid_password_hash() -> String {
        static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        HASH.get_or_init(|| {
            dux_core::auth::hash_password(&dux_core::auth::Password::new(
                "correct horse battery staple".to_string(),
            ))
            .expect("hash")
        })
        .clone()
    }

    /// A pasted bug report must not carry the password hash: anyone holding
    /// it can guess offline. The summary says only that it changed.
    #[test]
    fn config_diff_never_prints_the_password_hash() {
        let mut config = Config::default();
        config.server.auth.password_hash = a_valid_password_hash();
        let changes = collect_config_changes(&config);
        assert_eq!(
            changes,
            vec!["server.auth.password_hash: changed".to_string()]
        );
        assert!(!changes.concat().contains("argon2id"), "{changes:?}");
    }

    /// Blocked addresses are other people's IP addresses; the summary counts
    /// them instead of listing them.
    #[test]
    fn config_diff_counts_blocked_addresses_without_printing_them() {
        let mut config = Config::default();
        config.server.auth.blocked_addresses =
            vec!["203.0.113.7".to_string(), "198.51.100.0/24".to_string()];
        let changes = collect_config_changes(&config);
        assert_eq!(
            changes,
            vec!["server.auth.blocked_addresses: 2 addresses configured".to_string()]
        );
    }

    #[test]
    fn regenerate_warns_that_it_removes_a_password() {
        let with = format!(
            "[server.auth]\npassword_hash = \"{}\"\n",
            a_valid_password_hash()
        );
        assert!(regenerate_password_note(&with).is_some_and(|n| n.contains("password")));
        assert_eq!(regenerate_password_note("[server]\nport = 1\n"), None);
        // Still warned about when the section around it is invalid, or the
        // file is not even TOML: the password is in there either way.
        for broken in [
            "[server.auth]\npassword_hash = \"$argon2id$v=19$whatever\"\nrequire = \"lan\"\n",
            "[server.auth\npassword_hash = \"x\"\n",
        ] {
            assert!(regenerate_password_note(broken).is_some(), "{broken}");
        }
        assert_eq!(
            regenerate_password_note("[server.auth]\npassword_hash = \"\"\n"),
            None,
            "an empty hash is no password"
        );
    }

    #[test]
    fn config_diff_reports_every_leaf_of_the_default_config() {
        let mut unreported = Vec::new();
        for (dotted, config) in mutated_leaf_fixtures() {
            let changes = collect_config_changes(&config);
            let prefix = format!("{dotted}: ");
            let matching: Vec<&String> =
                changes.iter().filter(|l| l.starts_with(&prefix)).collect();
            if matching.len() != 1 {
                unreported.push(format!("{dotted} -> {changes:?}"));
            }
        }
        assert!(
            unreported.is_empty(),
            "these settings are not reported by `dux config diff`:\n{}",
            unreported.join("\n")
        );
    }

    #[test]
    fn config_diff_marks_a_provider_present_only_in_the_current_config() {
        let mut config = Config::default();
        config.providers.commands.insert(
            "mine".to_string(),
            config::ProviderCommandConfig {
                command: "mine".to_string(),
                ..Default::default()
            },
        );

        assert_eq!(
            collect_config_changes(&config),
            vec!["providers.mine: (added)".to_string()]
        );
    }

    #[test]
    fn config_diff_marks_a_provider_present_only_in_the_default_config() {
        let mut config = Config::default();
        let removed = config
            .providers
            .commands
            .keys()
            .next()
            .expect("the default config ships providers")
            .clone();
        config.providers.commands.shift_remove(&removed);

        assert_eq!(
            collect_config_changes(&config),
            vec![format!("providers.{removed}: (removed)")]
        );
    }

    #[test]
    fn config_diff_recurses_into_a_provider_present_on_both_sides() {
        let mut config = Config::default();
        let entry = config
            .providers
            .commands
            .get_mut("claude")
            .expect("the default config ships a claude provider");
        entry.command = "claude-next".to_string();
        entry.args = vec!["--dangerously".to_string()];

        assert_eq!(
            collect_config_changes(&config),
            vec![
                "providers.claude.args: [] -> [--dangerously]".to_string(),
                "providers.claude.command: claude -> claude-next".to_string(),
            ]
        );
    }

    #[test]
    fn config_diff_never_names_a_provider_whose_name_breaks_the_rule() {
        let mut config = Config::default();
        config.providers.commands.insert(
            "my agent.v2".to_string(),
            config::ProviderCommandConfig::default(),
        );

        assert_eq!(
            collect_config_changes(&config),
            vec!["an entry of [providers] whose name is not shown: (added)".to_string()]
        );
    }

    #[test]
    fn config_diff_reports_an_array_as_one_value_not_as_indexed_paths() {
        let mut config = Config::default();
        config.server.allowed_hosts = vec!["dux.local".to_string(), "dux.lan".to_string()];
        config.terminal.args = vec!["-l".to_string(), "-i".to_string()];

        let changes = collect_config_changes(&config);
        assert!(
            changes.contains(&"server.allowed_hosts: [] -> [dux.local, dux.lan]".to_string()),
            "{changes:#?}"
        );
        assert!(
            changes.contains(&"terminal.args: [-l] -> [-l, -i]".to_string()),
            "{changes:#?}"
        );
        assert!(
            !changes
                .iter()
                .any(|l| l.contains(".0:") || l.contains(".1:")),
            "an array must never be reported as indexed paths: {changes:#?}"
        );
    }

    #[test]
    fn config_diff_never_prints_a_global_env_value() {
        let mut config = Config::default();
        config
            .env
            .insert("ANTHROPIC_API_KEY".to_string(), SENTINEL.to_string());

        let changes = collect_config_changes(&config);
        assert_eq!(changes, vec!["env: changed".to_string()]);
        assert!(
            !changes.join("\n").contains(SENTINEL),
            "an env value must never reach the summary"
        );
    }

    #[test]
    fn config_diff_never_prints_a_project_env_value() {
        let mut config = Config::default();
        let mut env = BTreeMap::new();
        env.insert("PROJECT_TOKEN".to_string(), SENTINEL.to_string());
        config.projects.push(config::ProjectConfig {
            id: "p1".to_string(),
            path: "/tmp/project".to_string(),
            name: None,
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env,
        });

        let changes = collect_config_changes(&config);
        assert_eq!(changes, vec!["projects: 1 project configured".to_string()]);
        assert!(
            !changes.join("\n").contains(SENTINEL),
            "a project env value must never reach the summary"
        );
    }

    #[test]
    fn config_diff_reports_macros_by_count_and_never_their_bodies() {
        let mut config = Config::default();
        config.macros.entries.insert(
            "review".to_string(),
            config::MacroEntry {
                text: SENTINEL.to_string(),
                surface: config::MacroSurface::Both,
            },
        );

        let changes = collect_config_changes(&config);
        assert_eq!(changes, vec!["macros: 1 macro configured".to_string()]);
        assert!(!changes.join("\n").contains(SENTINEL));
    }

    #[test]
    fn config_diff_reports_a_rebound_and_an_unbound_key_action() {
        let mut config = Config::default();
        config
            .keys
            .bindings
            .insert("quit".to_string(), vec!["ctrl-q".to_string()]);

        assert_eq!(
            collect_config_changes(&config),
            vec!["keys.quit: (new) -> [ctrl-q]".to_string()]
        );
    }

    /// `dux config diff` parses the file as written and never runs the load
    /// migrations, so a not-yet-folded `exit_interactive` row reaches the
    /// structural walk as an ordinary unknown key. It must be reported like any
    /// other binding rather than tripping the differ.
    #[test]
    fn config_diff_reports_an_unfolded_legacy_key_as_an_ordinary_binding() {
        let mut config = Config::default();
        config
            .keys
            .bindings
            .insert("exit_interactive".to_string(), vec!["ctrl-g".to_string()]);

        assert_eq!(
            collect_config_changes(&config),
            vec!["keys.exit_interactive: (new) -> [ctrl-g]".to_string()]
        );
    }

    #[test]
    fn config_diff_truncates_a_long_value_at_forty_characters() {
        let mut config = Config::default();
        config.editor.default = "e".repeat(45);

        let changes = collect_config_changes(&config);
        assert_eq!(
            changes,
            vec![format!(
                "editor.default: {} -> {}...",
                Config::default().editor.default,
                "e".repeat(40)
            )]
        );
    }

    #[test]
    fn config_diff_output_is_sorted_and_repeatable() {
        let mut config = Config::default();
        config.server.port = 9999;
        config.editor.default = "hx".to_string();
        config.ui.theme = "gruvbox".to_string();
        config.defaults.provider = "codex".to_string();

        let changes = collect_config_changes(&config);
        let mut sorted = changes.clone();
        sorted.sort();
        assert_eq!(changes, sorted, "output must be sorted by path");
        assert_eq!(
            changes,
            collect_config_changes(&config),
            "output must not depend on map iteration order"
        );
    }

    /// CHARACTERIZATION of a known inconsistency, not an endorsement of it.
    ///
    /// The two ways a `[ui]` width default can be reached must agree.
    ///
    /// `[ui]` carries `#[serde(default)]`, so a config whose `[ui]` table omits a
    /// width fills it from `UiConfig::default()`, while a fresh install gets the
    /// value the canonical template renders from `Config::default()`. These
    /// disagreed once (17/19 against 20/23), which gave the same setting two
    /// defaults depending on how the user arrived and made this command report a
    /// width the user had never written as changed. Both halves are asserted, and
    /// then the behaviour that actually matters: a sparse `[ui]` table reports no
    /// width at all.
    #[test]
    fn a_sparse_ui_table_reports_no_width_because_both_defaults_agree() {
        assert_eq!(
            (
                config::UiConfig::default().left_width_pct,
                config::UiConfig::default().right_width_pct
            ),
            (
                Config::default().ui.left_width_pct,
                Config::default().ui.right_width_pct
            ),
            "UiConfig::default() and the literal in Config::default() must not drift apart"
        );

        let sparse: Config =
            toml::from_str("[ui]\ntheme = \"dux\"\n").expect("parse sparse config");
        let changes = collect_config_changes(&sparse);
        let widths: Vec<&String> = changes
            .iter()
            .filter(|l| l.starts_with("ui.left_width_pct") || l.starts_with("ui.right_width_pct"))
            .collect();
        assert!(
            widths.is_empty(),
            "a width the user never wrote must not be reported as changed: {widths:#?}"
        );
    }

    #[test]
    fn reset_rejects_unknown_flags() {
        let error = reject_unknown_flags(&["--wat".to_string()], &["--all"]).unwrap_err();
        assert!(error.to_string().contains("unknown flag"));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one scenario walked in order on one config folder, each step asserting on what the previous step left"
    )]
    fn default_reset_removes_config_and_logs_but_keeps_agent_data() {
        let harness = ResetHarness::new();
        harness.write_config_with_log_path("logs/custom.log");
        harness.write_log("logs/custom.log");
        // The server log, its rotated copies (plain, gzipped, an abandoned
        // temporary) and the saved remotes all go with the config.
        for name in [
            "logs/web-custom.log",
            "logs/web-custom.log.1",
            "logs/web-custom.log.2.gz",
            "logs/web-custom.log.3.gz.4242.tmp",
            "remotes.toml",
            "remotes.toml.lock",
        ] {
            harness.write_log(name);
        }
        // A file that only looks like a copy is somebody else's.
        harness.write_log("logs/web-custom.log.old");
        harness.write_log("logs/web-custom.log.notes.tmp");
        let worktree = harness.create_session("agent-1");

        run_reset(
            &harness.paths,
            ResetScope::ConfigOnly,
            &mut ResetReport::discarding(),
        )
        .expect("reset");

        assert!(!harness.paths.config_path.exists());
        assert!(!harness.paths.root.join("logs/custom.log").exists());
        for name in [
            "logs/web-custom.log",
            "logs/web-custom.log.1",
            "logs/web-custom.log.2.gz",
            "logs/web-custom.log.3.gz.4242.tmp",
            "remotes.toml",
            "remotes.toml.lock",
        ] {
            assert!(!harness.paths.root.join(name).exists(), "{name} is removed");
        }
        assert!(
            harness.paths.root.join("logs/web-custom.log.old").exists(),
            "a file that is not a numbered copy stays"
        );
        assert!(
            harness
                .paths
                .root
                .join("logs/web-custom.log.notes.tmp")
                .exists(),
            "a temporary that is not the compression's stays"
        );
        assert!(harness.paths.sessions_db_path.exists());
        assert!(worktree.exists());

        // A reset never deletes outside the config folder: a server log path that
        // leaves it (absolute, through `..`, or through a symlinked folder) is
        // left alone with its copies. A symlink AT the path is unlinked, and what
        // it points at stays.
        let outside = harness.paths.root.parent().unwrap().join("outside");
        fs::create_dir_all(&outside).expect("outside");
        std::os::unix::fs::symlink(&outside, harness.paths.root.join("linked-dir"))
            .expect("folder link");
        std::os::unix::fs::symlink(
            outside.join("target.log"),
            harness.paths.root.join("leaf-link.log"),
        )
        .expect("leaf link");
        for (configured, kept) in [
            (
                outside.join("abs.log").to_string_lossy().into_owned(),
                "abs.log",
            ),
            ("../outside/dots.log".to_string(), "dots.log"),
            ("linked-dir/through.log".to_string(), "through.log"),
        ] {
            harness.write_config_with_server_log_path(&configured);
            for name in [kept.to_string(), format!("{kept}.1")] {
                fs::write(outside.join(name), "not dux's to delete").expect("outside file");
            }
            run_reset(
                &harness.paths,
                ResetScope::ConfigOnly,
                &mut ResetReport::discarding(),
            )
            .expect("reset");
            for name in [kept.to_string(), format!("{kept}.1")] {
                assert!(
                    outside.join(&name).exists(),
                    "{configured}: {name} survives"
                );
            }
        }
        fs::write(outside.join("target.log"), "behind the link").expect("link target");
        harness.write_config_with_server_log_path("leaf-link.log");
        run_reset(
            &harness.paths,
            ResetScope::ConfigOnly,
            &mut ResetReport::discarding(),
        )
        .expect("reset");
        assert!(
            fs::symlink_metadata(harness.paths.root.join("leaf-link.log")).is_err(),
            "the link itself is unlinked"
        );
        assert!(
            outside.join("target.log").exists(),
            "what it pointed at stays"
        );

        let _config = config::ensure_config(&harness.paths).expect("config recreated");
        let store = SessionStore::open(&harness.paths.sessions_db_path).expect("store");
        let sessions = store.load_sessions().expect("sessions");
        assert_eq!(sessions.len(), 1);
        assert_eq!(
            sessions[0]
                .managed_worktree()
                .expect("managed test session"),
            worktree.to_string_lossy()
        );
    }

    #[test]
    fn reset_leaves_a_dux_log_outside_the_config_folder_alone() {
        let harness = ResetHarness::new();
        let outside = harness.paths.root.parent().unwrap().join("outside");
        fs::create_dir_all(&outside).expect("outside");
        std::os::unix::fs::symlink(&outside, harness.paths.root.join("linked-dir"))
            .expect("folder link");
        for (configured, kept) in [
            (
                outside.join("abs.log").to_string_lossy().into_owned(),
                "abs.log",
            ),
            ("../outside/dots.log".to_string(), "dots.log"),
            ("linked-dir/through.log".to_string(), "through.log"),
        ] {
            harness.write_config_with_log_path(&configured);
            fs::write(outside.join(kept), "not dux's to delete").expect("outside file");
            run_reset(
                &harness.paths,
                ResetScope::ConfigOnly,
                &mut ResetReport::discarding(),
            )
            .expect("reset");
            assert!(outside.join(kept).exists(), "{configured}: {kept} survives");
        }
    }

    /// A config kept in a dotfiles repository is a link: the reset unlinks it,
    /// leaves the file it points at, and names that file in what it prints.
    #[test]
    fn reset_unlinks_a_symlinked_config_and_names_the_file_it_left() {
        let harness = ResetHarness::new();
        let dotfiles = harness.paths.root.parent().unwrap().join("dotfiles");
        fs::create_dir_all(&dotfiles).expect("dotfiles");
        let kept = dotfiles.join("config.toml");
        fs::write(&kept, "password_hash = \"kept\"\n").expect("dotfiles config");
        std::os::unix::fs::symlink(&kept, &harness.paths.config_path).expect("config link");

        let (mut report, out, _err) = reading_report();
        run_reset(&harness.paths, ResetScope::ConfigOnly, &mut report).expect("reset");

        assert!(
            fs::symlink_metadata(&harness.paths.config_path).is_err(),
            "the link itself is unlinked"
        );
        assert_eq!(
            fs::read_to_string(&kept).expect("the file it pointed at stays"),
            "password_hash = \"kept\"\n"
        );
        let said = out.text();
        assert!(
            said.contains(&format!(
                "left {} alone: {} was a symbolic link to it, and dux removed only the link. \
                 Remove it yourself if you want it gone",
                kept.display(),
                harness.paths.config_path.display()
            )),
            "{said}"
        );
    }

    /// A worktree kept because a project's repository is inside it is reported
    /// for that reason, not for a standalone agent that is not there.
    #[test]
    fn a_factory_reset_names_a_projects_repository_as_the_reason_it_kept_a_worktree() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let managed_worktree = paths.worktrees_root.join("proj").join("feat");
        let project_repo = managed_worktree.join("vendor");
        fs::create_dir_all(&project_repo).expect("project dir");
        fs::write(project_repo.join("keep.txt"), "mine\n").expect("seed a file");
        let now = Utc::now();
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_session(&AgentSession {
                id: "m1".to_string(),
                slot_tab_id: "m1-slot".to_string(),
                provider: ProviderKind::new("claude"),
                workspace: dux_core::model::AgentWorkspace::Managed(
                    dux_core::model::ManagedWorkspace {
                        project_id: "p1".to_string(),
                        project_path: None,
                        source_branch: "main".to_string(),
                        branch_name: "feat".to_string(),
                        initial_branch: "feat".to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: managed_worktree.to_string_lossy().to_string(),
                    },
                ),
                title: None,
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
            })
            .expect("upsert managed");
        store
            .upsert_project(&dux_core::config::ProjectConfig {
                id: "p2".to_string(),
                path: project_repo.to_string_lossy().into_owned(),
                name: Some("vendor".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::default(),
            })
            .expect("upsert project");
        drop(store);

        let (mut report, out, err) = reading_report();
        run_reset(&paths, ResetScope::Everything, &mut report).expect("reset");

        assert!(
            project_repo.join("keep.txt").exists(),
            "a project's repository survives a reset even when a managed worktree encloses it"
        );
        let warned = err.text();
        assert!(
            warned.contains(&format!(
                "warning: keeping {}: a standalone agent's folder, a worktree you made or a \
                 project's repository is in that directory or one inside it, and dux never \
                 removes a folder it did not make",
                managed_worktree.display()
            )),
            "{warned}"
        );
        let said = out.text();
        assert!(
            said.contains(&format!(
                "reset {} but kept 1 entry holding a standalone agent's folder, a git worktree \
                 or a project's repository",
                paths.worktrees_root.display()
            )),
            "{said}"
        );
    }

    /// A worktree git lists under the worktrees root that no agent records is
    /// kept by the sweep, since dux cannot tell who made it, and nothing calls
    /// it a worktree the person made.
    #[test]
    fn a_factory_reset_keeps_a_worktree_no_agent_records_without_calling_it_the_persons() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        let git = |args: &[&str]| {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(&repo)
                .output()
                .expect("git");
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        git(&["init", "-b", "main"]);
        git(&[
            "-c",
            "user.email=t@example.com",
            "-c",
            "user.name=t",
            "commit",
            "--allow-empty",
            "-m",
            "init",
        ]);
        let unrecorded = paths.worktrees_root.join("repo").join("old");
        git(&["worktree", "add", "-b", "old", unrecorded.to_str().unwrap()]);
        fs::write(unrecorded.join("work.txt"), "work").expect("seed");
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_project(&dux_core::config::ProjectConfig {
                id: "p1".to_string(),
                path: repo.to_string_lossy().into_owned(),
                name: Some("repo".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::new(),
            })
            .expect("project");
        drop(store);

        let (mut report, out, err) = reading_report();
        run_reset(&paths, ResetScope::Everything, &mut report).expect("reset");

        assert!(
            unrecorded.join("work.txt").is_file(),
            "the worktree is kept"
        );
        let (said, warned) = (out.text(), err.text());
        assert!(warned.contains("git lists the worktree at"), "{warned}");
        assert!(!said.contains("you made"), "{said}");
        assert!(!warned.contains("you made"), "{warned}");
    }

    /// The sweep's summary names the reason it kept an entry: a standalone
    /// agent's folder, whether or not its agent is running.
    #[test]
    fn a_factory_reset_summary_says_why_it_kept_a_standalone_agents_folder() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let folder = paths.worktrees_root.join("notes");
        fs::create_dir_all(&folder).expect("standalone folder");
        fs::write(folder.join("mine.txt"), "mine\n").expect("seed a file");
        let now = Utc::now();
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_session(&AgentSession {
                id: "sa1".to_string(),
                slot_tab_id: "sa1-slot".to_string(),
                provider: ProviderKind::new("claude"),
                workspace: dux_core::model::AgentWorkspace::Folder(
                    dux_core::model::FolderWorkspace::chosen(folder.to_string_lossy().to_string()),
                ),
                title: Some("notes".to_string()),
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
            })
            .expect("upsert standalone");
        drop(store);

        let (mut report, out, _err) = reading_report();
        run_reset(&paths, ResetScope::Everything, &mut report).expect("reset");

        assert!(folder.join("mine.txt").exists(), "the folder survives");
        let said = out.text();
        assert!(
            said.contains(&format!(
                "reset {} but kept 1 entry holding a standalone agent's folder, a git worktree \
                 or a project's repository",
                paths.worktrees_root.display()
            )),
            "{said}"
        );
    }

    /// Run git in `dir` for a test, failing it with git's own words.
    fn git_ok(dir: &std::path::Path, args: &[&str]) -> String {
        let out = dux_core::test_git::fixture_git()
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// An agent row of `kind` (managed, or in a worktree the person made) at
    /// `path` on `branch` of project `p1`.
    fn agent_row(
        id: &str,
        repo: &std::path::Path,
        path: &std::path::Path,
        branch: &str,
        kind: dux_core::model::AgentWorkspaceKind,
    ) -> AgentSession {
        let now = Utc::now();
        let (project_path, path) = (
            Some(repo.to_string_lossy().into_owned()),
            path.to_string_lossy().into_owned(),
        );
        let workspace = if kind == dux_core::model::AgentWorkspaceKind::External {
            dux_core::model::AgentWorkspace::External(dux_core::model::ExternalWorkspace {
                project_id: "p1".to_string(),
                project_path,
                source_branch: "main".to_string(),
                branch_name: branch.to_string(),
                initial_branch: branch.to_string(),
                worktree_path: path,
            })
        } else {
            dux_core::model::AgentWorkspace::Managed(dux_core::model::ManagedWorkspace {
                project_id: "p1".to_string(),
                project_path,
                source_branch: "main".to_string(),
                branch_name: branch.to_string(),
                initial_branch: branch.to_string(),
                branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                worktree_path: path,
            })
        };
        AgentSession {
            id: id.to_string(),
            slot_tab_id: format!("{id}-slot"),
            provider: ProviderKind::new("claude"),
            workspace,
            title: Some(id.to_string()),
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: false,
            status: SessionStatus::Detached,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
        }
    }

    /// A factory reset leaves every worktree the person made where an agent
    /// ran as it was: one outside dux's folders, one inside dux's own worktree
    /// folder, and one inside a managed worktree, which is kept for it. The
    /// folder, its files, its registration with git and its branch all stay,
    /// and its summary names each of them.
    #[test]
    fn a_factory_reset_leaves_every_worktree_the_person_made_untouched() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let repo = persons_repo(tmp.path());
        let add = |path: &std::path::Path, branch: &str| add_persons_worktree(&repo, path, branch);
        let managed = paths.worktrees_root.join("proj").join("feat");
        add(&managed, "feat");
        let persons = [
            (
                "x-outside",
                tmp.path().join("elsewhere").join("mine"),
                "mine",
            ),
            (
                "x-in-root",
                paths.worktrees_root.join("proj").join("theirs"),
                "theirs",
            ),
            ("x-nested", managed.join("nested"), "nested"),
        ];
        let tips: Vec<String> = persons
            .iter()
            .map(|(_, path, branch)| add(path, branch))
            .collect();

        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        // The managed row first, the hostile order for the nested worktree.
        store
            .upsert_session(&agent_row(
                "m1",
                &repo,
                &managed,
                "feat",
                dux_core::model::AgentWorkspaceKind::Managed,
            ))
            .expect("upsert managed");
        for (id, path, branch) in &persons {
            store
                .upsert_session(&agent_row(
                    id,
                    &repo,
                    path,
                    branch,
                    dux_core::model::AgentWorkspaceKind::External,
                ))
                .expect("upsert the person's agent");
        }
        drop(store);

        let (mut report, out, err) = reading_report();
        run_reset(&paths, ResetScope::Everything, &mut report).expect("reset");

        let listed = git_ok(&repo, &["worktree", "list", "--porcelain"]);
        for ((id, path, branch), tip) in persons.iter().zip(&tips) {
            assert_persons_worktree_untouched(&repo, &listed, id, path, branch, tip);
        }
        let said = out.text();
        for (_, path, _) in &persons {
            assert!(
                said.contains(&format!(
                    "kept {}, a worktree you made, and its branch: dux never removes either",
                    path.display()
                )),
                "{said}"
            );
        }
        let warned = err.text();
        assert!(
            warned.contains(&format!(
                "warning: keeping {}: a standalone agent's folder, a worktree you made or a \
                 project's repository is in that directory or one inside it",
                managed.display()
            )),
            "{warned}"
        );
    }

    /// A repository with one commit, for the reset's tests of worktrees.
    fn persons_repo(root: &std::path::Path) -> std::path::PathBuf {
        let repo = root.join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        git_ok(&repo, &["init", "-b", "main"]);
        git_ok(&repo, &["config", "user.name", "t"]);
        git_ok(&repo, &["config", "user.email", "t@t"]);
        fs::write(repo.join("README.md"), "hello\n").expect("seed");
        git_ok(&repo, &["add", "README.md"]);
        git_ok(&repo, &["commit", "-m", "init"]);
        repo
    }

    /// A worktree of `repo` added by hand at `path` on its own `branch`, with
    /// work in it that is not committed; the branch's tip.
    fn add_persons_worktree(
        repo: &std::path::Path,
        path: &std::path::Path,
        branch: &str,
    ) -> String {
        git_ok(
            repo,
            &["worktree", "add", "-b", branch, &path.to_string_lossy()],
        );
        fs::write(path.join("notes.txt"), "my own work\n").expect("seed");
        git_ok(
            repo,
            &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
        )
    }

    /// The worktree at `path`: its folder, its files, its registration in
    /// `listed` (git's porcelain list) and its branch at `tip` are as made.
    fn assert_persons_worktree_untouched(
        repo: &std::path::Path,
        listed: &str,
        id: &str,
        path: &std::path::Path,
        branch: &str,
        tip: &str,
    ) {
        assert_eq!(
            fs::read_to_string(path.join("notes.txt")).ok().as_deref(),
            Some("my own work\n"),
            "{id}: the uncommitted file"
        );
        assert!(path.join("README.md").is_file(), "{id}: the committed file");
        let path = fs::canonicalize(path).expect("still there");
        assert!(
            listed
                .lines()
                .any(|line| line == format!("worktree {}", path.display())),
            "{id}: git no longer lists it:\n{listed}"
        );
        assert_eq!(
            git_ok(
                repo,
                &["rev-parse", "--verify", &format!("refs/heads/{branch}")]
            ),
            tip,
            "{id}: the branch"
        );
    }

    /// A worktree the person made that no agent runs in survives a factory
    /// reset where it is inside dux's worktree folder and where it is inside
    /// a managed worktree, which is then kept for it: only git's own list
    /// knows of either.
    #[test]
    fn a_factory_reset_keeps_a_worktree_of_the_persons_that_no_agent_runs_in() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let repo = persons_repo(tmp.path());
        let managed = paths.worktrees_root.join("proj").join("feat");
        add_persons_worktree(&repo, &managed, "feat");
        let persons = [
            (
                "in dux's worktree folder",
                paths.worktrees_root.join("proj").join("theirs"),
                "theirs",
            ),
            ("in a managed worktree", managed.join("nested"), "nested"),
        ];
        let tips: Vec<String> = persons
            .iter()
            .map(|(_, path, branch)| add_persons_worktree(&repo, path, branch))
            .collect();
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_session(&agent_row(
                "m1",
                &repo,
                &managed,
                "feat",
                dux_core::model::AgentWorkspaceKind::Managed,
            ))
            .expect("upsert managed");
        drop(store);

        let (mut report, _out, err) = reading_report();
        run_reset(&paths, ResetScope::Everything, &mut report).expect("reset");

        let listed = git_ok(&repo, &["worktree", "list", "--porcelain"]);
        for ((id, path, branch), tip) in persons.iter().zip(&tips) {
            assert_persons_worktree_untouched(&repo, &listed, id, path, branch, tip);
        }
        assert!(
            managed.join("README.md").is_file(),
            "the managed worktree is kept"
        );
        let warned = err.text();
        assert!(
            warned.contains(&format!("warning: keeping {}", managed.display()))
                && warned.contains("git worktree move"),
            "{warned}"
        );
    }

    /// The reset's count of the standalone agent folders it removed reads
    /// correctly for none, one and two of them.
    #[test]
    fn a_factory_reset_counts_the_standalone_agent_folders_it_removed() {
        let now = Utc::now();
        for (folders, expected) in [
            (0_usize, "removed 0 standalone agent folders dux created"),
            (1, "removed 1 standalone agent folder dux created"),
            (2, "removed 2 standalone agent folders dux created"),
        ] {
            let tmp = tempfile::tempdir().expect("tempdir");
            let paths = paths_under(tmp.path());
            let store = SessionStore::open(&paths.sessions_db_path).expect("store");
            for index in 0..folders {
                let created = dux_core::agent_folders::create_agent_folder(
                    &tmp.path().join("agents"),
                    &format!("otter-{index}"),
                )
                .expect("created");
                fs::write(created.path.join("notes.txt"), "agent wrote this\n").expect("seed");
                store
                    .upsert_session(&AgentSession {
                        id: format!("made-{index}"),
                        slot_tab_id: format!("made-{index}-slot"),
                        provider: ProviderKind::new("claude"),
                        workspace: dux_core::model::AgentWorkspace::Folder(
                            dux_core::model::FolderWorkspace {
                                folder_path: created.path.to_string_lossy().into_owned(),
                                origin: dux_core::model::FolderOrigin::CreatedByDux(
                                    created.identity,
                                ),
                            },
                        ),
                        title: Some(format!("otter-{index}")),
                        started_providers: Vec::new(),
                        desired_running: false,
                        auto_reopen_enabled: false,
                        status: SessionStatus::Detached,
                        created_at: now,
                        updated_at: now,
                        last_focused_tab: None,
                    })
                    .expect("upsert");
            }
            drop(store);

            let (mut report, out, _err) = reading_report();
            reset_agent_data(&paths, &mut report).expect("reset");
            let said = out.text();
            assert!(said.contains(expected), "{folders}: {said}");
        }
    }

    #[test]
    fn reset_all_wipes_database_and_worktrees() {
        for seen in [None, Some("v0.6.0")] {
            let harness = ResetHarness::new();
            harness.write_config_with_log_path("logs/custom.log");
            harness.write_log("logs/custom.log");
            let worktree = harness.create_session("agent-1");
            if let Some(version) = seen {
                SessionStore::open(&harness.paths.sessions_db_path)
                    .expect("store")
                    .set_last_seen_version(version)
                    .expect("record the welcome screen as seen");
            }

            run_reset(
                &harness.paths,
                ResetScope::Everything,
                &mut ResetReport::discarding(),
            )
            .expect("reset");

            assert!(!worktree.exists());
            assert!(!harness.paths.config_path.exists());
            match seen {
                // Nothing to keep: the folder goes with everything else.
                None => assert!(!harness.paths.root.exists()),
                // The welcome screen stays dismissed: a fresh database holds
                // that one record and no agents.
                Some(version) => {
                    let store = SessionStore::open(&harness.paths.sessions_db_path).expect("store");
                    assert_eq!(store.last_seen_version().unwrap().as_deref(), Some(version));
                    assert!(store.load_sessions().unwrap().is_empty());
                    let records: i64 = rusqlite::Connection::open(&harness.paths.sessions_db_path)
                        .expect("database")
                        .query_row(
                            "select (select count(*) from worktree_records) \
                             + (select count(*) from agent_records)",
                            [],
                            |row| row.get(0),
                        )
                        .expect("count the records");
                    assert_eq!(records, 0, "the records go with the database");
                }
            }
        }
    }

    #[test]
    fn reset_succeeds_when_paths_are_already_missing() {
        let harness = ResetHarness::new();
        fs::create_dir_all(&harness.paths.root).expect("root");

        run_reset(
            &harness.paths,
            ResetScope::ConfigOnly,
            &mut ResetReport::discarding(),
        )
        .expect("reset");

        assert!(!harness.paths.root.exists());
    }

    /// A worktree folder something is still writing into cannot be removed
    /// whole (git and dux's own deletion both refuse it). The
    /// reset stops there: the database and config stay, and it says what it
    /// removed and what it could not.
    #[test]
    fn reset_all_stops_at_a_worktree_it_cannot_remove_and_keeps_the_database_and_config() {
        use std::os::unix::fs::PermissionsExt;
        let harness = ResetHarness::new();
        harness.write_config_with_log_path("logs/custom.log");
        let removed = harness.create_session("agent-1");
        // An entry the sweep cannot delete: a folder whose own directory is
        // read-only still holds a file, the way a folder a process keeps
        // writing into refuses to empty.
        let stuck = harness.paths.worktrees_root.join("stuck");
        let locked = stuck.join("locked");
        fs::create_dir_all(&locked).expect("stuck folder");
        fs::write(locked.join("still-writing.log"), "x").expect("file");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).expect("chmod");

        let result = run_reset(
            &harness.paths,
            ResetScope::Everything,
            &mut ResetReport::discarding(),
        );
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("chmod back");

        let refusal = result.expect_err("one stuck folder stops the reset");
        let message = format!("{refusal:#}");
        assert!(
            harness.paths.sessions_db_path.exists(),
            "the database stays"
        );
        assert!(harness.paths.config_path.exists(), "the config stays");
        assert!(message.contains(&stuck.display().to_string()), "{message}");
        assert!(message.contains("could not be removed"), "{message}");
        assert!(
            message.contains(&removed.display().to_string()),
            "{message}"
        );
        assert!(
            !removed.exists(),
            "what was removed before it stopped is gone"
        );
    }

    /// A reset that stops part-way keeps the database, whose records say the
    /// reset removed each worktree it removed before it stopped.
    #[test]
    fn a_reset_that_stops_part_way_records_the_worktrees_it_removed() {
        use std::os::unix::fs::PermissionsExt;
        let harness = ResetHarness::new();
        let removed = harness.create_session("agent-1");
        let locked = harness.paths.worktrees_root.join("stuck/locked");
        fs::create_dir_all(&locked).expect("stuck folder");
        fs::write(locked.join("still-writing.log"), "x").expect("file");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).expect("chmod");

        let result = run_reset(
            &harness.paths,
            ResetScope::Everything,
            &mut ResetReport::discarding(),
        );
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("chmod back");

        result.expect_err("one stuck folder stops the reset");
        assert!(!removed.exists());
        let recorded: (String, Option<String>) =
            rusqlite::Connection::open(&harness.paths.sessions_db_path)
                .expect("database")
                .query_row(
                    "select state, state_reason from worktree_records where path = ?1",
                    [removed.to_str().expect("a text path")],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .expect("the worktree has a record");
        assert_eq!(
            recorded,
            ("removed".to_string(), Some("factory_reset".to_string()))
        );
    }

    /// A factory reset finds another filesystem mounted in a worktree, or in an
    /// entry of the worktrees root, before it removes anything there: it stops,
    /// names the mount, and keeps the database and the config.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "two deletion sites walked in order, each asserting what its reset left"
    )]
    fn reset_all_stops_at_a_mount_before_it_deletes_anything_in_its_folder() {
        let tempdir = TempDir::new().expect("tempdir");
        let repo = tempdir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        let git = |cwd: &Path, args: &[&str]| {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(cwd)
                .output()
                .expect("git");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "Test User"]);
        git(&repo, &["commit", "--allow-empty", "-m", "initial"]);

        let root = tempdir.path().join("dux");
        fs::create_dir_all(&root).expect("root");
        let paths = paths_under(&root);
        fs::create_dir_all(&paths.worktrees_root).expect("worktrees root");
        let worktree = paths.worktrees_root.join("wt");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "branch-wt",
                worktree.to_str().unwrap(),
            ],
        );
        fs::write(worktree.join("ours.txt"), "ours\n").expect("file in the worktree");
        fs::create_dir_all(worktree.join("mnt")).expect("mount folder");
        fs::write(worktree.join("mnt/theirs.txt"), "keep\n").expect("file in the mount");
        let now = Utc::now();
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_session(&AgentSession {
                id: "wt".to_string(),
                slot_tab_id: "wt-slot".to_string(),
                provider: ProviderKind::new("claude"),
                title: None,
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: true,
                status: SessionStatus::Active,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
                workspace: dux_core::model::AgentWorkspace::Managed(
                    dux_core::model::ManagedWorkspace {
                        project_id: "proj".to_string(),
                        project_path: Some(repo.to_string_lossy().to_string()),
                        source_branch: "main".to_string(),
                        branch_name: "branch-wt".to_string(),
                        initial_branch: "branch-wt".to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: worktree.to_string_lossy().to_string(),
                    },
                ),
            })
            .expect("session");
        drop(store);
        crate::config::ensure_config(&paths).expect("config");

        let (mut report, _out, _err) = reading_report();
        let mounted = dux_core::agent_folders::mounted_at(&["mnt"]);
        let refusal = run_reset(&paths, ResetScope::Everything, &mut report)
            .expect_err("a mount in a worktree stops the reset");
        drop(mounted);

        let message = format!("{refusal:#}");
        let mount_folder = worktree.join("mnt");
        assert!(
            message.contains(&worktree.display().to_string()),
            "{message}"
        );
        assert!(
            message.contains("another filesystem is mounted inside it"),
            "{message}"
        );
        assert!(
            message.contains(&format!(
                "Unmount the filesystem mounted at {}, then run the reset again.",
                mount_folder.display()
            )),
            "{message}"
        );
        assert!(
            worktree.join("ours.txt").exists(),
            "git deleted nothing in the worktree"
        );
        assert!(mount_folder.join("theirs.txt").exists(), "{message}");
        assert!(
            message.contains("Nothing was removed before it"),
            "{message}"
        );
        assert!(paths.sessions_db_path.exists(), "the database stays");
        assert!(paths.config_path.exists(), "the config stays");

        let harness = ResetHarness::new();
        let entry = harness.paths.worktrees_root.join("stray");
        fs::create_dir_all(entry.join("deep/mnt")).expect("entry");
        fs::write(entry.join("ours.txt"), "ours\n").expect("file in the entry");
        fs::write(entry.join("deep/mnt/theirs.txt"), "keep\n").expect("file in the mount");
        crate::config::ensure_config(&harness.paths).expect("config");
        drop(SessionStore::open(&harness.paths.sessions_db_path).expect("store"));

        let (mut report, _out, _err) = reading_report();
        let mounted = dux_core::agent_folders::mounted_at(&["deep/mnt"]);
        let refusal = run_reset(&harness.paths, ResetScope::Everything, &mut report)
            .expect_err("a mount in an entry stops the sweep");
        drop(mounted);

        let message = format!("{refusal:#}");
        assert!(message.contains(&entry.display().to_string()), "{message}");
        assert!(
            message.contains("another filesystem is mounted"),
            "{message}"
        );
        assert!(
            message.contains(&format!(
                "Unmount the filesystem mounted at {}, then run the reset again.",
                entry.join("deep/mnt").display()
            )),
            "{message}"
        );
        assert!(
            entry.join("deep/mnt/theirs.txt").exists(),
            "the sweep deleted nothing inside the mount"
        );
        assert!(
            entry.join("ours.txt").exists(),
            "the file beside the mount stays too"
        );
        assert!(entry.exists(), "{message}");
        assert!(
            harness.paths.sessions_db_path.exists(),
            "the database stays"
        );
        assert!(harness.paths.config_path.exists(), "the config stays");
    }

    /// An entry of the worktrees root that is itself the folder another
    /// filesystem is mounted on is kept, and the report says to unmount it: it
    /// is no git registration to forget, so the `git worktree remove` advice
    /// would send the reader to the wrong tool.
    #[test]
    fn reset_all_says_to_unmount_an_entry_that_is_itself_a_mount() {
        let harness = ResetHarness::new();
        let entry = harness.paths.worktrees_root.join("mnt");
        fs::create_dir_all(&entry).expect("entry");
        fs::write(entry.join("ours.txt"), "ours\n").expect("file in the entry");
        crate::config::ensure_config(&harness.paths).expect("config");
        drop(SessionStore::open(&harness.paths.sessions_db_path).expect("store"));

        let (mut report, _out, _err) = reading_report();
        let mounted = dux_core::agent_folders::mounted_at(&[""]);
        let refusal = run_reset(&harness.paths, ResetScope::Everything, &mut report)
            .expect_err("an entry that is itself a mount stops the sweep");
        drop(mounted);

        let message = format!("{refusal:#}");
        assert!(message.contains(&entry.display().to_string()), "{message}");
        assert!(
            message.contains(&format!(
                "Unmount the filesystem mounted at {}, then run the reset again.",
                entry.display()
            )),
            "{message}"
        );
        assert!(
            !message.contains("git worktree remove --force"),
            "a mount is not a registration to forget: {message}"
        );
        assert!(entry.join("ours.txt").exists(), "{message}");
        assert!(
            harness.paths.sessions_db_path.exists(),
            "the database stays"
        );
        assert!(harness.paths.config_path.exists(), "the config stays");
    }

    #[test]
    fn reset_all_removes_worktrees_without_database() {
        let harness = ResetHarness::new();
        let orphan = harness.paths.worktrees_root.join("orphan");
        fs::create_dir_all(&orphan).expect("orphan worktree");
        // The refusal names the folder as the filesystem resolves it, which
        // differs from the spelling the harness built when the temporary folder
        // sits behind a symbolic link (macOS).
        let orphan = orphan.canonicalize().expect("resolved orphan");
        // Something nobody recorded works in the folder: the reset refuses and
        // names it, even with no database to say what dux started.
        let mut stranger = std::process::Command::new("sleep")
            .arg("60")
            .current_dir(&orphan)
            .spawn()
            .expect("spawn");

        let refusal = run_reset(
            &harness.paths,
            ResetScope::Everything,
            &mut ResetReport::discarding(),
        )
        .expect_err("the reset refuses");

        let message = format!("{refusal:#}");
        assert!(message.contains(&stranger.id().to_string()), "{message}");
        assert!(message.contains("sleep"), "{message}");
        assert!(message.contains(&orphan.display().to_string()), "{message}");
        assert!(orphan.exists());

        stranger.kill().expect("kill");
        stranger.wait().expect("reap");
        run_reset(
            &harness.paths,
            ResetScope::Everything,
            &mut ResetReport::discarding(),
        )
        .expect("reset");

        assert!(!harness.paths.root.exists());
    }

    #[test]
    fn diff_summary_reports_no_differences_for_defaults() {
        let defaults = Config::default();
        run_diff_summary(&defaults, &defaults, &mut std::io::sink())
            .expect("a sink takes every line");
    }

    #[test]
    fn config_path_subcommand() {
        let paths = paths_under(std::path::Path::new("/tmp/test"));
        let result = run(&["path".to_string()], &paths);
        assert!(result.is_ok());
    }

    // dux config restore-docs

    fn bare_user_config_fixture() -> String {
        std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/bare_user_config.toml"
        ))
        .expect("read bare user config fixture")
    }

    /// Every backup this command wrote, oldest name first.
    fn backups(harness: &ResetHarness) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = fs::read_dir(&harness.paths.root)
            .expect("read dir")
            .filter_map(std::result::Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.contains(".backup-"))
            })
            .collect();
        found.sort();
        found
    }

    #[test]
    fn restore_docs_preview_writes_nothing_and_leaves_the_file_alone() {
        let harness = ResetHarness::new();
        let original = bare_user_config_fixture();
        fs::write(&harness.paths.config_path, &original).expect("seed");

        run(&["restore-docs".to_string()], &harness.paths).expect("preview");

        assert_eq!(
            fs::read_to_string(&harness.paths.config_path).expect("read"),
            original,
            "preview must not modify the config"
        );
        assert!(
            backups(&harness).is_empty(),
            "preview must not write a backup"
        );
    }

    #[test]
    fn restore_docs_yes_writes_a_backup_containing_the_original_bytes() {
        use std::os::unix::fs::PermissionsExt;
        let harness = ResetHarness::new();
        let original = bare_user_config_fixture();
        fs::write(&harness.paths.config_path, &original).expect("seed");
        fs::set_permissions(&harness.paths.root, fs::Permissions::from_mode(0o755))
            .expect("loosen root");

        run(
            &["restore-docs".to_string(), "--yes".to_string()],
            &harness.paths,
        )
        .expect("apply");

        let root_mode = fs::metadata(&harness.paths.root)
            .expect("stat root")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(root_mode, 0o700, "the config folder must be tightened");

        // The config was rewritten with comments...
        let after = fs::read_to_string(&harness.paths.config_path).expect("read config");
        assert!(after.contains('#'), "config gained no comments");
        assert_ne!(after, original);

        // ...and exactly one backup holds the original bytes verbatim.
        let backups = backups(&harness);
        assert_eq!(backups.len(), 1, "expected one backup, got {backups:?}");
        assert_eq!(
            fs::read_to_string(&backups[0]).expect("read backup"),
            original,
            "the backup must be a byte-for-byte copy of the original"
        );
    }

    #[test]
    #[cfg(unix)]
    fn restore_docs_backup_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let harness = ResetHarness::new();
        fs::write(&harness.paths.config_path, bare_user_config_fixture()).expect("seed");

        run(
            &["restore-docs".to_string(), "--yes".to_string()],
            &harness.paths,
        )
        .expect("apply");

        // The backup carries the same potential secrets ([env] tokens) as the
        // config, so it must not be group/world readable either.
        let backup = backups(&harness).remove(0);
        let mode = fs::metadata(&backup).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "backup must be 0600, got {mode:o}");
    }

    #[test]
    fn restore_docs_never_clobbers_an_earlier_backup() {
        let harness = ResetHarness::new();
        fs::write(&harness.paths.config_path, bare_user_config_fixture()).expect("seed");
        run(
            &["restore-docs".to_string(), "--yes".to_string()],
            &harness.paths,
        )
        .expect("first apply");

        // Make the config restorable again, then run again inside the same
        // second so both runs compute the same timestamp.
        let mut second = fs::read_to_string(&harness.paths.config_path).expect("read");
        second.push_str("\n[a_fork_section]\nknob = 1\n");
        fs::write(&harness.paths.config_path, &second).expect("reseed");
        // Re-adding an orphan guarantees the second run is not a no-op.
        fs::write(
            &harness.paths.config_path,
            format!("{second}\n[auth]\nusers = []\n"),
        )
        .expect("reseed with orphan");

        run(
            &["restore-docs".to_string(), "--yes".to_string()],
            &harness.paths,
        )
        .expect("second apply");

        assert_eq!(
            backups(&harness).len(),
            2,
            "the second run must not overwrite the first backup"
        );
    }

    #[test]
    fn restore_docs_refuses_an_unparseable_config_and_leaves_it_byte_identical() {
        let harness = ResetHarness::new();
        let broken = "[server]\nport = = 8080\n[[[ nope\n";
        fs::write(&harness.paths.config_path, broken).expect("seed");

        let err = run(
            &["restore-docs".to_string(), "--yes".to_string()],
            &harness.paths,
        )
        .expect_err("must refuse a broken config");
        let message = format!("{err:#}");

        // It says why, and points at the path that would lose data instead.
        assert!(message.contains("not valid TOML"), "{message}");
        assert!(message.contains("has NOT been modified"), "{message}");
        assert!(message.contains("regenerate --yes"), "{message}");

        // The file is untouched, and no backup was written for a run that did
        // nothing.
        assert_eq!(
            fs::read_to_string(&harness.paths.config_path).expect("read"),
            broken,
            "a refused restore must leave the file byte-identical"
        );
        assert_eq!(backups(&harness), Vec::<PathBuf>::new());
    }

    #[test]
    fn with_context_path_keeps_the_cause() {
        let failed: Result<()> = Err(anyhow!("Permission denied").context("failed to write"));
        let message = failed
            .with_context_path(Path::new("/cfg/config.toml"))
            .expect_err("still an error")
            .to_string();
        assert!(message.contains("Permission denied"), "{message}");
    }

    #[test]
    fn restore_docs_refusal_never_prints_an_env_value() {
        let harness = ResetHarness::new();
        for malformed in [
            "[env]\nAPI_KEY = \"sk-live-123\" trailing\n",
            "[env]\nAPI_KEY = [\"sk-live-123\"]\n",
        ] {
            fs::write(&harness.paths.config_path, malformed).expect("seed");
            for args in [vec!["restore-docs"], vec!["restore-docs", "--yes"]] {
                let args: Vec<String> = args.into_iter().map(String::from).collect();
                let err = run(&args, &harness.paths).expect_err("must refuse");
                let message = format!("{err:#}");
                assert!(!message.contains("sk-live-123"), "{message}");
            }
        }
    }

    #[test]
    fn restore_docs_is_a_noop_on_an_already_documented_config() {
        let harness = ResetHarness::new();
        harness.write_config_with_log_path("dux.log");
        let original = fs::read_to_string(&harness.paths.config_path).expect("read");

        run(
            &["restore-docs".to_string(), "--yes".to_string()],
            &harness.paths,
        )
        .expect("apply");

        assert_eq!(
            fs::read_to_string(&harness.paths.config_path).expect("read"),
            original,
            "a canonical config must not be rewritten"
        );
        assert!(
            backups(&harness).is_empty(),
            "a no-op must not write a backup"
        );
    }

    #[test]
    fn restore_docs_handles_a_missing_config_without_creating_one() {
        let harness = ResetHarness::new();
        assert!(!harness.paths.config_path.exists());

        run(&["restore-docs".to_string()], &harness.paths).expect("missing config is not an error");

        assert!(
            !harness.paths.config_path.exists(),
            "restore-docs must not create a config"
        );
    }

    #[test]
    fn restore_docs_rejects_unknown_flags() {
        let harness = ResetHarness::new();
        let err = run(
            &["restore-docs".to_string(), "--force".to_string()],
            &harness.paths,
        )
        .expect_err("unknown flag must be rejected");
        assert!(format!("{err:#}").contains("unknown flag"));
    }

    struct ResetHarness {
        _tempdir: TempDir,
        paths: DuxPaths,
    }

    impl ResetHarness {
        fn new() -> Self {
            let tempdir = TempDir::new().expect("tempdir");
            let root = tempdir.path().join("dux");
            fs::create_dir_all(&root).expect("root");
            let paths = paths_under(&root);
            Self {
                _tempdir: tempdir,
                paths,
            }
        }

        fn write_config_with_log_path(&self, log_path: &str) {
            let mut config = Config::default();
            config.logging.path = log_path.to_string();
            config.server.log_path = "logs/web-custom.log".to_string();
            let bindings = RuntimeBindings::from_keys_config(&config.keys);
            let body = config::render_config_with(&config, &bindings);
            fs::write(&self.paths.config_path, body).expect("config");
        }

        fn write_config_with_server_log_path(&self, server_log_path: &str) {
            let mut config = Config::default();
            config.server.log_path = server_log_path.to_string();
            let bindings = RuntimeBindings::from_keys_config(&config.keys);
            let body = config::render_config_with(&config, &bindings);
            fs::write(&self.paths.config_path, body).expect("config");
        }

        fn write_log(&self, relative_path: &str) {
            let path = self.paths.root.join(relative_path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("log dir");
            }
            fs::write(path, "log").expect("log");
        }

        fn create_session(&self, id: &str) -> PathBuf {
            fs::create_dir_all(&self.paths.worktrees_root).expect("worktrees root");
            let worktree = self.paths.worktrees_root.join(id);
            fs::create_dir_all(&worktree).expect("worktree");

            let store = SessionStore::open(&self.paths.sessions_db_path).expect("store");
            let now = Utc::now();
            store
                .upsert_session(&AgentSession {
                    id: id.to_string(),
                    slot_tab_id: format!("{id}-slot"),
                    provider: ProviderKind::new("claude"),
                    title: None,
                    started_providers: Vec::new(),
                    desired_running: false,
                    auto_reopen_enabled: true,
                    status: SessionStatus::Active,
                    created_at: now,
                    updated_at: now,
                    last_focused_tab: None,
                    workspace: dux_core::model::AgentWorkspace::Managed(
                        dux_core::model::ManagedWorkspace {
                            project_id: "proj".to_string(),
                            project_path: None,
                            source_branch: "main".to_string(),
                            branch_name: format!("branch-{id}"),
                            initial_branch: format!("branch-{id}"),
                            branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                            worktree_path: worktree.to_string_lossy().to_string(),
                        },
                    ),
                })
                .expect("session");
            worktree
        }
    }

    /// Records that dux made `managed`'s worktree, as its create does.
    fn record_as_duxs(paths: &DuxPaths, managed: &dux_core::model::ManagedWorkspace) {
        dux_core::test_git::record_dux_worktree(
            &paths.sessions_db_path,
            &managed.project_id,
            Path::new(&managed.worktree_path),
            None,
        );
    }

    /// A factory reset leaves an agent's worktree that the person deleted, pruned and replaced
    /// with their own at the same path: their folder, files and branch stay, and the reset says
    /// why it kept it.
    #[test]
    fn a_factory_reset_leaves_the_persons_worktree_put_where_an_agents_was() {
        let (_tmp, repo, worktree, err) = reset_over_the_persons_worktree(PersonsFolder::There);
        assert_eq!(
            fs::read_to_string(worktree.join("notes.txt")).expect("the person's file is kept"),
            "my work"
        );
        assert_branch_stays(&repo, "mine");
        assert!(
            err.contains("dux cannot confirm the folder there is the one it made"),
            "{err}"
        );
    }

    /// A factory reset over an agent's worktree that the person replaced with their own, whose
    /// folder then went missing, leaves git's registration of the person's worktree, its entry
    /// and their branch, and says the folder is not there.
    #[test]
    fn a_factory_reset_leaves_the_persons_worktree_whose_folder_is_gone() {
        let (_tmp, repo, worktree, err) = reset_over_the_persons_worktree(PersonsFolder::Gone);
        let listed = dux_core::test_git::fixture_git()
            .args([
                "-C",
                repo.to_str().unwrap(),
                "worktree",
                "list",
                "--porcelain",
            ])
            .output()
            .expect("git worktree list");
        assert!(
            String::from_utf8_lossy(&listed.stdout)
                .contains(&format!("worktree {}", worktree.display())),
            "git still registers the person's worktree"
        );
        assert!(
            repo.join(".git/worktrees/feat").is_dir(),
            "git's entry for it is still there"
        );
        assert_branch_stays(&repo, "mine");
        assert!(err.contains("is not there"), "{err}");
    }

    /// `branch` is still in `repo`.
    fn assert_branch_stays(repo: &Path, branch: &str) {
        let branches = dux_core::test_git::fixture_git()
            .args(["-C", repo.to_str().unwrap(), "branch", "--list", branch])
            .output()
            .expect("git branch --list");
        assert!(
            String::from_utf8_lossy(&branches.stdout).contains(branch),
            "the person's branch stays"
        );
    }

    /// Whether the folder of the person's worktree is there when a test's reset runs.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum PersonsFolder {
        There,
        Gone,
    }

    /// Runs a factory reset over an agent's worktree that the person deleted, pruned and
    /// replaced with their own at the same path on branch `mine`, whose folder is as `folder`
    /// says; answers the scratch folder that holds it all, the repository, the worktree's path
    /// and what the reset said.
    fn reset_over_the_persons_worktree(
        folder: PersonsFolder,
    ) -> (tempfile::TempDir, PathBuf, PathBuf, String) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().canonicalize().expect("real tempdir");
        let paths = paths_under(&root);
        let repo = root.join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        let git = |cwd: &Path, args: &[&str]| {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(cwd)
                .output()
                .expect("git");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "Test User"]);
        git(&repo, &["commit", "--allow-empty", "-m", "initial"]);
        let worktree = dux_core::test_git::add_dux_worktree(
            &repo,
            "feat",
            &paths.worktrees_root.join("proj").join("feat"),
            &paths.sessions_db_path,
            "p1",
        );
        let now = Utc::now();
        SessionStore::open(&paths.sessions_db_path)
            .expect("store")
            .create_session(&AgentSession {
                id: "m1".to_string(),
                slot_tab_id: "m1-slot".to_string(),
                provider: ProviderKind::new("claude"),
                workspace: dux_core::model::AgentWorkspace::Managed(
                    dux_core::model::ManagedWorkspace {
                        project_id: "p1".to_string(),
                        project_path: Some(repo.to_string_lossy().to_string()),
                        source_branch: "main".to_string(),
                        branch_name: "feat".to_string(),
                        initial_branch: "feat".to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: worktree.to_string_lossy().to_string(),
                    },
                ),
                title: None,
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
            })
            .expect("create the agent");
        fs::remove_dir_all(&worktree).expect("delete dux's worktree by hand");
        git(&repo, &["worktree", "prune"]);
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "mine",
                worktree.to_str().unwrap(),
            ],
        );
        fs::write(worktree.join("notes.txt"), "my work").expect("the person's file");
        if folder == PersonsFolder::Gone {
            fs::remove_dir_all(&worktree).expect("the person's folder goes missing");
        }
        let (mut report, _out, err) = reading_report();

        run_reset(&paths, ResetScope::Everything, &mut report).expect("reset");

        let said = err.text().clone();
        (tmp, repo, worktree, said)
    }

    /// A factory reset resets what dux made. An agent attached to a branch the
    /// user already had gives up its worktree and keeps its branch: deleting
    /// `develop` because an agent once pointed at it is data loss, not a reset.
    #[test]
    fn factory_reset_keeps_a_branch_the_agent_did_not_create() {
        let tempdir = TempDir::new().expect("tempdir");
        let repo = tempdir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        let git = |cwd: &Path, args: &[&str]| {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(cwd)
                .output()
                .expect("git");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "Test User"]);
        git(&repo, &["commit", "--allow-empty", "-m", "initial"]);
        git(&repo, &["branch", "develop"]);

        let worktrees_root = tempdir.path().join("worktrees");
        fs::create_dir_all(&worktrees_root).expect("worktrees root");
        let worktree = worktrees_root.join("wt");
        git(
            &repo,
            &["worktree", "add", worktree.to_str().unwrap(), "develop"],
        );

        let paths = DuxPaths {
            config_path: tempdir.path().join("config.toml"),
            sessions_db_path: tempdir.path().join("sessions.sqlite3"),
            worktrees_root: worktrees_root.clone(),
            lock_path: tempdir.path().join("dux.lock"),
            socket_path: tempdir.path().join("dux.sock"),
            root: tempdir.path().to_path_buf(),
        };
        let now = Utc::now();
        let session = AgentSession {
            id: "wt".to_string(),
            slot_tab_id: "wt-slot".to_string(),
            provider: ProviderKind::new("claude"),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: true,
            status: SessionStatus::Active,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: "proj".to_string(),
                    project_path: Some(repo.to_string_lossy().to_string()),
                    source_branch: "main".to_string(),
                    branch_name: "develop".to_string(),
                    initial_branch: "develop".to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::AttachedExisting,
                    worktree_path: worktree.to_string_lossy().to_string(),
                },
            ),
        };

        record_as_duxs(
            &paths,
            session
                .workspace
                .as_managed()
                .expect("the fixture builds a managed agent"),
        );
        remove_session_worktree(
            &paths,
            session
                .workspace
                .as_managed()
                .expect("the fixture builds a managed agent"),
            &dux_core::branch_history::unasked_plan(
                session
                    .workspace
                    .as_managed()
                    .expect("the fixture builds a managed agent"),
                session.created_at,
                &[],
            ),
            &[],
            &mut ResetReport::discarding(),
        );

        assert!(!worktree.exists(), "the worktree directory must be removed");
        let branches = dux_core::test_git::fixture_git()
            .args(["-C", repo.to_str().unwrap(), "branch", "--list", "develop"])
            .output()
            .expect("git branch --list");
        assert!(
            String::from_utf8_lossy(&branches.stdout).contains("develop"),
            "a branch that existed before the agent must survive a factory reset",
        );
    }

    /// Factory-reset worktree removal must prune the repo's worktree
    /// registration and delete the branch, exactly as core
    /// `git::remove_worktree` does: `git worktree remove` needs `-C <repo>`
    /// (else it hits the wrong repo, fails, and a bare folder deletion
    /// leaves a stale worktree ref that makes the branch undeletable). This
    /// proves the branch is gone.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one scenario walked in order on one repository, each step asserting on what the previous step left"
    )]
    fn factory_reset_worktree_removal_prunes_and_deletes_the_branch() {
        let tempdir = TempDir::new().expect("tempdir");
        let repo = tempdir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        let git = |cwd: &Path, args: &[&str]| {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(cwd)
                .output()
                .expect("git");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "Test User"]);
        git(&repo, &["commit", "--allow-empty", "-m", "initial"]);

        let worktrees_root = tempdir.path().join("worktrees");
        fs::create_dir_all(&worktrees_root).expect("worktrees root");
        let worktree = worktrees_root.join("wt");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "branch-wt",
                worktree.to_str().unwrap(),
            ],
        );

        let paths = DuxPaths {
            config_path: tempdir.path().join("config.toml"),
            sessions_db_path: tempdir.path().join("sessions.sqlite3"),
            worktrees_root: worktrees_root.clone(),
            lock_path: tempdir.path().join("dux.lock"),
            socket_path: tempdir.path().join("dux.sock"),
            root: tempdir.path().to_path_buf(),
        };
        let now = Utc::now();
        let session = AgentSession {
            id: "wt".to_string(),
            slot_tab_id: "wt-slot".to_string(),
            provider: ProviderKind::new("claude"),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: true,
            status: SessionStatus::Active,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: "proj".to_string(),
                    project_path: Some(repo.to_string_lossy().to_string()),
                    source_branch: "main".to_string(),
                    branch_name: "branch-wt".to_string(),
                    initial_branch: "branch-wt".to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: worktree.to_string_lossy().to_string(),
                },
            ),
        };

        record_as_duxs(
            &paths,
            session
                .workspace
                .as_managed()
                .expect("the fixture builds a managed agent"),
        );
        remove_session_worktree(
            &paths,
            session
                .workspace
                .as_managed()
                .expect("the fixture builds a managed agent"),
            &dux_core::branch_history::unasked_plan(
                session
                    .workspace
                    .as_managed()
                    .expect("the fixture builds a managed agent"),
                session.created_at,
                &[],
            ),
            &[],
            &mut ResetReport::discarding(),
        );

        assert!(!worktree.exists(), "the worktree directory must be removed");
        let branches = dux_core::test_git::fixture_git()
            .args([
                "-C",
                repo.to_str().unwrap(),
                "branch",
                "--list",
                "branch-wt",
            ])
            .output()
            .expect("git branch --list");
        assert!(
            String::from_utf8_lossy(&branches.stdout).trim().is_empty(),
            "the branch must be deleted (a stale worktree ref would keep it undeletable)",
        );
        let worktrees = dux_core::test_git::fixture_git()
            .args([
                "-C",
                repo.to_str().unwrap(),
                "worktree",
                "list",
                "--porcelain",
            ])
            .output()
            .expect("git worktree list");
        // Match the removed worktree's FULL path, never the bare "wt" dir name:
        // `git worktree list` always names the main worktree, whose path is the
        // random tempfile dir, and a 2-char substring like "wt" matches that
        // random path by chance (a rare-but-real CI flake). The full path is
        // unique to the removed registration, so its absence is the real signal.
        let removed_registration = worktree.to_string_lossy();
        assert!(
            !String::from_utf8_lossy(&worktrees.stdout).contains(removed_registration.as_ref()),
            "no stale worktree registration for the removed path may remain in the repo",
        );
    }

    /// The command line is not a status surface: what it prints for a branch git
    /// could not be asked about is git's whole reason, never the cut one with a
    /// pointer to dux.log.
    #[test]
    fn a_reset_warning_about_a_branch_git_could_not_check_prints_git_s_whole_reason() {
        let repo = TempDir::new().expect("repo");
        let words = "y".repeat(dux_core::command_output::STATUS_OUTPUT_CHARS * 2);
        for args in [
            vec!["init".to_string(), "-q".to_string()],
            vec![
                "config".into(),
                "core.repositoryformatversion".into(),
                "1".into(),
            ],
            vec![
                "config".into(),
                format!("extensions.{words}"),
                "true".into(),
            ],
        ] {
            let ok = dux_core::test_git::fixture_git()
                .args(&args)
                .current_dir(repo.path())
                .status()
                .expect("git")
                .success();
            assert!(ok, "git {args:?}");
        }
        let provenance = dux_core::model::BranchProvenance::CreatedByDux;
        let record = dux_core::leftover_folders::LeftoverFolderRecord {
            path: "/gone".to_string(),
            project_id: "proj".to_string(),
            branches: vec![git::KeptBranch {
                name: "made".to_string(),
                oid: Some("0".repeat(40)),
                provenance: Some(provenance),
            }],
            provenance: Some(provenance),
            identity: dux_core::leftover_folders::FolderIdentity {
                dev: 0,
                ino: 0,
                birth_ns: None,
            },
        };
        let (mut report, _out, err) = reading_report();

        delete_branches_kept_with_leftovers(&[(repo.path().to_path_buf(), record)], &mut report);

        let printed = err.text();
        assert!(printed.contains(&words), "{printed}");
        assert!(!printed.contains("dux.log"), "{printed}");
    }

    /// A reset nobody was asked about deletes only the branch dux can prove it
    /// made: an agent that moved onto the user's own `develop` leaves it.
    #[test]
    fn factory_reset_of_a_drifted_agent_deletes_its_birth_branch_and_keeps_the_users() {
        let tempdir = TempDir::new().expect("tempdir");
        let repo = tempdir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        let git = |cwd: &Path, args: &[&str]| {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(cwd)
                .output()
                .expect("git");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "Test User"]);
        git(&repo, &["commit", "--allow-empty", "-m", "initial"]);

        let worktrees_root = tempdir.path().join("worktrees");
        fs::create_dir_all(&worktrees_root).expect("worktrees root");
        let worktree = worktrees_root.join("wt");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "branch-wt",
                worktree.to_str().unwrap(),
            ],
        );
        // The worktree moved onto the user's own branch, which predates it.
        git(&repo, &["branch", "develop", "main"]);
        git(&worktree, &["switch", "develop"]);

        let paths = DuxPaths {
            config_path: tempdir.path().join("config.toml"),
            sessions_db_path: tempdir.path().join("sessions.sqlite3"),
            worktrees_root: worktrees_root.clone(),
            lock_path: tempdir.path().join("dux.lock"),
            socket_path: tempdir.path().join("dux.sock"),
            root: tempdir.path().to_path_buf(),
        };
        let now = Utc::now();
        let session = AgentSession {
            id: "wt".to_string(),
            slot_tab_id: "wt-slot".to_string(),
            provider: ProviderKind::new("claude"),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: true,
            status: SessionStatus::Active,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: "proj".to_string(),
                    project_path: Some(repo.to_string_lossy().to_string()),
                    source_branch: "main".to_string(),
                    branch_name: "develop".to_string(),
                    initial_branch: "branch-wt".to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: worktree.to_string_lossy().to_string(),
                },
            ),
        };

        let managed = session
            .workspace
            .as_managed()
            .expect("the fixture builds a managed agent");
        record_as_duxs(&paths, managed);
        remove_session_worktree(
            &paths,
            managed,
            &dux_core::branch_history::unasked_plan(managed, session.created_at, &[]),
            &[],
            &mut ResetReport::discarding(),
        );

        assert!(!worktree.exists(), "the worktree directory must be removed");
        let listed = |name: &str| {
            let out = dux_core::test_git::fixture_git()
                .args(["-C", repo.to_str().unwrap(), "branch", "--list", name])
                .output()
                .expect("git branch --list");
            !String::from_utf8_lossy(&out.stdout).trim().is_empty()
        };
        assert!(
            !listed("branch-wt"),
            "the branch dux made for the agent goes"
        );
        assert!(
            listed("develop"),
            "the user's branch the agent moved onto stays"
        );
    }

    /// A branch a left-over folder kept outlives the agent row it came from,
    /// so the reset reads the left-over records too and deletes the branches
    /// provenance gives it, at the commit each was recorded on, keeping one
    /// that predates its agent.
    #[test]
    fn factory_reset_deletes_the_branches_dux_kept_with_a_left_over_folder() {
        use std::os::unix::fs::MetadataExt;
        let tempdir = TempDir::new().expect("tempdir");
        let repo = tempdir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        let git = |args: &[&str]| {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(&repo)
                .output()
                .expect("git");
            assert!(out.status.success(), "git {args:?} failed");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "dux test"]);
        git(&["config", "user.email", "dux-test@example.invalid"]);
        git(&["commit", "--allow-empty", "-m", "initial"]);
        git(&["branch", "made"]);
        git(&["branch", "theirs"]);
        let head = git(&["rev-parse", "HEAD"]);
        let worktrees_root = tempdir.path().join("worktrees");
        let paths = DuxPaths {
            config_path: tempdir.path().join("config.toml"),
            sessions_db_path: tempdir.path().join("sessions.sqlite3"),
            worktrees_root: worktrees_root.clone(),
            lock_path: tempdir.path().join("dux.lock"),
            socket_path: tempdir.path().join("dux.sock"),
            root: tempdir.path().to_path_buf(),
        };
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .upsert_project(&dux_core::config::ProjectConfig {
                id: "proj".to_string(),
                path: repo.to_string_lossy().into_owned(),
                name: Some("repo".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::new(),
            })
            .expect("project");
        for (folder, branch, provenance) in [
            ("a", "made", dux_core::model::BranchProvenance::CreatedByDux),
            (
                "b",
                "theirs",
                dux_core::model::BranchProvenance::AttachedExisting,
            ),
        ] {
            let path = worktrees_root.join("repo").join(folder);
            fs::create_dir_all(path.join(".astro")).expect("left-over folder");
            let meta = fs::symlink_metadata(&path).expect("metadata");
            store
                .record_leftover_folder(&dux_core::leftover_folders::LeftoverFolderRecord {
                    path: path.to_string_lossy().into_owned(),
                    project_id: "proj".to_string(),
                    branches: vec![git::KeptBranch {
                        name: branch.to_string(),
                        oid: Some(head.clone()),
                        provenance: Some(provenance),
                    }],
                    provenance: Some(provenance),
                    identity: dux_core::leftover_folders::FolderIdentity {
                        dev: meta.dev(),
                        ino: meta.ino(),
                        birth_ns: None,
                    },
                })
                .expect("record");
        }
        drop(store);

        reset_agent_data(&paths, &mut ResetReport::discarding()).expect("reset");

        assert!(!worktrees_root.join("repo/a").exists());
        assert!(
            git(&["branch", "--list", "made"]).is_empty(),
            "the branch dux created is deleted"
        );
        assert_eq!(
            git(&["branch", "--list", "theirs"]),
            "theirs",
            "a branch that predates its agent is kept"
        );
    }

    /// A folder git has already let go of (a delete something kept writing
    /// into) keeps its branch in core; the reset deletes the folder itself and
    /// then the branch dux created, so it still leaves nothing of dux's.
    #[test]
    fn factory_reset_of_a_left_over_folder_deletes_the_folder_and_the_branch() {
        let tempdir = TempDir::new().expect("tempdir");
        let repo = tempdir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        let git = |args: &[&str]| {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(&repo)
                .output()
                .expect("git");
            assert!(out.status.success(), "git {args:?} failed");
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "dux test"]);
        git(&["config", "user.email", "dux-test@example.invalid"]);
        git(&["commit", "--allow-empty", "-m", "initial"]);
        let worktrees_root = tempdir.path().join("worktrees");
        let worktree = worktrees_root.join("wt");
        git(&[
            "worktree",
            "add",
            "-b",
            "branch-wt",
            worktree.to_str().unwrap(),
        ]);
        git(&["worktree", "remove", "--force", worktree.to_str().unwrap()]);
        fs::create_dir_all(worktree.join(".astro")).expect("left-over contents");
        let paths = DuxPaths {
            config_path: tempdir.path().join("config.toml"),
            sessions_db_path: tempdir.path().join("sessions.sqlite3"),
            worktrees_root: worktrees_root.clone(),
            lock_path: tempdir.path().join("dux.lock"),
            socket_path: tempdir.path().join("dux.sock"),
            root: tempdir.path().to_path_buf(),
        };
        let managed = dux_core::model::ManagedWorkspace {
            project_id: "proj".to_string(),
            project_path: Some(repo.to_string_lossy().to_string()),
            source_branch: "main".to_string(),
            branch_name: "branch-wt".to_string(),
            initial_branch: "branch-wt".to_string(),
            branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
            worktree_path: worktree.to_string_lossy().to_string(),
        };

        record_as_duxs(&paths, &managed);
        remove_session_worktree(
            &paths,
            &managed,
            &dux_core::branch_history::unasked_plan(&managed, chrono::Utc::now(), &[]),
            &[],
            &mut ResetReport::discarding(),
        );

        assert!(!worktree.exists(), "the reset deletes the left-over folder");
        assert!(
            git(&["branch", "--list", "branch-wt"]).trim().is_empty(),
            "the branch dux created goes too"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one scenario walked in order on one repository, each step asserting on what the previous step left"
    )]
    fn factory_reset_of_a_locked_worktree_still_forgets_it_and_deletes_the_branch() {
        let tempdir = TempDir::new().expect("tempdir");
        let repo = tempdir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        let git = |cwd: &Path, args: &[&str]| {
            let out = dux_core::test_git::fixture_git()
                .args(args)
                .current_dir(cwd)
                .output()
                .expect("git");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "Test User"]);
        git(&repo, &["commit", "--allow-empty", "-m", "initial"]);

        let worktrees_root = tempdir.path().join("worktrees");
        fs::create_dir_all(&worktrees_root).expect("worktrees root");
        let worktree = worktrees_root.join("wt");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "branch-wt",
                worktree.to_str().unwrap(),
            ],
        );
        // git refuses to remove a locked worktree while it is still
        // registered: the reset deletes the folder itself, then forgets this
        // registration and deletes the branch the way a removal does.
        git(&repo, &["worktree", "lock", worktree.to_str().unwrap()]);

        let paths = DuxPaths {
            config_path: tempdir.path().join("config.toml"),
            sessions_db_path: tempdir.path().join("sessions.sqlite3"),
            worktrees_root: worktrees_root.clone(),
            lock_path: tempdir.path().join("dux.lock"),
            socket_path: tempdir.path().join("dux.sock"),
            root: tempdir.path().to_path_buf(),
        };
        let now = Utc::now();
        let session = AgentSession {
            id: "wt".to_string(),
            slot_tab_id: "wt-slot".to_string(),
            provider: ProviderKind::new("claude"),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: true,
            status: SessionStatus::Active,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: "proj".to_string(),
                    project_path: Some(repo.to_string_lossy().to_string()),
                    source_branch: "main".to_string(),
                    branch_name: "branch-wt".to_string(),
                    initial_branch: "branch-wt".to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: worktree.to_string_lossy().to_string(),
                },
            ),
        };

        record_as_duxs(
            &paths,
            session
                .workspace
                .as_managed()
                .expect("the fixture builds a managed agent"),
        );
        remove_session_worktree(
            &paths,
            session
                .workspace
                .as_managed()
                .expect("the fixture builds a managed agent"),
            &dux_core::branch_history::unasked_plan(
                session
                    .workspace
                    .as_managed()
                    .expect("the fixture builds a managed agent"),
                session.created_at,
                &[],
            ),
            &[],
            &mut ResetReport::discarding(),
        );

        assert!(!worktree.exists(), "the worktree directory must be removed");
        let branches = dux_core::test_git::fixture_git()
            .args([
                "-C",
                repo.to_str().unwrap(),
                "branch",
                "--list",
                "branch-wt",
            ])
            .output()
            .expect("git branch --list");
        assert!(
            String::from_utf8_lossy(&branches.stdout).trim().is_empty(),
            "the branch must be deleted (a stale worktree ref would keep it undeletable)",
        );
        let worktrees = dux_core::test_git::fixture_git()
            .args([
                "-C",
                repo.to_str().unwrap(),
                "worktree",
                "list",
                "--porcelain",
            ])
            .output()
            .expect("git worktree list");
        // Match the removed worktree's FULL path, never the bare "wt" dir name:
        // `git worktree list` always names the main worktree, whose path is the
        // random tempfile dir, and a 2-char substring like "wt" matches that
        // random path by chance (a rare-but-real CI flake). The full path is
        // unique to the removed registration, so its absence is the real signal.
        let removed_registration = worktree.to_string_lossy();
        assert!(
            !String::from_utf8_lossy(&worktrees.stdout).contains(removed_registration.as_ref()),
            "no stale worktree registration for the removed path may remain in the repo",
        );
    }

    #[test]
    fn the_factory_reset_summary_counts_the_worktrees() {
        assert_eq!(removed_worktrees_line(0), "removed 0 session worktrees");
        assert_eq!(removed_worktrees_line(1), "removed 1 session worktree");
        assert_eq!(removed_worktrees_line(3), "removed 3 session worktrees");
    }

    /// A link in the worktrees root (worktrees kept on another disk, say)
    /// points at a folder outside it. The reset only unlinks the link and
    /// keeps the folder, but a terminal's recorded job working there is still
    /// stopped, like every program dux started.
    #[test]
    fn a_factory_reset_stops_a_job_in_the_target_of_a_link_it_only_unlinks() {
        use std::os::unix::process::CommandExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).expect("elsewhere");
        fs::write(elsewhere.join("keep.txt"), "mine\n").expect("seed");
        fs::create_dir_all(&paths.worktrees_root).expect("root");
        std::os::unix::fs::symlink(&elsewhere, paths.worktrees_root.join("ssd")).expect("link");
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).expect("home");
        let mut command = std::process::Command::new("sleep");
        command.arg("60").current_dir(&elsewhere);
        // SAFETY: the hook runs in the forked child before exec and calls only
        // `setsid`, which is async-signal-safe and touches no Rust state.
        unsafe {
            command.pre_exec(|| {
                rustix::process::setsid().map_err(std::io::Error::from)?;
                Ok(())
            });
        }
        let mut job = command.spawn().expect("spawn the job");
        let session = dux_core::process_sessions::ProcessSession::started_now(job.id());
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .replace_process_registry(&[dux_core::process_sessions::StoredSession {
                owner: Some(dux_core::process_sessions::UNOWNED_PTYS.to_string()),
                session,
                folder: home.clone(),
                standalone: false,
                survivors: Vec::new(),
                label: Some("a standalone terminal".into()),
            }])
            .expect("save the registry");
        drop(store);

        let _ = reset_agent_data(&paths, &mut ResetReport::discarding());

        let alive = job.try_wait().expect("try_wait").is_none();
        let _ = job.kill();
        let _ = job.wait();
        assert!(
            elsewhere.join("keep.txt").exists(),
            "the link's target is kept"
        );
        assert!(
            !alive,
            "a terminal's job working in {}, a folder the reset keeps, was left running",
            elsewhere.display()
        );
    }

    /// An agent's terminal session started in its worktree left a job the
    /// user moved into their own project's repository (which the reset keeps).
    /// The job is stopped too: the reset stops everything dux started.
    #[test]
    fn a_factory_reset_stops_a_job_in_a_kept_repository_whose_session_started_in_a_worktree() {
        use std::os::unix::process::CommandExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = paths_under(tmp.path());
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).expect("repo");
        let worktree = paths.worktrees_root.join("proj").join("feat");
        fs::create_dir_all(&worktree).expect("worktree");
        // Leader in the worktree; its job in the user's repository.
        let mut command = std::process::Command::new("sh");
        command
            .arg("-c")
            .arg(format!(
                "(cd '{}' && exec sleep 61) & exec sleep 62",
                repo.display()
            ))
            .current_dir(&worktree);
        // SAFETY: the hook runs in the forked child before exec and calls only
        // `setsid`, which is async-signal-safe and touches no Rust state.
        unsafe {
            command.pre_exec(|| {
                rustix::process::setsid().map_err(std::io::Error::from)?;
                Ok(())
            });
        }
        let mut job = command.spawn().expect("spawn");
        let session = dux_core::process_sessions::ProcessSession::started_now(job.id());
        std::thread::sleep(std::time::Duration::from_millis(300));
        let child_pid = dux_core::process_sessions::read_process_table()
            .into_iter()
            .find(|row| row.ppid == Some(job.id()))
            .map(|row| row.pid)
            .expect("the job in the repository");
        let store = SessionStore::open(&paths.sessions_db_path).expect("store");
        store
            .replace_process_registry(&[dux_core::process_sessions::StoredSession {
                owner: Some("m1".to_string()),
                session,
                folder: worktree.clone(),
                standalone: false,
                survivors: Vec::new(),
                label: Some("terminal of agent m1".into()),
            }])
            .expect("save the registry");
        drop(store);

        let _ = reset_agent_data(&paths, &mut ResetReport::discarding());

        std::thread::sleep(std::time::Duration::from_millis(200));
        let repo_job_alive = dux_core::process_sessions::read_process_table()
            .iter()
            .any(|row| row.pid == child_pid && !row.exited);
        let _ = rustix::process::kill_process_group(
            rustix::process::Pid::from_raw(job.id().cast_signed()).unwrap(),
            rustix::process::Signal::KILL,
        );
        let _ = job.kill();
        let _ = job.wait();
        assert!(
            !repo_job_alive,
            "a job (pid {child_pid}) working in the kept repository {} was left running",
            repo.display()
        );
    }
}

#[cfg(test)]
mod config_diff_names_tests {
    use super::*;
    const TOKEN: &str = "sk-proj-AbCdEf0123456789";

    /// `dux config diff` (the summary that is safe to paste into a bug
    /// report) must not print a provider name that breaks the provider-name
    /// rule: such a name may be a token pasted in the wrong place.
    #[test]
    fn config_diff_does_not_print_a_rule_breaking_provider_name() {
        let text = format!("[providers.\"{TOKEN} x\"]\ncommand = \"a\"\n");
        let config: Config = toml::from_str(&text).unwrap();
        let changes = collect_config_changes(&config).join("\n");
        assert!(!changes.contains(TOKEN), "{changes}");
    }

    /// The same for a `[keys]` name that is no action.
    #[test]
    fn config_diff_does_not_print_a_rule_breaking_keys_name() {
        let text = format!("[keys]\n\"{TOKEN} x\" = [\"ctrl-q\"]\n");
        let config: Config = toml::from_str(&text).unwrap();
        let changes = collect_config_changes(&config).join("\n");
        assert!(!changes.contains(TOKEN), "{changes}");
    }
}

#[cfg(test)]
#[path = "cli/preview_leak_tests.rs"]
mod preview_leak_tests;

#[cfg(test)]
#[path = "cli/plaintext_shape_preview_tests.rs"]
mod plaintext_shape_preview_tests;
