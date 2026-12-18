//! The resources kept in `config.toml` (macros, providers, keybindings,
//! themes and the global environment) as the command line lists them, and
//! the edits it makes to the file when no dux is running.
//!
//! The web API's `GET /api/v1/config/providers`, `/keys` and `/themes` answer
//! with the same entries built here from the server's own file, so a listing
//! reads the same through a remote as it does on this machine.
//!
//! A name that breaks its table's rule may be a token pasted where a name goes, so it is
//! shown as the line it sits on ([`crate::config::shown_path`]) and nothing under it is printed.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::{Config, DuxPaths, ProviderCommandConfig};
use crate::config_keys::{HeldBack, NOT_SHOWN, ValueForm};

/// A config file as read for a listing: its text (empty when there is no
/// file yet) and what dux loads from it.
#[derive(Debug)]
pub struct ConfigFile {
    /// The file's text; empty when there is no file yet.
    pub raw: String,
    /// What dux loads from it.
    pub config: Config,
}

/// Read `config_path` as every surface loads it; a missing file is the defaults,
/// and the error never quotes a value from the file.
///
/// # Errors
///
/// Fails when the file cannot be read or does not load.
pub fn read(config_path: &Path) -> Result<ConfigFile, String> {
    let fail = |problem| {
        crate::config::ConfigLoadError {
            path: config_path.to_path_buf(),
            problem,
        }
        .to_string()
    };
    if let Some(raw) =
        crate::config::read_config_text(config_path).map_err(|error| error.to_string())?
    {
        let config = crate::config::config_from_text_as_loaded(&raw).map_err(fail)?;
        Ok(ConfigFile { raw, config })
    } else {
        let mut config = Config::default();
        config.providers.ensure_defaults();
        Ok(ConfigFile {
            raw: String::new(),
            config,
        })
    }
}

/// `name`, an entry of the user-named table `table`, as a listing prints it, and
/// whether it is hidden; `raw` is the file it came from, empty for a running dux.
pub(crate) fn shown_name(raw: &str, table: &str, name: &str) -> (String, bool) {
    let segments = [table.to_string(), name.to_string()];
    if crate::config::name_is_hidden(&segments) {
        (crate::config::shown_path(raw, &segments), true)
    } else {
        (name.to_string(), false)
    }
}

/// A global environment variable's name as a sentence names it: a name that is
/// no variable name is replaced by its line's placeholder.
pub(crate) fn env_label(raw: &str, name: &str) -> String {
    shown_name(raw, "env", name).0
}

/// A macro's name as a sentence names it: the name itself when it follows the
/// `[macros]` rule, else the placeholder for an entry whose name is not shown.
pub(crate) fn macro_label(name: &str) -> String {
    shown_name("", "macros", name).0
}

/// The refusal for removing a macro the list does not hold.
pub(crate) fn unknown_macro(name: &str) -> crate::answer::Refused {
    let message = match shown_name("", "macros", name) {
        // quote-ok: a macro name is not a listed kind of name.
        (name, false) => format!("unknown macro \"{name}\""),
        (label, true) => format!("unknown macro: {label}"),
    };
    crate::answer::Refused::unknown(crate::answer::Subject::Macro, message)
}

/// The refusal for removing a variable the global environment does not hold.
pub(crate) fn unknown_env_var(name: &str) -> crate::answer::Refused {
    let message = match shown_name("", "env", name) {
        // quote-ok: an environment variable name is not a listed kind of name.
        (name, false) => format!("unknown global environment variable \"{name}\""),
        (label, true) => format!("unknown global environment variable: {label}"),
    };
    crate::answer::Refused::unknown(crate::answer::Subject::EnvVar, message)
}

/// A request path as the access log may print it: a macro or global environment
/// name that breaks its table's rule is replaced by `(name not shown)`.
pub fn logged_path(path: &str) -> std::borrow::Cow<'_, str> {
    for (prefix, table) in [
        ("/api/v1/global-env/", "env"),
        ("/api/v1/macros/", "macros"),
    ] {
        let Some(segment) = path.strip_prefix(prefix) else {
            continue;
        };
        if segment.contains('/') {
            break;
        }
        let name = percent_encoding::percent_decode_str(segment).decode_utf8_lossy();
        if shown_name("", table, &name).1 {
            return format!("{prefix}(name not shown)").into();
        }
        break;
    }
    path.into()
}

/// One macro as listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroItem {
    /// The macro's name as shown.
    pub name: String,
    /// Where the macro may run: `agent`, `terminal` or `both`.
    pub surface: String,
    /// `None` when the name is hidden.
    pub text: Option<String>,
    /// The name it is looked up by: the file's own, never printed. Empty for
    /// one a running dux listed, which is looked up by `name`.
    #[serde(skip)]
    pub key: String,
}

/// Macros, given as name, text and surface in their order.
pub fn macros(
    raw: &str,
    entries: impl IntoIterator<Item = (String, String, String)>,
) -> Vec<MacroItem> {
    entries
        .into_iter()
        .map(|(name, text, surface)| {
            let (shown, hidden) = shown_name(raw, "macros", &name);
            MacroItem {
                name: shown,
                surface,
                text: (!hidden).then_some(text),
                key: name,
            }
        })
        .collect()
}

/// The macros of a loaded file, in file order.
pub(crate) fn macros_of(file: &ConfigFile) -> Vec<MacroItem> {
    macros(
        &file.raw,
        file.config.macros.entries.iter().map(|(name, entry)| {
            (
                name.clone(),
                entry.text.clone(),
                entry.surface.as_config_str().to_string(),
            )
        }),
    )
}

/// One global environment variable as listed: its value only when asked
/// for, and never under a hidden name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvItem {
    /// The variable's name as shown.
    pub name: String,
    /// The variable's value, when values are shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

/// The global environment, by name; with [`HeldBack::Shown`], each value
/// through the one value printer.
pub fn env(raw: &str, env: &BTreeMap<String, String>, values: HeldBack) -> Vec<EnvItem> {
    let show = values == HeldBack::Shown;
    env.iter()
        .map(|(name, value)| {
            let (shown, _) = shown_name(raw, "env", name);
            let value = show.then(|| {
                crate::config_keys::printed_value(
                    raw,
                    &["env".to_string(), name.clone()],
                    &toml::Value::String(value.clone()),
                    ValueForm::Summary,
                )
                .unwrap_or_else(|| NOT_SHOWN.to_string())
            });
            EnvItem { name: shown, value }
        })
        .collect()
}

/// One provider as listed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderItem {
    /// The provider's name as shown.
    pub name: String,
    /// `built in` for a provider dux ships, `yours` for one the file adds.
    pub source: String,
    /// `None` when the name is hidden.
    pub settings: Option<ProviderCommandConfig>,
    /// The name it is looked up by, as [`MacroItem::key`].
    #[serde(skip)]
    pub key: String,
}

/// The providers of a loaded file, in its order, dux's own included.
pub fn providers(file: &ConfigFile) -> Vec<ProviderItem> {
    file.config
        .providers
        .commands
        .iter()
        .map(|(name, settings)| {
            let (shown, hidden) = shown_name(&file.raw, "providers", name);
            ProviderItem {
                name: shown,
                source: if crate::config::is_built_in_provider(name) {
                    "built in"
                } else {
                    "yours"
                }
                .to_string(),
                settings: (!hidden).then(|| settings.clone()),
                key: name.clone(),
            }
        })
        .collect()
}

/// The providers of a loaded file as a provider change reads them: the projects that use
/// each are known, its agents and tabs are not, as dux keeps those in its session database.
pub fn providers_view(file: &ConfigFile) -> crate::viewmodel::ProvidersView {
    let config = &file.config;
    crate::viewmodel::providers_view_of(config, |name| crate::viewmodel::ProviderUsageView {
        projects: config
            .projects
            .iter()
            .filter(|project| project.default_provider.as_deref() == Some(name))
            .map(|project| crate::viewmodel::ProviderProjectUseView {
                id: project.id.clone(),
                name: project.name.clone().unwrap_or_else(|| {
                    Path::new(&project.path)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("project")
                        .to_string()
                }),
            })
            .collect(),
        ..crate::viewmodel::ProviderUsageView::default()
    })
}

/// Save `entries` as the whole provider set in the file, under the rules and with the
/// sentences of a running dux's save; `false` when there was nothing to write.
pub(crate) fn save_providers_in_file(
    stopped: &StoppedDux<'_>,
    entries: &[crate::wire::WireProviderEntry],
    default_provider: Option<String>,
    edited: Option<&str>,
) -> anyhow::Result<(String, bool)> {
    let path = &stopped.paths.config_path;
    let file = read(path).map_err(anyhow::Error::msg)?;
    let save =
        crate::engine::plan_file_provider_save(&file.config, entries, default_provider, edited)?;
    let Some(candidate) = save.candidate else {
        return Ok((save.message.to_string(), false));
    };
    // Every setting counts as seen, so only what the save changes is written,
    // as `dux macros add` writes only its macro, and no default is filled in.
    let projects = &file.config.projects;
    let seen = crate::config_write::union_seen(
        Some(&crate::config_write::seen_of_read(&file.raw, projects)),
        &crate::config_write::render_config_plain(&file.config),
        projects,
    );
    let base = (!file.raw.is_empty()).then(|| crate::config_write::SaveBase {
        config: &file.config,
        seen: Some(&seen),
    });
    crate::config_write::save_config_three_way_renaming(
        path,
        base,
        &candidate,
        &save.renames,
        crate::config_write::Durability::Fsync,
    )?;
    Ok((save.message.to_string(), true))
}

/// One keybinding as listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyItem {
    /// The action's config name.
    pub action: String,
    /// The key combos bound to it.
    pub keys: Vec<String>,
    /// `default` when it is the terminal UI's own binding, `yours` otherwise.
    pub source: String,
}

/// Every action the terminal UI binds, with the keys it uses under the file
/// `raw`, in the terminal UI's own order.
///
/// # Errors
///
/// Fails when the terminal UI's key bindings are not available in this process
/// or when `[keys]` in `raw` cannot be read.
pub fn keys(raw: &str) -> Result<Vec<KeyItem>, crate::prose::Prose> {
    keys_with(raw, crate::config::resolve_terminal_ui_keys)
}

fn keys_with(
    raw: &str,
    resolve: impl Fn(&str) -> Result<toml::Table, crate::config::TerminalUiKeysError>,
) -> Result<Vec<KeyItem>, crate::prose::Prose> {
    let err = |why: crate::config::TerminalUiKeysError| match why {
        crate::config::TerminalUiKeysError::NotInstalled => crate::prose::Prose::new().text(
            "The terminal UI's key bindings are not available in this process. Open the terminal \
             UI's help overlay to see them.",
        ),
        crate::config::TerminalUiKeysError::Unreadable => crate::prose::Prose::new()
            .text("The ")
            .name("[keys]")
            .text(" in ")
            .name("config.toml")
            .text(" could not be read; run ")
            .name("dux config get keys")
            .text(" to see why."),
    };
    let used = resolve(raw).map_err(err)?;
    let defaults = resolve("").map_err(err)?;
    let strings = |value: &toml::Value| -> Vec<String> {
        value.as_array().map_or_default(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
    };
    Ok(used
        .iter()
        .filter(|(_, value)| value.is_array())
        .map(|(action, value)| KeyItem {
            action: action.clone(),
            keys: strings(value),
            source: if defaults.get(action) == Some(value) {
                "default"
            } else {
                "yours"
            }
            .to_string(),
        })
        .collect())
}

/// One theme as listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeItem {
    /// The theme's name, as `ui.theme` spells it.
    pub name: String,
    /// Where it comes from: `bundled`, `opaline` or `user`.
    pub source: String,
    /// Whether it is the theme `ui.theme` names.
    pub current: bool,
}

/// Every theme the terminal UI's picker offers, in its order, `current`
/// marking the one `ui.theme` names.
pub fn themes(paths: &DuxPaths, current: &str) -> Vec<ThemeItem> {
    crate::theme::discover_available(paths)
        .into_iter()
        .map(|theme| ThemeItem {
            current: theme.id == current,
            source: theme.source.as_str().to_string(),
            name: theme.id,
        })
        .collect()
}

/// Holds the single-instance lock while `config.toml` is edited as a file, so a dux started
/// meanwhile cannot have its file rewritten under it; a missing file starts from the default.
#[derive(Debug)]
pub struct StoppedDux<'a> {
    paths: &'a DuxPaths,
    _lock: crate::lockfile::SingleInstanceLock,
}

impl<'a> StoppedDux<'a> {
    /// Take the single-instance lock at `paths.lock_path`.
    ///
    /// # Errors
    ///
    /// Fails when a dux holds the lock, or the lock cannot be taken.
    pub fn hold(paths: &'a DuxPaths) -> Result<Self, crate::lockfile::AcquireError> {
        let mut lock = crate::lockfile::SingleInstanceLock::acquire(&paths.lock_path)?;
        lock.mark_config_edit();
        Ok(Self { paths, _lock: lock })
    }

    /// Where this machine's dux keeps its files.
    pub fn paths(&self) -> &DuxPaths {
        self.paths
    }
}

/// Add the macro `name`, or replace it where it stands, in the file.
pub(crate) fn set_macro_in_file(
    stopped: &StoppedDux<'_>,
    name: &str,
    text: String,
    surface: &str,
) -> anyhow::Result<String> {
    let (name, entry) = crate::config::checked_macro(name, text, surface)?;
    crate::config_write::mutate_config_file(&stopped.paths.config_path, |doc| {
        crate::config_write::set_macro(doc, &name, &entry);
        Ok(())
    })?;
    Ok(name)
}

/// Remove the macro `name` from the file.
pub(crate) fn remove_macro_in_file(stopped: &StoppedDux<'_>, name: &str) -> anyhow::Result<()> {
    crate::config_write::mutate_config_file(&stopped.paths.config_path, |doc| {
        // Only the entry goes, so a section stays a section and an inline
        // `macros = { … }` stays inline.
        let Some(table) = doc
            .get_mut("macros")
            .and_then(toml_edit::Item::as_table_like_mut)
        else {
            anyhow::bail!("{}", unknown_macro(name));
        };
        if table.remove(name).is_none() {
            anyhow::bail!("{}", unknown_macro(name));
        }
        Ok(())
    })
}

/// Set the global environment variable `name` in the file.
pub(crate) fn set_env_in_file(
    stopped: &StoppedDux<'_>,
    name: &str,
    value: &str,
) -> anyhow::Result<()> {
    crate::config::check_global_env_var(name, value)?;
    crate::config_write::mutate_config_file(&stopped.paths.config_path, |doc| {
        // Where `dux config set` writes, so a replaced value keeps the
        // comment and spacing around it.
        crate::config_keys::set_in_doc(
            doc,
            &["env".to_string(), name.to_string()],
            toml_edit::Value::from(value),
        )
    })
}

/// Remove the global environment variable `name` from the file.
pub(crate) fn remove_env_in_file(stopped: &StoppedDux<'_>, name: &str) -> anyhow::Result<()> {
    crate::config_write::mutate_config_file(&stopped.paths.config_path, |doc| {
        // Only the entry goes, so a section stays a section and an inline
        // `env = { … }` stays inline.
        let Some(table) = doc
            .get_mut("env")
            .and_then(toml_edit::Item::as_table_like_mut)
        else {
            anyhow::bail!("{}", unknown_env_var(name));
        };
        if table.remove(name).is_none() {
            anyhow::bail!("{}", unknown_env_var(name));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths_with(body: Option<&str>) -> (crate::test_scratch::ScratchDir, DuxPaths) {
        let tmp = crate::test_scratch::ScratchDir::new();
        let root = tmp.path();
        let paths = DuxPaths {
            root: root.to_path_buf(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
        };
        if let Some(body) = body {
            std::fs::write(&paths.config_path, body).unwrap();
        }
        (tmp, paths)
    }

    #[test]
    fn providers_list_the_files_own_and_dux_s_built_in_ones() {
        let (_tmp, paths) = paths_with(Some("[providers.mytool]\ncommand = \"my-cli\"\n"));
        let listed: Vec<(String, String, String)> = providers(&read(&paths.config_path).unwrap())
            .into_iter()
            .map(|p| (p.name, p.source, p.settings.unwrap().command))
            .collect();
        let row = |name: &str, source: &str, command: &str| {
            (name.to_string(), source.to_string(), command.to_string())
        };
        assert_eq!(
            listed,
            [
                row("mytool", "yours", "my-cli"),
                row("claude", "built in", "claude"),
                row("codex", "built in", "codex"),
                row("opencode", "built in", "opencode"),
                row("copilot", "built in", "copilot"),
                row("grok", "built in", "grok"),
                row("agy", "built in", "agy"),
            ]
        );
    }

    #[test]
    fn providers_listing_keeps_unset_optional_settings_as_none() {
        let (_tmp, paths) = paths_with(Some("[providers.mytool]\ncommand = \"my-cli\"\n"));
        let listed = providers(&read(&paths.config_path).unwrap());
        let mytool = listed
            .iter()
            .find(|p| p.name == "mytool")
            .unwrap()
            .settings
            .as_ref()
            .unwrap();
        assert_eq!(mytool.resume_args, None);
        assert_eq!(mytool.resume_wait_timeout_ms, None);
        assert_eq!(mytool.web_dragdrop_paste, None);
        assert_eq!(mytool.install_hint, None);
        assert_eq!(mytool.forward_scroll, crate::config::ScrollForwarding::Auto);
        assert_eq!(mytool.cli, None);
        assert_eq!(mytool.track_conversations, None);
        assert_eq!(mytool.track_status, None);

        let claude = listed
            .iter()
            .find(|p| p.name == "claude")
            .unwrap()
            .settings
            .as_ref()
            .unwrap();
        assert_eq!(claude.resume_wait_timeout_ms, None);
    }

    #[test]
    fn a_file_edit_changes_one_entry_and_keeps_the_comments_around_it() {
        let (_tmp, paths) = paths_with(Some(
            "# my settings\n[macros]\n# says hi\nhi = { text = \"hello\", surface = \"agent\" } # greets\n\n[env]\n# for the API\nTOKEN   = \"old\" # production credential\n# gone soon\nOLD = \"x\"\n",
        ));
        let stopped = StoppedDux::hold(&paths).unwrap();
        set_macro_in_file(&stopped, " bye ", "see you".to_string(), "both").unwrap();
        set_macro_in_file(&stopped, "hi", "hey".to_string(), "terminal").unwrap();
        set_env_in_file(&stopped, "TOKEN", "new").unwrap();
        set_env_in_file(&stopped, "REGION", "eu").unwrap();
        remove_env_in_file(&stopped, "OLD").unwrap();
        assert_eq!(
            std::fs::read_to_string(&paths.config_path).unwrap(),
            "# my settings\n[macros]\n# says hi\nhi = { text = \"hey\", surface = \"terminal\" } # greets\nbye = { text = \"see you\", surface = \"both\" }\n\n[env]\n# for the API\nTOKEN   = \"new\" # production credential\nREGION = \"eu\"\n"
        );
        remove_macro_in_file(&stopped, "hi").unwrap();
        let text = std::fs::read_to_string(&paths.config_path).unwrap();
        assert!(!text.contains("hey"), "{text}");
        assert!(text.contains("bye"), "{text}");
    }

    /// The entry goes and the line stays as the user wrote it: `macros = { … }`
    /// and `env = { … }` keep their inline form, and removing the last entry
    /// leaves no header behind.
    #[test]
    fn a_file_removal_keeps_the_inline_form_of_the_section() {
        let (_tmp, paths) = paths_with(Some(
            "macros = { hi = \"hello\", bye = \"bye\" }\nenv = { ONLY = \"x\" }\n",
        ));
        let stopped = StoppedDux::hold(&paths).unwrap();
        remove_macro_in_file(&stopped, "hi").unwrap();
        let text = std::fs::read_to_string(&paths.config_path).unwrap();
        assert!(!text.contains("[macros"), "{text}");
        assert!(!text.contains("hi ="), "{text}");
        assert!(text.contains("bye = \"bye\""), "{text}");
        remove_macro_in_file(&stopped, "bye").unwrap();
        remove_env_in_file(&stopped, "ONLY").unwrap();
        let text = std::fs::read_to_string(&paths.config_path).unwrap();
        assert!(!text.contains("[macros"), "{text}");
        assert!(!text.contains("[env"), "{text}");
    }

    #[test]
    fn a_file_edit_refuses_what_a_running_dux_would_refuse_and_writes_nothing() {
        let body = "[macros]\nhi = { text = \"hello\", surface = \"agent\" }\n";
        let (_tmp, paths) = paths_with(Some(body));
        let stopped = StoppedDux::hold(&paths).unwrap();
        for (result, says) in [
            (
                set_macro_in_file(&stopped, "x", String::new(), "agent").map(drop),
                "Macro \"x\" has no text. Enter the text to send.",
            ),
            (
                set_macro_in_file(&stopped, "x", "t".to_string(), "everywhere").map(drop),
                "Macro \"x\" has an unknown surface \"everywhere\".",
            ),
            (
                remove_macro_in_file(&stopped, "nope"),
                "unknown macro \"nope\"",
            ),
            (
                set_env_in_file(&stopped, "1BAD", "v"),
                "That is not a valid environment variable name",
            ),
            (
                remove_env_in_file(&stopped, "NOPE"),
                "unknown global environment variable \"NOPE\"",
            ),
        ] {
            let error = format!("{:#}", result.unwrap_err());
            assert!(error.starts_with(says), "{error}");
        }
        assert_eq!(std::fs::read_to_string(&paths.config_path).unwrap(), body);
    }

    #[test]
    fn a_file_edit_keeps_dux_from_starting_until_it_is_done() {
        let (_tmp, paths) = paths_with(None);
        let stopped = StoppedDux::hold(&paths).unwrap();
        assert!(matches!(
            crate::lockfile::SingleInstanceLock::acquire(&paths.lock_path),
            Err(crate::lockfile::AcquireError::AlreadyRunning { .. })
        ));
        // Nothing can be running, so a missing file starts from the default.
        set_env_in_file(&stopped, "REGION", "eu").unwrap();
        let text = std::fs::read_to_string(&paths.config_path).unwrap();
        assert!(text.contains("REGION = \"eu\""), "{text}");
        drop(stopped);
        assert!(crate::lockfile::SingleInstanceLock::acquire(&paths.lock_path).is_ok());
    }

    #[test]
    fn keys_without_terminal_ui_resolver_says_bindings_are_unavailable_and_does_not_blame_config_file()
     {
        use crate::prose::ProseSegment;

        for raw in ["", "[keys]\nquit = [\"q\"]\n"] {
            let prose = keys(raw).expect_err("without installed resolver, keys() must fail");
            let err = prose.plain();
            assert!(
                err.contains("not available in this process"),
                "must say bindings are unavailable in this process: {err}"
            );
            assert!(
                !err.contains("dux keys ls"),
                "must not send the person to a command that reads the same unavailable route: {err}"
            );
            assert!(
                err.contains("help overlay"),
                "must say what the person can do: {err}"
            );
            assert!(
                !err.contains("config.toml") && !err.contains("dux config get keys"),
                "must not blame a valid config file: {err}"
            );
            assert!(
                !err.contains('\x22'),
                "must not wrap any command in quotes: {err}"
            );
            assert!(
                err.chars().next().is_some_and(char::is_uppercase) && err.ends_with('.'),
                "must be a full sentence: {err}"
            );
        }
        let unreadable = keys_with("[keys]\nquit = 42\n", |_| {
            Err(crate::config::TerminalUiKeysError::Unreadable)
        })
        .expect_err("unreadable [keys] must fail");
        let unreadable_plain = unreadable.plain();
        assert!(
            unreadable_plain.contains("config.toml")
                && unreadable_plain.contains("dux config get keys"),
            "malformed [keys] should point at config.toml: {unreadable_plain}"
        );
        assert!(
            !unreadable_plain.contains("\"dux config get keys\""),
            "command must be a chip, not in quotes: {unreadable_plain}"
        );
        assert!(
            unreadable.segments().contains(&ProseSegment::Name {
                name: "dux config get keys".into(),
                quoted: false,
            }),
            "command must be a chip segment: {:?}",
            unreadable.segments()
        );
    }
}
