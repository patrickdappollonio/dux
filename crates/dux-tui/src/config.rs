use crate::numeric::u32_to_usize;
use crate::numeric::u64_to_usize;
use std::collections::BTreeMap;
use std::fmt::Write;
#[cfg(test)]
use std::fs;
#[cfg(test)]
use std::path::Path;

use anyhow::{Context, Result};
use toml_edit::{DocumentMut, Item};

use dux_core::known_cli::KnownCli;

use crate::keybindings;

pub(crate) use dux_core::config::*;

/// Whether config.toml is being read for a start or for a reload of a running
/// dux, which may neither create the file nor accept it gone or empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConfigRead {
    /// A start, which writes the commented template when there is no file.
    Start,
    /// A reload, which keeps the running settings when the file is unusable.
    Reload,
}

pub(crate) fn ensure_config(paths: &DuxPaths) -> Result<Config> {
    ensure_config_with(paths, ConfigRead::Start)
}

/// [`ensure_config`] for a reload: creates nothing and refuses a file that is
/// gone or empty.
pub(crate) fn ensure_config_for_reload(paths: &DuxPaths) -> Result<Config> {
    ensure_config_with(paths, ConfigRead::Reload)
}

#[expect(
    deprecated,
    reason = "blessed sync-direct: the boot and first-creation path runs before the queue exists"
)]
fn ensure_config_with(paths: &DuxPaths, purpose: ConfigRead) -> Result<Config> {
    // Every path that creates config.toml emits the commented template.
    install_canonical_renderer();
    paths.ensure_dirs()?;
    // A config.toml symlink to a file that is gone is not a first start: it
    // stops the start, and nothing is created at the link or its target.
    if let Some(target) = dux_core::config::dangling_link_target(&paths.config_path) {
        return Err(dux_core::config::ConfigLoadError {
            path: paths.config_path.clone(),
            problem: dux_core::config::ConfigLoadProblem::DanglingLink(target),
        }
        .into());
    }
    if purpose == ConfigRead::Start && !paths.config_path.exists() {
        dux_core::config_write::write_config_secure(
            &paths.config_path,
            &render_first_config(paths),
        )
        .with_context(|| format!("failed to write {}", paths.config_path.display()))?;
    }

    let migrate = |read| migrate_read(paths, purpose, read);
    // Only a migration takes the write lock, and it re-reads under it so a
    // concurrent `dux config set` is migrated rather than overwritten.
    let (_, unlocked) = migrate(std::fs::read_to_string(&paths.config_path))?;
    let migrated = if unlocked.changed {
        // Whether the read under the lock found the new table the only change, false for a
        // refusal; `None` when the lock was never taken.
        let only_table_added = std::cell::Cell::new(None);
        let written = dux_core::config_write::migrate_config_file(&paths.config_path, |read| {
            let decided = migrate(read);
            only_table_added.set(Some(
                decided
                    .as_ref()
                    .is_ok_and(|(_, migrated)| migrated.only_table_added),
            ));
            decided
        });
        match written {
            Ok(migrated) => migrated,
            // A file that cannot take the new table still starts, as it ran before
            // the table existed: with every variable passed on, for this run.
            Err(error) if only_table_added.get().unwrap_or(unlocked.only_table_added) => {
                dux_core::logger::warn(&format!(
                    "{}: dux could not add the [agent_environment] table ({error:#}), so every \
                     agent's CLI gets every variable dux inherited, for this run. Make the file \
                     writable, or add the table yourself, to choose what agents receive.",
                    paths.config_path.display()
                ));
                Migrated {
                    changed: false,
                    ..unlocked
                }
            }
            Err(error) => return Err(error),
        }
    } else {
        unlocked
    };
    let Migrated {
        mut config,
        raw,
        text,
        changed,
        ..
    } = migrated;
    // The text the file holds now: what the config writer compares saves with.
    config.source_text = dux_core::config::SourceText::of(if changed { &text } else { &raw });
    // A binding that loads but never runs is warned about once per read.
    let extended_keys =
        dux_core::config::ExtendedKeysMode::parse(&config.ui.extended_keys).unwrap_or_default();
    for warning in key_binding_warnings(&config.keys, extended_keys) {
        dux_core::logger::warn(&format!("{}: {warning}", paths.config_path.display()));
    }
    // Load corrections run in memory so each warning is said once, and a
    // correction is never written over what the file says.
    let source_text = config.source_text.clone();
    let mut config = dux_core::config::apply_load_corrections(config);
    config.source_text = source_text;
    Ok(config)
}

/// Read config.toml as `read` gives it, run the migrations and judge the result, all
/// before anything is written: a start dux refuses leaves the file as it was.
fn migrate_read(
    paths: &DuxPaths,
    purpose: ConfigRead,
    read: std::io::Result<String>,
) -> Result<(Option<String>, Migrated)> {
    // An unreadable [server.auth] stops the start before migrations, which write
    // the file, and stops a reload rather than load as "no password".
    let load_error = |problem| dux_core::config::ConfigLoadError {
        path: paths.config_path.clone(),
        problem,
    };
    let raw = read.map_err(|error| {
        load_error(
            if purpose == ConfigRead::Reload && error.kind() == std::io::ErrorKind::NotFound {
                dux_core::config::ConfigLoadProblem::Missing
            } else {
                dux_core::config::ConfigLoadProblem::Unreadable(error.to_string())
            },
        )
    })?;
    if purpose == ConfigRead::Reload && raw.trim().is_empty() {
        return Err(load_error(dux_core::config::ConfigLoadProblem::Empty).into());
    }
    dux_core::config::auth_section_of(&raw).map_err(load_error)?;
    let mut doc: DocumentMut = raw.parse().map_err(|e: toml_edit::TomlError| {
        anyhow::anyhow!(
            "failed to parse {}: {}",
            paths.config_path.display(),
            dux_core::config::describe_toml_edit_error(&raw, &e)
        )
    })?;
    // The core migrations also run in memory for `dux server`; the TUI
    // persists them and prunes retired keybindings for its own key check.
    let migrations_changed =
        dux_core::config_migrate::apply_load_migrations_but_agent_environment(&mut doc)?;
    let retired_keys_changed = prune_retired_key_actions(&mut doc);
    let folded_keys_changed = fold_legacy_key_actions(&mut doc);
    let table_added = dux_core::config_migrate::add_agent_environment(&mut doc);
    let others_changed = migrations_changed || retired_keys_changed || folded_keys_changed;
    let text = doc.to_string();
    let config = started_config(paths, &raw, &text)?;
    let migrated = Migrated {
        config,
        raw,
        text,
        changed: others_changed || table_added,
        only_table_added: table_added && !others_changed,
    };
    Ok((migrated.changed.then(|| migrated.text.clone()), migrated))
}

/// One read of config.toml at a start or reload, migrated in memory.
struct Migrated {
    /// What the migrated text loads as, the start checks passed.
    config: Config,
    raw: String,
    text: String,
    changed: bool,
    /// Whether adding `[agent_environment]` was their only change.
    only_table_added: bool,
}

/// The config `text` loads as, read from `raw`, refused when a start check fails. A parse
/// error names a position and kind, never the file text, which may hold a token.
fn started_config(paths: &DuxPaths, raw: &str, text: &str) -> Result<Config> {
    let mut config: Config = toml::from_str(text).map_err(|e| {
        let position = match toml::from_str::<Config>(raw) {
            Err(original) => dux_core::config::describe_toml_error(raw, &original),
            Ok(_) => dux_core::config::describe_toml_error(text, &e),
        };
        anyhow::anyhow!(
            "failed to parse {}: {}",
            paths.config_path.display(),
            position
        )
    })?;
    config.providers.ensure_defaults();
    // The one list of start checks every surface asks, the TUI's own `[keys]`
    // check included.
    if let Some(refusal) =
        dux_core::config::start_refusal(raw, dux_core::config::Surface::TerminalUi)
            .or_else(|| dux_core::config::log_path_refusal(&config, paths))
    {
        anyhow::bail!("{}: {refusal}", paths.config_path.display());
    }
    Ok(config)
}

/// Actions dux no longer has but an older `[keys]` may still bind; their entries
/// are dropped on load so a stale key cannot fail validation.
const RETIRED_KEY_ACTIONS: &[&str] = &[
    "generate_commit_message",
    "sort_agents_by_updated",
    "sort_agents_by_created",
    "sort_agents_by_name",
    "resume_pull_request_autodetection",
    "attach_pull_request",
    "detach_pull_request",
];

/// Removes `[keys]` entries for retired actions so an old config that still binds
/// them does not fail `validate_keys`. Returns whether the document changed.
fn prune_retired_key_actions(doc: &mut DocumentMut) -> bool {
    let Some(keys) = doc.get_mut("keys").and_then(Item::as_table_like_mut) else {
        return false;
    };
    let mut changed = false;
    for action in RETIRED_KEY_ACTIONS {
        if keys.remove(action).is_some() {
            changed = true;
        }
    }
    changed
}

/// `[keys]` names merged into another action: the binding moves to the new name
/// on load and is persisted, so the file converges.
const FOLDED_KEY_ACTIONS: &[FoldedKeyAction] = &[
    FoldedKeyAction {
        legacy: "exit_interactive",
        current: "toggle_fullscreen",
        relation: "is now part of",
        does: "toggles the agent pane fullscreen in both directions",
    },
    FoldedKeyAction {
        legacy: "delete_terminal",
        current: "close_terminal",
        relation: "is now called",
        does: "closes the selected terminal",
    },
];

impl FoldedKeyAction {
    /// What the load log says when the legacy row is moved, value and all.
    fn rename_sentence(&self) -> String {
        let Self {
            legacy,
            current,
            relation,
            does,
        } = self;
        format!(
            "[keys] \"{legacy}\" {relation} \"{current}\"; renamed your binding to \
             \"{current}\", which {does}"
        )
    }
}

/// One folded `[keys]` action, with the words the load log uses for it.
struct FoldedKeyAction {
    legacy: &'static str,
    current: &'static str,
    /// How the old name relates to the new one, in a sentence.
    relation: &'static str,
    /// What the surviving action does, for the rename's log line.
    does: &'static str,
}

/// Read a `[keys]` value as a list of key strings. `None` for any other shape,
/// which is left for `validate_keys` to report in its own words.
fn key_string_list(item: &Item) -> Option<Vec<String>> {
    let array = item.as_value()?.as_array()?;
    array
        .iter()
        .map(|v| v.as_str().map(str::to_string))
        .collect()
}

/// Moves `[keys]` entries for folded actions onto the action that absorbed them,
/// unioning with any bindings already there. Returns whether the document changed.
fn fold_legacy_key_actions(doc: &mut DocumentMut) -> bool {
    let Some(keys) = doc.get_mut("keys").and_then(Item::as_table_like_mut) else {
        return false;
    };
    let mut changed = false;
    for fold in FOLDED_KEY_ACTIONS {
        let FoldedKeyAction {
            legacy,
            current,
            relation,
            ..
        } = fold;
        let Some(legacy_item) = keys.remove(legacy) else {
            continue;
        };
        changed = true;

        let legacy_keys = key_string_list(&legacy_item);
        let existing_keys = keys.get(current).and_then(key_string_list);
        // An empty legacy row says "I unbound the old action", so renaming it
        // would strip the surviving action's default key; drop it instead.
        if legacy_keys.as_ref().is_some_and(Vec::is_empty) {
            dux_core::logger::info(&format!(
                "[keys] \"{legacy}\" {relation} \"{current}\"; dropped the empty legacy row \
                 and left \"{current}\" alone"
            ));
            continue;
        }
        match (legacy_keys, existing_keys) {
            // Union destination first, so an existing binding keeps its order
            // and gains only the legacy keys.
            (Some(legacy_keys), Some(existing_keys)) => {
                let mut merged = existing_keys.clone();
                for key in legacy_keys {
                    let already = merged
                        .iter()
                        .any(|k| k.trim().eq_ignore_ascii_case(key.trim()));
                    if !already {
                        merged.push(key);
                    }
                }
                let mut array = toml_edit::Array::new();
                for key in &merged {
                    array.push(key.as_str());
                }
                keys.insert(current, toml_edit::value(array));
                dux_core::logger::info(&format!(
                    "[keys] \"{legacy}\" {relation} \"{current}\"; merged its keys in, \
                     leaving {current} = {merged:?}"
                ));
            }
            // Nothing under the new name: a plain rename, value verbatim, so an
            // unreadable value still reaches `validate_keys` and is reported.
            (_, None) if !keys.contains_key(current) => {
                keys.insert(current, legacy_item);
                dux_core::logger::info(
                    &FOLDED_KEY_ACTIONS
                        .iter()
                        .find(|fold| fold.legacy == *legacy)
                        .map_or_default(FoldedKeyAction::rename_sentence),
                );
            }
            // The new name is present but not a key list: keep the user's value
            // there and drop the legacy row rather than invent a merge.
            _ => {
                dux_core::logger::warn(&format!(
                    "[keys] \"{legacy}\" {relation} \"{current}\"; dropped the legacy row \
                     because it could not be merged into the \"{current}\" value already there"
                ));
            }
        }
    }
    changed
}

// The layout of config.toml: one entry per setting, in the order the file
// prints them, and each setting's documentation lives in this table.

/// A value extracted from [`Config`] for rendering into TOML.
enum FieldValue {
    Str(String),
    OptStr(Option<String>),
    U16(u16),
    U32(u32),
    U64(u64),
    Usize(usize),
    Bool(bool),
    StrList(Vec<String>),
}

enum CommentSource {
    Static(&'static str),
    /// A comment whose words name keys, built from the bindings the file is
    /// written with.
    Keys(fn(&crate::keybindings::RuntimeBindings) -> String),
    /// A comment whose words name the CLIs dux knows, built from their list.
    Clis(fn() -> String),
}

/// One entry in the config file layout.
enum ConfigEntry {
    /// A comment line (must include the leading `#`).
    Comment(&'static str),
    Blank,
    /// A TOML section header, e.g. `[defaults]`.
    Section(&'static str),
    /// A key = value line with an optional comment above it.
    Field {
        key: &'static str,
        comment: Option<CommentSource>,
        value_fn: fn(&Config) -> FieldValue,
    },
    /// Renders all `[providers.*]` sub-tables dynamically.
    Providers,
    /// Renders `[[projects]]` declarations.
    Projects,
    /// Renders the top-level `[env]` table.
    Env,
    Terminal,
    StartupCommandTerminal,
    Keys,
    Macros,
}

/// Mirrors `crates/dux-web/web/src/lib/settingsDescriptors.ts`, which adapts
/// these descriptions into the web Preferences dialog; no codegen links them.
#[expect(
    clippy::too_many_lines,
    reason = "the config schema: one entry per setting, in the order the file prints them"
)]
fn config_schema() -> Vec<ConfigEntry> {
    vec![
        ConfigEntry::Comment("# dux configuration"),
        ConfigEntry::Comment(
            "# Every value is materialized here so the file doubles as documentation.",
        ),
        ConfigEntry::Comment("#"),
        ConfigEntry::Comment(
            "# A note on file permissions, because dux changes them on EVERY start and\n\
             # you should not have to discover that by noticing. The config directory is\n\
             # made owner-only (0700), and the files dux manages inside it are made 0600:\n\
             # this file, sessions.sqlite3 and its SQLite sidecars, and dux.log. That is\n\
             # because this file and the database can hold [env] values, which is where an\n\
             # API token tends to live.\n\
             #\n\
             # That pass only ever REMOVES group and world access, never your own, so a\n\
             # config you have made read-only (0400) keeps its 0400. Note what that does\n\
             # NOT mean: read-only does not stop dux SAVING. A save replaces this file by\n\
             # renaming a new one over it, which needs write permission on the directory\n\
             # and not on the file, so your edits are overwritten and the mode comes back\n\
             # 0600. Put the file somewhere dux does not write if you need it immutable.\n\
             #\n\
             # dux leaves the worktrees/ directory, dux.lock, and a themes/ directory you\n\
             # create alone; they are covered by the 0700 on the directory above them.\n\
             # If this file is a symlink (into a dotfiles repository, say), saves write\n\
             # through it to the file it points at, and the link stays. If that file is\n\
             # missing, dux does not start and a reload keeps the running settings; it\n\
             # never creates the file or replaces the link. The startup pass that sets\n\
             # modes never follows a symlink. And a mode it cannot set is a warning in\n\
             # dux.log, not an error: dux still starts.",
        ),
        ConfigEntry::Blank,
        ConfigEntry::Field {
            key: "shutdown_timeout_seconds",
            comment: Some(CommentSource::Static(
                "# Seconds the TUI waits for running agents and companion terminals to exit\n\
                 # after SIGTERM when you quit, before force-killing (SIGKILL) any that ignore\n\
                 # it. Set to 0 to skip the wait and force-kill immediately; values above 600\n\
                 # are clamped (the unit is SECONDS, not milliseconds). Press Ctrl-c again\n\
                 # during the wait to force an immediate exit.\n\
                 #\n\
                 # It is also how long detaching ONE agent waits: \"Detach agent\" in the\n\
                 # browser's agent menu and the detach-agent palette command ask that agent\n\
                 # to shut down, wait this many seconds, then force-close what is left. That\n\
                 # applies in server mode too, and the confirmation quotes this number.\n\
                 # The web server has its own [server].shutdown_timeout_seconds, which is\n\
                 # about quitting the server rather than detaching one agent while it runs.",
            )),
            value_fn: |c| FieldValue::U16(c.shutdown_timeout_seconds),
        },
        ConfigEntry::Blank,
        ConfigEntry::Field {
            key: "removal_wait_seconds",
            comment: Some(CommentSource::Static(
                "# Seconds a worktree removal waits for work still running in that worktree\n\
                 # (a pull, a push, a commit, a branch rename, a save from the web editor,\n\
                 # the working copy being recreated) to finish before it gives up and keeps\n\
                 # the worktree. Deleting an agent with its worktree, deleting a project, and\n\
                 # the worktree manager all wait this long, and the status line says what\n\
                 # they are waiting for. Deleting a project also waits this long for an agent\n\
                 # still being created in it. The wait happens in the background, so nothing\n\
                 # freezes while it runs. A worktree kept this way can be removed later from\n\
                 # the worktree manager.",
            )),
            value_fn: |c| FieldValue::U16(c.removal_wait_seconds),
        },
        ConfigEntry::Blank,
        ConfigEntry::Field {
            key: "stop_programs_wait_seconds",
            comment: Some(CommentSource::Static(
                "# Seconds dux gives a program to exit after you ask it to stop them so a\n\
                 # folder can be deleted. When you delete an agent with its worktree (or\n\
                 # remove a worktree from the worktree manager) and a program its own tabs\n\
                 # did not start still has that folder as its current folder, dux names the\n\
                 # program and asks whether to stop it and delete the folder, or keep the\n\
                 # folder. Stopping sends SIGTERM, waits this many seconds, then force-stops\n\
                 # (SIGKILL) whatever is left. Set to 0 to force-stop at once; values above\n\
                 # 600 are clamped (the unit is SECONDS, not milliseconds).",
            )),
            value_fn: |c| FieldValue::U16(c.stop_programs_wait_seconds),
        },
        ConfigEntry::Blank,
        ConfigEntry::Section("defaults"),
        ConfigEntry::Field {
            key: "provider",
            comment: Some(CommentSource::Static(
                "# Global fallback provider for new sessions.\n\
                 # Project-specific provider overrides are managed inside dux, not in this file.",
            )),
            value_fn: |c| FieldValue::Str(c.defaults.provider.clone()),
        },
        ConfigEntry::Field {
            key: "start_directory",
            comment: Some(CommentSource::Static(
                "# Starting directory for the project browser.\n\
                 # The project browser can also initialize a plain folder as a new git repository.\n\
                 # When it does, dux seeds a commented starter .gitignore for common dependency and\n\
                 # build directories it finds (node_modules, target, ...). The candidate list is\n\
                 # built into dux and extended via pull request; it is deliberately not a setting.",
            )),
            value_fn: |c| FieldValue::OptStr(c.defaults.start_directory.clone()),
        },
        ConfigEntry::Field {
            key: "standalone_agents_directory",
            comment: Some(CommentSource::Static(
                "# The folder dux creates a new standalone agent's folder in. Starting a\n\
                 # standalone agent with only a name creates <this folder>/<name>, and deleting\n\
                 # that agent can delete the folder too. A folder you pick for a standalone agent\n\
                 # yourself is never created or deleted by dux. An absolute path, or one starting\n\
                 # with ~/; empty means the agents folder inside dux's own folder.",
            )),
            value_fn: |c| FieldValue::OptStr(c.defaults.standalone_agents_directory.clone()),
        },
        ConfigEntry::Blank,
        ConfigEntry::Field {
            key: "enable_randomized_pet_name_by_default",
            comment: Some(CommentSource::Static(
                "# When true, the new-agent name prompt starts with a random two-word pet name.\n\
                 # You can still clear it and type a custom name before creating the agent.\n\
                 # When false, the prompt starts empty and the pet-name checkbox is off.",
            )),
            value_fn: |c| FieldValue::Bool(c.defaults.enable_randomized_pet_name_by_default),
        },
        ConfigEntry::Field {
            key: "pull_before_creating_agent_by_default",
            comment: Some(CommentSource::Static(
                "# When true, dux fetches the leading branch from origin before creating a fresh\n\
                 # project agent worktree, and fast-forwards the project source checkout to it;\n\
                 # it never creates merge commits or rebases.\n\
                 # When the branch and origin's copy have each moved on, the checkout and the\n\
                 # branch are left as they are, the new agent starts from origin's latest commit,\n\
                 # and the status says so. When the create copies uncommitted changes and the\n\
                 # checkout has some, the agent starts from the local branch instead, behind\n\
                 # origin, so they can be copied; the new-agent prompt warns before you create.\n\
                 # Set to false to keep fresh agent creation from contacting the remote.",
            )),
            value_fn: |c| FieldValue::Bool(c.defaults.pull_before_creating_agent_by_default),
        },
        ConfigEntry::Field {
            key: "copy_uncommitted_changes_by_default",
            comment: Some(CommentSource::Static(
                "# When true, creating an agent copies the project checkout's uncommitted and\n\
                 # untracked changes into the new worktree, when the checkout and the new\n\
                 # worktree are on the same commit. Files matched by .gitignore never travel.\n\
                 # This sets whether the new-agent prompt's per-agent checkbox starts ticked,\n\
                 # and what an API create that does not say does. The command line copies only\n\
                 # when its own --copy-uncommitted flag is passed, whatever this says.\n\
                 # Forks always copy regardless of this setting. Default: false.",
            )),
            value_fn: |c| FieldValue::Bool(c.defaults.copy_uncommitted_changes_by_default),
        },
        ConfigEntry::Blank,
        ConfigEntry::Env,
        ConfigEntry::Blank,
        ConfigEntry::Projects,
        ConfigEntry::Blank,
        ConfigEntry::Providers,
        ConfigEntry::Terminal,
        ConfigEntry::StartupCommandTerminal,
        ConfigEntry::Section("agent_environment"),
        ConfigEntry::Comment(
            "# Which of dux's own environment variables an agent's CLI receives. The basics\n\
             # (PATH, HOME, USER, SHELL, TMPDIR, the locale, TERM, XDG_* and the terminal\n\
             # identity) always pass, and so does everything under [env] and a project's environment.\n\
             # Companion terminals and startup commands are your login shells and get everything.\n\
             # dux lists the names it held back, never their values: the show-held-back-variables\n\
             # palette command in the terminal UI, the web agent menu and `dux agents show`.",
        ),
        ConfigEntry::Field {
            key: "cli_variables",
            comment: Some(CommentSource::Clis(cli_variables_comment)),
            value_fn: |c| FieldValue::Bool(c.agent_environment.cli_variables),
        },
        ConfigEntry::Field {
            key: "connection",
            comment: Some(CommentSource::Static(
                "# SSH_AUTH_SOCK, SSH_AGENT_PID, the proxy variables (HTTP_PROXY, HTTPS_PROXY,\n\
                 # ALL_PROXY, NO_PROXY and their lower-case forms), SSL_CERT_FILE, SSL_CERT_DIR,\n\
                 # NODE_EXTRA_CA_CERTS, REQUESTS_CA_BUNDLE, CURL_CA_BUNDLE and GIT_SSL_CAINFO.",
            )),
            value_fn: |c| FieldValue::Bool(c.agent_environment.connection),
        },
        ConfigEntry::Field {
            key: "desktop",
            comment: Some(CommentSource::Static(
                "# DISPLAY, WAYLAND_DISPLAY, XAUTHORITY, DBUS_*, BROWSER and __CF*.",
            )),
            value_fn: |c| FieldValue::Bool(c.agent_environment.desktop),
        },
        ConfigEntry::Field {
            key: "passthrough",
            comment: Some(CommentSource::Static(
                "# Further variables to pass to every agent's CLI: names, or beginnings such as\n\
                 # \"AWS_*\". \"*\" passes everything. A file written before this table existed\n\
                 # keeps [\"*\"] until you shorten it; a new file starts empty.",
            )),
            value_fn: |c| FieldValue::StrList(c.agent_environment.passthrough.clone()),
        },
        ConfigEntry::Blank,
        ConfigEntry::Keys,
        ConfigEntry::Macros,
        ConfigEntry::Blank,
        ConfigEntry::Section("logging"),
        ConfigEntry::Field {
            key: "level",
            comment: Some(CommentSource::Static(
                "# Log level: \"error\", \"warn\", \"info\" or \"debug\", in lowercase. Anything\n\
                 # else logs at info, with a note in dux.log.\n\
                 # A config reload applies a new level right away; the path below\n\
                 # is read only at startup.",
            )),
            value_fn: |c| FieldValue::Str(c.logging.level.clone()),
        },
        ConfigEntry::Field {
            key: "path",
            comment: Some(CommentSource::Static(
                "# Relative paths are resolved from the dux config directory.\n\
                 # The log file is opened once, so changing this needs a restart.\n\
                 # A symlink here is followed once at startup: the log and its rotated\n\
                 # copies live beside the file it points at, and the link is left alone.\n\
                 # It may not point at a file dux keeps for itself (config.toml, the\n\
                 # sessions database, dux.lock, remotes.toml, the control socket): dux\n\
                 # refuses to start or reload with such a path.",
            )),
            value_fn: |c| FieldValue::Str(c.logging.path.clone()),
        },
        ConfigEntry::Field {
            key: "max_bytes",
            comment: Some(CommentSource::Static(
                "# Size in bytes the log may reach before dux rotates it itself. Default\n\
                 # 10485760 (10 MiB). Rotation is by SIZE only: there is no daily or weekly\n\
                 # schedule, and nothing rotates while dux is not writing. A line is always\n\
                 # written whole, so the file stops just short of this rather than crossing\n\
                 # it; a single line longer than the whole limit is still written and\n\
                 # briefly goes over. Set to 0 to never rotate.",
            )),
            value_fn: |c| FieldValue::U64(c.logging.max_bytes),
        },
        ConfigEntry::Field {
            key: "keep",
            comment: Some(CommentSource::Static(
                "# How many rotated copies to keep beside the live log. Default 5. On each\n\
                 # rotation the live log becomes dux.log.1, the previous dux.log.1 becomes\n\
                 # dux.log.2, and so on; anything past this count is deleted. Set to 0 to\n\
                 # rotate and throw the old log away. Values above 1000 are clamped.",
            )),
            value_fn: |c| FieldValue::U32(c.logging.keep),
        },
        ConfigEntry::Field {
            key: "compress",
            comment: Some(CommentSource::Static(
                "# Gzip rotated copies in the background, so they are named dux.log.1.gz,\n\
                 # dux.log.2.gz and so on. Default true. Set to false to keep them as plain\n\
                 # text you can read without decompressing.\n\
                 # A config reload applies all three of these at the next line written.",
            )),
            value_fn: |c| FieldValue::Bool(c.logging.compress),
        },
        ConfigEntry::Blank,
        ConfigEntry::Section("ui"),
        ConfigEntry::Field {
            key: "left_width_pct",
            comment: Some(CommentSource::Static(
                "# Initial pane sizing percentages. They can still be resized at runtime.",
            )),
            value_fn: |c| FieldValue::U16(c.ui.left_width_pct),
        },
        ConfigEntry::Field {
            key: "right_width_pct",
            comment: Some(CommentSource::Static(
                "# Percentage of the terminal width for the right (files/diff) pane (14-50).",
            )),
            value_fn: |c| FieldValue::U16(c.ui.right_width_pct),
        },
        ConfigEntry::Field {
            key: "terminal_dock_pct",
            comment: Some(CommentSource::Static(
                "# Percentage of the center pane's height an agent's terminal dock takes in the\n\
                 # terminal UI when the agent and its terminals share it (10-80). Drag the\n\
                 # divider between them to change it; dragging it to an edge shows the agent or\n\
                 # the terminal alone. The web UI remembers its own split in each browser.",
            )),
            value_fn: |c| FieldValue::U16(c.ui.terminal_dock_pct),
        },
        ConfigEntry::Field {
            key: "empty_project_separator_min_projects",
            comment: Some(CommentSource::Static(
                "# Separate projects with no agents below a \"Projects with no agents\" divider once\n\
                 # the total project count reaches this number. Set to 0 to disable.",
            )),
            value_fn: |c| FieldValue::U16(c.ui.empty_project_separator_min_projects),
        },
        ConfigEntry::Field {
            key: "staged_pane_height_pct",
            comment: Some(CommentSource::Static(
                "# Height percentage of the right pane used by the staged changes and commit sections.\n# The remaining space goes to the unstaged changes list.",
            )),
            value_fn: |c| FieldValue::U16(c.ui.staged_pane_height_pct),
        },
        ConfigEntry::Field {
            key: "commit_pane_height_pct",
            comment: Some(CommentSource::Static(
                "# Height percentage of the staged section used by the commit message input.\n# The remaining space goes to the staged changes list.",
            )),
            value_fn: |c| FieldValue::U16(c.ui.commit_pane_height_pct),
        },
        ConfigEntry::Field {
            key: "agent_scrollback_lines",
            comment: Some(CommentSource::Static(
                "# Maximum number of lines retained in the embedded agent terminal scrollback.",
            )),
            value_fn: |c| FieldValue::Usize(c.ui.agent_scrollback_lines),
        },
        ConfigEntry::Field {
            key: "agent_tabs_max",
            comment: Some(CommentSource::Static(
                "# Maximum number of tabs a single agent may have. All tabs are equal:\n\
                 # each one is a provider session inside the agent's single shared\n\
                 # worktree, and they all edit the same files. A launching tab resumes\n\
                 # its provider's previous conversation only when it is the sole live\n\
                 # tab running that provider; otherwise it starts fresh.\n\
                 # The \"+\" affordance stops adding tabs once an agent reaches this\n\
                 # limit. Clamped to a sane ceiling; 0 falls back to the default (20).\n\
                 # NOTE: this caps how many tabs may EXIST. In server mode a second,\n\
                 # smaller limit caps how many of them may stream at once over the web\n\
                 # UI: [server] max_websocket_tabs_per_agent (default 8). With the\n\
                 # defaults you can create 20 tabs but view at most 8 of one agent's\n\
                 # tabs simultaneously in a browser; raise that one too if you need more.",
            )),
            value_fn: |c| FieldValue::U16(c.ui.agent_tabs_max),
        },
        ConfigEntry::Field {
            key: "status_clear_seconds",
            comment: Some(CommentSource::Static(
                "# Seconds before a transient status message auto-clears.\n# In the TUI status line this is the base window, graded by severity: a\n# success/info confirmation clears after it and a warning after three times it,\n# while a busy/pending message stays until the operation finishes and an error\n# stays until the next message arrives. A few warnings about something still\n# waiting on you (a project path that is gone, a theme that will not load, a\n# restart the new settings need) also stay until replaced.\n# The TUI has one status line, so messages take turns on it rather than\n# overwriting each other: each confirmation gets this window to itself and the\n# next one waits, while a warning or an error jumps the queue and drops the\n# confirmations still waiting behind it, since they have been overtaken.\n# A message that clears itself shows the seconds it has left at the right end\n# of the line, and the palette's clear-status-line command takes the message on\n# screen down early.\n# In the web UI the browser owns how long a message stays on screen, and it\n# grades the same base window the same way: warnings stay up three times as long\n# and errors four times as long, so this one number moves all of them. A handful\n# of web messages wait for you instead, the ones holding something you would\n# otherwise lose (a file that was saved but never handed to the agent, say);\n# those are unaffected by this setting.\n# Set to 0 to disable auto-clear. In the TUI there is then no window to wait\n# out, so messages stop queueing and the line simply shows the most recent one\n# until the next arrives; in the web UI they stay until you dismiss them.",
            )),
            value_fn: |c| FieldValue::U16(c.ui.status_clear_seconds),
        },
        ConfigEntry::Field {
            key: "branch_sync_interval",
            comment: Some(CommentSource::Static(
                "# Seconds between background syncs of git branch names. The key name\n\
                 # omits the unit for backward compatibility, but the value IS in\n\
                 # seconds, like every other interval in this file.\n\
                 # Keeps dux in sync if a branch is renamed outside the app.\n\
                 # Set to 0 to disable.\n\
                 # A config reload retunes this live, including turning it back on\n\
                 # from 0; no restart needed.",
            )),
            value_fn: |c| FieldValue::U16(c.ui.branch_sync_interval),
        },
        ConfigEntry::Field {
            key: "show_diff_line_numbers",
            comment: Some(CommentSource::Static(
                "# Show old/new line numbers in the diff gutter.\n# Toggle at runtime from the command palette.",
            )),
            value_fn: |c| FieldValue::Bool(c.ui.show_diff_line_numbers),
        },
        ConfigEntry::Field {
            key: "diff_tab_width",
            comment: Some(CommentSource::Static(
                "# Number of spaces used to render tab characters in diffs.\n# Set to 0 to leave tabs as-is (they may render as zero-width).",
            )),
            value_fn: |c| FieldValue::U16(c.ui.diff_tab_width),
        },
        ConfigEntry::Field {
            key: "github_integration",
            comment: Some(CommentSource::Static(
                "# Enable GitHub PR tracking for agent sessions.\n# Requires the `gh` CLI installed and authenticated (`gh auth login`).\n# When enabled, a PR pill is shown in the agent pane for branches with\n# an open, merged, or closed pull request. Toggle at runtime from the TUI\n# command palette, or the web UI's Preferences dialog.",
            )),
            value_fn: |c| FieldValue::Bool(c.ui.github_integration),
        },
        ConfigEntry::Field {
            key: "github_probe_interval_secs",
            comment: Some(CommentSource::Static(
                "# Seconds between re-checks of the `gh` CLI while dux cannot use it.\n# dux asks `gh` once at startup. If that answer is anything other than\n# \"installed and logged in\" -- including a GitHub rate limit, an API error or\n# a network fault, none of which say whether you are logged in -- dux keeps\n# asking on this interval until `gh` works, then stops asking. Without it a\n# momentary failure hid every pull-request feature until dux restarted.\n# Set to 0 to disable the periodic re-check; you can always re-check on demand\n# from the TUI command palette or the web UI's app menu.\n# Any other value is clamped to between 30 seconds and 21600 seconds (6 hours),\n# and dux logs a warning once when it clamps one.",
            )),
            value_fn: |c| FieldValue::U16(c.ui.github_probe_interval_secs),
        },
        ConfigEntry::Field {
            key: "provider_probe_interval_secs",
            comment: Some(CommentSource::Static(
                "# Seconds between looks for each provider's command on this machine.\n# A provider whose command dux cannot find gets a warning that it is\n# not installed or not detected wherever you choose or launch it, and this is how\n# stale that warning can get after you install or remove the command. A change to a provider's\n# command in this file is looked at straight away, whatever this says.\n# Set to 0 to look only at startup, when a provider's command changes, and when\n# a provider starts after a look that could not run.",
            )),
            value_fn: |c| FieldValue::U16(c.ui.provider_probe_interval_secs),
        },
        ConfigEntry::Field {
            key: "pr_poll_interval_seconds",
            comment: Some(CommentSource::Static(
                "# Seconds between blind GitHub PR-status safety polls.\n# Some PR checks run on events (focusing an agent, creating one, or an\n# agent exiting); this poll is what notices a push, and changes made on\n# GitHub itself.\n# Each cycle is batched into as few GraphQL requests as possible (one per\n# host, up to ~100 PRs each) to stay cheap on your API quota.\n# Set to 0 to disable the blind poll (updates then come only from events).\n# That switches off the inactive poll below as well: it rides these same\n# cycles, so with no cycles there is nothing for it to ride.",
            )),
            value_fn: |c| FieldValue::U16(c.ui.pr_poll_interval_seconds),
        },
        ConfigEntry::Field {
            key: "pr_poll_inactive_interval_seconds",
            comment: Some(CommentSource::Static(
                "# Seconds between blind GitHub PR-status polls for INACTIVE agents: the\n# ones the agent list puts under \"Inactive\" (detached, or whose process\n# exited). Nobody is working in one, so its pull request is polled on this\n# much slower clock instead of the one above; the default is 12 hours.\n# An agent that becomes active again is checked right away, and the\n# deliberate triggers (opening an agent, creating one, an agent exit)\n# ignore which section an agent is in.\n# The slow sweep rides the cycles of the poll above rather than running a\n# timer of its own, so its real period rounds up to the next of those\n# cycles, and a value below pr_poll_interval_seconds behaves as that\n# interval. Setting pr_poll_interval_seconds to 0 stops this poll too.\n# Set to 0 to stop polling inactive agents entirely.\n# Any other value is clamped to between 30 seconds and 604800 seconds\n# (7 days), and dux logs a warning when it clamps one.",
            )),
            value_fn: |c| FieldValue::U32(c.ui.pr_poll_inactive_interval_seconds),
        },
        ConfigEntry::Field {
            key: "pr_history_branches_per_cycle",
            comment: Some(CommentSource::Static(
                "# How many of an agent's earlier branches each pull-request poll asks\n# GitHub about, beside the branch it is on now. dux tracks the pull\n# requests of every branch an agent's worktree has been on; the earlier\n# branches take turns, least recently asked first, so each one is asked\n# again within a bounded number of polls. The project's leading branch is\n# never one of them. Set to 0 to ask only about the current branch.\n# Any other value is clamped to at most 50, and dux logs a warning when it\n# clamps one.",
            )),
            value_fn: |c| FieldValue::U16(c.ui.pr_history_branches_per_cycle),
        },
        ConfigEntry::Field {
            key: "pr_settled_recheck_seconds",
            comment: Some(CommentSource::Static(
                "# Seconds before dux asks GitHub again about an earlier branch whose pull\n# requests are all merged, and about a closed pull request or an earlier\n# branch of an agent whose process exited. Such a pull request rarely moves, but a branch name\n# can be reused for a new pull request and a closed one can be reopened,\n# so neither is left alone for good. The default is 12 hours. The value is\n# clamped to between 30 seconds and 604800 seconds (7 days), and dux logs a\n# warning when it clamps one.",
            )),
            value_fn: |c| FieldValue::U32(c.ui.pr_settled_recheck_seconds),
        },
        ConfigEntry::Field {
            key: "copy_on_select",
            comment: Some(CommentSource::Static(
                "# Web UI only: auto-copy selected terminal text to the clipboard\n# (X11-style \"highlight to copy\"). When enabled, dragging a selection in\n# the browser terminal copies it, and so does lifting your finger after a\n# press-and-hold selection on a touch screen; Ctrl-Shift-c / Ctrl-Insert (or\n# Cmd-c on a Mac) copy regardless. Change it at runtime from the web UI's\n# Preferences dialog.",
            )),
            value_fn: |c| FieldValue::Bool(c.ui.copy_on_select),
        },
        ConfigEntry::Field {
            key: "drag_selects_text",
            comment: Some(CommentSource::Static(
                "# Web UI only: what a mouse drag does in the browser terminal while the\n# program in it uses the mouse (many agent CLIs and full-screen programs do).\n# When true, a plain drag selects text, and a click still reaches the program\n# when you let go of the button; the scroll wheel and the other buttons reach\n# it as before. Hold Shift (Option on a Mac) while you drag to send the drag to\n# the program instead. When false, a plain drag goes to the program and Shift\n# (Option on a Mac) with a drag selects text. Touch screens and the terminal UI\n# are unaffected. Change it at runtime from the web UI's Preferences dialog.",
            )),
            value_fn: |c| FieldValue::Bool(c.ui.drag_selects_text),
        },
        ConfigEntry::Field {
            key: "terminal_font_family",
            comment: Some(CommentSource::Static(
                "# Web UI only: name a font installed on the VIEWING device (the browser's\n# machine, not the server's) to use in the web terminal, e.g. \"Fira Code\" or\n# \"Cascadia Code\". It is placed AHEAD of dux's own bundled terminal font, so\n# the bundled font still fills in any glyph (box drawing, blocks, braille,\n# arrows, powerline) your chosen font lacks. Leave empty (the default) to use\n# only the bundled font. Only ASCII letters, digits, spaces and _ - , ' \" are\n# kept in the name, up to 200 characters; anything else is left out. The TUI is\n# unaffected: it always uses your host terminal's own font. Change it at\n# runtime from the web UI's Preferences dialog.",
            )),
            value_fn: |c| FieldValue::Str(c.ui.terminal_font_family.clone()),
        },
        ConfigEntry::Field {
            key: "terminal_font_size",
            comment: Some(CommentSource::Static(
                "# Web UI only: the web terminal's font size, in pixels. Valid range is\n# 8-32; a value outside it is reset to the default of 14 (with a warning in\n# dux.log) rather than clamped to the nearer bound. The TUI is unaffected: it\n# always uses your host terminal's own font size. Change it at runtime from\n# the web UI's Preferences dialog.",
            )),
            value_fn: |c| FieldValue::U16(c.ui.terminal_font_size),
        },
        ConfigEntry::Field {
            key: "compose_bar",
            comment: Some(CommentSource::Static(
                "# Web UI only: on a touch device, show a compose box below the terminal\n# keys. You type into it with your keyboard's autocorrect and swipe input,\n# then the Send button delivers the whole message and presses Enter for you\n# (Enter inside the box just adds a newline). While it is up, tapping the\n# terminal focuses the compose box so the soft keyboard always types into\n# it; otherwise a tap types straight into the terminal.\n#\n#   \"auto\"   show it when your browser reports touch as the primary way you\n#            point at the screen. The default.\n#   \"always\" show it whatever you are on.\n#   \"never\"  hide it and always type directly into the terminal.\n#\n# \"auto\" is a capability check, not a screen-width one, so rotating a tablet\n# no longer changes your typing surface mid-session. It cannot tell a tablet\n# with a keyboard case from one without (the browser reports them\n# identically), which is what \"always\" and \"never\" are for.\n# Change it at runtime from the web UI's Preferences dialog.",
            )),
            value_fn: |c| FieldValue::Str(c.ui.compose_bar.clone()),
        },
        ConfigEntry::Field {
            key: "mobile_accessory_bar",
            comment: Some(CommentSource::Static(
                "# Web UI only: on a phone, show the terminal-keys bar (Esc, Tab, Ctrl,\n# Alt, the arrows and paging keys) above the compose box. Set to false to\n# hide it and give those rows back to the terminal. Bring it back from the\n# keys button in a phone's action flap, from the Input group of the pane's\n# top ... menu on a computer, or from the web UI's Preferences dialog.",
            )),
            value_fn: |c| FieldValue::Bool(c.ui.mobile_accessory_bar),
        },
        ConfigEntry::Field {
            key: "upload_directory",
            comment: Some(CommentSource::Static(
                "# Web UI only: where a file you drop (or paste) onto an AGENT pane is\n\
                 # saved, relative to that agent's worktree. Handing a file to an agent\n\
                 # means \"look at this for me\", not \"add this to my project\", so it\n\
                 # goes somewhere out of the way and dies with the agent: the directory\n\
                 # lives in the agent's worktree, so deleting the agent deletes it too.\n\
                 # It is INSIDE the worktree rather than beside it because some agent\n\
                 # CLIs refuse to read files outside their workspace.\n\
                 # Dropping a file on a TERMINAL is unaffected: that still lands in the\n\
                 # directory the terminal is actually in, because that is where you are\n\
                 # working. Must be a relative path with no \"..\" in it that a\n\
                 # filesystem could actually hold; an absolute, traversing, empty,\n\
                 # over-long value, or one carrying a control character or a null byte,\n\
                 # falls back to \".dux/uploads\" with one warning in dux.log. That\n\
                 # correction happens in memory as the config loads, so the next time\n\
                 # dux saves this file the corrected value is what gets written.",
            )),
            value_fn: |c| FieldValue::Str(c.ui.upload_directory.clone()),
        },
        ConfigEntry::Field {
            key: "upload_write_gitignore",
            comment: Some(CommentSource::Static(
                "# Keep a .gitignore containing a single \"*\" in the upload directory\n\
                 # above. That ignores everything in the directory including the\n\
                 # .gitignore itself, so git reports nothing at all and your dropped\n\
                 # screenshots never show up as untracked files to discard by hand.\n\
                 # Set to false if you intend to commit what you drop (or paste).\n\
                 # Change it at runtime from the web UI's Preferences dialog, where it\n\
                 # reads \"Hide dropped and pasted files from git\".\n\
                 #\n\
                 # dux tries this on every upload, not only when it first creates the\n\
                 # directory. That costs one syscall and means the file comes back if\n\
                 # you delete it, or if the directory was created while this was off.\n\
                 # dux never edits a .gitignore that is already there: whatever you have\n\
                 # written wins, and turning this on later will not overwrite it.\n\
                 # dux also never touches .git/info/exclude, on purpose. In a linked\n\
                 # worktree that file resolves to the MAIN checkout's copy, so writing\n\
                 # it from an agent would edit your main repository and change what git\n\
                 # ignores in every other worktree at once.",
            )),
            value_fn: |c| FieldValue::Bool(c.ui.upload_write_gitignore),
        },
        ConfigEntry::Field {
            key: "upload_pasted_text_chars",
            comment: Some(CommentSource::Static(
                "# Web UI only: how long a piece of text you PASTE into an agent may be\n\
                 # before dux saves it to the upload directory above as a .txt file and\n\
                 # pastes that file's path instead of typing the text out.\n\
                 # Why: an agent has a limited context window, but it can read or scan a\n\
                 # document efficiently when it needs to. A wall of pasted text spends\n\
                 # that context whether the agent needed all of it or not; a path costs\n\
                 # almost nothing and the agent fetches what it wants. Paste a log, a\n\
                 # stack trace or a diff and you hand over a file; paste a paragraph of\n\
                 # instructions and it arrives as text, as it always did.\n\
                 # Counted in CHARACTERS, so a paste in Japanese or one full of emoji is\n\
                 # measured the same way an English one is.\n\
                 # The default of 4000 is about a long page of prose, and it comes from\n\
                 # measuring what the CLIs actually do with a long paste. Claude Code\n\
                 # folds one up in its composer at around 800 characters, but that is\n\
                 # only how it looks: the whole text still reaches the agent. Codex takes\n\
                 # a paste up to the size of a request, far past anything you would type.\n\
                 # So ordinary instructions, however wordy, keep arriving as text, while\n\
                 # a log or a diff runs past 4000 and becomes a file. Lower it if the\n\
                 # command you run handles long pastes worse than those two do.\n\
                 # Set to 0 to switch this off and always paste text as text. Press\n\
                 # Ctrl+Shift+v (Cmd+Shift+v on a Mac) to bypass it for one paste; that\n\
                 # is the same chord that forces text when the clipboard also holds an\n\
                 # image. Values between 1 and 199, or above 100000, are clamped with one\n\
                 # warning in dux.log.\n\
                 # This never applies to a TERMINAL: a long paste into a shell is a\n\
                 # command or a heredoc, and turning it into a file would destroy what\n\
                 # you meant. It DOES apply in the phone message box, where the path is\n\
                 # put into your draft instead: a paste that large is a document wherever\n\
                 # you paste it, and a path you can write around beats a message box full\n\
                 # of log.",
            )),
            value_fn: |c| FieldValue::Usize(c.ui.upload_pasted_text_chars),
        },
        ConfigEntry::Field {
            key: "attention_grace_seconds",
            comment: Some(CommentSource::Static(
                "# Seconds the attention indicators stay visible after dux regains your\n# attention, before the focused agent's needs-attention flag clears. Applies\n# when you return to the dux browser tab (web UI) and when your terminal\n# window regains focus (TUI). Gives you time to see which agent(s) wanted you\n# before the indicator vanishes. Set to 0 to clear the indicator immediately.\n# TUI note: requires a terminal that reports focus; under tmux, set\n# `focus-events on`. Without focus reports the grace never applies: the\n# focused agent's indicator clears right away.",
            )),
            value_fn: |c| FieldValue::Usize(u64_to_usize(c.ui.attention_grace_seconds)),
        },
        ConfigEntry::Field {
            key: "hint_toast_limit",
            comment: Some(CommentSource::Static(
                "# Web UI only: how many times in all each hint toast is shown, then never\n\
                 # again. A hint toast only teaches a gesture, such as holding a key while\n\
                 # you drag to select text when a program in the terminal uses the mouse,\n\
                 # or holding a key while you click a link to send the click to the program.\n\
                 # Each hint still shows at most once per page load, and the hint about\n\
                 # dragging the theater pill shows only once. dux keeps the count in its\n\
                 # database, so it holds across reloads, browsers and devices. Set to 0 to\n\
                 # never show hint toasts. The web UI's Preferences dialog can set this and\n\
                 # has a button that shows every hint again from the start.\n\
                 # Toasts that report a result or an error are not hints and always show.",
            )),
            value_fn: |c| FieldValue::U32(c.ui.hint_toast_limit),
        },
        ConfigEntry::Field {
            key: "auto_reopen_agents",
            comment: Some(CommentSource::Static(
                "# Reopen every agent tab that was still running when dux last exited or\n# crashed. A tab whose provider dux tracks reopens its own conversation; any\n# other provider reopens only in an agent's first tab, and only with\n# resume_args. A tab you stopped, or whose program exited cleanly, stays\n# stopped. Disabled by default. Toggle project-level and agent-level opt-outs\n# from the TUI command palette, or the web UI's project and agent menus.",
            )),
            value_fn: |c| FieldValue::Bool(c.ui.auto_reopen_agents),
        },
        ConfigEntry::Field {
            key: "show_changes_pane",
            comment: Some(CommentSource::Static(
                "# Show the Changes pane (the right-hand list of changed files).\n# Set to false to hide it by default; toggle it at runtime from the TUI\n# command palette, the web's Changes actions menu (hide), or the\n# show button in the web header (show).",
            )),
            value_fn: |c| FieldValue::Bool(c.ui.show_changes_pane),
        },
        ConfigEntry::Field {
            key: "always_show_tab_strip",
            comment: Some(CommentSource::Static(
                "# Always show the agent tab strip, even when a session has only one tab.\n# It covers the strip of an agent's terminal dock too, on both surfaces: the\n# two show together. Default false shows them only once the agent has two or\n# more tabs or two or more terminals. In the terminal UI it also covers the\n# strip of a project or standalone terminal, which otherwise shows only\n# once it has two or more tabs.\n# Toggle at runtime from the TUI command palette, or the web UI's\n# Preferences dialog.",
            )),
            value_fn: |c| FieldValue::Bool(c.ui.always_show_tab_strip),
        },
        ConfigEntry::Field {
            key: "tab_reaches_agent",
            comment: Some(CommentSource::Keys(|bindings| {
                format!(
                    "# Send Tab and Shift-Tab to the agent in the center pane instead of moving\n# between panes with them. Default false: Tab has cycled panes since dux's\n# first version. Turn it on for agents that use Tab to autocomplete and\n# Shift-Tab to cycle modes. In the terminal UI it also hands Tab to an agent's\n# docked terminal while you type into it. Panes still move either way, with the chords bound\n# under [keys] as focus_next and focus_prev ({} and {}).\n# Toggle at runtime from the TUI command palette, or the web UI's Preferences\n# dialog.",
                    focus_chord(bindings, keybindings::Action::FocusNext),
                    focus_chord(bindings, keybindings::Action::FocusPrev),
                )
            })),
            value_fn: |c| FieldValue::Bool(c.ui.tab_reaches_agent),
        },
        ConfigEntry::Field {
            key: "extended_keys",
            comment: Some(CommentSource::Static(
                "# Extended keys in the terminal UI: let dux tell apart keys a classic terminal\n# sends identically, such as Shift-Enter and Enter, Ctrl-i and Tab, or\n# Ctrl-Shift-l and Ctrl-l, so each can have its own binding.\n#   \"auto\"  ask your terminal and turn on the Kitty keyboard protocol when it\n#           says yes; inside tmux, turn on tmux's extended keys when tmux is\n#           set up for them (see below). The default.\n#   \"on\"    turn the Kitty keyboard protocol on without asking first; inside\n#           tmux, the same as \"auto\", plus a warning when tmux is not set up.\n#   \"off\"   read keys exactly as dux did before this setting existed: nothing\n#           is switched on in your terminal or in tmux.\n# Programs inside dux (agents and shells) always receive classic keys, the\n# bytes a classic terminal sends. With extended keys on, Shift-Enter reaches\n# them as a new line that does not submit (the same byte as Ctrl-j), as it does\n# in the web UI.\n# Inside tmux, dux needs tmux 3.2 or newer and this line in your tmux.conf:\n#   set -s extended-keys on\n# On tmux 3.5 and newer, whose default format dux cannot read, add this too:\n#   set -s extended-keys-format csi-u\n# Takes effect the next time the terminal UI starts. The force-redraw palette\n# command checks tmux's settings again. The input-debugging palette command\n# shows what your terminal sends for each key. The web UI's keys are\n# unaffected.",
            )),
            value_fn: |c| FieldValue::Str(c.ui.extended_keys.clone()),
        },
        ConfigEntry::Field {
            key: "attention_indicator",
            comment: Some(CommentSource::Static(
                "# Show an indicator when an agent needs you: it asks a question, or it finishes a\n# turn while you are not at its tab. A turn that failed shows one too. The TUI\n# blinks a marker in the sidebar and on the tab; the web UI shows a dot, a\n# browser-tab count, and a favicon dot. Set to false to turn them off everywhere.",
            )),
            value_fn: |c| FieldValue::Bool(c.ui.attention_indicator),
        },
        ConfigEntry::Field {
            key: "attention_on_bell",
            comment: Some(CommentSource::Static(
                "# For an agent whose CLI reports no status, also treat a plain terminal bell as a\n# request for attention. A bell can occasionally ring for mundane reasons, so\n# turn this off if you find it noisy. Has no effect when attention_indicator is\n# false.",
            )),
            value_fn: |c| FieldValue::Bool(c.ui.attention_on_bell),
        },
        ConfigEntry::Field {
            key: "disable_automated_welcome_screen",
            comment: Some(CommentSource::Static(
                "# Stop dux from showing the welcome screen by itself.\n# On the very first launch of a fresh install, dux shows a short welcome:\n# what a project is, what an agent is, and the three steps to get going.\n# It appears exactly once, and it needs no network.\n# Set to true to never have it appear on its own. Opening it deliberately\n# still works, because that is you asking rather than dux deciding.",
            )),
            value_fn: |c| FieldValue::Bool(c.ui.disable_automated_welcome_screen),
        },
        ConfigEntry::Field {
            key: "disable_release_notes",
            comment: Some(CommentSource::Static(
                "# Stop dux from showing (and fetching) the what's-new screen by itself.\n# When the running version differs from the last one you saw, dux fetches\n# the newest release notes from GitHub in the background and shows a short\n# summary once. Only the newest release is ever shown, however many you\n# skipped. If the fetch fails, nothing is shown and nothing is recorded, so\n# the notes get another chance on your next launch.\n# Set to true and dux makes no network request at startup and shows no\n# what's-new screen on its own. Opening the release notes yourself still works\n# and still fetches them: this setting controls the automatic screen, not what\n# the screen is allowed to show you.",
            )),
            value_fn: |c| FieldValue::Bool(c.ui.disable_release_notes),
        },
        ConfigEntry::Field {
            key: "pr_banner_position",
            comment: Some(CommentSource::Static(
                "# Position of the PR banner in the agent pane: \"top\" or \"bottom\". Default\n# \"top\". Anything else shows it at the top, with a note in dux.log.\n# Toggle at runtime from the TUI command palette, or the web UI's\n# Preferences dialog.",
            )),
            value_fn: |c| FieldValue::Str(c.ui.pr_banner_position.clone()),
        },
        ConfigEntry::Field {
            key: "hide_finished_pull_requests",
            comment: Some(CommentSource::Static(
                "# Hide an agent's merged and closed pull requests while it has an open or\n# draft one showing. They stay listed under Hidden in the pull requests\n# dialog, marked as hidden because they are finished. An agent whose pull\n# requests are all finished shows them all, and one you attached by hand is\n# never hidden this way. Default false.\n# Toggle at runtime from the TUI command palette, the menu of the web UI's\n# pull request bar, or its Preferences dialog.",
            )),
            value_fn: |c| FieldValue::Bool(c.ui.hide_finished_pull_requests),
        },
        ConfigEntry::Field {
            key: "agent_sort",
            comment: Some(CommentSource::Static(
                "# Agent-list sort mode, persisted across restarts and shared by the TUI\n# and the web. One of:\n#   \"active\"    (default) working / needs-attention agents float to the top\n#   \"updated\"   most recently updated first\n#   \"created\"   most recently created first\n#   \"name\"      by name, A to Z\n#   \"name_desc\" by name, Z to A\n#   \"manual\"    the hand-placed order (the stored global order)\n# The TUI cycles the five non-manual modes via the \"sort-agents\" palette\n# command and hand-places rows with the \"move-agent-*\" and\n# \"move-terminal-*\" commands; the web sets the mode from its sidebar sort\n# control and hand-places rows by dragging. Either surface's hand-placing\n# switches the mode to \"manual\" automatically. Each surface offers its own\n# subset but displays whatever value the other set. Anything else sorts as\n# \"active\", with a note in dux.log.",
            )),
            value_fn: |c| FieldValue::Str(c.ui.agent_sort.clone()),
        },
        ConfigEntry::Field {
            key: "theme",
            comment: Some(CommentSource::Keys(|bindings| {
                format!(
                    "# Visual theme for the dux interface.\n# Built-in options include \"dux_dark\" (the default), plus any theme\n# bundled with the opaline engine, for example: \"catppuccin_mocha\",\n# \"catppuccin_frappe\", \"nord\", \"dracula\", \"gruvbox_dark\",\n# \"tokyo_night\", \"solarized_dark\", \"one_dark\", \"rose_pine\", and others.\n# To use a custom theme, drop a TOML file into <config_dir>/themes/<name>.toml\n# (with the same token format as opaline themes) and reference it here\n# by file stem. Unknown names fall back to dux_dark with a warning.\n# Use the `change-theme` command in the palette ({}) for an interactive picker.",
                    bindings.label_for(keybindings::Action::OpenPalette)
                )
            })),
            value_fn: |c| FieldValue::Str(c.ui.theme.clone()),
        },
        ConfigEntry::Field {
            key: "nerd_font_icons",
            comment: Some(CommentSource::Static(
                "# Draw the terminal UI's icons from a Nerd Font instead of the plain\n# Unicode set: the project mark, the standalone star, the pull-request\n# mark, warnings, disclosure chevrons and the header chips. It also draws\n# the first tab's pin, a bell on an agent that needs you and a cross on one\n# that failed, an icon for each kind of status line message, Nerd\n# checkboxes and radio choices in dialogs, and the markers on the server\n# screen's log lines (what `dux server` prints to a terminal or a log file\n# stays plain).\n# With it on, the filled labels get rounded ends: the highlighted names in\n# messages, key hints (drawn as keycaps), the pull-request banner, the\n# badge counting the lines below a scrolled terminal, the welcome screen's\n# buttons and step numbers, and the idle screen's tip label. Default false.\n# It needs a Nerd Font (a patched font, see nerdfonts.com) set as your\n# terminal's font; without one the icons and the rounded ends render as\n# empty boxes. The web UI draws its own icons and is unaffected. Toggle it\n# at runtime from the TUI command palette (`toggle-nerd-font-icons`), or\n# the web UI's Preferences dialog.",
            )),
            value_fn: |c| FieldValue::Bool(c.ui.nerd_font_icons),
        },
        ConfigEntry::Blank,
        ConfigEntry::Section("capabilities"),
        ConfigEntry::Comment(
            "# Terminal capability controls: the identity dux presents to an agent,\n\
             # and which escape sequences the agent emits are forwarded onward.\n\
             # Agents pick their notification channel from the terminal they detect,\n\
             # so presenting a real identity is what makes desktop notifications work.",
        ),
        ConfigEntry::Field {
            key: "terminal_identity",
            comment: Some(CommentSource::Static(
                "# What terminal dux pretends to be when it launches an agent:\n\
                 #   \"auto\"    mirror your real terminal in the TUI (seeing through tmux),\n\
                 #             and present ghostty on the headless web server. The default.\n\
                 #   \"mirror\"  always mirror the real host terminal, seeing through tmux.\n\
                 #   \"ghostty\" / \"iterm2\"  force that identity (works well with the web UI).\n\
                 #   \"kitty\"   force kitty; this also sets TERM=xterm-kitty, which needs the\n\
                 #             kitty terminfo entry present or some programs may misrender.\n\
                 #   \"none\"    change nothing; the agent sees the identity dux itself was started with.\n\
                 # Under tmux, \"auto\"/\"mirror\" strip TMUX so agents emit unwrapped\n\
                 # sequences that dux re-wraps itself. For forwarded notifications to reach\n\
                 # your terminal, tmux needs `set -g allow-passthrough on`.",
            )),
            value_fn: |c| FieldValue::Str(c.capabilities.terminal_identity.clone()),
        },
        ConfigEntry::Field {
            key: "passthrough",
            comment: Some(CommentSource::Static(
                "# The master switch for forwarding an agent's notification, progress, and\n\
                 # clipboard escape sequences OUT of dux. In the TUI it covers the whole\n\
                 # host-terminal forward: set it false and your terminal receives nothing\n\
                 # the agent emits. In the web UI the only thing forwarded outward is the\n\
                 # OSC 52 clipboard write, so false seals that. It does NOT switch off\n\
                 # browser desktop notifications; web_notifications below is the only\n\
                 # setting for those.",
            )),
            value_fn: |c| FieldValue::Bool(c.capabilities.passthrough),
        },
        ConfigEntry::Field {
            key: "clipboard_passthrough",
            comment: Some(CommentSource::Static(
                "# Whose OSC 52 clipboard writes reach the clipboard, on BOTH surfaces:\n\
                 #   \"focused\"  only the agent tab you are currently viewing (the default),\n\
                 #   \"always\"   any agent, even one running in the background,\n\
                 #   \"off\"      never.\n\
                 # Clipboard READ requests are never forwarded (a reply would be typed\n\
                 # back into dux). Requires passthrough = true on both surfaces. In the\n\
                 # browser the write additionally only happens while the tab has focus.",
            )),
            value_fn: |c| FieldValue::Str(c.capabilities.clipboard_passthrough.clone()),
        },
        ConfigEntry::Field {
            key: "hyperlinks",
            comment: Some(CommentSource::Static(
                "# Render OSC 8 hyperlinks as clickable, on both surfaces: in the TUI\n\
                 # (when your host terminal supports them) and in the web terminal\n\
                 # (http/https only). Clicking a link opens it in the browser of the\n\
                 # machine running dux; hold Ctrl to send that click to an agent that\n\
                 # is tracking the mouse instead. Set false to render links as plain,\n\
                 # inert text, which also means there is no link left to click.",
            )),
            value_fn: |c| FieldValue::Bool(c.capabilities.hyperlinks),
        },
        ConfigEntry::Field {
            key: "web_notifications",
            comment: Some(CommentSource::Static(
                "# WEB ONLY: bridge an agent's notification sequences to a browser desktop\n\
                 # notification. Fires only when the tab is in the background and only after\n\
                 # you grant permission from the web UI (dux never auto-prompts). This is\n\
                 # the only setting for browser notifications: passthrough above does not\n\
                 # gate them, so sealing the clipboard leaves these working. No effect on\n\
                 # the TUI, whose host-terminal notifications are governed by passthrough.",
            )),
            value_fn: |c| FieldValue::Bool(c.capabilities.web_notifications),
        },
        ConfigEntry::Blank,
        ConfigEntry::Section("editor"),
        ConfigEntry::Field {
            key: "default",
            comment: Some(CommentSource::Static(
                "# Preferred editor for \"open in editor\": the TUI's open-worktree action\n# and the web code editor's \"Open editor\" menu (the web menu lets you pick per\n# open and is only enabled for local-access URLs; this is its fallback). Supported\n# values are matched against popular editor CLIs on PATH (for example: cursor,\n# vscode/code, zed, vscodium, sublime).",
            )),
            value_fn: |c| FieldValue::Str(c.editor.default.clone()),
        },
        ConfigEntry::Blank,
        ConfigEntry::Section("cli"),
        ConfigEntry::Field {
            key: "wait_timeout_seconds",
            comment: Some(CommentSource::Static(
                "# How long a change made with the dux command line (dux agents rm, dux\n\
                 # projects add and the rest) waits for its outcome, in seconds, before it\n\
                 # stops waiting and says the outcome is unknown. The change keeps running\n\
                 # either way; \"dux operations show <id>\" looks it up later. --wait-timeout\n\
                 # overrides this for one command and --no-wait skips the wait. dux config\n\
                 # set waits this long too, for the running dux to say whether its reload\n\
                 # worked. Read by the command line on this machine only. At most 86400\n\
                 # (one day); a longer value waits a day. Default 600 (10 minutes).",
            )),
            value_fn: |c| FieldValue::U64(c.cli.wait_timeout_seconds),
        },
        ConfigEntry::Blank,
        ConfigEntry::Section("git"),
        ConfigEntry::Comment(
            "# A password program you set in GIT_ASKPASS, SSH_ASKPASS or core.askPass may\n\
             # ask you during git work you start: a clone, a push, a pull, and the pull\n\
             # and pull request fetches behind a new agent. dux does not run it for git\n\
             # work it does by itself: the fetch behind the base branch list, and the\n\
             # lookup of a cloned repository's default branch when the clone did not\n\
             # record one. Those sign in through an ssh agent holding your key or a\n\
             # credential helper that stores your credential. Something else can still\n\
             # ask then: an ssh agent that confirms each use, gpg-agent's pinentry, a\n\
             # keyring that needs unlocking, an interactive credential helper, or an ssh\n\
             # command of your own.",
        ),
        ConfigEntry::Field {
            key: "clone_stall_seconds",
            comment: Some(CommentSource::Static(
                "# How long \"Clone a repository\" lets git go without printing any progress,\n\
                 # in seconds, before dux stops the clone and says so. There is no limit on\n\
                 # how long a whole clone takes, because a big repository is slow rather than\n\
                 # stuck; a clone that stops printing progress is the stuck one. Raise this\n\
                 # for a remote that is slow to start sending. Values below 1 count as 1.\n\
                 # Default 300 (5 minutes).",
            )),
            value_fn: |c| FieldValue::U64(c.git.clone_stall_seconds),
        },
        ConfigEntry::Field {
            key: "network_timeout_seconds",
            comment: Some(CommentSource::Static(
                "# How long a push, a pull's fetch, a pull request fetch or an ls-remote that\n\
                 # dux runs for you may take, in seconds, before dux stops the whole command\n\
                 # and says so. None of them can ask anything on a terminal, so this catches a\n\
                 # remote or a credential helper that stopped answering. Raise it for a long\n\
                 # pre-push hook or a large Git LFS upload; 0 means no limit at all. Takes\n\
                 # effect for the next command. Default 600 (10 minutes).",
            )),
            value_fn: |c| FieldValue::U64(c.git.network_timeout_seconds),
        },
        ConfigEntry::Blank,
        ConfigEntry::Section("server"),
        ConfigEntry::Comment(
            "# The dux web UI: one workspace for one owner, with one optional password\n\
             # (see [server.auth] below, which also decides who is asked for it). It\n\
             # binds host:port (loopback by default) and, unless you turn it off, also\n\
             # this machine's Tailscale address so your other tailnet devices can reach\n\
             # it (traffic is WireGuard-encrypted in transit). The in-app \"start web\n\
             # server\" flip always serves on loopback (plus Tailscale) regardless of\n\
             # host. With no password set, anyone who can reach an address dux listens\n\
             # on drives your agents and terminals, and dux warns about it loudly.\n\
             #\n\
             # Three settings below decide where dux listens and who it answers.\n\
             # They do NOT override each other; they stack, and they are checked in\n\
             # this order:\n\
             #   1. host + port:      the address dux binds (127.0.0.1 brings [::1]\n\
             #                        along). `dux server --bind IP:port`\n\
             #                        overrides both for that run.\n\
             #   2. tailscale:        binds an ADDITIONAL address (this machine's\n\
             #                        Tailscale IP, same port). Never replaces host;\n\
             #                        best-effort, so a failure only warns. On \"auto\"\n\
             #                        dux keeps watching, so this leg comes and goes\n\
             #                        with the interface while dux keeps serving.\n\
             #   3. allowed_hosts:    not an address at all. Once a request arrives\n\
             #                        at one of the addresses above, this is the\n\
             #                        guard on its Host header.\n\
             # So: binding is (1) plus optionally (2); (3) only ever rejects.",
        ),
        ConfigEntry::Field {
            key: "host",
            comment: Some(CommentSource::Static(
                "# Bind host for `dux server`. Must be an IP literal, not a hostname:\n\
                 #   \"127.0.0.1\": loopback only (the safe default; only this machine).\n\
                 #                dux also binds [::1] on the same port, because\n\
                 #                `localhost` can mean either; a machine without\n\
                 #                IPv6 just uses 127.0.0.1.\n\
                 #   \"0.0.0.0\":   every interface (reachable from the network).\n\
                 # Serving from inside the TUI ignores this and always binds loopback\n\
                 # (+ Tailscale), both the flip and `serve_while_tui`.\n\
                 # Override per run with `dux server --bind IP:port`.",
            )),
            value_fn: |c| FieldValue::Str(c.server.host.clone()),
        },
        ConfigEntry::Field {
            key: "port",
            comment: Some(CommentSource::Static(
                "# Bind port. dux binds host:port (and the Tailscale address:port when\n\
                 # tailscale is not \"no\"). The default is 3890, which is how you\n\
                 # spell \"dux\" on a phone keypad.",
            )),
            value_fn: |c| FieldValue::U16(c.server.port),
        },
        ConfigEntry::Field {
            key: "tailscale",
            comment: Some(CommentSource::Static(
                "# Whether dux also listens on this machine's Tailscale address, so your\n\
                 # other tailnet devices can open the web UI. Detection is the `tailscale\n\
                 # ip` CLI. This NEVER affects the host above: the Tailscale leg is an\n\
                 # extra listener, and it is always best-effort.\n\
                 #   \"auto\" (default): bind it whenever it exists, and keep looking. If\n\
                 #                    Tailscale is up at startup, dux binds it. If it is\n\
                 #                    not, dux says so and serves the configured host,\n\
                 #                    then binds the Tailscale address by itself the\n\
                 #                    moment it appears. When the interface goes away\n\
                 #                    (you suspend, you log out of Tailscale, the daemon\n\
                 #                    stops), dux drops that ONE listener and keeps\n\
                 #                    serving; browsers connected over the tailnet\n\
                 #                    reconnect on their own when it comes back.\n\
                 #   \"yes\":           look once, bind what is found, and never look\n\
                 #                    again. If it is not there, dux warns and serves the\n\
                 #                    configured host only until the mode changes.\n\
                 #   \"no\":            never bind it and never run the detection.\n\
                 # If the CLI is missing, the daemon is down, or something else already\n\
                 # holds that port, dux WARNS and keeps listening. A Tailscale problem\n\
                 # never stops dux from starting.\n\
                 # Unless this is \"no\", dux also looks for a Tailscale Funnel or TCP\n\
                 # forward that could relay the internet onto its port, because such a\n\
                 # relay arrives over loopback and would look like this machine. While\n\
                 # one stands, or while dux cannot tell (the CLI fails, or is missing\n\
                 # while a tailscaled runs, or the first look has not finished), dux\n\
                 # counts loopback as the network: with a password set, everyone,\n\
                 # this machine included, signs in; with none, dux serves and warns\n\
                 # loudly. Funnel visitors get the login page. On \"no\" dux cannot\n\
                 # check at all, so it counts loopback as the network the whole time:\n\
                 # with a password set, someone on this machine signs in too, whatever\n\
                 # [server.auth] require says. `dux server --no-tailscale` forces \"no\"\n\
                 # for a single run, and refuses a live change back.\n\
                 # You do not need to edit this file to change your mind: the palette\n\
                 # command set-tailscale-mode and the web Preferences dialog change this\n\
                 # while dux runs, apply it to the listener that is serving, and save the\n\
                 # choice back here.\n\
                 # NOTE: a shared tailnet means OTHER people's devices can reach dux.\n\
                 # Under the default [server.auth] require = \"network\" they need no\n\
                 # password; set it to \"tailnet\" to ask them for it.",
            )),
            value_fn: |c| FieldValue::Str(c.server.tailscale.clone()),
        },
        ConfigEntry::Field {
            key: "allowed_hosts",
            comment: Some(CommentSource::Static(
                "# Extra Host header values to accept on NON-same-origin requests. dux\n\
                 # always serves on host:port and accepts same-origin requests; list any\n\
                 # additional hostnames a reverse proxy forwards under so the host\n\
                 # guard does not reject them. Hostnames only, no scheme or port.\n\
                 # Examples:\n\
                 #   allowed_hosts = [\"dux.example.com\"]\n\
                 #   allowed_hosts = [\"dux.example.com\", \"dux.lan\"]\n\
                 # THIS machine's own Tailscale MagicDNS name (box.your-tailnet.ts.net)\n\
                 # needs no entry: while tailscale is not \"no\", dux reads it from the\n\
                 # tailscale CLI, accepts it on any port (so `tailscale serve` works),\n\
                 # and follows it if the tailnet is renamed. Every other ts.net name is\n\
                 # still refused unless you list it here.\n\
                 # Leave empty for a plain loopback or proxy-fronted deployment.\n\
                 # A config reload applies this to a running server right away.",
            )),
            value_fn: |c| FieldValue::StrList(c.server.allowed_hosts.clone()),
        },
        ConfigEntry::Field {
            key: "color",
            comment: Some(CommentSource::Static(
                "# Colored, vite-style console output for `dux server`. One of:\n\
                 #   \"auto\":   color only when stdout is a real terminal, NO_COLOR is\n\
                 #             unset/empty, and TERM is not \"dumb\" (piped output stays\n\
                 #             plain ASCII, so logs and `| tee` capture cleanly).\n\
                 #   \"always\": force color even when piped.\n\
                 #   \"never\":  plain text always.\n\
                 # An unrecognized value falls back to \"auto\" with a warning. The in-app\n\
                 # \"start web server\" flip keeps its themed status screen. This only\n\
                 # affects the `dux server` CLI.\n\
                 # The console is built once, so changing this applies the next time\n\
                 # you start `dux server`.",
            )),
            value_fn: |c| FieldValue::Str(c.server.color.clone()),
        },
        ConfigEntry::Field {
            key: "access_log",
            comment: Some(CommentSource::Static(
                "# Log a per-request access line (method, path, status, latency) to the\n\
                 # server's log: the terminal `dux server` prints to, the log viewer of\n\
                 # the in-app \"start web server\" flip, and server.log, which every way\n\
                 # of serving writes. The /healthz probe is always skipped so a health\n\
                 # checker does not flood the log. It is never written to dux.log.\n\
                 # server.log is readable only by you, and it records the addresses\n\
                 # that connected: set false to keep them off disk and off the screen.\n\
                 # A config reload applies this to a running server right away.",
            )),
            value_fn: |c| FieldValue::Bool(c.server.access_log),
        },
        ConfigEntry::Field {
            key: "log_viewer_lines",
            comment: Some(CommentSource::Static(
                "# How many lines the in-app log viewers keep for scrolling back: the\n\
                 # \"start web server\" flip's, and the view-server-log palette command's,\n\
                 # which opens with the last this-many lines of server.log and then\n\
                 # follows it while the server runs in the background. The viewers show\n\
                 # the same lines `dux server` prints to its terminal; older lines are\n\
                 # dropped once one holds this many.\n\
                 # `dux server` itself has no such cap: its scrollback is your terminal's.\n\
                 # 0 is read as 1 and values above 20000 as 20000. A negative value is\n\
                 # not valid here: dux resets it to the default (2000) and says so in\n\
                 # dux.log.\n\
                 # Applies the next time the flip starts.",
            )),
            value_fn: |c| FieldValue::Usize(c.server.log_viewer_lines),
        },
        ConfigEntry::Field {
            key: "log_path",
            comment: Some(CommentSource::Static(
                "# Where the server's own log is written: the same lines `dux server`\n\
                 # prints (the startup banner, who connected, the access log, the\n\
                 # shutdown), kept by `dux server`, by the in-app \"start web server\"\n\
                 # flip and by the background server alike, so the log of a server that\n\
                 # ran with no terminal in front of it can still be read. dux.log keeps\n\
                 # the debugging trail and is not affected. Relative paths are resolved\n\
                 # from the dux config directory. The file is readable only by you.\n\
                 # It may not be dux.log or a file dux keeps for itself (config.toml, the\n\
                 # sessions database, dux.lock, remotes.toml, the control socket): dux\n\
                 # refuses to start or reload with such a path. Read when a server starts.",
            )),
            value_fn: |c| FieldValue::Str(c.server.log_path.clone()),
        },
        ConfigEntry::Field {
            key: "log_max_bytes",
            comment: Some(CommentSource::Static(
                "# Size in bytes the server log may reach before dux rotates it. Default\n\
                 # 10485760 (10 MiB). Rotation is by size only, and a line is always\n\
                 # written whole, exactly as for [logging] max_bytes. Set to 0 to never\n\
                 # rotate. Read when a server starts.",
            )),
            value_fn: |c| FieldValue::U64(c.server.log_max_bytes),
        },
        ConfigEntry::Field {
            key: "log_keep",
            comment: Some(CommentSource::Static(
                "# How many rotated copies of the server log to keep beside the live\n\
                 # one. Default 5. On each rotation server.log becomes server.log.1, the\n\
                 # previous server.log.1 becomes server.log.2, and so on; anything past\n\
                 # this count is deleted, which is how the log stays from growing without\n\
                 # end. Set to 0 to rotate and throw the old log away. Values above 1000\n\
                 # are clamped. Read when a server starts.",
            )),
            value_fn: |c| FieldValue::U32(c.server.log_keep),
        },
        ConfigEntry::Field {
            key: "log_compress",
            comment: Some(CommentSource::Static(
                "# Gzip rotated copies of the server log in the background, so they are\n\
                 # named server.log.1.gz, server.log.2.gz and so on. Default true. Set to\n\
                 # false to keep them as plain text. Read when a server starts.",
            )),
            value_fn: |c| FieldValue::Bool(c.server.log_compress),
        },
        ConfigEntry::Field {
            key: "qr_codes",
            comment: Some(CommentSource::Static(
                "# Show QR codes for this machine's tailnet addresses, so a phone can\n\
                 # open dux by pointing its camera at the screen: one for the Tailscale\n\
                 # IP and one for the MagicDNS name (the https URL when `tailscale\n\
                 # serve` points at dux), side by side when the window is wide enough\n\
                 # and stacked when it is not, each with its URL under it.\n\
                 # They appear in `dux server` (only when its output is a terminal, so\n\
                 # piped logs stay clean) and in the start-web-server flip, when the\n\
                 # server starts and again whenever those addresses appear or change.\n\
                 # The background server (serve_while_tui) never shows them, because\n\
                 # the TUI stays on screen. Set false to hide them.\n\
                 # Read when a server starts, so a change applies the next time one does.",
            )),
            value_fn: |c| FieldValue::Bool(c.server.qr_codes),
        },
        ConfigEntry::Field {
            key: "serve_while_tui",
            comment: Some(CommentSource::Static(
                "# Serve the web UI in the background while the terminal UI keeps running,\n\
                 # so you can drive the same agents from a browser or a phone without\n\
                 # leaving the TUI. This is separate from the \"start web server\" flip,\n\
                 # which swaps the TUI out for the server and is unaffected by this key.\n\
                 #   false (default): no listener while you use the TUI.\n\
                 #   true:            dux starts serving as soon as the TUI does, on\n\
                 #                    loopback plus the Tailscale address (per tailscale\n\
                 #                    above), exactly like the flip binds.\n\
                 # TRUST: with this on, a listener exists for as long as dux runs, and\n\
                 # everyone it lets in drives your agents and worktrees: with no\n\
                 # password set, that is anyone who can reach it ([server.auth] decides\n\
                 # who is asked for one). That is the same trust model as the rest of\n\
                 # this section; what changes is that it now applies whenever the TUI is\n\
                 # open.\n\
                 # ONE DRIVER AT A TIME: the TUI and every browser take part in the same\n\
                 # input-ownership model, so a terminal is driven by whichever device\n\
                 # claimed it. On every other device, in the terminal and the browser\n\
                 # alike, a card covers the whole terminal, so it shows none of the\n\
                 # output and takes no typing; the card names the device that has it\n\
                 # and offers a Take over button that moves it to this device.\n\
                 # With this on, the terminal UI's status line calls out the listener\n\
                 # that came up at startup in the warning color, and holds it longer\n\
                 # than an ordinary note, so you are told rather than left to notice.\n\
                 # You do not need to edit this file to change your mind: the palette\n\
                 # commands start-background-server and stop-background-server turn it\n\
                 # on and off while dux runs, and they save the choice back here.",
            )),
            value_fn: |c| FieldValue::Bool(c.server.serve_while_tui),
        },
        ConfigEntry::Field {
            key: "control_socket",
            comment: Some(CommentSource::Static(
                "# Where dux answers command-line clients on this machine: a socket\n\
                 # file that only your user can open, served by every running dux (the\n\
                 # terminal UI, the flip, background serving and `dux server` alike).\n\
                 # It carries no password; your user account is the credential. A\n\
                 # relative path is read from this config folder, an absolute one is\n\
                 # used as written, but its folder must be yours alone (owned by you,\n\
                 # and nobody else can write to it), as this config folder is. A\n\
                 # leftover socket from a dux that crashed is replaced when dux starts. A path longer than the system allows (103\n\
                 # bytes on macOS, 107 on Linux) starts dux without the socket, and dux\n\
                 # says why on its status line and in dux.log; pick a shorter path here.\n\
                 # Read once when dux starts, so a change applies the next time it does.",
            )),
            value_fn: |c| FieldValue::Str(c.server.control_socket.clone()),
        },
        ConfigEntry::Field {
            key: "max_websocket_events_connections",
            comment: Some(CommentSource::Static(
                "# Maximum number of concurrent EVENTS WebSocket (/ws) connections to\n\
                 # `dux server`. This is the status/changed-files event stream every open\n\
                 # browser tab holds. Once this many are live, further connections are\n\
                 # refused with HTTP 503 until a slot frees: a safety bound against\n\
                 # connection exhaustion (a runaway reconnect loop, a tab left\n\
                 # multiplying). The normal single-operator deployment uses a handful;\n\
                 # raise it if you genuinely run many tabs/devices. A value of 0\n\
                 # PERMANENTLY blocks this connection class until the server restarts.\n\
                 # Changing this needs a server restart to take effect (a reload of the\n\
                 # running server cannot resize the cap).",
            )),
            value_fn: |c| {
                FieldValue::Usize(u32_to_usize(c.server.max_websocket_events_connections))
            },
        },
        ConfigEntry::Field {
            key: "max_websocket_agent_connections",
            comment: Some(CommentSource::Static(
                "# Maximum number of concurrent AGENT-PTY WebSocket connections to\n\
                 # `dux server`. This is the embedded-terminal stream for an agent\n\
                 # session. Once this many are live, further connections are refused with\n\
                 # HTTP 503 until a slot frees. A value of 0 PERMANENTLY blocks this\n\
                 # connection class until the server restarts. Changing this needs a\n\
                 # server restart to take effect (a reload of the running server cannot\n\
                 # resize the cap).",
            )),
            value_fn: |c| FieldValue::Usize(u32_to_usize(c.server.max_websocket_agent_connections)),
        },
        ConfigEntry::Field {
            key: "max_websocket_terminal_connections",
            comment: Some(CommentSource::Static(
                "# Maximum number of concurrent TERMINAL-PTY WebSocket connections to\n\
                 # `dux server`. One pool serves an agent's, a project's and a\n\
                 # standalone terminal alike. Once this many are live, further\n\
                 # connections are refused with HTTP 503 until a slot frees. A value\n\
                 # of 0 PERMANENTLY blocks this connection class until the server\n\
                 # restarts. Changing this needs a server restart to take effect (a\n\
                 # reload of the running server cannot resize the cap).",
            )),
            value_fn: |c| {
                FieldValue::Usize(u32_to_usize(c.server.max_websocket_terminal_connections))
            },
        },
        ConfigEntry::Field {
            key: "max_websocket_tab_connections",
            comment: Some(CommentSource::Static(
                "# Maximum number of concurrent extra-tab PTY WebSocket connections\n\
                 # across ALL agents. Tab streams draw from THIS pool, not the agent-PTY\n\
                 # pool, so a few agents each showing many tabs cannot 503 every other\n\
                 # agent's primary terminal. Once this many are live, further tab streams\n\
                 # are refused with HTTP 503 until a slot frees. A value of 0 PERMANENTLY\n\
                 # blocks all tab streams until the server restarts. Changing this needs a\n\
                 # server restart to take effect.",
            )),
            value_fn: |c| FieldValue::Usize(u32_to_usize(c.server.max_websocket_tab_connections)),
        },
        ConfigEntry::Field {
            key: "max_websocket_tabs_per_agent",
            comment: Some(CommentSource::Static(
                "# Maximum concurrent live extra-tab PTY streams a SINGLE agent may\n\
                 # hold, checked BEFORE a permit is taken from the shared tab pool above.\n\
                 # A per-agent fairness sub-quota so one agent showing many tabs cannot\n\
                 # monopolize that pool and starve other agents' tabs. Once an agent hits\n\
                 # this many live tab streams, further ones for THAT agent are refused with\n\
                 # HTTP 503 until one closes. A value of 0 PERMANENTLY blocks all tab\n\
                 # streams until the server restarts.\n\
                 # This is a CONCURRENT-VIEWERS cap, not a limit on how many tabs an\n\
                 # agent may have; that is [ui] agent_tabs_max (default 20). The two\n\
                 # differ on purpose: creating a tab is cheap, streaming one is not.",
            )),
            value_fn: |c| FieldValue::Usize(u32_to_usize(c.server.max_websocket_tabs_per_agent)),
        },
        ConfigEntry::Field {
            key: "title",
            comment: Some(CommentSource::Static(
                "# Display name for THIS dux instance in the web UI. It is shown as\n\
                 # the end of the browser tab title, after the agent, terminal or\n\
                 # file the tab is on, and as the brand wordmark at the top of the\n\
                 # projects pane (the version stays on the line below). Give each\n\
                 # instance a distinct value (for example \"dux #1\" or \"dux (prod)\")\n\
                 # so several dux tabs/servers are easy to tell apart. An empty or\n\
                 # whitespace-only value falls back to \"dux\".",
            )),
            value_fn: |c| FieldValue::Str(c.server.title.clone()),
        },
        ConfigEntry::Field {
            key: "favicon",
            comment: Some(CommentSource::Static(
                "# Favicon color for THIS dux instance, so several dux tabs are easy to\n\
                 # tell apart. Empty (the default) keeps the original full-color yellow\n\
                 # duck. Otherwise one of the curated tint colors, which recolors a flat\n\
                 # duck silhouette in the browser tab: violet, blue, sky, cyan, teal,\n\
                 # green, amber, orange, red, pink, rose.\n\
                 # An unrecognized value falls back to the default duck.",
            )),
            value_fn: |c| FieldValue::Str(c.server.favicon.clone()),
        },
        ConfigEntry::Field {
            key: "shutdown_timeout_seconds",
            comment: Some(CommentSource::Static(
                "# Seconds the web server (dux server, or a server flipped from the TUI)\n\
                 # waits for agents and companion terminals to exit after SIGTERM on\n\
                 # shutdown, before force-killing (SIGKILL) any stragglers. Set to 0 to\n\
                 # skip the wait and force-kill immediately; values above 600 are clamped.\n\
                 # A second Ctrl-c/SIGTERM during the wait stops it: what is still running is\n\
                 # killed at once and dux exits.\n\
                 # The TUI quit path uses the top-level shutdown_timeout_seconds instead.",
            )),
            value_fn: |c| FieldValue::U16(c.server.shutdown_timeout_seconds),
        },
        ConfigEntry::Field {
            key: "search_index_max_files",
            comment: Some(CommentSource::Static(
                "# Maximum number of files the web editor's \"Search files...\" index will\n\
                 # collect in a single flat walk of the worktree. The file tree is a lazy,\n\
                 # per-directory browser and is never capped; this bounds only the search\n\
                 # index, where an incomplete result on a very large repo (for example a\n\
                 # built target/ directory) is an acceptable tradeoff for a bounded\n\
                 # response. Set to 0 to disable the cap entirely.\n\
                 # A config reload applies this to a running server right away.",
            )),
            value_fn: |c| FieldValue::Usize(c.server.search_index_max_files),
        },
        ConfigEntry::Field {
            key: "plain_folder_line_count_max_bytes",
            comment: Some(CommentSource::Static(
                "# Maximum size, in bytes, of a file read to count lines in a standalone\n\
                 # plain folder's Changes pane (default 1048576, 1 MiB). Files larger than\n\
                 # this limit are not read and show no +N line count. Set to 0 to skip\n\
                 # line counting for every file.\n\
                 # A config reload applies this to a running server right away.",
            )),
            value_fn: |c| FieldValue::U64(c.server.plain_folder_line_count_max_bytes),
        },
        ConfigEntry::Field {
            key: "replay_wait_seconds",
            comment: Some(CommentSource::Static(
                "# How many seconds a terminal in the web UI waits for its screen to\n\
                 # arrive after it connects, before it stops waiting and offers you a\n\
                 # Reconnect button. Only time the page is actually on screen counts, so\n\
                 # a tab left in the background does not use up the wait. Too small and a\n\
                 # slow connection gets a Reconnect button it did not need; too large and\n\
                 # a genuinely stuck terminal sits blank for longer before offering you a\n\
                 # way out. Default 8.\n\
                 # A config reload applies this to every open browser tab right away.",
            )),
            value_fn: |c| FieldValue::Usize(u32_to_usize(c.server.replay_wait_seconds)),
        },
        ConfigEntry::Field {
            key: "reconnect_backoff_cap_seconds",
            comment: Some(CommentSource::Static(
                "# The longest the web UI will wait between two automatic attempts to\n\
                 # reconnect a dropped terminal. Each failed attempt waits a little longer\n\
                 # than the last, up to this ceiling, so a phone that has been out of\n\
                 # signal keeps retrying at a steady pace instead of drifting further and\n\
                 # further apart. Too small and a server that is down gets hammered; too\n\
                 # large and coming back into coverage takes a while to notice. Default 10.\n\
                 # A config reload applies this to every open browser tab right away.",
            )),
            value_fn: |c| FieldValue::Usize(u32_to_usize(c.server.reconnect_backoff_cap_seconds)),
        },
        ConfigEntry::Field {
            key: "reconnect_attempts",
            comment: Some(CommentSource::Static(
                "# How many times in a row the web UI tries to reconnect before it stops\n\
                 # and tells you so, with a Reconnect button to start again. Each attempt\n\
                 # that connects gives you the whole budget back, and coming back to the\n\
                 # tab, unlocking the phone or the network returning all start it over, so\n\
                 # this only runs out on a page left sitting in front of a server that is\n\
                 # not there. Set to 0 to keep trying forever, though each attempt is\n\
                 # still abandoned on the deadline below. Default 8.\n\
                 # A config reload applies this to every open browser tab right away.",
            )),
            value_fn: |c| FieldValue::Usize(u32_to_usize(c.server.reconnect_attempts)),
        },
        ConfigEntry::Field {
            key: "reconnect_attempt_timeout_seconds",
            comment: Some(CommentSource::Static(
                "# How long one of those attempts may sit there without connecting before\n\
                 # the web UI abandons it and counts it as a failure. A server you cannot\n\
                 # reach at all does not refuse the connection, it simply never answers, so\n\
                 # without this an attempt could hang for most of a minute with nothing to\n\
                 # show for it. It bounds a terminal pane's attach attempt too, not just\n\
                 # the page's own connection. Too small and a slow connection never\n\
                 # finishes connecting; too large and each failure takes longer to\n\
                 # notice. Default 10.\n\
                 # A config reload applies this to every open browser tab right away.",
            )),
            value_fn: |c| {
                FieldValue::Usize(u32_to_usize(c.server.reconnect_attempt_timeout_seconds))
            },
        },
        ConfigEntry::Field {
            key: "changes_request_timeout_seconds",
            comment: Some(CommentSource::Static(
                "# How long the web UI's Changes pane waits for the list of changed files\n\
                 # before it gives up and shows an error with a Refresh button. A\n\
                 # connection that silently died never answers, and without this the\n\
                 # pane would sit on \"Loading changes\" forever. The list for a worktree\n\
                 # with tens of thousands of changed files can be several megabytes, so\n\
                 # too small and a slow connection never finishes loading it; too large\n\
                 # and a stalled one takes longer to notice. 0 means the default; values\n\
                 # above 600 are treated as 600. Default 30.\n\
                 # A config reload applies this to every open browser tab right away.",
            )),
            value_fn: |c| FieldValue::Usize(u32_to_usize(c.server.changes_request_timeout_seconds)),
        },
        ConfigEntry::Field {
            key: "new_agent_request_timeout_seconds",
            comment: Some(CommentSource::Static(
                "# How long the web UI waits for the server's first answer when you create\n\
                 # an agent, add a project or attach a pull request: either dux has taken\n\
                 # the request, or it refused it. This bounds that first answer only, not\n\
                 # the work itself, which can take as long as it needs once it has\n\
                 # started. When it passes, the dialog is freed with what you typed still\n\
                 # in it and a warning says the server has not answered; the request is\n\
                 # not cancelled, so what you asked for may still appear in the list, and\n\
                 # when the answer does come it replaces the warning. Too small and a slow\n\
                 # server gets a second request it did not need; too large and a stalled\n\
                 # connection keeps the dialog waiting. 0 means the default; values above\n\
                 # 600 are treated as 600. Default 30.\n\
                 # A config reload applies this to every open browser tab right away.",
            )),
            value_fn: |c| {
                FieldValue::Usize(u32_to_usize(c.server.new_agent_request_timeout_seconds))
            },
        },
        ConfigEntry::Field {
            key: "heartbeat_seconds",
            comment: Some(CommentSource::Static(
                "# How often a browser tab you are looking at checks that its terminal\n\
                 # connection is really still alive. A connection can die silently when a\n\
                 # phone moves between Wi-Fi and cellular: the page still believes it is\n\
                 # connected and the terminal just stops updating. This check is what\n\
                 # notices. Too small and you spend battery and data on it; too large and\n\
                 # a dead terminal takes longer to come back. Default 15.\n\
                 # A config reload applies this to every open browser tab right away.",
            )),
            value_fn: |c| FieldValue::Usize(u32_to_usize(c.server.heartbeat_seconds)),
        },
        ConfigEntry::Field {
            key: "heartbeat_deadline_seconds",
            comment: Some(CommentSource::Static(
                "# How long the browser waits for an answer to that check before deciding\n\
                 # the connection is dead and reconnecting. Only time the page is actually\n\
                 # on screen counts. Keep it comfortably larger than heartbeat_seconds; a\n\
                 # value at or below it would reconnect over and over, so dux quietly uses\n\
                 # twice heartbeat_seconds instead of obeying such a pair. A slow mobile\n\
                 # connection is not a dead one, and reconnecting for no reason\n\
                 # costs you a redraw of the terminal. Too small and a bad signal causes\n\
                 # needless reconnects; too large and a genuinely dead connection lingers.\n\
                 # Default 30.\n\
                 # A config reload applies this to every open browser tab right away.",
            )),
            value_fn: |c| FieldValue::Usize(u32_to_usize(c.server.heartbeat_deadline_seconds)),
        },
        ConfigEntry::Field {
            key: "pty_send_timeout_seconds",
            comment: Some(CommentSource::Static(
                "# How long dux waits for the first two things it sends a browser terminal\n\
                 # (the handshake and the screen redraw) to actually arrive, before it\n\
                 # gives up on that connection and lets the browser try again. This one is\n\
                 # measured on the dux side, not in the browser. A send finishes when the\n\
                 # bytes get there, so on a slow connection this is really a measure of\n\
                 # speed, and the screen redraw can be your whole scrollback. Too small and\n\
                 # a phone on a bad signal can never finish attaching and keeps retrying\n\
                 # forever; too large and a genuinely dead connection is held open longer.\n\
                 # Default 60.\n\
                 # A config reload applies this to the next terminal connection.",
            )),
            value_fn: |c| FieldValue::Usize(u32_to_usize(c.server.pty_send_timeout_seconds)),
        },
        ConfigEntry::Field {
            key: "operation_unknown_after_seconds",
            comment: Some(CommentSource::Static(
                "# How long a change a client is waiting on (deleting an agent, creating\n\
                 # one, removing a project) may keep running before dux reports its outcome\n\
                 # as unknown. This never stops the change and never calls it failed: the\n\
                 # change keeps running, and once it ends its real outcome replaces\n\
                 # unknown. Default 1800 (30 minutes).\n\
                 # A config reload applies this to the changes started after it.",
            )),
            value_fn: |c| FieldValue::Usize(u64_to_usize(c.server.operation_unknown_after_seconds)),
        },
        ConfigEntry::Field {
            key: "operation_retention_seconds",
            comment: Some(CommentSource::Static(
                "# How long dux keeps the outcome of a finished change so a client can still\n\
                 # look it up. After this the outcome is forgotten, and asking about it says\n\
                 # dux knows no such change. Outcomes live in memory only, so a restart\n\
                 # forgets them all. Default 1800 (30 minutes).\n\
                 # An agent create or project add sent with an Idempotency-Key is remembered\n\
                 # under that key for 10 minutes from when dux took it. Its outcome is kept\n\
                 # until the later of those 10 minutes and this long after it ends: with\n\
                 # the default, 30 minutes after it ends; with 60, 10 minutes from when dux\n\
                 # took it, or 60 seconds after it ends if that comes later. The same\n\
                 # request sent again while the key is remembered:\n\
                 # - while dux is still taking the first, is told so and does nothing;\n\
                 # - when the first lost its answer or was cancelled after dux took it, is\n\
                 #   told that its outcome is not known under this key and does nothing,\n\
                 #   so look before sending it again;\n\
                 # - when the first was answered with the agent or project it made,\n\
                 #   answers that agent or project, or makes a new one once it is gone;\n\
                 # - when the first was answered with its outcome to follow, answers that\n\
                 #   outcome while the change runs (also once it reads unknown), once it\n\
                 #   ended in whole or part failed or made nothing, and whenever the repeat\n\
                 #   asks to follow it, even after what it made was removed; otherwise it\n\
                 #   answers what the change made, or makes a new one once that is gone,\n\
                 #   and should the outcome itself be gone, the repeat is a new attempt.\n\
                 # A first request dux refused or that failed at once leaves no key, so the\n\
                 # same request sent again is a new attempt, as it is after the 10 minutes.\n\
                 # Keys live in memory too.\n\
                 # A config reload applies this to the changes started after it.",
            )),
            value_fn: |c| FieldValue::Usize(u64_to_usize(c.server.operation_retention_seconds)),
        },
        ConfigEntry::Field {
            key: "presence_grace_seconds",
            comment: Some(CommentSource::Static(
                "# Deleting, stopping or restarting an agent, closing a tab or a terminal,\n\
                 # and removing a project are refused while another device drives what\n\
                 # they would end, unless whoever asks says to go ahead anyway. A browser\n\
                 # tab that was driving a terminal keeps counting for this many seconds\n\
                 # after the last moment it showed it, when the terminal's connection was\n\
                 # lost rather than closed, even once the tab's own connection is lost\n\
                 # too: a phone in a pocket still protects the agent its owner is working\n\
                 # in. It counts only while nobody drives that agent: once any device\n\
                 # drives it, the tab itself back again or another device that pressed\n\
                 # Take over, it stops counting for good. Closing the tab, navigating\n\
                 # away, opening something else in it, signing out or going ahead anyway\n\
                 # ends it at once. A device that only shows the take-over card never\n\
                 # counts. 0 stops counting the moment the connection is lost. Default 300.\n\
                 # A config reload applies this to the next connection that is lost.",
            )),
            value_fn: |c| FieldValue::Usize(u64_to_usize(c.server.presence_grace_seconds)),
        },
        ConfigEntry::Field {
            key: "tree_list_max_concurrency",
            comment: Some(CommentSource::Static(
                "# Maximum number of directory listings, file-search walks and markdown\n\
                 # preview image reads the web editor may run concurrently across all\n\
                 # sessions. Each one does blocking filesystem work off the server's async\n\
                 # reactor; this protects the server's blocking-thread pool from a burst\n\
                 # (for example several tabs expanding directories at once, or a preview\n\
                 # full of images) starving other blocking work such as git operations\n\
                 # and file reads/writes. A request beyond the limit waits for a free slot\n\
                 # rather than being refused. Set to 0 to disable the bound entirely.\n\
                 # The limit is sized at startup, so changing it needs a restart.",
            )),
            value_fn: |c| FieldValue::Usize(u32_to_usize(c.server.tree_list_max_concurrency)),
        },
        ConfigEntry::Field {
            key: "release_notes_max_concurrency",
            comment: Some(CommentSource::Static(
                "# Maximum number of release-notes fetches the web server may run at once.\n\
                 # The app menu's \"What's new...\" entry asks GitHub for this version's\n\
                 # release notes, and that is a blocking HTTPS round trip run off the\n\
                 # server's async reactor, so a burst of clicks (or several browser tabs\n\
                 # asking at the same time) could otherwise tie up the blocking-thread pool\n\
                 # that git operations and file reads also use. A request beyond the limit\n\
                 # waits for a free slot rather than being refused, and because the notes\n\
                 # are cached for six hours the waiter usually answers straight from cache.\n\
                 # Small on purpose: every caller gets the same answer. Set to 0 to disable\n\
                 # the bound entirely.\n\
                 # The limit is sized at startup, so changing it needs a restart.",
            )),
            value_fn: |c| FieldValue::Usize(u32_to_usize(c.server.release_notes_max_concurrency)),
        },
        ConfigEntry::Field {
            key: "file_drop_max_bytes",
            comment: Some(CommentSource::Static(
                "# Largest single file you can drop onto a terminal or agent pane in the web\n\
                 # UI, in bytes. Default 104857600, which is 100 MiB. dux sets this limit\n\
                 # explicitly because the web framework's own default is 2 MB, small enough\n\
                 # to reject an ordinary screenshot from a high-resolution display. A file\n\
                 # over the limit is refused with a message saying so, and nothing is\n\
                 # written. Set to 0 to switch file drop off entirely: uploads are refused\n\
                 # and the browser stops offering the drop target. Read at startup, so a\n\
                 # change needs a server restart.",
            )),
            value_fn: |c| FieldValue::Usize(c.server.file_drop_max_bytes),
        },
        ConfigEntry::Field {
            key: "file_drop_max_concurrency",
            comment: Some(CommentSource::Static(
                "# How many dropped-file uploads the web server will accept at the same\n\
                 # time. The slot is taken before the upload's body is read, which is what\n\
                 # makes this bound how much upload dux holds in memory at once rather than\n\
                 # merely queueing the work: a request body is buffered in full before the\n\
                 # code handling it starts. With the default size limit above, the worst\n\
                 # case is roughly 200 MiB. An upload beyond the limit waits for a free slot\n\
                 # rather than being refused. Set to 0 and it clamps to 1, since no slots at\n\
                 # all would stall every drop forever; use file_drop_max_bytes = 0 to switch\n\
                 # the feature off. Read at startup, so a change needs a server restart.",
            )),
            value_fn: |c| FieldValue::Usize(u32_to_usize(c.server.file_drop_max_concurrency)),
        },
        ConfigEntry::Blank,
        ConfigEntry::Section("server.auth"),
        ConfigEntry::Comment(
            "# The web UI's optional password: one password for one owner, the same\n\
             # single workspace as always. With no password, anyone who can reach the\n\
             # web UI controls your agents and terminals, so set one before serving\n\
             # beyond this machine:\n\
             #\n\
             #   dux config set server.auth.password\n\
             #\n\
             # That asks for the password twice without echoing it, shows how strong\n\
             # it is, and stores only its hash below (`--stdin` reads it from a pipe\n\
             # for scripts, dropping one trailing line break). A password cannot hold a\n\
             # line break, a tab or another control character, which a browser's\n\
             # password field cannot type. A running dux is asked to reload after each\n\
             # `dux config set`.\n\
             #\n\
             # dux refuses to start, and a reload refuses to change anything, while\n\
             # this section is invalid: a misspelled key, a value of the wrong type,\n\
             # or a password_hash dux will not use. A mistake here is never read as\n\
             # \"no password\".",
        ),
        ConfigEntry::Field {
            key: "password_hash",
            comment: Some(CommentSource::Static(
                "# The password's Argon2id hash (a string starting $argon2id$v=19$), or \"\"\n\
                 # for no password. Not the password itself, so this file can live in a\n\
                 # dotfiles repository, but a published hash lets anyone try guesses\n\
                 # offline as fast as their hardware allows, which no ban can slow down:\n\
                 # use a long, unique, generated password. Set it with the command\n\
                 # above rather than by hand. A hash you paste here is checked for its\n\
                 # format and cost, but its password is only measured against the\n\
                 # minimums below when you first log in with it. Changing or clearing it\n\
                 # signs every browser out.",
            )),
            value_fn: |c| FieldValue::Str(c.server.auth.password_hash.clone()),
        },
        ConfigEntry::Field {
            key: "require",
            comment: Some(CommentSource::Static(
                "# Where the password is asked for, once one is set:\n\
                 #   \"network\"    everyone except this machine and your own tailnet (default)\n\
                 #   \"tailnet\"    everyone except this machine\n\
                 #   \"everywhere\" every request, this machine included\n\
                 # A reverse proxy on this machine makes outside visitors look local, so\n\
                 # use \"everywhere\" behind one. No effect while password_hash is empty.",
            )),
            value_fn: |c| FieldValue::Str(c.server.auth.require.as_str().to_string()),
        },
        ConfigEntry::Field {
            key: "minimum_password_length",
            comment: Some(CommentSource::Static(
                "# The fewest characters a new password may have. Checked whenever dux sees\n\
                 # the password itself: `dux config set` and the web UI refuse a shorter\n\
                 # one, and logging in with one still works but shows a warning until it\n\
                 # is changed. Default 12.",
            )),
            value_fn: |c| FieldValue::U32(c.server.auth.minimum_password_length),
        },
        ConfigEntry::Field {
            key: "minimum_password_score",
            comment: Some(CommentSource::Static(
                "# The lowest strength a new password may have, from 0 to 4: weak, fair,\n\
                 # good, strong, excellent. The strength is an estimate of how many guesses\n\
                 # it would take (dictionary words, names, dates, keyboard runs and l33t\n\
                 # spellings all count against it), which is why there are no rules about\n\
                 # symbols or capitals. Checked at the same moments as the length above.\n\
                 # Default 2.",
            )),
            value_fn: |c| FieldValue::U16(u16::from(c.server.auth.minimum_password_score)),
        },
        ConfigEntry::Field {
            key: "max_failed_logins",
            comment: Some(CommentSource::Static(
                "# Failed logins one address may make within failed_login_window_seconds\n\
                 # before dux adds it to blocked_addresses below and says so in its log.\n\
                 # One device can send from any address in its IPv6 /64, so an IPv6\n\
                 # client on your network is also counted by its /64: when its addresses\n\
                 # together reach the limit, the whole /64 is added as one range. Never\n\
                 # grouped, so slowed and added one address at a time: this machine's\n\
                 # own network (every device on your LAN shares its /64), link-local\n\
                 # fe80:: addresses, your tailnet, and IPv4.\n\
                 # dux only adds an address it can verify: a client connected to it\n\
                 # directly, or one that came through your tailscale serve. Behind any\n\
                 # other proxy the address is only what the request claims, so dux\n\
                 # writes nothing, keeps slowing those logins down (all such traffic\n\
                 # together, too, so changing the claim does not help), and its log\n\
                 # names the address for you to add by hand if you trust the proxy.\n\
                 # This machine is never blocked, only slowed down. Everyone behind one\n\
                 # shared address (an office, a phone carrier) is blocked together. 0\n\
                 # never blocks anyone automatically (use it behind a proxy many people\n\
                 # share an address through); the slow-down below still applies.\n\
                 # Default 5.",
            )),
            value_fn: |c| FieldValue::U32(c.server.auth.max_failed_logins),
        },
        ConfigEntry::Field {
            key: "blocked_addresses",
            comment: Some(CommentSource::Static(
                "# Addresses and ranges dux refuses before anything else, with or without a\n\
                 # password: single addresses (\"203.0.113.7\", \"2001:db8::1\") or CIDR\n\
                 # ranges (\"203.0.113.0/24\"). A request is refused when ANY address it\n\
                 # names matches: where it connected from, and every address in its\n\
                 # X-Forwarded-For, X-Real-IP and Forwarded headers, so an entry works\n\
                 # behind a proxy too. Loopback and this machine's own addresses never\n\
                 # match: they are this machine, and tailscale serve relays your tailnet\n\
                 # through loopback, so the part of an entry covering them is accepted,\n\
                 # warned about, and ignored; the rest of a range still applies. dux adds\n\
                 # single addresses after failed logins, or an IPv6 /64 as one range\n\
                 # (\"2001:db8:1:2::/64\"), which then replaces the addresses of that /64\n\
                 # already listed; it adds nothing an entry already covers. Yours to\n\
                 # edit: add a scanner you keep seeing, or remove an entry dux added\n\
                 # (yours, if you mistyped). An entry that does not parse makes this\n\
                 # section invalid. Default empty.",
            )),
            value_fn: |c| FieldValue::StrList(c.server.auth.blocked_addresses.clone()),
        },
        ConfigEntry::Field {
            key: "session_idle_seconds",
            comment: Some(CommentSource::Static(
                "# How long a signed-in browser stays signed in with nothing happening.\n\
                 # Any request, and any open dux tab (its live connection counts),\n\
                 # keeps the session alive, so a tab left open waiting on an agent never\n\
                 # signs out; close every tab and the session ends this many seconds\n\
                 # later. Sessions survive a quick restart of dux. At least 1. Default 60.",
            )),
            value_fn: |c| FieldValue::U32(c.server.auth.session_idle_seconds),
        },
        ConfigEntry::Field {
            key: "cli_token_idle_days",
            comment: Some(CommentSource::Static(
                "# How many days the dux command line stays signed in to this server\n\
                 # with nothing using it. Signing in from the command line gives that\n\
                 # machine a token instead of a browser session, so daily use never asks\n\
                 # for the password again; a token nobody uses for this many days stops\n\
                 # working on its own. A password change ends every token at once; a\n\
                 # command-line sign-out ends only the token it was sent with.\n\
                 # At least 1. Default 30.",
            )),
            value_fn: |c| FieldValue::U32(c.server.auth.cli_token_idle_days),
        },
        ConfigEntry::Field {
            key: "disable_no_auth_warning",
            comment: Some(CommentSource::Static(
                "# Hide the red warning the web UI shows when dux is reachable beyond this\n\
                 # machine with no password set. The warning's \"don't show again\" sets\n\
                 # this to true. Default false.",
            )),
            value_fn: |c| FieldValue::Bool(c.server.auth.disable_no_auth_warning),
        },
        ConfigEntry::Field {
            key: "cookie_secure",
            comment: Some(CommentSource::Static(
                "# Whether the sign-in cookie is marked Secure, which stops a browser from\n\
                 # ever sending it over plain HTTP:\n\
                 #   \"auto\"   only when dux knows the browser reached it over HTTPS: a\n\
                 #            tailscale serve HTTPS route, or a Tailscale Funnel (default)\n\
                 #   \"always\" always; a browser on plain HTTP then cannot stay signed in\n\
                 #   \"never\"  never\n\
                 # Use \"always\" when an HTTPS proxy dux cannot see is in front of it.\n\
                 # \"always\" also tells dux that browsers reach it over HTTPS, so the login\n\
                 # page drops its warning that a password typed over plain HTTP can be\n\
                 # overheard.",
            )),
            value_fn: |c| FieldValue::Str(c.server.auth.cookie_secure.as_str().to_string()),
        },
        ConfigEntry::Field {
            key: "max_concurrent_password_checks",
            comment: Some(CommentSource::Static(
                "# Password checks dux runs at once, across every visitor. Each takes about\n\
                 # 19 MiB of memory and a few dozen milliseconds of CPU on purpose, so this\n\
                 # bounds what a flood of login attempts can cost. At least 1. Default 2.",
            )),
            value_fn: |c| FieldValue::U32(c.server.auth.max_concurrent_password_checks),
        },
        ConfigEntry::Field {
            key: "password_check_queue",
            comment: Some(CommentSource::Static(
                "# Logins that may wait for a free check when all of them are busy. Any\n\
                 # more are answered \"too many requests, try again shortly\" at once,\n\
                 # without checking anything. Default 8.",
            )),
            value_fn: |c| FieldValue::U32(c.server.auth.password_check_queue),
        },
        ConfigEntry::Field {
            key: "max_password_bytes",
            comment: Some(CommentSource::Static(
                "# The longest password the login accepts, in bytes; a longer attempt is\n\
                 # refused before any check runs, and `dux config set` refuses to set one.\n\
                 # 1 to 65536, and no smaller than minimum_password_length. Default 1024.",
            )),
            value_fn: |c| FieldValue::U32(c.server.auth.max_password_bytes),
        },
        ConfigEntry::Field {
            key: "failed_login_window_seconds",
            comment: Some(CommentSource::Static(
                "# How long a failed login counts against its address. An address's count\n\
                 # starts over once this long has passed since its last failure.\n\
                 # Default 900 (15 minutes).",
            )),
            value_fn: |c| FieldValue::U32(c.server.auth.failed_login_window_seconds),
        },
        ConfigEntry::Field {
            key: "failed_login_delay_seconds",
            comment: Some(CommentSource::Static(
                "# After a failed login (or a wrong current password when changing it),\n\
                 # how long that address must wait before its next attempt is checked.\n\
                 # The wait doubles with each further failure in the window, up to\n\
                 # failed_login_max_delay_seconds. This machine waits too. 0 turns the\n\
                 # wait off. Default 1.",
            )),
            value_fn: |c| FieldValue::U32(c.server.auth.failed_login_delay_seconds),
        },
        ConfigEntry::Field {
            key: "failed_login_max_delay_seconds",
            comment: Some(CommentSource::Static(
                "# The longest that doubling wait can grow. Default 30.",
            )),
            value_fn: |c| FieldValue::U32(c.server.auth.failed_login_max_delay_seconds),
        },
        ConfigEntry::Field {
            key: "max_failed_logins_per_minute",
            comment: Some(CommentSource::Static(
                "# Failed logins per minute from many addresses together. Past it, they\n\
                 # are told \"too many requests\" until the minute is over, which stops a\n\
                 # guesser that keeps changing address. Counted apart for each kind of\n\
                 # visitor, so a flood from one never locks out another: the internet and\n\
                 # anything behind a proxy dux cannot verify share one count, devices on\n\
                 # your network another. Your tailnet devices and this machine are only\n\
                 # slowed one address at a time. While dux cannot vouch for loopback (a\n\
                 # Funnel, tailscale = \"no\"), sign-ins on this machine keep counts of\n\
                 # their own that internet and proxied visitors never touch, except through\n\
                 # a tailscale serve TCP forward: visitors through one arrive exactly like\n\
                 # this machine and share its count. Wrong current passwords when changing\n\
                 # the password count like failed logins everywhere here. 0 turns this\n\
                 # limit off. Default 30.",
            )),
            value_fn: |c| FieldValue::U32(c.server.auth.max_failed_logins_per_minute),
        },
        ConfigEntry::Field {
            key: "max_tracked_addresses",
            comment: Some(CommentSource::Static(
                "# How many addresses dux remembers failed logins for at once; past it, the\n\
                 # one forgotten is the address whose last failure is oldest. Bounds the\n\
                 # memory a guesser with many addresses can make dux use. At least 1.\n\
                 # Default 10000.",
            )),
            value_fn: |c| FieldValue::U32(c.server.auth.max_tracked_addresses),
        },
        ConfigEntry::Field {
            key: "max_blocked_addresses",
            comment: Some(CommentSource::Static(
                "# How many entries blocked_addresses may hold before dux stops adding to\n\
                 # it. The whole list counts, entries you added yourself included. Past\n\
                 # it, a newly blocked address stays blocked until dux restarts but is not\n\
                 # written here, and dux says so in its log. Entries you add yourself are\n\
                 # never refused. Default 1000.",
            )),
            value_fn: |c| FieldValue::U32(c.server.auth.max_blocked_addresses),
        },
        // The file ends in `[server.auth]`, not a map of names, so an appended
        // setting lands in a table where a misplaced one is refused and named.
    ]
}

/// The chord that still moves panes while Tab goes to the agent: the first
/// focus key the agent does not take, or the plain label when every key is taken.
fn focus_chord(
    bindings: &crate::keybindings::RuntimeBindings,
    action: keybindings::Action,
) -> String {
    bindings
        .label_for_typeable_center(action, keybindings::TabKey::ReachesAgent)
        .unwrap_or_else(|| bindings.label_for(action))
}

/// The canonical, fully commented config written on first creation; later saves
/// patch the file through `toml_edit` and keep the user's edits.
fn render_config(config: &Config, bindings: &crate::keybindings::RuntimeBindings) -> String {
    let mut out = String::new();
    for entry in config_schema() {
        match entry {
            ConfigEntry::Comment(text) => {
                out.push_str(text);
                out.push('\n');
            }
            ConfigEntry::Blank => out.push('\n'),
            ConfigEntry::Section(name) => {
                let _ = writeln!(out, "[{name}]");
            }
            ConfigEntry::Field {
                key,
                comment,
                value_fn,
            } => {
                if let Some(c) = comment {
                    match c {
                        CommentSource::Static(s) => out.push_str(s),
                        CommentSource::Keys(build) => out.push_str(&build(bindings)),
                        CommentSource::Clis(build) => out.push_str(&build()),
                    }
                    out.push('\n');
                }
                match value_fn(config) {
                    FieldValue::Str(s) | FieldValue::OptStr(Some(s)) => {
                        let _ = writeln!(out, "{key} = \"{}\"", escape_toml_string(&s));
                    }
                    FieldValue::OptStr(None) => {
                        let _ = writeln!(out, "{key} = \"\"");
                    }
                    FieldValue::U16(n) => {
                        let _ = writeln!(out, "{key} = {n}");
                    }
                    FieldValue::U32(n) => {
                        let _ = writeln!(out, "{key} = {n}");
                    }
                    FieldValue::U64(n) => {
                        let _ = writeln!(out, "{key} = {n}");
                    }
                    FieldValue::Usize(n) => {
                        let _ = writeln!(out, "{key} = {n}");
                    }
                    FieldValue::Bool(b) => {
                        let _ = writeln!(out, "{key} = {b}");
                    }
                    FieldValue::StrList(list) => {
                        let _ = writeln!(out, "{key} = {}", render_string_list(&list));
                    }
                }
            }
            ConfigEntry::Providers => render_provider_configs(&mut out, &config.providers),
            ConfigEntry::Env => render_env_config(&mut out, &config.env),
            ConfigEntry::Projects => render_project_configs(&mut out, &config.projects),
            ConfigEntry::Terminal => render_terminal_config(&mut out, &config.terminal),
            ConfigEntry::StartupCommandTerminal => {
                render_startup_command_terminal_config(&mut out, &config.startup_command_terminal);
            }
            ConfigEntry::Keys => render_keys_config(&mut out, &config.keys, bindings),
            ConfigEntry::Macros => render_macros_config(&mut out, &config.macros, bindings),
        }
    }
    out
}

/// Write out every unset default that depends on where dux keeps its files
/// as the path it resolves to, as a first start writes it.
pub(crate) fn resolve_path_defaults(config: &mut Config, paths: &DuxPaths) {
    if config.defaults.standalone_agents_directory.is_none() {
        config.defaults.standalone_agents_directory = Some(
            dux_core::config::default_standalone_agents_root(paths)
                .to_string_lossy()
                .into_owned(),
        );
    }
}

/// The config a first start writes: the defaults, with the paths resolved.
pub(crate) fn first_config(paths: &DuxPaths) -> Config {
    let mut config = Config::default();
    resolve_path_defaults(&mut config, paths);
    config
}

pub(crate) fn render_first_config(paths: &DuxPaths) -> String {
    let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&KeysConfig::default());
    render_config(&first_config(paths), &bindings)
}

#[cfg(test)]
pub(crate) fn render_default_config() -> String {
    let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&KeysConfig::default());
    render_config(&Config::default(), &bindings)
}

/// Render a config through the canonical renderer (public for CLI diff).
pub(crate) fn render_config_with(
    config: &Config,
    bindings: &crate::keybindings::RuntimeBindings,
) -> String {
    render_config(config, bindings)
}

/// Renders the canonical commented config, deriving keybinding labels from
/// `config.keys`; the core installs it as the canonical renderer.
pub(crate) fn render_config_documented(config: &Config) -> String {
    let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&config.keys);
    render_config(config, &bindings)
}

/// Installs the documented renderer and the terminal UI's start checks with the
/// core; call it before any path that can create `config.toml`. Idempotent.
pub fn install_canonical_renderer() {
    dux_core::config_write::set_canonical_renderer(render_config_documented);
    // The TUI's `[keys]` check joins the one list of start checks.
    dux_core::config::install_terminal_ui_check(keys_start_problems);
    dux_core::config::install_terminal_ui_migration(|doc| {
        prune_retired_key_actions(doc);
        fold_legacy_key_actions(doc);
    });
    dux_core::config::install_terminal_ui_key_resolution(terminal_ui_keys);
    dux_core::config::install_terminal_ui_key_actions(is_key_action);
    // `get` and `set` judge `[ui] theme` by the terminal UI's own loader.
    dux_core::config_effective::install_theme_resolver(|name, root| {
        let paths = DuxPaths {
            root: root.to_path_buf(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
        };
        crate::theme::load(name, &paths).is_ok()
    });
}

/// Whether `name` is an action `[keys]` may bind: a known one, or a retired or
/// folded name the load still takes.
fn is_key_action(name: &str) -> bool {
    keybindings::BINDING_DEFS
        .iter()
        .any(|def| def.action.config_name() == name)
        || RETIRED_KEY_ACTIONS.contains(&name)
        || FOLDED_KEY_ACTIONS.iter().any(|fold| fold.legacy == name)
}

/// The `[keys]` the terminal UI runs with: its migrations applied, then each
/// action's configured or default binding. `None` if the `[keys]` cannot be read.
fn terminal_ui_keys(raw: &str) -> Option<toml::Table> {
    let mut doc = raw.parse::<DocumentMut>().ok()?;
    prune_retired_key_actions(&mut doc);
    fold_legacy_key_actions(&mut doc);
    let mut keys_only = DocumentMut::new();
    if let Some(keys) = doc.get("keys") {
        keys_only["keys"] = keys.clone();
    }
    let keys = toml::from_str::<Config>(&keys_only.to_string()).ok()?.keys;
    let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&keys);
    let mut table = toml::Table::new();
    table.insert(
        "show_terminal_keys".to_string(),
        toml::Value::Boolean(keys.show_terminal_keys),
    );
    for binding in bindings.bindings() {
        let combos = binding
            .keys
            .iter()
            .map(|combo| toml::Value::String(crate::keybindings::format_key_for_config(*combo)))
            .collect();
        table.insert(
            binding.action.config_name().to_string(),
            toml::Value::Array(combos),
        );
    }
    Some(table)
}

/// What the terminal UI's start refuses in a file's `[keys]`: its key migrations
/// applied first, then validation; an unreadable `[keys]` is a wrong-typed setting.
fn keys_start_problems(raw: &str) -> Vec<String> {
    let Ok(mut doc) = raw.parse::<DocumentMut>() else {
        return Vec::new();
    };
    prune_retired_key_actions(&mut doc);
    fold_legacy_key_actions(&mut doc);
    // A name that is no action at all may be a pasted token, so it is placed by
    // its line and kept from `validate_keys`, whose message would repeat it.
    let mut problems = Vec::new();
    if let Some(keys) = doc
        .get_mut("keys")
        .and_then(|item| item.as_table_like_mut())
    {
        let hidden: Vec<String> = keys
            .iter()
            .map(|(name, _)| name.to_string())
            .filter(|name| dux_core::config::name_is_hidden(&["keys".to_string(), name.clone()]))
            .collect();
        for name in hidden {
            let shown = dux_core::config::shown_path(raw, &["keys".to_string(), name.clone()]);
            problems.push(format!("{shown}: unknown action"));
            keys.remove(&name);
        }
        // A binding that is not a key is placed by its line and named by its
        // action, never repeated, then removed so nothing below repeats it.
        let invalid: Vec<String> = keys
            .iter()
            .filter(|(_, item)| {
                item.as_value()
                    .and_then(toml_edit::Value::as_array)
                    .is_some_and(|bindings| {
                        bindings.iter().any(|binding| {
                            binding
                                .as_str()
                                .is_some_and(|text| !binding_is_understood(text))
                        })
                    })
            })
            .map(|(name, _)| name.to_string())
            .collect();
        for name in invalid {
            let line = dux_core::config::line_of_setting(raw, &["keys", &name]);
            problems.push(not_a_key_sentence(&name, line));
            keys.remove(&name);
        }
    }
    let mut keys_only = DocumentMut::new();
    if let Some(keys) = doc.get("keys") {
        keys_only["keys"] = keys.clone();
    }
    if let Ok(config) = toml::from_str::<Config>(&keys_only.to_string()) {
        problems.extend(key_binding_problems(&config.keys, &|action| {
            dux_core::config::line_of_setting(raw, &["keys", action])
        }));
    }
    problems
}

/// The result of re-applying the commented template to an existing config.
#[derive(Debug)]
pub(crate) struct RestoredConfig {
    /// The full text of the restored file. Not yet written anywhere.
    pub text: String,
    /// Orphaned sections that were removed, as dotted paths.
    pub dropped: Vec<String>,
    /// Unknown keys carried over verbatim, as dotted paths.
    pub preserved: Vec<String>,
    /// Unknown keys the merge could not place, absent from `text`; named so the
    /// loss is not silent.
    pub unplaceable: Vec<String>,
}

impl RestoredConfig {
    /// Whether restoring would leave the file byte-identical.
    pub(crate) fn is_noop(&self, original_raw: &str) -> bool {
        self.text == original_raw
    }
}

/// Re-applies the commented template to an existing config's raw text, keeping
/// every value; an unparseable file or a changed round trip is refused.
pub(crate) fn restore_documentation(raw: &str) -> Result<RestoredConfig> {
    let original: DocumentMut = raw.parse().map_err(|e: toml_edit::TomlError| {
        anyhow::anyhow!(
            "config.toml is not valid TOML, so its values cannot be read back safely: {}",
            dux_core::config::describe_toml_edit_error(raw, &e)
        )
    })?;

    let config: Config = toml::from_str(raw).map_err(|e| {
        anyhow::anyhow!(
            "config.toml parses as TOML but not as a dux config, so its values cannot be read \
             back safely: {}",
            dux_core::config::describe_toml_error(raw, &e)
        )
    })?;
    // A password in a section dux does not read is refused, not cleaned up:
    // dropping the orphaned `[auth]` would lose the hash the user meant to set.
    if let Some(problem) = dux_core::config::misplaced_auth_problems(raw)
        .into_iter()
        .next()
    {
        anyhow::bail!("{problem}. Nothing was changed.");
    }

    let rendered_text = render_config_documented(&config);
    // The rendered text carries secrets, and a raw parser error quotes the line,
    // so only the described position and kind may reach the message.
    let mut rendered: DocumentMut = rendered_text.parse().map_err(|e: toml_edit::TomlError| {
        anyhow::anyhow!(
            "the canonical config template did not render valid TOML (this is a dux bug): {}",
            dux_core::config::describe_toml_edit_error(&rendered_text, &e)
        )
    })?;

    let report = dux_core::config_write::merge_unmanaged_keys(&mut rendered, &original);
    let text = rendered.to_string();

    // The restore must be a fixed point of the renderer. Comparing parsed structs
    // would flag defaults the template materializes, so compare rendered text.
    let reparsed: Config = toml::from_str(&text).map_err(|e| {
        anyhow::anyhow!(
            "the restored config did not parse back as a dux config; refusing to write it: {}",
            dux_core::config::describe_toml_error(&text, &e)
        )
    })?;
    if render_config_documented(&reparsed) != rendered_text {
        anyhow::bail!(
            "restoring the documentation would have changed a setting's value; refusing to write. \
             This is a dux bug. Please report it, and note that your config.toml has not been modified."
        );
    }

    Ok(RestoredConfig {
        text,
        dropped: report.dropped,
        preserved: report.preserved,
        unplaceable: report.unplaceable,
    })
}

/// Persists `Config` with surgical `toml_edit` edits that keep user comments and
/// unknown keys; a missing file gets the canonical template.
#[cfg(test)]
#[deprecated(
    since = "0.7.0",
    note = "route config writes through ConfigWriteQueue; sync-direct callers must #[expect(deprecated)] with a reason"
)]
#[expect(
    deprecated,
    reason = "internal delegation: the body calls the deprecated core patch_config_file and write_config_secure"
)]
pub(crate) fn save_config(
    config_path: &Path,
    config: &Config,
    _bindings: &crate::keybindings::RuntimeBindings,
) -> Result<()> {
    if config_path.exists() {
        // Shared with the web: surgical toml_edit patch preserving user edits.
        dux_core::config_write::patch_config_file(config_path, config)?;
        Ok(())
    } else {
        // First creation renders the canonical template from the config's own
        // keys, so the documented `[keys]` matches what is written.
        let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&config.keys);
        let body = render_config(config, &bindings);
        // 0600: the file may hold `[env]` secrets, and later saves set the same mode.
        dux_core::config_write::write_config_secure(config_path, &body)?;
        Ok(())
    }
}

fn render_keys_config(
    out: &mut String,
    keys: &KeysConfig,
    bindings: &crate::keybindings::RuntimeBindings,
) {
    out.push_str("[keys]\n");
    out.push_str("# Keybindings configuration. Each action maps to one or more key combos.\n");
    out.push_str(
        "# Key format: single chars (\"j\"), special names (\"up\", \"enter\", \"space\",\n",
    );
    out.push_str(
        "# \"tab\", \"shift-tab\", \"pageup\", \"esc\"), or modifier combos (\"Ctrl-d\").\n",
    );
    out.push_str("#\n");
    out.push_str("# Some keys shown in hints are terminal conventions (e.g. Ctrl-j for newline)\n");
    out.push_str("# that dux documents but does not control. Set this to false to hide them.\n");
    let _ = writeln!(out, "show_terminal_keys = {}", keys.show_terminal_keys);
    out.push('\n');

    let mut last_section: Option<&str> = None;
    for def in keybindings::BINDING_DEFS {
        let config_name = def.action.config_name();
        // Palette-only actions stay out of the template; a key-scoped action that
        // ships unbound is a commented-out row, and a user who binds it gets a real one.
        let user_bound =
            keybindings::configured_keys(keys, def.action).is_some_and(|combos| !combos.is_empty());
        if def.default_keys.is_empty() && !user_bound {
            if !def.scopes.is_empty() {
                let section = def.action.help_section().unwrap_or("Other");
                if last_section != Some(section) {
                    if last_section.is_some() {
                        out.push('\n');
                    }
                    let _ = writeln!(out, "# -- {section} --");
                    last_section = Some(section);
                }
                let _ = writeln!(out, "# {}", def.action.config_description());
                let _ = writeln!(out, "# {config_name} = []");
            }
            continue;
        }

        let section = def.action.help_section().unwrap_or("Other");
        if last_section != Some(section) {
            if last_section.is_some() {
                out.push('\n');
            }
            let _ = writeln!(out, "# -- {section} --");
            last_section = Some(section);
        }

        // Description comment: dynamic override for actions that reference other keys.
        let desc = if def.action == keybindings::Action::ToggleResizeMode {
            format!(
                "Enter resize mode ({} to resize side panes).",
                bindings.combined_label(
                    keybindings::Action::ResizeGrow,
                    keybindings::Action::ResizeShrink,
                ),
            )
        } else {
            def.action.config_description().to_string()
        };
        let _ = writeln!(out, "# {desc}");

        let key_strs = keybindings::configured_keys(keys, def.action)
            .cloned()
            .unwrap_or_else(|| {
                def.default_keys
                    .iter()
                    .map(|k| keybindings::format_key_for_config(*k))
                    .collect()
            });
        let _ = writeln!(out, "{config_name} = {}", render_string_list(&key_strs));
    }
    out.push('\n');
}

fn render_macros_config(
    out: &mut String,
    macros: &MacrosConfig,
    bindings: &crate::keybindings::RuntimeBindings,
) {
    let macro_key = bindings.label_for(crate::keybindings::Action::OpenMacroBar);
    out.push_str("[macros]\n");
    let _ = writeln!(
        out,
        "# Text macros: press {macro_key} to open the macro bar and select one to send.\n\
         # Each entry is a name mapped to its text and a surface restriction.\n\
         # surface = \"agent\":    only shown when the agent pane is focused.\n\
         # surface = \"terminal\": only shown when the terminal pane is focused.\n\
         # surface = \"both\":     shown on both surfaces.\n\
         # Newlines in text values are translated to Alt+Enter (ESC + CR) so\n\
         # multi-line macros are entered as a single prompt; press Enter yourself\n\
         # to submit afterwards.\n\
         # Macros are listed in the order they are written here. A macro written\n\
         # as its own [macros.<name>] section always comes after every\n\
         # name = {{ ... }} line, so keep all macros in one form to choose any order.",
    );
    if macros.entries.is_empty() {
        out.push_str(
            "# \"Review\" = { text = \"review this code for bugs\", surface = \"agent\" }\n\
             # \"Build\" = { text = \"cargo build --release\", surface = \"terminal\" }\n",
        );
    } else {
        out.push('\n');
        for (name, entry) in &macros.entries {
            let text = escape_toml_string(&entry.text);
            let surface = match entry.surface {
                MacroSurface::Agent => "agent",
                MacroSurface::Terminal => "terminal",
                MacroSurface::Both => "both",
            };
            let _ = writeln!(
                out,
                "\"{}\" = {{ text = \"{}\", surface = \"{}\" }}",
                escape_toml_string(name),
                text,
                surface
            );
        }
    }
}

fn escape_toml_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out
}

fn render_string_list(values: &[String]) -> String {
    let rendered = values
        .iter()
        .map(|value| format!("\"{}\"", escape_toml_string(value)))
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{rendered}]")
}

fn render_provider_configs(out: &mut String, providers: &ProvidersConfig) {
    for (name, config) in &providers.commands {
        render_provider_config(out, name, config);
    }
}

fn render_project_configs(out: &mut String, projects: &[ProjectConfig]) {
    out.push_str(
        "# Projects are mirrored with dux's runtime database.\n\
         # Paths may use $HOME, ${HOME}, or ~ for portability across machines.\n\
         # startup_command runs in each new agent worktree before the provider launches.\n\
         # env defines per-project variables passed to agent and companion terminal PTYs.\n\
         # Values may reference existing environment variables with $VAR or ${VAR}.\n\
         #\n\
         # `id` is generated by dux and is how a project is matched to its agents and\n\
         # worktrees in the database. It must be UNIQUE. If you add a project by hand,\n\
         # do NOT copy an existing block's id: give it a fresh UUID, or delete the id\n\
         # line and let dux generate one on next start. Two projects sharing an id is\n\
         # an identity conflict and dux will refuse to start until you fix it.\n",
    );
    if projects.is_empty() {
        out.push_str(
            "# [[projects]]\n\
             # id = \"00000000-0000-0000-0000-000000000000\"\n\
             # path = \"$HOME/projects/example\"\n\
             # name = \"example\"\n\
             # default_provider = \"codex\"\n\
             # auto_reopen_agents = true\n\
             # startup_command = \"npm install\"\n\
             # env = { EDITOR = \"true\", API_KEY = \"${FOOBAR_API_KEY}\" }\n\n",
        );
        return;
    }

    for project in projects {
        out.push_str("[[projects]]\n");
        let _ = writeln!(out, "id = \"{}\"", escape_toml_string(&project.id));
        let _ = writeln!(out, "path = \"{}\"", escape_toml_string(&project.path));
        if let Some(name) = &project.name {
            let _ = writeln!(out, "name = \"{}\"", escape_toml_string(name));
        }
        if let Some(provider) = &project.default_provider {
            let _ = writeln!(
                out,
                "default_provider = \"{}\"",
                escape_toml_string(provider)
            );
        }
        if let Some(auto_reopen_agents) = project.auto_reopen_agents {
            let _ = writeln!(out, "auto_reopen_agents = {auto_reopen_agents}");
        }
        if let Some(command) = &project.startup_command {
            let _ = writeln!(out, "startup_command = \"{}\"", escape_toml_string(command));
        }
        if !project.env.is_empty() {
            out.push_str("env = { ");
            for (index, (key, value)) in project.env.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                let _ = write!(
                    out,
                    "{} = \"{}\"",
                    toml_edit::Key::new(key.as_str()),
                    escape_toml_string(value)
                );
            }
            out.push_str(" }\n");
        }
        out.push('\n');
    }
}

fn render_env_config(out: &mut String, env: &BTreeMap<String, String>) {
    out.push_str("[env]\n");
    out.push_str(
        "# Environment variables passed to every agent PTY, companion terminal,\n\
         # and startup command. Project-level env overrides keys defined here.\n\
         # Values may reference existing environment variables with $VAR or ${VAR},\n\
         # expanded from dux's own environment when a session is spawned (an unset\n\
         # variable is left alone, so the agent receives the literal text).\n\
         # Secrets: agents inherit dux's environment already, so a variable exported\n\
         # in the shell you launch dux from needs no entry here at all. When you do\n\
         # need one, reference it rather than pasting the value: anything literal is\n\
         # stored in this file and printed by `dux config diff --raw`.\n",
    );
    if env.is_empty() {
        out.push_str(
            "# EDITOR = \"true\"\n\
             # API_KEY = \"${FOOBAR_API_KEY}\"\n\n",
        );
        return;
    }
    for (name, value) in env {
        let _ = writeln!(
            out,
            "{} = \"{}\"",
            toml_edit::Key::new(name.as_str()),
            escape_toml_string(value)
        );
    }
    out.push('\n');
}

fn render_terminal_config(out: &mut String, terminal: &TerminalConfig) {
    out.push_str("[terminal]\n");
    out.push_str(
        "# CLI command dux should use for the companion terminal bound to an agent session.\n",
    );
    let _ = writeln!(
        out,
        "command = \"{}\"",
        escape_toml_string(&terminal.command)
    );
    out.push_str(
        "# Arguments for the companion terminal command. The default [\"-l\"] launches a login\n# shell so your profile, aliases, and prompt are loaded.\n",
    );
    let _ = writeln!(out, "args = {}\n", render_string_list(&terminal.args));
}

fn render_startup_command_terminal_config(
    out: &mut String,
    terminal: &StartupCommandTerminalConfig,
) {
    out.push_str("[startup_command_terminal]\n");
    out.push_str(
        "# Shell used to run project startup commands before launching a new agent.\n\
         # \"$SHELL\" is expanded when the command runs and falls back to /bin/sh if unset.\n",
    );
    let _ = writeln!(
        out,
        "command = \"{}\"",
        escape_toml_string(&terminal.command)
    );
    out.push_str(
        "# Arguments passed before the configured project startup command.\n\
         # The default [\"-l\", \"-c\"] runs a login shell without interactive job-control warnings.\n",
    );
    let _ = writeln!(out, "args = {}\n", render_string_list(&terminal.args));
}

fn render_provider_config(out: &mut String, name: &str, config: &ProviderCommandConfig) {
    // A provider name is free text: `Key::new` quotes it where a bare key would
    // not parse and keeps a newline out of the comment line.
    let key = toml_edit::Key::new(name);
    let _ = writeln!(out, "[providers.{key}]");
    let _ = writeln!(out, "# CLI command for {key} sessions.");
    let _ = writeln!(out, "command = \"{}\"", escape_toml_string(&config.command));
    out.push_str(
        "# Arguments passed to the provider command when launching an interactive PTY session.\n",
    );
    let _ = writeln!(out, "args = {}", render_string_list(&config.args));
    out.push_str(
        "# Optional args dux should use when reconnecting a detached session.\n\
         # Leave this empty for CLIs that do not support cwd/repo-scoped session resume.\n",
    );
    let _ = writeln!(
        out,
        "resume_args = {}",
        render_string_list(config.resume_args.as_deref().unwrap_or(&[]))
    );
    out.push_str(
        "# Optional timeout for resumed sessions that produce no visible output.\n\
         # If resume hangs before rendering anything, dux kills it and retries fresh after this many milliseconds.\n\
         # Set to 0 to disable the timeout.\n",
    );
    let _ = writeln!(
        out,
        "resume_wait_timeout_ms = {}",
        config.resume_wait_timeout_ms.unwrap_or(0)
    );
    if let Some(hint) = &config.install_hint {
        out.push_str("# Hint shown to the user when the provider command is not found on PATH.\n");
        let _ = writeln!(out, "install_hint = \"{}\"", escape_toml_string(hint));
    }
    out.push_str(
        "# Where the mouse wheel and the page scroll keys go over this provider,\n\
         # in the windowed agent pane and in fullscreen alike.\n\
         #   false = dux decides from what the program does: the wheel goes to the\n\
         #           program when it asked for the mouse, and the page keys when it\n\
         #           draws the full window; otherwise they scroll the history dux\n\
         #           keeps for it.\n\
         #   true  = always send the wheel and the page keys to the program.\n",
    );
    let _ = writeln!(
        out,
        "forward_scroll = {}",
        bool::from(config.forward_scroll)
    );
    out.push_str(
        "# What a dragged, dropped or pasted file's path looks like when the web UI\n\
         # writes it into this provider's prompt.\n\
         #\n\
         # You almost certainly do not need to touch this. dux ships the value it\n\
         # measured for each CLI it knows about.\n\
         #\n\
         # A file at:  /home/you/My Project/it's here.png  goes out as\n\
         #   bare               /home/you/My Project/it's here.png\n\
         #   single_quoted      '/home/you/My Project/it'\\''s here.png'\n\
         #   double_quoted      \"/home/you/My Project/it's here.png\"\n\
         #   backslash_escaped  /home/you/My\\ Project/it\\'s\\ here.png\n\
         #\n\
         # Why it varies: the CLIs genuinely differ. Some take the whole pasted string\n\
         # and only strip quotes off it, so quoting buys nothing and corrupts a path\n\
         # with an apostrophe in it. Others lex the text with shell rules and accept it\n\
         # only if it comes out as one word, so an unquoted path with a space is quietly\n\
         # ignored. If a dropped file arrives as plain text instead of attaching, this\n\
         # CLI probably wants it quoted; if the path arrives visibly mangled, with stray\n\
         # quote or backslash characters in it, this CLI probably wants it bare.\n\
         #\n\
         # Known failures, neither fixable from dux's side: single_quoted breaks Claude\n\
         # Code on a path containing an apostrophe, and any form carrying a backslash is\n\
         # mangled by that same CLI's unescaping step. Getting it wrong is not usually\n\
         # a breakage, though: the normal symptom is that the file is\n\
         # not attached automatically and its path is left in the prompt as plain text.\n\
         #\n\
         # This is web-only, which is what the \"web_\" prefix says: in the terminal UI\n\
         # dropping a file on the window is your terminal emulator's job, not dux's. It\n\
         # does not apply to dux's own terminals either, in the web UI or anywhere else:\n\
         # a terminal runs a shell, so its dropped paths are always quoted, whatever this\n\
         # says.\n\
         #\n\
         # An absent key, or a value dux does not recognize, means bare.\n",
    );
    match &config.web_dragdrop_paste {
        Some(value) => {
            let _ = writeln!(
                out,
                "web_dragdrop_paste = \"{}\"",
                escape_toml_string(value)
            );
        }
        None => out.push_str("# web_dragdrop_paste = \"bare\"\n"),
    }
    render_provider_conversation_settings(out, config);
    out.push('\n');
}

/// `words` in a sentence: "a", "a and b", "a, b and c".
fn joined(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        [one] => (*one).to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The widest line of a comment built from the list of CLIs, `# ` included, as wide
/// as the written comments beside it.
const BUILT_COMMENT_WIDTH: usize = 81;

/// `text` as comment lines no wider than [`BUILT_COMMENT_WIDTH`], broken between
/// words, without a final newline.
fn comment_lines(text: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split(' ') {
        match lines.last_mut() {
            Some(line)
                if line.chars().count() + 1 + word.chars().count() <= BUILT_COMMENT_WIDTH =>
            {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(format!("# {word}")),
        }
    }
    lines.join("\n")
}

/// The comment on `cli_variables`, naming each known CLI's own variables.
fn cli_variables_comment() -> String {
    let groups: Vec<String> = KnownCli::ALL
        .iter()
        .filter_map(|cli| own_variables_phrase(*cli))
        .collect();
    comment_lines(&format!(
        "The launched CLI's own variables: {}. A command dux does not recognise gets none \
         of these.",
        groups.join(", ")
    ))
}

/// `cli`'s own variables in a sentence: its beginnings, then the whole names it gets
/// with them, then the CLI's name when its first beginning does not carry it;
/// `None` for a CLI with none.
fn own_variables_phrase(cli: KnownCli) -> Option<String> {
    let (beginnings, names): (Vec<&str>, Vec<&str>) = cli
        .own_variables()
        .iter()
        .copied()
        .partition(|variable| variable.ends_with('*'));
    let mut phrase = match (beginnings.is_empty(), names.is_empty()) {
        (true, true) => return None,
        (true, false) => joined(&names),
        (false, true) => joined(&beginnings),
        (false, false) => format!("{} with {}", joined(&beginnings), joined(&names)),
    };
    let carries_name = beginnings
        .first()
        .is_some_and(|first| first.starts_with(&cli.as_str().to_ascii_uppercase()));
    if !carries_name {
        let _ = write!(phrase, " for {}", cli.display_name());
    }
    Some(phrase)
}

/// The `cli`, `track_conversations`, `track_status` and `approval_hook` keys of a provider
/// block, each with the comment that explains it.
fn render_provider_conversation_settings(out: &mut String, config: &ProviderCommandConfig) {
    let known =
        dux_core::conversation::recognise::named_cli(&config.command, config.cli.as_deref());
    out.push_str(
        "# Which CLI this command runs, for a wrapper script whose name is not the CLI's.\n",
    );
    let names: Vec<&str> = KnownCli::ALL.iter().map(|cli| cli.as_str()).collect();
    let _ = writeln!(out, "# dux knows {}: for a command with", joined(&names));
    out.push_str(
        "# one of those names it asks the command for its version, and builds the command\n\
         # line itself so each tab keeps its own conversation. It never runs a command with\n\
         # any other name to find out, so set this for a wrapper. A value dux does not know\n\
         # means the command runs as configured. Leave it absent to go by the name.\n",
    );
    if let Some(cli) = config.cli_setting() {
        let _ = writeln!(out, "cli = \"{}\"", escape_toml_string(cli));
    } else {
        let example = known.unwrap_or(KnownCli::ALL[0]).as_str();
        let _ = writeln!(out, "# cli = \"{example}\"");
    }
    out.push_str(
        "# Whether each tab of a CLI dux knows keeps its own conversation and reopens it.\n\
         # false runs the CLI like any other command: a start that resumes adds\n\
         # resume_args, which continue the folder's last conversation. A CLI older than the\n\
         # first version dux tracks also runs that way. Absent means true.\n",
    );
    match config.track_conversations {
        Some(value) => {
            let _ = writeln!(out, "track_conversations = {value}");
        }
        None => out.push_str("# track_conversations = true\n"),
    }
    out.push_str(
        "# Whether dux shows each tab's status as its CLI reports it: working, needs you,\n\
         # failed or idle. false keeps only the status dux works out from the screen.\n\
         # Applies to a tab at its next start. Absent means true.\n",
    );
    match config.track_status {
        Some(value) => {
            let _ = writeln!(out, "track_status = {value}");
        }
        None => out.push_str("# track_status = true\n"),
    }
    // A value already written stays, with the comment that explains it, wherever it sits.
    if !known.is_some_and(KnownCli::hook_needs_approval) && config.approval_hook.is_none() {
        return;
    }
    let asking: Vec<&str> = KnownCli::ALL
        .iter()
        .filter(|cli| cli.hook_needs_approval())
        .map(|cli| cli.display_name())
        .collect();
    let asking = joined(&asking);
    let _ = write!(
        out,
        "# {asking} only: whether dux passes {asking} its hook, which reports the conversation\n\
         # at each message. {asking} asks once to approve it. If you decline, dux writes\n"
    );
    out.push_str(
        "# false here and follows the conversation by the window title alone; set it to\n\
         # true to be asked again. Absent means true.\n",
    );
    match config.approval_hook {
        Some(value) => {
            let _ = writeln!(out, "approval_hook = {value}");
        }
        None => out.push_str("# approval_hook = true\n"),
    }
}

/// Whether `binding` is a key dux understands: the one parser both
/// [`validate_keys`] and the start check read a binding with.
pub(crate) fn binding_is_understood(binding: &str) -> bool {
    crokey::parse(&keybindings::normalize_key_string(binding)).is_ok()
}

/// The sentence for a binding `action` does not understand, placed by its line
/// when `at` is known; it never repeats the binding, which may be a pasted token.
fn not_a_key_sentence(action: &str, at: Option<usize>) -> String {
    match at {
        Some(line) => {
            format!(
                "[keys] the binding on line {line} for action {action} is not a key dux understands"
            )
        }
        None => format!("[keys] a binding for action {action} is not a key dux understands"),
    }
}

/// Validates the `[keys]` section, returning the problems joined; a global
/// binding that shadows a pane's is only a warning.
pub(crate) fn validate_keys(keys: &KeysConfig) -> Result<(), String> {
    let problems = key_binding_problems(keys, &|_| None);
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

/// Every binding that loads but never runs, named by its actions: shadowed pane
/// actions, unsendable chords, and defaults left unbound by a taken key; all warn.
pub(crate) fn key_binding_warnings(
    keys: &KeysConfig,
    extended_keys: dux_core::config::ExtendedKeysMode,
) -> Vec<String> {
    let shadowed = keybindings::detect_conflicts(keys)
        .into_iter()
        .filter(|conflict| conflict.kind == keybindings::ConflictKind::Shadowed)
        .map(|conflict| {
            format!(
                "[keys] {pane} never runs on its key in the {scope}: the global {global} binds \
                 the same key and is answered first; give one of them a different key in [keys]",
                pane = conflict.action_b,
                global = conflict.action_a,
                scope = conflict.scope.display_name(),
            )
        });
    let unmatchable = keybindings::unmatchable_interactive_bindings(keys)
        .into_iter()
        .map(move |action| {
            let scope = keybindings::BindingScope::Interactive.display_name();
            match extended_keys {
                dux_core::config::ExtendedKeysMode::Auto
                | dux_core::config::ExtendedKeysMode::On => {
                    format!(
                        "[keys] a key bound to {action} cannot be matched in {scope} on a \
                         terminal without extended keys: a classic terminal sends no bytes of \
                         its own for that chord while you type into a pane. It works when your \
                         terminal or tmux sends extended keys ([ui] extended_keys); otherwise \
                         give it a different key in [keys]"
                    )
                }
                dux_core::config::ExtendedKeysMode::Off => format!(
                    "[keys] a key bound to {action} cannot be matched in {scope}: extended keys \
                     are off ([ui] extended_keys), and a classic terminal sends no bytes of its \
                     own for that chord while you type into a pane; give it a different key in \
                     [keys]"
                ),
            }
        });
    shadowed
        .chain(unmatchable)
        .chain(keybindings::late_default_warnings(keys))
        .collect()
}

/// Every problem with the bindings, each named by its action and never repeating
/// a binding, which may be a pasted token; `line_of` places one by its line.
fn key_binding_problems(keys: &KeysConfig, line_of: &dyn Fn(&str) -> Option<usize>) -> Vec<String> {
    let mut problems = Vec::new();
    for (name, key_strs) in &keys.bindings {
        let valid = keybindings::BINDING_DEFS
            .iter()
            .any(|d| d.action.config_name() == name);
        if !valid {
            problems.push(format!("[keys] unknown action: \"{name}\""));
        } else if !key_strs
            .iter()
            .all(|binding| binding_is_understood(binding))
        {
            problems.push(not_a_key_sentence(name, line_of(name)));
        }
    }
    // Conflicts are judged once every binding is a key dux understands.
    if !problems.is_empty() {
        return problems;
    }
    let placed = |action: &str| {
        if keys.bindings.contains_key(action) {
            match line_of(action) {
                Some(line) => format!("{action} (line {line})"),
                None => action.to_string(),
            }
        } else {
            format!("{action} (its default key)")
        }
    };
    for conflict in keybindings::detect_conflicts(keys)
        .into_iter()
        .filter(|conflict| conflict.kind == keybindings::ConflictKind::Collision)
    {
        problems.push(format!(
            "[keys] two actions bind the same key: {} and {} in the {}; give one of them a \
             different key in [keys]",
            placed(conflict.action_a),
            placed(conflict.action_b),
            conflict.scope.display_name(),
        ));
    }
    problems
}

#[cfg(test)]
#[expect(
    deprecated,
    reason = "the tests call the deprecated save_config wrapper directly to verify its behaviour"
)]
mod tests {
    use dux_core::config::ExtendedKeysMode;
    use indexmap::IndexMap;

    use super::*;

    /// Render config using default keybinding labels (for tests that don't need custom bindings).
    fn render_config_default(config: &Config) -> String {
        let bindings =
            crate::keybindings::RuntimeBindings::from_keys_config(&KeysConfig::default());
        render_config(config, &bindings)
    }

    // -----------------------------------------------------------------------
    // dux config restore-docs
    //
    // The fixture is a copy of a real user's config.toml (209 lines, 64
    // settings, zero comments), the exact shape this feature exists for: a file
    // born through the plain writer, which the comment-preserving patch path
    // then carried forward forever without ever adding the documentation back.
    // -----------------------------------------------------------------------

    fn bare_user_config() -> String {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/bare_user_config.toml"
        );
        std::fs::read_to_string(path).expect("read bare user config fixture")
    }

    #[test]
    fn the_fixture_really_is_undocumented() {
        // If this ever fails, the fixture stopped being the thing under test and
        // every assertion below is measuring nothing.
        let raw = bare_user_config();
        assert!(
            !raw.contains('#'),
            "fixture must contain zero comments, or it is not a bare config"
        );
    }

    /// The config file is the documentation, so the three rotation settings must
    /// arrive explained: what they do, their defaults, the numbered naming, and
    /// that a reload picks them up.
    #[test]
    fn the_canonical_template_documents_log_rotation() {
        let rendered = render_default_config();
        assert!(rendered.contains("max_bytes = 10485760"));
        assert!(rendered.contains("keep = 5"));
        assert!(rendered.contains("compress = true"));
        for phrase in [
            "Rotation is by SIZE only",
            "Set to 0 to never rotate",
            "dux.log.1",
            "dux.log.2",
            "dux.log.1.gz",
            "rotate and throw the old log away",
            "applies all three of these at the next line written",
            "A line is always\n# written whole",
            "Values above 1000 are clamped",
            "A symlink here is followed once at startup",
        ] {
            assert!(
                rendered.contains(phrase),
                "the rendered [logging] block never says {phrase:?}"
            );
        }
    }

    /// The config file is the documentation, so each comment must state the rule
    /// the code applies: the leading branch is left out of PR history, a drag
    /// keeps the right pane in its range, and font names keep ASCII only.
    #[test]
    fn the_canonical_template_states_the_branch_width_and_font_rules() {
        let rendered = render_default_config();
        for phrase in [
            "The project's leading branch is\n# never one of them",
            "right (files/diff) pane (14-50)",
            "Only ASCII letters, digits, spaces",
            "One pool serves an agent's, a project's and a",
        ] {
            assert!(
                rendered.contains(phrase),
                "the template never says {phrase:?}"
            );
        }
        for stale in [
            "The project's default branch is\n# never one of them",
            "(5-80)",
            "the standalone scratch-terminal stream",
        ] {
            assert!(
                !rendered.contains(stale),
                "the template still says {stale:?}"
            );
        }
    }

    /// A config written before rotation existed must load unchanged rather than
    /// failing on the missing keys.
    #[test]
    fn a_logging_block_without_the_rotation_keys_takes_the_defaults() {
        let parsed: Config = toml::from_str(
            r#"
            [logging]
            level = "debug"
            path = "elsewhere.log"
            "#,
        )
        .expect("an older [logging] block must still parse");
        assert_eq!(parsed.logging.level, "debug");
        assert_eq!(parsed.logging.path, "elsewhere.log");
        assert_eq!(
            parsed.logging.max_bytes,
            dux_core::config::DEFAULT_LOG_MAX_BYTES
        );
        assert_eq!(parsed.logging.keep, dux_core::config::DEFAULT_LOG_KEEP);
        assert!(parsed.logging.compress);
    }

    #[test]
    fn restore_docs_adds_comments_to_a_bare_config() {
        let raw = bare_user_config();
        let restored = restore_documentation(&raw).expect("restore");

        assert!(
            restored.text.contains('#'),
            "restored config gained no comments"
        );
        // Not just a stray comment: the file must actually be documented. The
        // canonical renderer emits a comment for essentially every setting.
        let comment_lines = restored
            .text
            .lines()
            .filter(|l| l.trim_start().starts_with('#'))
            .count();
        assert!(
            comment_lines > 100,
            "expected a thoroughly documented file, got {comment_lines} comment lines"
        );
    }

    #[test]
    fn restore_docs_keeps_every_value_from_a_bare_config() {
        let raw = bare_user_config();
        let before: Config = toml::from_str(&raw).expect("fixture parses");
        let restored = restore_documentation(&raw).expect("restore");
        let after: Config = toml::from_str(&restored.text).expect("restored parses");

        // The whole settings tree, compared as one value, EXCEPT the two places
        // the canonical template deliberately materializes an implicit default.
        // Normalizing those two and then comparing everything else is a much
        // stronger check than a handful of spot assertions.
        let mut normalized = after.clone();
        normalized.keys.bindings = before.keys.bindings.clone();
        for (name, provider) in &mut normalized.providers.commands {
            if before.providers.commands[name]
                .resume_wait_timeout_ms
                .is_none()
                && provider.resume_wait_timeout_ms == Some(0)
            {
                provider.resume_wait_timeout_ms = None;
            }
        }
        assert_eq!(normalized, before, "restore changed a setting");

        // The two materialized defaults must be semantically neutral.
        // 1. `[keys]` gains every default binding: an absent binding already
        //    MEANS the default, so writing it changes nothing about behaviour.
        //    It just makes the file say that rebinding is possible.
        let default_bindings = render_config_default(&Config::default());
        for action in ["quit", "new_agent", "open_palette"] {
            assert!(
                after.keys.bindings.contains_key(action),
                "[keys] should have been materialized with {action}"
            );
            assert!(
                default_bindings.contains(action),
                "sanity: {action} is a real default binding"
            );
        }
        // 2. `resume_wait_timeout_ms` is written as 0 where it was absent, and
        //    the engine treats None and 0 identically (both disable the hung
        //    -resume window).
        assert_eq!(
            after.providers.commands["claude"].resume_wait_timeout_ms,
            Some(0)
        );
        assert_eq!(
            after.providers.commands["opencode"].resume_wait_timeout_ms,
            Some(3000),
            "a real, non-default timeout must be carried through unchanged"
        );

        // And spelled out for the categories of real user data, so a failure says
        // WHICH kind of data was lost.
        assert_eq!(after.projects.len(), 6);
        assert_eq!(
            after.projects[0].id, "f4f758b6-daf9-4116-bc55-025fddbe1822",
            "a project's generated identifier must survive"
        );
        assert_eq!(after.projects[0].name.as_deref(), Some("dux"));

        // Macros, including a multi-line body.
        assert_eq!(after.macros.entries.len(), 8);
        let multiline = after
            .macros
            .entries
            .get("Create a Pull Request")
            .expect("multi-line macro survives");
        assert!(
            multiline.text.contains('\n'),
            "the macro body lost its newlines"
        );
        assert!(
            multiline
                .text
                .contains("Example line 2 of the placeholder body"),
            "a later line of the multi-line body was lost: {:?}",
            multiline.text
        );

        // Providers with their argument lists, including a user-added provider
        // that is not one of dux's defaults.
        let claude = after.providers.commands.get("claude").expect("claude");
        assert_eq!(
            claude.resume_args.as_deref(),
            Some(&["--continue".to_string()][..])
        );
        assert!(
            after.providers.commands.contains_key("cline"),
            "a user-added provider must survive"
        );

        // Free-form values that are easy to mangle when re-rendering.
        assert_eq!(after.server.title, "dux @ workstation");
        assert_eq!(
            after.defaults.start_directory.as_deref(),
            Some("/home/user/code")
        );
    }

    #[test]
    fn restore_docs_drops_orphaned_sections_and_reports_them() {
        let raw = bare_user_config();
        assert!(raw.contains("[auth]"), "fixture precondition");
        assert!(raw.contains("[server.acme]"), "fixture precondition");

        let restored = restore_documentation(&raw).expect("restore");

        assert!(
            !restored.text.contains("[auth]"),
            "orphaned [auth] survived"
        );
        assert!(
            !restored.text.contains("acme"),
            "orphaned [server.acme] survived"
        );
        // Reported, not silent.
        assert_eq!(restored.dropped, vec!["auth", "server.acme"]);
    }

    #[test]
    fn restore_docs_preserves_unknown_keys_that_are_not_on_the_drop_list() {
        let raw = bare_user_config();
        // The fixture carries three retired [server] keys that are NOT on the
        // drop list. They must be carried over, not quietly deleted.
        for key in [
            "listen_addrs",
            "insecure_allow_remote",
            "dangerously_listen_http",
        ] {
            assert!(raw.contains(key), "fixture precondition: {key}");
        }

        let restored = restore_documentation(&raw).expect("restore");

        for key in [
            "listen_addrs",
            "insecure_allow_remote",
            "dangerously_listen_http",
        ] {
            assert!(
                restored.text.contains(key),
                "unknown key {key} was dropped:\n{}",
                restored.text
            );
        }
        // Reported by line: a key the schema does not know is never named.
        assert!(
            restored
                .preserved
                .iter()
                .any(|path| path.starts_with("the entry on line") && path.ends_with("of [server]")),
            "preserved list: {:?}",
            restored.preserved
        );
        assert!(
            !restored
                .preserved
                .iter()
                .any(|path| path.contains("listen_addrs")),
            "preserved list: {:?}",
            restored.preserved
        );
    }

    #[test]
    fn restore_docs_refuses_an_unparseable_config() {
        let broken = "[server]\nport = = 8080\n[[[nope\n";
        let err = restore_documentation(broken).expect_err("must refuse");
        let message = format!("{err:#}");
        assert!(
            message.contains("not valid TOML"),
            "the refusal must say why: {message}"
        );
    }

    #[test]
    fn restore_docs_refuses_a_config_that_is_valid_toml_but_not_a_dux_config() {
        // Valid TOML, wrong types. Regenerating from defaults here would wipe
        // the user's real settings, so this must refuse too.
        let wrong = "[server]\nport = \"not a number\"\n";
        let err = restore_documentation(wrong).expect_err("must refuse");
        let message = format!("{err:#}");
        assert!(
            message.contains("not as a dux config"),
            "the refusal must say why: {message}"
        );
    }

    #[test]
    fn restore_docs_keeps_names_that_are_not_bare_keys() {
        let raw = "[env]\n\"MY KEY\" = \"sk-live-123\"\n\"A.B\" = \"two\"\n\n\
                   [providers.\"my cli\"]\ncommand = \"my-cli\"\n\n\
                   [[projects]]\nid = \"p1\"\npath = \"/tmp/p\"\n\
                   env = { \"TOKEN X\" = \"sk-proj-456\" }\n";
        let restored = restore_documentation(raw).expect("restore");
        let after: Config = toml::from_str(&restored.text).expect("restored parses");
        assert_eq!(after.env["MY KEY"], "sk-live-123");
        assert_eq!(after.env["A.B"], "two");
        assert_eq!(after.providers.commands["my cli"].command, "my-cli");
        assert_eq!(after.projects[0].env["TOKEN X"], "sk-proj-456");
    }

    #[test]
    fn restore_docs_is_a_noop_on_an_already_canonical_config() {
        // The existing behaviour must not regress: a file the canonical renderer
        // produced is already fully documented, so there is nothing to restore.
        let raw = render_config_default(&Config::default());
        let restored = restore_documentation(&raw).expect("restore");
        assert!(
            restored.is_noop(&raw),
            "a canonical config should restore to itself"
        );
        assert_eq!(restored.dropped, Vec::<String>::new());
        assert_eq!(restored.preserved, Vec::<String>::new());
    }

    #[test]
    fn restore_docs_is_idempotent() {
        let raw = bare_user_config();
        let once = restore_documentation(&raw).expect("first restore");
        let twice = restore_documentation(&once.text).expect("second restore");
        assert_eq!(
            twice.text, once.text,
            "restoring twice must not keep changing the file"
        );
        assert!(
            twice.dropped.is_empty(),
            "the orphans were already dropped the first time"
        );
    }

    #[test]
    fn a_config_created_through_the_core_writer_is_born_documented() {
        // `save_config_with` is the path the WEB uses (`dux serve` bootstrap
        // project-sync). A bare document written when the file is missing stays
        // bare forever, because the later patch path preserves comments but
        // never ADDS them.
        install_canonical_renderer();

        let dir = tempfile::TempDir::new().expect("tempdir");
        let config_path = dir.path().join("config.toml");
        assert!(!config_path.exists());

        let mut config = Config::default();
        config.projects.push(ProjectConfig {
            id: "project-1".to_string(),
            path: "/home/user/project".to_string(),
            name: Some("test".to_string()),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::new(),
        });

        dux_core::config_write::save_config_with(
            &config_path,
            &config,
            dux_core::config_write::Durability::NoFsync,
        )
        .expect("save");

        let written = std::fs::read_to_string(&config_path).expect("read back");
        let comment_lines = written
            .lines()
            .filter(|l| l.trim_start().starts_with('#'))
            .count();
        assert!(
            comment_lines > 100,
            "a freshly created config must be documented, got {comment_lines} comment lines"
        );
        // And it is still a correct config, not just prose.
        let parsed: Config = toml::from_str(&written).expect("reparse");
        assert_eq!(parsed.projects.len(), 1);
        assert_eq!(parsed.projects[0].id, "project-1");
    }

    #[test]
    fn a_restored_config_keeps_its_comments_through_an_ordinary_save() {
        // The other half of the story: restoring the documentation is worthless
        // if the very next save strips it again. The patch path is
        // comment-preserving, and this proves it end to end on a RESTORED file.
        let raw = bare_user_config();
        let restored = restore_documentation(&raw).expect("restore");

        let dir = tempfile::TempDir::new().expect("tempdir");
        let config_path = dir.path().join("config.toml");
        std::fs::write(&config_path, &restored.text).expect("seed restored config");

        // An ordinary value change, saved the way the app saves.
        let mut config: Config = toml::from_str(&restored.text).expect("parse restored");
        config.ui.left_width_pct = 31;
        dux_core::config_write::patch_config_file_with(
            &config_path,
            &config,
            dux_core::config_write::Durability::NoFsync,
        )
        .expect("patch");

        let after = std::fs::read_to_string(&config_path).expect("read back");
        let parsed: Config = toml::from_str(&after).expect("reparse");
        assert_eq!(
            parsed.ui.left_width_pct, 31,
            "the value change did not land"
        );
        // The documentation survived the save.
        let comment_lines = after
            .lines()
            .filter(|l| l.trim_start().starts_with('#'))
            .count();
        assert!(
            comment_lines > 100,
            "an ordinary save stripped the restored documentation ({comment_lines} left)"
        );
        // And so did the user's real data.
        assert_eq!(parsed.projects.len(), 6);
        assert_eq!(parsed.macros.entries.len(), 8);
    }

    #[test]
    fn every_empty_table_in_a_fresh_config_ships_an_example() {
        // A user who has no projects, no macros, and no env must still be able
        // to learn the syntax from the file itself, without leaving it.
        let rendered = render_config_default(&Config::default());
        let config: Config = toml::from_str(&rendered).expect("fresh config parses");
        assert!(config.env.is_empty(), "precondition: [env] is empty");
        assert!(config.macros.entries.is_empty(), "precondition: no macros");
        assert!(config.projects.is_empty(), "precondition: no projects");

        // Each empty table is followed by a commented example of its own shape.
        assert!(
            rendered.contains("# EDITOR = \"true\""),
            "[env] has no example"
        );
        assert!(
            rendered.contains("# \"Review\" = { text ="),
            "[macros] has no example"
        );
        assert!(
            rendered.contains("# [[projects]]"),
            "[[projects]] has no example"
        );
        // An empty LIST is the same dead end: allowed_hosts = [] teaches nothing
        // about what may go in it.
        assert!(
            rendered.contains("allowed_hosts = []"),
            "precondition: allowed_hosts is empty by default"
        );
        assert!(
            rendered.contains("#   allowed_hosts = ["),
            "allowed_hosts has no example of the list format"
        );
    }

    #[test]
    fn changes_pane_comment_names_the_web_header_show_button() {
        // Hiding the pane on the web unmounts its actions menu with it, so the
        // config comment must also name the reopen control that survives the
        // hide: the show button in the web header. The config file is the
        // documentation; a comment pointing only at a vanished menu strands
        // the user it is written for.
        let rendered = render_config_default(&Config::default());
        assert!(
            rendered.contains("# show button in the web header (show)."),
            "the show_changes_pane comment must name the web header's show button, got:\n{rendered}"
        );
    }

    #[test]
    fn rendered_server_section_is_local_only() {
        let toml = render_default_config();
        assert!(toml.contains("host = \"127.0.0.1\""));
        assert!(toml.contains("allowed_hosts"));
        assert!(!toml.contains("[server.acme]"));
        assert!(!toml.contains("listen_addrs"));
        assert!(!toml.contains("[auth]"));
    }

    /// The config file is the documentation, and this setting starts a network
    /// listener behind the user's back for as long as the TUI runs. Its comment
    /// therefore has to carry four things: what it does, the trust consequence,
    /// what happens when two devices want the same terminal, and how to turn it
    /// off again.
    ///
    /// There is deliberately NO experimental marker to require: the TUI takes
    /// part in the ownership model, so the comment describes one driver at a time
    /// rather than warning about a redraw fight.
    /// No serve-related comment still says there is no login: the password
    /// exists, and the comments are the documentation.
    #[test]
    fn no_comment_says_there_is_no_login() {
        let toml = render_default_config().to_lowercase();
        for stale in ["no login", "login gate", "is refused with a page"] {
            assert!(!toml.contains(stale), "{stale}");
        }
        let tailscale = render_default_config();
        assert!(tailscale.contains("On \"no\" dux cannot"), "{tailscale}");
    }

    #[test]
    fn serve_while_tui_comment_states_what_trust_ownership_and_how_to_stop() {
        let toml = render_default_config();
        assert!(
            toml.contains("serve_while_tui = false"),
            "the setting must be in the template, off by default:\n{toml}"
        );
        let comment = toml
            .split("serve_while_tui = false")
            .next()
            .expect("the rendered template is split by the key")
            .to_lowercase();
        for needle in [
            // what it does
            "keeps running",
            // the trust consequence
            "anyone who can reach it",
            // what happens when two devices want the same terminal
            "take over",
            // how to stop it
            "stop-background-server",
        ] {
            assert!(
                comment.contains(needle),
                "the serve_while_tui comment must mention {needle:?}:\n{comment}"
            );
        }
        assert!(
            !toml.contains("take-over-terminal"),
            "the palette command is gone, so the template must not still send \
             users to it:\n{toml}"
        );
    }

    #[test]
    fn ensure_config_rejects_non_ip_host() {
        let mut config = Config::default();
        config.server.host = "example.com".to_string();
        let err =
            dux_core::config::start_check(&config).expect_err("a non-IP host must be rejected");
        assert!(
            err.to_string().contains("example.com"),
            "the error must name the bad host: {err}"
        );
    }

    #[test]
    fn ensure_config_accepts_ip_hosts() {
        let mut config = Config::default();
        config.server.host = "0.0.0.0".to_string();
        dux_core::config::start_check(&config).expect("0.0.0.0 is a valid host");
        config.server.host = "127.0.0.1".to_string();
        dux_core::config::start_check(&config).expect("loopback is a valid host");
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one assertion per line the default config must carry"
    )]
    fn default_config_is_commented_and_complete() {
        let rendered = render_default_config();
        assert!(rendered.contains("# dux configuration"));
        assert!(rendered.contains("[defaults]"));
        assert!(rendered.contains("provider = \"claude\""));
        assert!(rendered.contains("enable_randomized_pet_name_by_default = false"));
        assert!(rendered.contains("pull_before_creating_agent_by_default = true"));
        assert!(rendered.contains("copy_uncommitted_changes_by_default = false"));
        assert!(!rendered.contains("prompt_for_name"));
        assert!(rendered.contains("[providers.claude]"));
        assert!(rendered.contains("[providers.codex]"));
        assert!(rendered.contains("[providers.copilot]"));
        assert!(
            !rendered.contains("oneshot_args"),
            "the removed AI-commit oneshot keys must no longer be rendered"
        );
        assert!(
            !rendered.contains("oneshot_output"),
            "the removed AI-commit oneshot keys must no longer be rendered"
        );
        assert!(rendered.contains("resume_args = "));
        assert!(rendered.contains("[terminal]"));
        assert!(rendered.contains("command = "));
        assert!(rendered.contains("args = []"));
        assert!(rendered.contains("[startup_command_terminal]"));
        assert!(rendered.contains("command = \"$SHELL\""));
        assert!(rendered.contains("args = [\"-l\", \"-c\"]"));
        assert!(rendered.contains("[ui]"));
        assert!(rendered.contains("agent_scrollback_lines = 10000"));
        assert!(rendered.contains("pr_poll_interval_seconds = 180"));
        assert!(rendered.contains("empty_project_separator_min_projects = 5"));
        assert!(rendered.contains("copy_on_select = true"));
        assert!(rendered.contains("drag_selects_text = true"));
        assert!(rendered.contains("terminal_font_family = \"\""));
        assert!(rendered.contains("terminal_font_size = 14"));
        assert!(rendered.contains("compose_bar = \"auto\""));
        assert!(rendered.contains(
            "# Extended keys in the terminal UI: let dux tell apart keys a classic terminal\n"
        ));
        assert!(rendered.contains(
            "#   set -s extended-keys-format csi-u\n# Takes effect the next time the terminal UI starts."
        ));
        assert!(rendered.contains("extended_keys = \"auto\""));
        assert!(rendered.contains("mobile_accessory_bar = true"));
        assert!(rendered.contains("attention_grace_seconds = 3"));
        assert!(rendered.contains("hint_toast_limit = 12"));
        assert!(rendered.contains("auto_reopen_agents = false"));
        assert!(rendered.contains("always_show_tab_strip = false"));
        assert!(rendered.contains("attention_indicator = true"));
        assert!(rendered.contains("attention_on_bell = true"));
        // The two first-load screens are on by default, so both opt-outs render
        // false. Keep the negative names exactly as spelled.
        assert!(rendered.contains("disable_automated_welcome_screen = false"));
        assert!(rendered.contains("disable_release_notes = false"));
        assert!(rendered.contains("staged_pane_height_pct = "));
        assert!(rendered.contains("commit_pane_height_pct = "));
        assert!(rendered.contains("[capabilities]"));
        assert!(rendered.contains("terminal_identity = \"auto\""));
        assert!(rendered.contains("passthrough = true"));
        assert!(rendered.contains("clipboard_passthrough = \"focused\""));
        assert!(rendered.contains("hyperlinks = true"));
        assert!(rendered.contains("web_notifications = true"));
        assert!(rendered.contains("[editor]"));
        assert!(rendered.contains("default = \"cursor\""));
        assert!(rendered.contains("[server]"));
        assert!(rendered.contains("host = \"127.0.0.1\""));
        assert!(rendered.contains("port = 3890"));
        assert!(rendered.contains("tailscale = \"auto\""));
        assert!(rendered.contains("allowed_hosts = []"));
        assert!(
            !rendered.contains("bind = "),
            "renderer must not emit the deprecated bind key"
        );
        assert!(!rendered.contains("listen_addrs"));
        assert!(!rendered.contains("insecure_allow_remote"));
        assert!(!rendered.contains("dangerously_listen_http"));
        assert!(rendered.contains("color = \"auto\""));
        assert!(rendered.contains("access_log = true"));
        assert!(rendered.contains("log_viewer_lines = 2000"));
        assert!(rendered.contains("log_path = \"server.log\""));
        assert!(rendered.contains("log_max_bytes = 10485760"));
        assert!(rendered.contains("log_keep = 5"));
        assert!(rendered.contains("log_compress = true"));
        assert!(rendered.contains("qr_codes = true"));
        assert!(rendered.contains("serve_while_tui = false"));
        assert!(rendered.contains("max_websocket_events_connections = 32"));
        assert!(rendered.contains("max_websocket_agent_connections = 32"));
        assert!(rendered.contains("max_websocket_terminal_connections = 64"));
        assert!(rendered.contains("max_websocket_tab_connections = 64"));
        assert!(rendered.contains("search_index_max_files = 50000"));
        assert!(rendered.contains("plain_folder_line_count_max_bytes = 1048576"));
        assert!(rendered.contains("tree_list_max_concurrency = 8"));
        assert!(rendered.contains("release_notes_max_concurrency = 2"));
        assert!(rendered.contains("file_drop_max_bytes = 104857600"));
        assert!(rendered.contains("file_drop_max_concurrency = 2"));
        assert!(rendered.contains("replay_wait_seconds = 8"));
        assert!(rendered.contains("reconnect_backoff_cap_seconds = 10"));
        assert!(rendered.contains("heartbeat_seconds = 15"));
        assert!(rendered.contains("heartbeat_deadline_seconds = 30"));
        assert!(rendered.contains("pty_send_timeout_seconds = 60"));
        assert!(rendered.contains("reconnect_attempts = 8"));
        assert!(rendered.contains("reconnect_attempt_timeout_seconds = 10"));
        assert!(rendered.contains("changes_request_timeout_seconds = 30"));
        assert!(rendered.contains("new_agent_request_timeout_seconds = 30"));
        assert!(rendered.contains("agent_tabs_max = 20"));
        assert!(rendered.contains("title = \"dux\""));
        // Assert the active key (not a commented-out line) so a regression that
        // emits favicon only as a comment is caught.
        assert!(rendered.lines().any(|l| l.trim() == "favicon = \"\""));
        // The favicon comment documents the curated tint set (recolors a flat duck
        // silhouette), not the removed hex/URL inputs.
        assert!(rendered.contains("curated tint colors"));
        assert!(rendered.contains("duck silhouette in the browser tab"));
        assert!(!rendered.contains("863bff"));
        assert!(!rendered.contains("[auth]"));
        assert!(!rendered.contains("[server.acme]"));
        assert!(rendered.contains("[keys]"));
        assert!(rendered.contains("show_terminal_keys = true"));
        assert!(rendered.contains("move_down = "));
        assert!(rendered.contains("quit = "));
        assert!(
            !rendered.contains("commit_prompt"),
            "the removed AI-commit prompt key must no longer be rendered"
        );
    }

    /// A key-scoped action that SHIPS unbound (tab 4, under the legacy
    /// Ctrl-4/Ctrl-\ identity) must still be discoverable from the
    /// config file: it renders as a commented-out row with its description.
    /// Palette-only actions (no key scopes) stay out of [keys] entirely.
    #[test]
    fn render_keys_documents_shipped_unbound_actions_as_commented_rows() {
        let config = Config::default();
        let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&config.keys);
        let rendered = render_config(&config, &bindings);

        // Derived rather than hardcoded: the population of default-unbound
        // actions changes, and the rule is about all of them, not about a list
        // kept in step by hand.
        let unbound: Vec<&str> = keybindings::BINDING_DEFS
            .iter()
            .filter(|d| d.default_keys.is_empty() && !d.scopes.is_empty())
            .map(|d| d.action.config_name())
            .collect();
        assert!(
            unbound.contains(&"select_tab_4"),
            "fixture: select_tab_4 ships unbound (Ctrl-4 is Ctrl-\\ under the legacy protocol)"
        );
        for name in unbound {
            assert!(
                rendered
                    .lines()
                    .any(|l| l.trim() == format!("# {name} = []")),
                "unbound key-scoped action {name} must appear as a commented row"
            );
            assert!(
                !rendered
                    .lines()
                    .any(|l| l.trim().starts_with(&format!("{name} ="))),
                "an unbound action must not be written as an ACTIVE row"
            );
        }
        // Palette-only (scope-less) actions never reach [keys].
        assert!(
            !rendered.contains("manage_projects"),
            "palette-only actions must stay out of the [keys] section"
        );
    }

    /// The config file is the documentation, so the standalone-agent key is a
    /// real row with both its defaults, filed under the pane it acts in rather
    /// than swept into "Other".
    #[test]
    fn render_keys_documents_the_standalone_agent_key() {
        let config = Config::default();
        let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&config.keys);
        let rendered = render_config(&config, &bindings);

        assert!(
            rendered
                .lines()
                .any(|l| l.trim() == r#"new_standalone_agent = ["s", "ctrl-s"]"#),
            "the standalone agent key must render as a real row"
        );
        // The template groups by help section, so the nearest preceding header
        // is where a reader will look for the row. "Other" is where an action
        // with no help section lands, and that is the wrong shelf for a key
        // the agents pane names in its footer.
        let mut section = "";
        for line in rendered.lines() {
            let line = line.trim();
            if let Some(name) = line
                .strip_prefix("# -- ")
                .and_then(|n| n.strip_suffix(" --"))
            {
                section = name;
            }
            if line.starts_with("new_standalone_agent =") {
                break;
            }
        }
        assert_eq!(
            section, "Projects pane",
            "the standalone agent key must be filed under the pane it acts in"
        );
    }

    /// A user who bound one of the shipped-unbound actions gets a real,
    /// uncommented row carrying their keys.
    #[test]
    fn render_keys_writes_a_real_row_for_a_user_bound_unbound_default() {
        let mut config = Config::default();
        config
            .keys
            .bindings
            .insert("select_tab_4".to_string(), vec!["alt-4".to_string()]);
        let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&config.keys);
        let rendered = render_config(&config, &bindings);
        assert!(
            rendered
                .lines()
                .any(|l| l.trim() == "select_tab_4 = [\"alt-4\"]"),
            "a user-bound action must render as an active row; got:\n{}",
            rendered
                .lines()
                .filter(|l| l.contains("select_tab_4"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn validate_keys_accepts_valid_config() {
        let keys = KeysConfig::default();
        assert!(validate_keys(&keys).is_ok());
    }

    /// The start check places a binding that is not a key by its line and
    /// its action, in every way `[keys]` can be written, and never repeats it.
    #[test]
    fn a_binding_that_is_not_a_key_is_placed_by_its_line_and_action() {
        for (raw, line) in [
            ("[keys]\nquit = [\"zzTOKEN x\"]\n", 2),
            (
                "[keys]\nopen_palette = [\"ctrl-p\"]\nquit = [\"ctrl-q\", \"zzTOKEN x\"]\n",
                3,
            ),
            ("keys = { quit = [\"zzTOKEN x\"] }\n", 1),
            ("keys.quit = [\"zzTOKEN x\"]\n", 1),
        ] {
            let problems = keys_start_problems(raw);
            assert_eq!(
                problems,
                vec![format!(
                    "[keys] the binding on line {line} for action quit is not a key dux understands"
                )],
                "{raw}"
            );
        }
    }

    #[test]
    fn validate_keys_rejects_bad_key() {
        let mut keys = KeysConfig::default();
        keys.bindings
            .insert("quit".to_string(), vec!["badkey!!!".to_string()]);
        let error = validate_keys(&keys).unwrap_err();
        // Named by its action, never repeated: the value may be a token.
        assert_eq!(
            error,
            "[keys] a binding for action quit is not a key dux understands"
        );
    }

    #[test]
    fn validate_keys_rejects_unknown_action() {
        let mut keys = KeysConfig::default();
        keys.bindings
            .insert("nonexistent_action".to_string(), vec!["q".to_string()]);
        let result = validate_keys(&keys);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("nonexistent_action"));
    }

    /// The two terminal-tab actions are bound under the names a user types.
    #[test]
    fn the_terminal_tab_actions_bind_under_their_typed_names() {
        for name in ["add_terminal_tab", "close_terminal_tabs"] {
            let mut keys = KeysConfig::default();
            keys.bindings
                .insert(name.to_string(), vec!["ctrl-k".to_string()]);
            assert!(validate_keys(&keys).is_ok(), "{name} is a known action");
        }
        for name in ["new_terminal_row_tab", "close_terminal_row"] {
            let mut keys = KeysConfig::default();
            keys.bindings
                .insert(name.to_string(), vec!["ctrl-k".to_string()]);
            assert!(validate_keys(&keys).is_err(), "{name} is no longer a name");
        }
    }

    #[test]
    fn render_config_omits_legacy_projects() {
        let mut config = Config::default();
        config.projects.push(ProjectConfig {
            id: new_project_id(),
            path: "/home/user/project".to_string(),
            name: Some("test".to_string()),
            default_provider: None,
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: Some("npm install".to_string()),
            env: BTreeMap::default(),
        });
        let rendered = render_config_default(&config);
        assert!(rendered.contains("[[projects]]"));
        assert!(rendered.contains("startup_command = \"npm install\""));
        assert!(!rendered.contains("leading_branch"));
        let parsed: Config = toml::from_str(&rendered).expect("should parse back");
        assert_eq!(parsed.projects.len(), 1);
    }

    #[test]
    fn legacy_projects_still_parse_for_migration() {
        let parsed: Config = toml::from_str(
            r#"
[[projects]]
id = "project-1"
path = "/home/user/project"
name = "test"
default_provider = "codex"
leading_branch = "main"
"#,
        )
        .expect("legacy projects should parse");
        assert_eq!(parsed.projects.len(), 1);
        assert_eq!(parsed.projects[0].id, "project-1");
        assert_eq!(parsed.projects[0].path, "/home/user/project");
        assert_eq!(
            parsed.projects[0].default_provider.as_deref(),
            Some("codex")
        );
        assert_eq!(parsed.projects[0].leading_branch.as_deref(), Some("main"));
    }

    /// The AI commit-message feature was removed, but an existing user config may
    /// still carry its now-obsolete keys: `defaults.commit_prompt` and the
    /// per-provider `oneshot_args` / `oneshot_output`. Loading must tolerate them
    /// (the structs are `#[serde(default)]`, never `deny_unknown_fields`) instead
    /// of erroring, so an upgrade does not break startup.
    #[test]
    fn config_with_removed_ai_commit_keys_still_loads() {
        let parsed: Config = toml::from_str(
            r#"
[defaults]
provider = "claude"
commit_prompt = """
Write a commit message for the staged diff.
"""

[providers.claude]
command = "claude"
oneshot_args = ["--bare", "-p", "{prompt}"]
oneshot_output = "stdout"

[providers.codex]
command = "codex"
oneshot_args = ["exec", "-o", "{tempfile}", "{prompt}"]
oneshot_output = "tempfile"
"#,
        )
        .expect("a config carrying the removed AI-commit keys must still load");

        // The surviving provider fields parse normally; the obsolete keys are
        // simply ignored.
        assert_eq!(parsed.defaults.provider, "claude");
        assert_eq!(
            parsed.providers.get("claude").map(|c| c.command.as_str()),
            Some("claude")
        );
        assert_eq!(
            parsed.providers.get("codex").map(|c| c.command.as_str()),
            Some("codex")
        );
    }

    #[test]
    fn old_config_missing_pull_before_create_defaults_to_true() {
        let parsed: Config = toml::from_str(
            r#"
[defaults]
provider = "claude"
start_directory = "/tmp"
commit_prompt = ""
enable_randomized_pet_name_by_default = false
"#,
        )
        .expect("config should parse");

        assert!(parsed.defaults.pull_before_creating_agent_by_default);
    }

    #[test]
    fn a_config_missing_copy_uncommitted_changes_does_not_copy() {
        let parsed: Config = toml::from_str(
            r#"
[defaults]
provider = "claude"
start_directory = "/tmp"
enable_randomized_pet_name_by_default = false
pull_before_creating_agent_by_default = true
"#,
        )
        .expect("config should parse");

        assert!(!parsed.defaults.copy_uncommitted_changes_by_default);
    }

    #[test]
    fn old_config_missing_startup_command_terminal_uses_portable_default() {
        let parsed: Config = toml::from_str(
            r#"
[defaults]
provider = "claude"
"#,
        )
        .expect("config should parse");

        assert_eq!(parsed.startup_command_terminal.command, "$SHELL");
        assert_eq!(parsed.startup_command_terminal.args, ["-l", "-c"]);
    }

    #[test]
    fn save_config_strips_legacy_projects() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let config_path = dir.path().join("config.toml");
        fs::write(
            &config_path,
            r#"
[[projects]]
id = "project-1"
path = "/home/user/project"
name = "test"
"#,
        )
        .expect("write config");

        let mut config = Config::default();
        config.projects.push(ProjectConfig {
            id: "project-1".to_string(),
            path: "/home/user/path\nwith\nnewlines".to_string(),
            name: Some("name\twith\ttabs".to_string()),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: Some("echo ready".to_string()),
            env: BTreeMap::default(),
        });
        let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&config.keys);
        save_config(&config_path, &config, &bindings).expect("save config");

        let saved = fs::read_to_string(config_path).expect("read config");
        assert!(saved.contains("[[projects]]"));
        assert!(saved.contains("project-1"));
        assert!(saved.contains("startup_command = \"echo ready\""));
    }

    /// The opt-in that hands Tab to the agent is documented where the user
    /// meets it: the comment must name the default and the pane chords that
    /// keep working once Tab is gone.
    #[test]
    fn canonical_template_documents_tab_reaches_agent() {
        let rendered = render_default_config();
        assert!(rendered.contains("tab_reaches_agent = false"));
        assert!(
            rendered.contains("Ctrl-o") && rendered.contains("Ctrl-y"),
            "the comment must name the pane chords: {rendered}"
        );
    }

    /// The comments that send the user to the palette and to the pane chords
    /// name the keys bound in this file at the time it is written, so a user
    /// who rebinds them is told the keys they press.
    #[test]
    fn canonical_template_names_the_keys_it_is_written_with() {
        let mut config = Config::default();
        for (action, key) in [
            ("open_palette", "alt-p"),
            ("focus_next", "alt-j"),
            ("focus_prev", "alt-k"),
        ] {
            config
                .keys
                .bindings
                .insert(action.to_string(), vec![key.to_string()]);
        }
        let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&config.keys);
        let rendered = render_config_with(&config, &bindings);
        assert!(
            rendered.contains("palette (Alt-p)"),
            "the theme comment must name the bound palette key: {rendered}"
        );
        assert!(
            rendered.contains("(Alt-j and Alt-k)"),
            "the Tab comment must name the bound focus keys: {rendered}"
        );
        assert!(
            !rendered.contains("(Ctrl-p)"),
            "the theme comment must not name a key this file does not bind: {rendered}"
        );
        assert!(
            !rendered.contains("Ctrl-o") && !rendered.contains("Ctrl-y"),
            "the Tab comment must not name keys this file does not bind: {rendered}"
        );
    }

    /// The status screen's return and quit keys are rows of the file too, filed
    /// under their own section, so a user who wants another key for either one
    /// finds its name and what it does.
    #[test]
    fn canonical_template_documents_the_server_screen_keys() {
        let rendered = render_default_config();
        assert!(
            rendered.contains("server_screen_return = [\"q\", \"esc\"]"),
            "{rendered}"
        );
        assert!(
            rendered.contains("server_screen_quit = [\"ctrl-c\"]"),
            "{rendered}"
        );
        assert!(
            rendered.contains("# Stop the web server and return to dux from its status screen."),
            "the return key must say what it does: {rendered}"
        );
        assert!(
            rendered.contains("# Stop the web server and quit dux from its status screen."),
            "the quit key must say what it does: {rendered}"
        );
        let mut section = "";
        for line in rendered.lines() {
            let line = line.trim();
            if let Some(name) = line
                .strip_prefix("# -- ")
                .and_then(|n| n.strip_suffix(" --"))
            {
                section = name;
            }
            if line.starts_with("server_screen_return =") {
                break;
            }
        }
        assert_eq!(
            section, "Web server screen",
            "the status screen's keys must be filed under the screen they act in"
        );
    }

    /// The `gh` re-check interval is only understandable alongside the reason it
    /// exists, so the template must carry both: the value, and that dux keeps
    /// asking while GitHub features are unavailable.
    #[test]
    fn canonical_template_documents_the_github_probe_interval() {
        let rendered = render_default_config();
        assert!(rendered.contains("github_probe_interval_secs = 300"));
        assert!(
            rendered.contains("re-checks of the `gh` CLI"),
            "the comment must say what the setting does: {rendered}"
        );
        assert!(
            rendered.contains("Set to 0 to disable the periodic re-check"),
            "the comment must say how to turn it off: {rendered}"
        );
        // The clamp is silent otherwise: a user who writes 5 gets 30 and would
        // never know where the number came from. The template is the
        // documentation, so it states both bounds, and these assertions pin the
        // prose to the constants that actually enforce them.
        assert!(
            rendered.contains(&format!(
                "clamped to between {} seconds and {} seconds",
                dux_core::config::MIN_GITHUB_PROBE_INTERVAL_SECONDS,
                dux_core::config::MAX_GITHUB_PROBE_INTERVAL_SECONDS,
            )),
            "the comment must state the clamp with the real bounds: {rendered}"
        );
        assert!(
            rendered.contains("logs a warning once"),
            "the comment must say the clamp is announced: {rendered}"
        );
    }

    #[test]
    fn default_config_round_trips_through_toml() {
        let rendered = render_default_config();
        let parsed: Config = toml::from_str(&rendered).expect("default config should parse");
        let re_rendered = render_config_default(&parsed);
        assert_eq!(
            rendered, re_rendered,
            "render → parse → render should be stable"
        );
    }

    #[test]
    fn shutdown_timeout_keys_render_in_correct_sections() {
        let rendered = render_default_config();
        let lines: Vec<&str> = rendered.lines().collect();

        // The top-level key must render before the first table header, or TOML
        // would bind it to a table.
        let root_line = lines
            .iter()
            .position(|l| l.trim() == "shutdown_timeout_seconds = 30")
            .expect("top-level shutdown_timeout_seconds line present");
        let defaults_line = lines
            .iter()
            .position(|l| l.trim() == "[defaults]")
            .expect("[defaults] header present");
        assert!(
            root_line < defaults_line,
            "top-level shutdown_timeout_seconds must render before [defaults]:\n{rendered}"
        );

        // The server key must render under [server].
        let server_line = lines
            .iter()
            .position(|l| l.trim() == "[server]")
            .expect("[server] header present");
        let server_key_line = lines
            .iter()
            .enumerate()
            .skip(server_line + 1)
            .position(|(_, l)| l.trim() == "shutdown_timeout_seconds = 30")
            .map(|p| p + server_line + 1);
        assert!(
            server_key_line.is_some(),
            "[server].shutdown_timeout_seconds must render under [server]:\n{rendered}"
        );

        // And both parse back to their defaults.
        let parsed: Config = toml::from_str(&rendered).expect("rendered default parses");
        assert_eq!(parsed.shutdown_timeout_seconds, 30);
        assert_eq!(parsed.server.shutdown_timeout_seconds, 30);
    }

    /// The browser-side reconnect settings, and the server-side send deadline
    /// beside them, survive the canonical template. The browser-side ones only
    /// ever reach the browser through the bootstrap document, so a key the
    /// renderer drops is invisible until a phone loses its socket.
    #[test]
    fn default_config_round_trips_the_reconnect_timings() {
        let mut config = Config::default();
        config.server.replay_wait_seconds = 41;
        config.server.reconnect_backoff_cap_seconds = 42;
        config.server.heartbeat_seconds = 43;
        config.server.heartbeat_deadline_seconds = 44;
        config.server.pty_send_timeout_seconds = 45;
        config.server.reconnect_attempts = 46;
        config.server.reconnect_attempt_timeout_seconds = 47;
        config.server.changes_request_timeout_seconds = 48;
        config.server.new_agent_request_timeout_seconds = 49;
        let rendered = render_config_default(&config);
        let parsed: Config = toml::from_str(&rendered).expect("config should parse");
        assert_eq!(parsed.server.replay_wait_seconds, 41);
        assert_eq!(parsed.server.reconnect_backoff_cap_seconds, 42);
        assert_eq!(parsed.server.heartbeat_seconds, 43);
        assert_eq!(parsed.server.heartbeat_deadline_seconds, 44);
        assert_eq!(parsed.server.pty_send_timeout_seconds, 45);
        assert_eq!(parsed.server.reconnect_attempts, 46);
        assert_eq!(parsed.server.reconnect_attempt_timeout_seconds, 47);
        assert_eq!(parsed.server.changes_request_timeout_seconds, 48);
        assert_eq!(parsed.server.new_agent_request_timeout_seconds, 49);
    }

    #[test]
    fn default_config_round_trips_agent_scrollback_lines() {
        let mut config = Config::default();
        config.ui.agent_scrollback_lines = 12_345;
        let rendered = render_config_default(&config);
        let parsed: Config = toml::from_str(&rendered).expect("config should parse");
        assert_eq!(parsed.ui.agent_scrollback_lines, 12_345);
    }

    #[test]
    fn default_config_round_trips_auto_reopen_options() {
        let mut config = Config::default();
        config.ui.auto_reopen_agents = true;

        let rendered = render_config_default(&config);
        let parsed: Config = toml::from_str(&rendered).expect("config should parse");

        assert!(parsed.ui.auto_reopen_agents);
    }

    #[test]
    fn default_config_round_trips_default_editor() {
        let mut config = Config::default();
        config.editor.default = "zed".to_string();
        let rendered = render_config_default(&config);
        let parsed: Config = toml::from_str(&rendered).expect("config should parse");
        assert_eq!(parsed.editor.default, "zed");
    }

    #[test]
    fn default_config_round_trips_terminal_command() {
        let mut config = Config::default();
        config.terminal.command = "fish".to_string();
        config.terminal.args = vec!["-l".to_string()];
        let rendered = render_config_default(&config);
        let parsed: Config = toml::from_str(&rendered).expect("config should parse");
        assert_eq!(parsed.terminal.command, "fish");
        assert_eq!(parsed.terminal.args, vec!["-l"]);
    }

    #[test]
    fn default_config_round_trips_startup_command_terminal() {
        let mut config = Config::default();
        config.startup_command_terminal.command = "/bin/bash".to_string();
        config.startup_command_terminal.args = vec!["-l".to_string(), "-c".to_string()];
        let rendered = render_config_default(&config);
        let parsed: Config = toml::from_str(&rendered).expect("config should parse");
        assert_eq!(parsed.startup_command_terminal.command, "/bin/bash");
        assert_eq!(parsed.startup_command_terminal.args, vec!["-l", "-c"]);
    }

    #[test]
    fn default_config_round_trips_staged_pane_height() {
        let mut config = Config::default();
        config.ui.staged_pane_height_pct = 65;
        let rendered = render_config_default(&config);
        let parsed: Config = toml::from_str(&rendered).expect("config should parse");
        assert_eq!(parsed.ui.staged_pane_height_pct, 65);
    }

    #[test]
    fn old_config_missing_staged_pane_height_defaults_to_50() {
        let toml_str = r"
[ui]
left_width_pct = 20
right_width_pct = 23
terminal_pane_height_pct = 35
agent_scrollback_lines = 10000
";
        let parsed: Config = toml::from_str(toml_str).expect("should parse");
        assert_eq!(parsed.ui.empty_project_separator_min_projects, 5);
        assert_eq!(parsed.ui.staged_pane_height_pct, 50);
        assert_eq!(parsed.ui.commit_pane_height_pct, 40);
    }

    #[test]
    fn default_config_round_trips_commit_pane_height() {
        let mut config = Config::default();
        config.ui.commit_pane_height_pct = 30;
        let rendered = render_config_default(&config);
        let parsed: Config = toml::from_str(&rendered).expect("config should parse");
        assert_eq!(parsed.ui.commit_pane_height_pct, 30);
    }

    #[test]
    fn built_in_providers_ship_resume_args() {
        let config = Config::default();
        assert_eq!(config.defaults.provider, "claude");
        let claude = config
            .providers
            .get("claude")
            .expect("claude provider should exist");
        assert_eq!(
            claude.resume_args.clone(),
            Some(vec!["--continue".to_string()])
        );
        assert!(claude.supports_session_resume());

        let codex = config
            .providers
            .get("codex")
            .expect("codex provider should exist");
        assert_eq!(
            codex.resume_args.clone(),
            Some(vec!["resume".to_string(), "--last".to_string()])
        );
        assert!(codex.supports_session_resume());
    }

    #[test]
    fn provider_command_config_appends_resume_args_when_available() {
        let cfg = ProviderCommandConfig {
            command: "example".to_string(),
            args: vec!["--interactive".to_string()],
            resume_args: Some(vec!["--resume".to_string(), "--last".to_string()]),
            resume_wait_timeout_ms: Some(2_000),
            install_hint: None,
            forward_scroll: dux_core::config::ScrollForwarding::Auto,
            web_dragdrop_paste: None,
            cli: None,
            track_conversations: None,
            track_status: None,
            approval_hook: None,
        };
        assert_eq!(
            cfg.interactive_args(dux_core::model::ConversationStart::Fresh),
            ["--interactive"]
        );
        assert_eq!(
            cfg.interactive_args(dux_core::model::ConversationStart::Resume),
            ["--interactive", "--resume", "--last"]
        );

        let unsupported = ProviderCommandConfig {
            command: "example".to_string(),
            args: vec!["--interactive".to_string()],
            resume_args: None,
            resume_wait_timeout_ms: None,
            install_hint: None,
            forward_scroll: dux_core::config::ScrollForwarding::Auto,
            web_dragdrop_paste: None,
            cli: None,
            track_conversations: None,
            track_status: None,
            approval_hook: None,
        };
        assert_eq!(
            unsupported.interactive_args(dux_core::model::ConversationStart::Resume),
            ["--interactive"]
        );
        assert!(!unsupported.supports_session_resume());
    }

    #[test]
    fn ensure_defaults_backfills_missing_resume_args_for_builtins() {
        let mut providers = ProvidersConfig {
            commands: IndexMap::from([(
                "claude".to_string(),
                ProviderCommandConfig {
                    command: "claude".to_string(),
                    args: Vec::new(),
                    resume_args: None,
                    resume_wait_timeout_ms: None,
                    install_hint: None,
                    forward_scroll: dux_core::config::ScrollForwarding::Auto,
                    web_dragdrop_paste: None,
                    cli: None,
                    track_conversations: None,
                    track_status: None,
                    approval_hook: None,
                },
            )]),
        };

        providers.ensure_defaults();

        let claude = providers
            .get("claude")
            .expect("claude provider should still exist");
        assert_eq!(
            claude.resume_args.clone(),
            Some(vec!["--continue".to_string()])
        );
    }

    #[test]
    fn ensure_defaults_preserves_explicit_resume_disable() {
        let mut providers = ProvidersConfig {
            commands: IndexMap::from([(
                "claude".to_string(),
                ProviderCommandConfig {
                    command: "claude".to_string(),
                    args: Vec::new(),
                    resume_args: Some(Vec::new()),
                    resume_wait_timeout_ms: None,
                    install_hint: None,
                    forward_scroll: dux_core::config::ScrollForwarding::Auto,
                    web_dragdrop_paste: None,
                    cli: None,
                    track_conversations: None,
                    track_status: None,
                    approval_hook: None,
                },
            )]),
        };

        providers.ensure_defaults();

        let claude = providers
            .get("claude")
            .expect("claude provider should still exist");
        assert_eq!(claude.resume_args, Some(Vec::new()));
        assert!(!claude.supports_session_resume());
    }

    #[test]
    fn ensure_defaults_adds_grok_and_keeps_a_hand_written_grok_block() {
        let mut without = ProvidersConfig {
            commands: IndexMap::new(),
        };
        without.ensure_defaults();
        assert_eq!(without.get("grok").expect("grok added").command, "grok");

        let own = ProviderCommandConfig {
            command: "grok".to_string(),
            args: vec!["--model".to_string(), "x".to_string()],
            resume_args: None,
            resume_wait_timeout_ms: None,
            install_hint: Some("mine".to_string()),
            forward_scroll: dux_core::config::ScrollForwarding::Auto,
            web_dragdrop_paste: None,
            cli: None,
            track_conversations: None,
            track_status: None,
            approval_hook: None,
        };
        let mut with = ProvidersConfig {
            commands: IndexMap::from([("grok".to_string(), own)]),
        };
        with.ensure_defaults();
        let kept = with.get("grok").unwrap();
        assert_eq!(kept.args, ["--model", "x"]);
        assert_eq!(kept.install_hint.as_deref(), Some("mine"));
        assert_eq!(kept.resume_args, Some(vec!["--continue".to_string()]));
        assert_eq!(kept.resume_wait_timeout_ms, Some(3_000));
        assert_eq!(kept.web_dragdrop_paste.as_deref(), Some("bare"));
    }

    #[test]
    fn built_in_opencode_ships_resume_timeout() {
        let config = Config::default();
        let opencode = config
            .providers
            .get("opencode")
            .expect("opencode provider should exist");
        assert_eq!(opencode.resume_wait_timeout_ms, Some(3_000));
    }

    #[test]
    fn provider_configs_without_resume_args_still_parse() {
        let parsed: Config = toml::from_str(
            r#"
            [defaults]
            provider = "claude"

            [logging]
            level = "info"
            path = "dux.log"

            [ui]
            left_width_pct = 20
            right_width_pct = 23
            agent_scrollback_lines = 10000

            [editor]
            default = "cursor"

            [keys]
            show_terminal_keys = true

            [providers.custom]
            command = "custom-agent"
            args = ["chat"]
            oneshot_args = ["ask", "{prompt}"]
            oneshot_output = "stdout"
            "#,
        )
        .expect("legacy provider config should parse");

        let provider = parsed
            .providers
            .get("custom")
            .expect("custom provider should exist");
        assert_eq!(provider.resume_args, None);
        assert_eq!(provider.resume_wait_timeout_ms, None);
        assert_eq!(
            provider.interactive_args(dux_core::model::ConversationStart::Resume),
            ["chat"]
        );
    }

    #[test]
    fn legacy_provider_config_without_resume_args_still_parses() {
        let parsed: ProviderCommandConfig = toml::from_str(
            r#"
command = "legacy-agent"
args = ["serve"]
oneshot_args = ["--prompt", "{prompt}"]
oneshot_output = "stdout"
"#,
        )
        .expect("legacy provider config should parse");
        assert_eq!(parsed.command, "legacy-agent");
        assert_eq!(parsed.args, vec!["serve"]);
        assert_eq!(parsed.resume_args, None);
        assert_eq!(parsed.resume_wait_timeout_ms, None);
        assert!(!parsed.supports_session_resume());
    }

    #[test]
    fn default_config_keys_valid_after_round_trip() {
        let rendered = render_default_config();
        let parsed: Config = toml::from_str(&rendered).expect("default config should parse");
        validate_keys(&parsed.keys).expect("round-tripped keys should be valid");
    }

    #[test]
    fn default_opencode_provider_uses_continue_resume() {
        let providers = default_provider_commands();
        let opencode = providers.iter().find(|(n, _)| *n == "opencode").unwrap();
        let cfg = &opencode.1;
        assert_eq!(cfg.command, "opencode");
        assert!(cfg.resume_args.is_some());
    }

    #[test]
    fn default_provider_commands_excludes_retired_gemini() {
        let providers = default_provider_commands();
        assert_eq!(providers.len(), 6, "six providers ship as defaults");
        assert!(
            providers.iter().all(|(name, _)| *name != "gemini"),
            "gemini was retired and must not ship as a default provider"
        );
    }

    #[test]
    fn the_key_migrations_reach_an_inline_keys_table() {
        // The inline table and the dotted spelling carry the same rows as
        // `[keys]`, so a retired or renamed action must be migrated there too.
        let mut doc: DocumentMut =
            "keys = { generate_commit_message = [\"ctrl-g\"], exit_interactive = [\"ctrl-x\"] }\n"
                .parse()
                .expect("parse doc");

        assert!(
            prune_retired_key_actions(&mut doc),
            "the retired action should be pruned"
        );
        assert!(
            fold_legacy_key_actions(&mut doc),
            "the folded action should be moved"
        );
        assert!(
            doc["keys"].get("generate_commit_message").is_none(),
            "the retired action must be removed from the inline table"
        );
        assert!(
            doc["keys"].get("exit_interactive").is_none(),
            "the legacy action must be moved out of the inline table"
        );
        assert!(
            doc["keys"].get("toggle_fullscreen").is_some(),
            "the binding must survive under the action that absorbed it"
        );
    }

    /// The inline table already binds the action that absorbs the legacy one, so
    /// the fold merges into that row rather than dropping either binding.
    #[test]
    fn the_key_migrations_merge_into_an_inline_keys_table_row() {
        let mut doc: DocumentMut =
            "keys = { exit_interactive = [\"ctrl-x\"], toggle_fullscreen = [\"ctrl-g\"] }\n"
                .parse()
                .expect("parse doc");

        assert!(
            fold_legacy_key_actions(&mut doc),
            "the folded action should be merged"
        );

        assert!(
            doc["keys"].get("exit_interactive").is_none(),
            "the legacy action must be moved out of the inline table"
        );
        let merged = doc["keys"]["toggle_fullscreen"]
            .as_array()
            .expect("the merged row is a key list")
            .iter()
            .map(|key| key.as_str().expect("a key string").to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            merged,
            vec!["ctrl-g".to_string(), "ctrl-x".to_string()],
            "the table's own binding keeps its place and gains the legacy key"
        );
        let parsed: Config = toml::from_str(&doc.to_string()).expect("the merged file parses");
        assert_eq!(
            parsed.keys.bindings.get("toggle_fullscreen"),
            Some(&vec!["ctrl-g".to_string(), "ctrl-x".to_string()]),
            "the merged row is what the terminal UI reads"
        );
    }

    #[test]
    fn prune_retired_key_actions_drops_generate_commit_message() {
        // A binding for the retired action would abort startup at validate_keys...
        let mut keys = KeysConfig::default();
        keys.bindings.insert(
            "generate_commit_message".to_string(),
            vec!["ctrl-g".to_string()],
        );
        assert!(
            validate_keys(&keys).is_err(),
            "precondition: the retired action fails validate_keys"
        );

        // ...so the load-time migration prunes it from an existing config.
        let mut doc: DocumentMut =
            "[keys]\ngenerate_commit_message = [\"ctrl-g\"]\nquit = [\"ctrl-q\"]\n"
                .parse()
                .expect("parse doc");

        let changed = prune_retired_key_actions(&mut doc);

        assert!(changed, "the retired action binding should be pruned");
        assert!(
            doc["keys"].get("generate_commit_message").is_none(),
            "the retired action must be removed from [keys]"
        );
        assert!(
            doc["keys"].get("quit").is_some(),
            "a live binding must be preserved"
        );
    }

    #[test]
    fn prune_retired_key_actions_drops_the_actions_that_were_replaced() {
        for action in [
            "sort_agents_by_updated",
            "sort_agents_by_created",
            "sort_agents_by_name",
            "attach_pull_request",
            "detach_pull_request",
        ] {
            // A binding for the retired action would abort startup at validate_keys...
            let mut keys = KeysConfig::default();
            keys.bindings
                .insert(action.to_string(), vec!["ctrl-y".to_string()]);
            assert!(
                validate_keys(&keys).is_err(),
                "precondition: {action} fails validate_keys"
            );

            // ...so the load-time migration prunes it from an existing config.
            let mut doc: DocumentMut =
                format!("[keys]\n{action} = [\"ctrl-y\"]\nquit = [\"ctrl-q\"]\n")
                    .parse()
                    .expect("parse doc");

            let changed = prune_retired_key_actions(&mut doc);

            assert!(changed, "{action} should be pruned");
            assert!(
                doc["keys"].get(action).is_none(),
                "{action} must be removed from [keys]"
            );
            assert!(
                doc["keys"].get("quit").is_some(),
                "a live binding must be preserved alongside {action}"
            );
        }
    }

    #[test]
    fn prune_retired_key_actions_noop_without_keys_table() {
        let mut doc: DocumentMut = "[server]\nhost = \"127.0.0.1\"\n"
            .parse()
            .expect("parse doc");
        assert!(
            !prune_retired_key_actions(&mut doc),
            "no [keys] table means nothing to prune"
        );
    }

    #[test]
    fn default_copilot_provider_disables_resume() {
        let providers = default_provider_commands();
        let copilot = providers.iter().find(|(n, _)| *n == "copilot").unwrap();
        let cfg = &copilot.1;
        assert_eq!(cfg.command, "copilot");
        assert_eq!(cfg.resume_args, None);
        assert!(!cfg.supports_session_resume());
    }

    #[test]
    fn ensure_defaults_adds_opencode_and_copilot_but_not_retired_gemini() {
        let mut providers = ProvidersConfig {
            commands: indexmap::IndexMap::from([(
                "claude".to_string(),
                ProviderCommandConfig {
                    command: "claude".to_string(),
                    args: Vec::new(),
                    resume_args: Some(vec!["--continue".to_string()]),
                    resume_wait_timeout_ms: None,
                    install_hint: None,
                    forward_scroll: dux_core::config::ScrollForwarding::Auto,
                    web_dragdrop_paste: None,
                    cli: None,
                    track_conversations: None,
                    track_status: None,
                    approval_hook: None,
                },
            )]),
        };

        providers.ensure_defaults();

        assert!(
            providers.get("opencode").is_some(),
            "opencode should be added"
        );
        assert!(
            providers.get("gemini").is_none(),
            "gemini was retired and must not be re-added as a default"
        );
        assert!(providers.get("codex").is_some(), "codex should be added");
        assert!(
            providers.get("copilot").is_some(),
            "copilot should be added"
        );
        assert_eq!(providers.get("opencode").unwrap().command, "opencode");
        assert_eq!(providers.get("copilot").unwrap().command, "copilot");
    }

    #[test]
    fn validate_keys_normalizes_bare_uppercase() {
        let mut keys = KeysConfig::default();
        keys.bindings
            .insert("quit".to_string(), vec!["P".to_string()]);
        // Should succeed: "P" is normalized to "shift-p" before parsing.
        assert!(
            validate_keys(&keys).is_ok(),
            "bare uppercase 'P' should be normalized to 'shift-p' and accepted"
        );
    }

    #[test]
    fn validate_keys_detects_conflict() {
        let mut keys = KeysConfig::default();
        // Bind the same key to two actions that share the Left scope.
        keys.bindings
            .insert("toggle_project".to_string(), vec!["x".to_string()]);
        keys.bindings
            .insert("new_agent".to_string(), vec!["x".to_string()]);
        let result = validate_keys(&keys);
        assert!(result.is_err(), "duplicate key in same scope should error");
        let msg = result.unwrap_err();
        // Named by its actions and scope, never by the key, and pointed at
        // the table that exists.
        assert_eq!(
            msg,
            "[keys] two actions bind the same key: toggle_project and new_agent in the \
             Projects pane; give one of them a different key in [keys]"
        );
    }

    /// A file written before the tab-number defaults were dropped carries
    /// them as live rows, beside the global remove-git-pane key that Ctrl-5
    /// collides with. It must still start, quietly, with those tabs unbound.
    #[test]
    fn old_tab_number_default_rows_load_unbound_and_quietly() {
        let raw = "[keys]\nselect_tab_1 = [\"ctrl-1\"]\nselect_tab_2 = [\"ctrl-2\"]\n\
                   select_tab_3 = [\"ctrl-3\"]\nselect_tab_5 = [\"ctrl-5\"]\n\
                   select_tab_6 = [\"ctrl-6\"]\nselect_tab_8 = [\"ctrl-8\"]\n\
                   select_tab_9 = [\"ctrl-9\"]\nremove_git_pane = [\"ctrl-]\"]\n";
        assert_eq!(keys_start_problems(raw), Vec::<String>::new());
        let keys = toml::from_str::<Config>(raw).expect("parses").keys;
        assert_eq!(
            key_binding_warnings(&keys, ExtendedKeysMode::Auto),
            Vec::<String>::new()
        );
        let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&keys);
        for action in [
            keybindings::Action::SelectTab1,
            keybindings::Action::SelectTab2,
            keybindings::Action::SelectTab3,
            keybindings::Action::SelectTab5,
            keybindings::Action::SelectTab8,
            keybindings::Action::SelectTab9,
        ] {
            assert_eq!(bindings.labels_for(action), "", "{action:?}");
        }
        assert_eq!(
            bindings.labels_for(keybindings::Action::SelectTab6),
            "Ctrl-6",
            "a tab whose default still ships keeps its row"
        );
    }

    /// A user's own key on one of those tabs is kept.
    #[test]
    fn a_user_key_on_a_dropped_tab_number_is_kept() {
        let mut keys = KeysConfig::default();
        keys.bindings
            .insert("select_tab_5".to_string(), vec!["alt-5".to_string()]);
        let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&keys);
        assert_eq!(
            bindings.labels_for(keybindings::Action::SelectTab5),
            "Alt-5"
        );
    }

    /// A key bound in interactive mode that sends no bytes of its own is a
    /// warning naming the action and never the key; the defaults raise none.
    #[test]
    fn an_interactive_chord_with_no_bytes_starts_with_a_warning() {
        let raw = "[keys]\nscroll_to_bottom = [\"f20\", \"end\"]\n";
        assert_eq!(keys_start_problems(raw), Vec::<String>::new());
        let keys = toml::from_str::<Config>(raw).expect("parses").keys;
        let warnings = key_binding_warnings(&keys, ExtendedKeysMode::Auto);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("scroll_to_bottom")
                && warnings[0].contains("Interactive mode")
                && !warnings[0].contains("f20"),
            "{warnings:?}"
        );
        // With extended keys possible the chord may yet arrive, so the warning
        // says where it works; with them off it says why it never will.
        assert_eq!(
            warnings[0],
            "[keys] a key bound to scroll_to_bottom cannot be matched in Interactive mode on a \
             terminal without extended keys: a classic terminal sends no bytes of its own for \
             that chord while you type into a pane. It works when your terminal or tmux sends \
             extended keys ([ui] extended_keys); otherwise give it a different key in [keys]"
        );
        assert_eq!(key_binding_warnings(&keys, ExtendedKeysMode::On), warnings);
        assert_eq!(
            key_binding_warnings(&keys, ExtendedKeysMode::Off),
            vec![
                "[keys] a key bound to scroll_to_bottom cannot be matched in Interactive mode: \
                 extended keys are off ([ui] extended_keys), and a classic terminal sends no \
                 bytes of its own for that chord while you type into a pane; give it a \
                 different key in [keys]"
                    .to_string()
            ]
        );
        // A Ctrl-digit chord is the same case: no byte is invented for it,
        // not even Ctrl-2's NUL, which the classic encoder for children knows
        // but which would fire on Ctrl-Space.
        for chord in ["ctrl-1", "ctrl-2"] {
            let keys =
                toml::from_str::<Config>(&format!("[keys]\nscroll_to_bottom = [\"{chord}\"]\n"))
                    .expect("parses")
                    .keys;
            assert_eq!(
                keybindings::unmatchable_interactive_bindings(&keys),
                vec!["scroll_to_bottom"],
                "{chord}"
            );
        }
        assert_eq!(
            key_binding_warnings(&KeysConfig::default(), ExtendedKeysMode::Auto),
            Vec::<String>::new()
        );
    }

    /// A pane binding a global action shadows is a warning naming both
    /// actions, never a reason to refuse the file.
    #[test]
    fn a_pane_key_a_global_binding_shadows_starts_with_a_warning() {
        let raw = "[keys]\nselect_tab_6 = [\"ctrl-]\"]\n";
        assert_eq!(keys_start_problems(raw), Vec::<String>::new());
        let keys = toml::from_str::<Config>(raw).expect("parses").keys;
        let warnings = key_binding_warnings(&keys, ExtendedKeysMode::Auto);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("select_tab_6") && warnings[0].contains("remove_git_pane"),
            "{warnings:?}"
        );
    }

    /// The start check places each action of a conflict by its line, or as
    /// its default key where the file leaves the action out, and never
    /// repeats the key.
    #[test]
    fn a_conflict_is_named_by_its_actions_and_lines() {
        let raw = "[keys]\nnew_agent = [\"ctrl-alt-y\"]\ntoggle_project = [\"ctrl-alt-y\"]\n";
        let problems = keys_start_problems(raw);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("new_agent (line 2)")
                && problems[0].contains("toggle_project (line 3)")
                && problems[0].contains("in the Projects pane")
                && !problems[0].contains("ctrl-alt-y")
                && !problems[0].contains("keys.bindings"),
            "{problems:?}"
        );
        // `n` is new_agent's default key, which the file leaves out.
        let raw = "[keys]\ntoggle_project = [\"n\"]\n";
        let problems = keys_start_problems(raw);
        assert!(
            problems
                .iter()
                .any(|p| p.contains("toggle_project (line 2)")
                    && p.contains("new_agent (its default key)")),
            "{problems:?}"
        );
    }

    // ── MacrosConfig tests ────────────────────────────────────────

    #[test]
    fn macros_config_default_is_empty() {
        let config = MacrosConfig::default();
        assert!(config.entries.is_empty());
    }

    #[test]
    fn macros_config_entry_round_trip() {
        let toml_str = r#"
"Review" = { text = "review this code", surface = "agent" }
"#;
        let config: MacrosConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.entries.len(), 1);
        assert_eq!(config.entries["Review"].text, "review this code");
        assert_eq!(config.entries["Review"].surface, MacroSurface::Agent);
    }

    #[test]
    fn macros_config_multiple_entries() {
        let toml_str = r#"
"Explain" = { text = "explain what this function does", surface = "agent" }
"Review" = { text = "review this code for bugs", surface = "both" }
"Build" = { text = "cargo build", surface = "terminal" }
"#;
        let config: MacrosConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.entries.len(), 3);
        assert_eq!(
            config.entries["Explain"].text,
            "explain what this function does"
        );
        assert_eq!(config.entries["Explain"].surface, MacroSurface::Agent);
        assert_eq!(config.entries["Review"].surface, MacroSurface::Both);
        assert_eq!(config.entries["Build"].surface, MacroSurface::Terminal);
    }

    #[test]
    fn macros_config_preserves_declaration_order() {
        // Names are deliberately non-alphabetical to verify we get declaration
        // order (IndexMap) rather than sorted order (BTreeMap).
        let toml_str = r#"
"Zebra" = { text = "z cmd", surface = "agent" }
"Alpha" = { text = "a cmd", surface = "terminal" }
"Middle" = { text = "m cmd", surface = "both" }
"#;
        let config: MacrosConfig = toml::from_str(toml_str).unwrap();
        let names: Vec<&str> = config
            .entries
            .keys()
            .map(std::string::String::as_str)
            .collect();
        assert_eq!(names, vec!["Zebra", "Alpha", "Middle"]);
    }

    #[test]
    fn macros_config_order_survives_serialize_round_trip() {
        let toml_str = r#"
"Zebra" = { text = "z cmd", surface = "agent" }
"Alpha" = { text = "a cmd", surface = "terminal" }
"Middle" = { text = "m cmd", surface = "both" }
"#;
        let config: MacrosConfig = toml::from_str(toml_str).unwrap();
        let serialized = toml::to_string(&config).unwrap();
        let round_tripped: MacrosConfig = toml::from_str(&serialized).unwrap();
        let names: Vec<&str> = round_tripped
            .entries
            .keys()
            .map(std::string::String::as_str)
            .collect();
        assert_eq!(names, vec!["Zebra", "Alpha", "Middle"]);
    }

    #[test]
    fn macros_config_insert_order_preserved() {
        let mut config = MacrosConfig::default();
        config.entries.insert(
            "Zulu".into(),
            MacroEntry {
                text: "z".into(),
                surface: MacroSurface::Agent,
            },
        );
        config.entries.insert(
            "Alpha".into(),
            MacroEntry {
                text: "a".into(),
                surface: MacroSurface::Agent,
            },
        );
        config.entries.insert(
            "Mike".into(),
            MacroEntry {
                text: "m".into(),
                surface: MacroSurface::Agent,
            },
        );
        let names: Vec<&str> = config
            .entries
            .keys()
            .map(std::string::String::as_str)
            .collect();
        assert_eq!(names, vec!["Zulu", "Alpha", "Mike"]);
    }

    #[test]
    fn macros_surface_default_is_agent() {
        assert_eq!(MacroSurface::default(), MacroSurface::Agent);
    }

    #[test]
    fn macros_surface_matches() {
        use crate::model::SessionSurface;
        assert!(MacroSurface::Both.matches(SessionSurface::Agent));
        assert!(MacroSurface::Both.matches(SessionSurface::Terminal));
        assert!(MacroSurface::Agent.matches(SessionSurface::Agent));
        assert!(!MacroSurface::Agent.matches(SessionSurface::Terminal));
        assert!(MacroSurface::Terminal.matches(SessionSurface::Terminal));
        assert!(!MacroSurface::Terminal.matches(SessionSurface::Agent));
    }

    #[test]
    fn macros_surface_next_cycles() {
        assert_eq!(MacroSurface::Agent.next(), MacroSurface::Terminal);
        assert_eq!(MacroSurface::Terminal.next(), MacroSurface::Both);
        assert_eq!(MacroSurface::Both.next(), MacroSurface::Agent);
    }

    #[test]
    fn macros_surface_prev_cycles() {
        assert_eq!(MacroSurface::Agent.prev(), MacroSurface::Both);
        assert_eq!(MacroSurface::Both.prev(), MacroSurface::Terminal);
        assert_eq!(MacroSurface::Terminal.prev(), MacroSurface::Agent);
    }

    #[test]
    fn render_macros_config_empty() {
        let config = Config::default();
        let rendered = render_config_default(&config);
        assert!(rendered.contains("[macros]"));
        assert!(rendered.contains("# \"Review\" = { text = \"review this code"));
        assert!(rendered.contains("surface = \"agent\""));
    }

    #[test]
    fn render_macros_config_with_entries() {
        let mut config = Config::default();
        config.macros.entries.insert(
            "Review".to_string(),
            MacroEntry {
                text: "hello world".to_string(),
                surface: MacroSurface::Agent,
            },
        );
        config.macros.entries.insert(
            "Test".to_string(),
            MacroEntry {
                text: "foo bar".to_string(),
                surface: MacroSurface::Terminal,
            },
        );
        let rendered = render_config_default(&config);
        assert!(rendered.contains("\"Review\" = { text = \"hello world\", surface = \"agent\" }"));
        assert!(rendered.contains("\"Test\" = { text = \"foo bar\", surface = \"terminal\" }"));
    }

    #[test]
    fn render_macros_config_escapes_special_chars() {
        let mut config = Config::default();
        config.macros.entries.insert(
            "Multi".to_string(),
            MacroEntry {
                text: "line1\nline2".to_string(),
                surface: MacroSurface::Both,
            },
        );
        let rendered = render_config_default(&config);
        assert!(rendered.contains("\"Multi\" = { text = \"line1\\nline2\", surface = \"both\" }"));
    }

    #[test]
    fn save_config_preserves_user_comments() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let config_path = dir.path().join("config.toml");

        // Write a config with a user comment.
        let initial = "\
# My custom note about this config
[ui]
left_width_pct = 20
right_width_pct = 23
terminal_pane_height_pct = 35
staged_pane_height_pct = 50
commit_pane_height_pct = 40
agent_scrollback_lines = 10000
branch_sync_interval = 30
show_diff_line_numbers = false
github_integration = true

[logging]
level = \"info\"
path = \"dux.log\"

[defaults]
provider = \"claude\"

[editor]
default = \"cursor\"

[keys]
show_terminal_keys = true

[terminal]
command = \"/bin/sh\"
args = [\"-l\"]
";
        fs::write(&config_path, initial).expect("write initial");

        // Modify a value and save.
        let mut config = Config::default();
        config.ui.left_width_pct = 25;
        let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&config.keys);
        save_config(&config_path, &config, &bindings).expect("save");

        let saved = fs::read_to_string(&config_path).expect("read back");
        // The user comment must still be present.
        assert!(
            saved.contains("# My custom note about this config"),
            "user comment was lost: {saved}"
        );
        // The value must be updated.
        assert!(
            saved.contains("left_width_pct = 25"),
            "value not updated: {saved}"
        );
    }

    #[test]
    fn save_config_round_trips_values() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let config_path = dir.path().join("config.toml");

        // Start from canonical default.
        let default_body = render_default_config();
        fs::write(&config_path, &default_body).expect("write");

        // Modify and save.
        let mut config: Config = toml::from_str(&default_body).expect("parse");
        config.ui.right_width_pct = 30;
        config.ui.auto_reopen_agents = true;
        config.defaults.pull_before_creating_agent_by_default = false;
        config.editor.default = "zed".to_string();
        let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&config.keys);
        save_config(&config_path, &config, &bindings).expect("save");

        // Re-read and verify values round-tripped.
        let saved = fs::read_to_string(&config_path).expect("read");
        let reloaded: Config = toml::from_str(&saved).expect("parse saved");
        assert_eq!(reloaded.ui.right_width_pct, 30);
        assert!(reloaded.ui.auto_reopen_agents);
        assert!(!reloaded.defaults.pull_before_creating_agent_by_default);
        assert_eq!(reloaded.editor.default, "zed");
    }

    #[test]
    fn rendered_default_config_documents_global_env() {
        let rendered = render_default_config();

        assert!(rendered.contains("[env]"));
        assert!(rendered.contains("# EDITOR = \"true\""));
        assert!(rendered.contains("# API_KEY = \"${FOOBAR_API_KEY}\""));
    }

    #[test]
    fn ensure_config_first_creation_is_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = dux_core::config::DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            worktrees_root: root.join("worktrees"),
            root,
        };
        crate::config::ensure_config(&paths).expect("ensure");
        let mode = std::fs::metadata(&paths.config_path)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o600,
            "first-created config must be 0600, got {mode:o}"
        );
    }

    /// A first start writes the agents folder as the path it resolves to,
    /// beside the worktrees folder, so the file shows a working value.
    #[test]
    fn a_first_start_writes_the_resolved_standalone_agents_folder() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = dux_core::config::DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            worktrees_root: root.join("worktrees"),
            root: root.clone(),
        };
        let config = crate::config::ensure_config(&paths).expect("ensure");
        let expected = root.join("agents").to_string_lossy().into_owned();
        assert_eq!(
            config.defaults.standalone_agents_directory.as_deref(),
            Some(expected.as_str())
        );
        let text = std::fs::read_to_string(&paths.config_path).unwrap();
        assert!(
            text.contains("# The folder dux creates a new standalone agent's folder in."),
            "the setting is explained in the file"
        );
    }

    /// The load-time migration rewrites the file under the config write lock,
    /// re-reading it there: it waits for another writer instead of writing over it.
    #[test]
    fn the_load_time_migration_waits_for_the_config_write_lock() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = dux_core::config::DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            worktrees_root: root.join("worktrees"),
            root,
        };
        fs::write(&paths.config_path, "[server]\ntailscale_enabled = true\n").expect("seed");
        let held = dux_core::config_write::ConfigFileLock::acquire(&paths.config_path).unwrap();
        let loader = {
            let paths = paths.clone();
            std::thread::spawn(move || ensure_config(&paths).map(|_| ()).map_err(|e| e.to_string()))
        };
        std::thread::sleep(std::time::Duration::from_millis(200));
        // Another writer lands while the migration waits.
        let other = "[server]\ntailscale_enabled = true\n\n[ui]\nleft_width_pct = 33\n";
        fs::write(&paths.config_path, other).unwrap();
        assert!(!loader.is_finished(), "the migration waits for the lock");
        drop(held);
        loader.join().expect("join").expect("load");
        let after = fs::read_to_string(&paths.config_path).unwrap();
        assert!(
            after.contains("left_width_pct = 33"),
            "the other write survives:\n{after}"
        );
        assert!(!after.contains("tailscale_enabled"), "migrated:\n{after}");
    }

    /// A config with nothing to migrate never touches the write lock, so a
    /// lock file this user cannot open (left by a `sudo dux`) does not stop
    /// the start.
    #[test]
    fn a_config_with_nothing_to_migrate_starts_without_the_write_lock() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = dux_core::config::DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            worktrees_root: root.join("worktrees"),
            root,
        };
        fs::write(
            &paths.config_path,
            "[ui]\nleft_width_pct = 30\n[agent_environment]\npassthrough = []\n",
        )
        .expect("seed");
        let lock = dux_core::config_write::ConfigFileLock::lock_path(&paths.config_path);
        fs::write(&lock, "").unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(&lock).is_ok() {
            // Running as root: every file opens, so there is nothing to show.
            return;
        }
        let config = ensure_config(&paths).expect("starts");
        assert_eq!(config.ui.left_width_pct, 30);
        // A migration still needs the lock, and says so.
        fs::write(&paths.config_path, "[server]\ntailscale_enabled = true\n").expect("seed");
        let err = ensure_config(&paths).expect_err("the migration needs the lock");
        assert!(format!("{err:#}").contains("config lock"), "{err:#}");
    }

    /// A config.toml symlink whose target is missing stops the start, naming
    /// the link and the target, and nothing is created at either path; a
    /// symlink whose target is there stays a symlink when the start migrates
    /// the file.
    #[test]
    fn ensure_config_keeps_a_config_symlink_and_refuses_a_dangling_one() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = dux_core::config::DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            worktrees_root: root.join("worktrees"),
            root: root.clone(),
        };
        let target = root.join("dotfiles.toml");
        std::os::unix::fs::symlink(&target, &paths.config_path).unwrap();
        let error = format!("{:#}", ensure_config(&paths).expect_err("refused"));
        assert!(error.contains(&target.display().to_string()), "{error}");
        assert!(
            error.contains(&paths.config_path.display().to_string()),
            "{error}"
        );
        assert!(!target.exists(), "nothing was created at the target");
        assert!(
            fs::symlink_metadata(&paths.config_path)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        fs::write(&target, "[server]\ntailscale_enabled = true\n").unwrap();
        ensure_config(&paths).expect("starts");
        assert!(
            fs::symlink_metadata(&paths.config_path)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the migration wrote through the link"
        );
        let migrated = fs::read_to_string(&target).unwrap();
        assert!(!migrated.contains("tailscale_enabled"), "{migrated}");
    }

    /// A top-level `[auth]` is an orphaned section the documentation restore
    /// cleans up, but one holding a password hash is a password in the wrong
    /// place: the restore refuses it, naming it, and drops nothing.
    #[test]
    fn restoring_the_docs_never_cleans_up_a_misplaced_password_hash() {
        let raw = "[auth]\npassword_hash = \"$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g\"\n";
        let error = format!("{:#}", restore_documentation(raw).expect_err("refused"));
        assert!(error.contains("auth.password_hash"), "{error}");
        assert!(error.contains("[server.auth]"), "{error}");
        assert!(!error.contains("argon2id"), "{error}");
        let mut rendered: DocumentMut = "".parse().unwrap();
        let report = dux_core::config_write::merge_unmanaged_keys(
            &mut rendered,
            &raw.parse::<DocumentMut>().unwrap(),
        );
        assert!(report.dropped.is_empty(), "{report:?}");
        assert!(rendered.to_string().contains("password_hash"), "{rendered}");
        // An old `[auth]` with no password in it is still cleaned up.
        let mut rendered: DocumentMut = "".parse().unwrap();
        let report = dux_core::config_write::merge_unmanaged_keys(
            &mut rendered,
            &"[auth]\nenabled = true\n".parse::<DocumentMut>().unwrap(),
        );
        assert_eq!(report.dropped, vec!["auth".to_string()]);
    }

    /// A port of 0 is `dux server`'s problem alone: the terminal UI starts
    /// with it whether or not the file has it serve in the background.
    #[test]
    fn a_port_of_zero_never_stops_the_terminal_ui() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = dux_core::config::DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            worktrees_root: root.join("worktrees"),
            root,
        };
        fs::write(&paths.config_path, "[server]\nport = 0\n").unwrap();
        ensure_config(&paths).expect("starts when it does not serve");
        fs::write(
            &paths.config_path,
            "[server]\nport = 0\nserve_while_tui = true\n",
        )
        .unwrap();
        ensure_config(&paths).expect("starts when it serves in the background too");
    }

    /// The terminal UI's start (and reload) refuses exactly the files the one
    /// list of start checks says it refuses, for every kind of problem the
    /// list knows: a check the start makes that the list lacks, or the other
    /// way round, fails here.
    #[test]
    fn the_terminal_ui_start_refuses_exactly_what_the_start_checks_say() {
        for fixture in dux_core::start_check_fixtures::FIXTURES {
            let dir = tempfile::TempDir::new().expect("tempdir");
            let root = dir.path().to_path_buf();
            let paths = dux_core::config::DuxPaths {
                config_path: root.join("config.toml"),
                sessions_db_path: root.join("sessions.sqlite3"),
                lock_path: root.join("dux.lock"),
                socket_path: root.join("dux.sock"),
                worktrees_root: root.join("worktrees"),
                root,
            };
            fs::write(&paths.config_path, fixture.text).unwrap();
            let refused = ensure_config(&paths).is_err();
            install_canonical_renderer();
            let listed = dux_core::config::start_problems_of(fixture.text)
                .iter()
                .any(|problem| problem.stops(dux_core::config::Surface::TerminalUi));
            assert_eq!(
                refused, fixture.stops_terminal_ui,
                "{}: start",
                fixture.name
            );
            assert_eq!(
                listed, fixture.stops_terminal_ui,
                "{}: the list",
                fixture.name
            );
        }
    }

    /// Makes a folder writable again when dropped, failed assertion or not, so
    /// its temporary parent can be removed.
    struct Writable<'a>(&'a Path);

    impl Drop for Writable<'_> {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(self.0, fs::Permissions::from_mode(0o755));
        }
    }

    fn agent_environment_paths(root: &Path) -> DuxPaths {
        DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            worktrees_root: root.join("worktrees"),
            root: root.to_path_buf(),
        }
    }

    #[test]
    fn a_freshly_created_file_passes_only_the_groups() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let paths = agent_environment_paths(dir.path());
        let config = ensure_config(&paths).expect("first start");
        assert_eq!(config.agent_environment.passthrough, Vec::<String>::new());
        let written = fs::read_to_string(&paths.config_path).unwrap();
        assert!(
            written.contains("[agent_environment]") && written.contains("passthrough = []"),
            "{written}"
        );
    }

    #[test]
    fn a_list_shortened_to_nothing_stays_empty_through_a_reload() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let paths = agent_environment_paths(dir.path());
        fs::write(&paths.config_path, "[ui]\nleft_width_pct = 30\n").expect("seed");
        let first = ensure_config(&paths).expect("start");
        assert_eq!(first.agent_environment.passthrough, ["*"]);
        let gained = fs::read_to_string(&paths.config_path).unwrap();
        assert!(gained.contains("passthrough = [\"*\"]"), "{gained}");
        let shortened = gained.replace("passthrough = [\"*\"]", "passthrough = []");
        fs::write(&paths.config_path, &shortened).unwrap();
        let reloaded = ensure_config_for_reload(&paths).expect("reload");
        assert_eq!(reloaded.agent_environment.passthrough, Vec::<String>::new());
        assert_eq!(fs::read_to_string(&paths.config_path).unwrap(), shortened);
    }

    /// An older file that cannot take the new table starts all the same, with
    /// every variable passed on and a warning, and is left as it was: once when
    /// its config lock cannot be taken, once when the file cannot be written.
    #[test]
    fn an_older_file_that_cannot_take_the_table_starts_passing_everything() {
        use std::os::unix::fs::PermissionsExt;
        let old = "[ui]\nleft_width_pct = 30\n";

        let locked = tempfile::TempDir::new().expect("tempdir");
        let paths = agent_environment_paths(locked.path());
        fs::write(&paths.config_path, old).expect("seed");
        let lock = dux_core::config_write::ConfigFileLock::lock_path(&paths.config_path);
        fs::write(&lock, "").unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(&lock).is_ok() {
            // Running as root: every file opens, so there is nothing to show.
            return;
        }
        let read_only = tempfile::TempDir::new().expect("tempdir");
        let target_dir = read_only.path().join("store");
        fs::create_dir(&target_dir).unwrap();
        let target = target_dir.join("config.toml");
        fs::write(&target, old).unwrap();
        fs::set_permissions(&target_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let _writable = Writable(&target_dir);
        let linked = agent_environment_paths(&read_only.path().join("dux"));
        fs::create_dir(&linked.root).unwrap();
        std::os::unix::fs::symlink(&target, &linked.config_path).unwrap();

        for (paths, file) in [(&paths, &paths.config_path), (&linked, &target)] {
            let (config, logged) =
                dux_core::logger::capture_for_test(|| ensure_config(paths).expect("starts"));
            assert_eq!(config.agent_environment.passthrough, ["*"], "{file:?}");
            assert_eq!(config.ui.left_width_pct, 30);
            assert!(
                logged
                    .iter()
                    .any(|line| line.starts_with("WARN ") && line.contains("[agent_environment]")),
                "{logged:?}"
            );
            assert_eq!(fs::read_to_string(file).unwrap(), old);
            let reloaded = ensure_config_for_reload(paths).expect("reloads");
            assert_eq!(reloaded.agent_environment.passthrough, ["*"]);
        }
    }

    /// The start reads the config before the log opens, so the warning for a
    /// table it cannot add is raised first and must still reach dux.log. Run in
    /// a process of its own, as the log is process-wide.
    #[test]
    #[ignore = "run by the test that sets up its folders"]
    fn helper_start_then_open_the_log() {
        let (Some(root), Some(log)) = (
            std::env::var_os("DUX_HELD_WARNING_ROOT"),
            std::env::var_os("DUX_HELD_WARNING_LOG"),
        ) else {
            return;
        };
        let paths = agent_environment_paths(Path::new(&root));
        let config = ensure_config(&paths).expect("starts");
        let logging = LoggingConfig {
            path: Path::new(&log).to_string_lossy().into_owned(),
            ..config.logging
        };
        let _ = dux_core::logger::init(&logging, &paths);
    }

    #[test]
    fn the_warning_for_a_table_it_cannot_add_reaches_the_log_opened_after_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().join("config");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("config.toml"), "[ui]\nleft_width_pct = 30\n").expect("seed");
        let lock = dux_core::config_write::ConfigFileLock::lock_path(&root.join("config.toml"));
        fs::write(&lock, "").unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(&lock).is_ok() {
            // Running as root: every file opens, so there is nothing to show.
            return;
        }
        let log = dir.path().join("dux.log");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "config::tests::helper_start_then_open_the_log",
                "--exact",
                "--ignored",
                "--test-threads=1",
            ])
            .env("DUX_HELD_WARNING_ROOT", &root)
            .env("DUX_HELD_WARNING_LOG", &log)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let written = fs::read_to_string(&log).unwrap_or_default();
        assert!(
            written.contains("WARN ") && written.contains("could not add the [agent_environment]"),
            "{written}"
        );
    }

    #[test]
    fn ensure_config_refuses_a_file_it_cannot_start_with_and_writes_nothing() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = dux_core::config::DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            worktrees_root: root.join("worktrees"),
            root,
        };
        for (body, about) in [
            ("[server.auth\npassword_hash = \"\"\n", "server.auth"),
            (
                "[server.auth]\npassword_hash = \"$argon2id$v=19$broken\"\n",
                "server.auth",
            ),
            (
                "[server.auth]\nmax_failed_logins = \"five\"\n",
                "server.auth",
            ),
            (
                "[server]\nbind = \"127.0.0.1:3890\"\n\n[server.auth]\nrequire = \"nowhere\"\n",
                "server.auth",
            ),
            // A log that would be written into a file dux keeps for itself.
            ("[logging]\npath = \"sessions.sqlite3\"\n", "[logging] path"),
            (
                "[server]\nlog_path = \"config.toml\"\n",
                "[server] log_path",
            ),
        ] {
            // Without [agent_environment], as a file from before the table: the
            // start would add it, and a refused start must not.
            fs::write(&paths.config_path, body).expect("seed config");
            let err = ensure_config(&paths).expect_err(body);
            let text = format!("{err:#}");
            assert!(text.contains(about), "{body:?}: {text}");
            assert!(
                text.contains(&paths.config_path.display().to_string()),
                "{body:?}: {text}"
            );
            assert_eq!(
                fs::read_to_string(&paths.config_path).unwrap(),
                body,
                "a refused start writes nothing"
            );
        }
    }

    /// The canonical template documents every `[server.auth]` key, and what it
    /// renders reads back as the same section.
    #[test]
    fn the_template_documents_and_round_trips_server_auth() {
        let mut config = Config::default();
        config.server.auth.password_hash = dux_core::auth::hash_password(
            &dux_core::auth::Password::new("correct horse battery staple".to_string()),
        )
        .expect("hash");
        config.server.auth.blocked_addresses = vec!["203.0.113.0/24".to_string()];
        config.server.auth.require = dux_core::config::AuthRequire::Tailnet;
        let rendered = render_config_documented(&config);
        assert!(rendered.contains("[server.auth]"), "{rendered}");
        let parsed: Config = toml::from_str(&rendered).expect("valid");
        assert_eq!(parsed.server.auth, config.server.auth);
        // The section's own header line: comments elsewhere mention it too.
        let section = rendered
            .split("\n[server.auth]\n")
            .nth(1)
            .expect("section")
            .split("\n[")
            .next()
            .expect("body");
        let json = serde_json::to_value(&config.server.auth).expect("json");
        for key in json.as_object().expect("object").keys() {
            let line = section
                .lines()
                .position(|line| line.starts_with(&format!("{key} = ")))
                .unwrap_or_else(|| panic!("{key} is rendered"));
            assert!(
                section
                    .lines()
                    .nth(line.wrapping_sub(1))
                    .is_some_and(|l| l.starts_with('#')),
                "{key} has a comment above it"
            );
        }
    }

    #[test]
    fn ensure_config_corrects_an_out_of_range_github_probe_interval() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = dux_core::config::DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            worktrees_root: root.join("worktrees"),
            root,
        };
        let body = render_default_config().replace(
            "github_probe_interval_secs = 300",
            "github_probe_interval_secs = 1",
        );
        fs::write(&paths.config_path, &body).expect("seed config");

        let config = ensure_config(&paths).expect("ensure");
        assert_eq!(
            config.ui.github_probe_interval_secs,
            dux_core::config::MIN_GITHUB_PROBE_INTERVAL_SECONDS,
        );
        assert_eq!(
            dux_core::config::github_probe_interval_load_warning(
                config.ui.github_probe_interval_secs
            ),
            None,
            "the value the engine tick reads must have nothing left to warn about",
        );
    }

    #[test]
    fn ensure_config_prunes_stock_gemini_from_existing_config() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = dux_core::config::DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            worktrees_root: root.join("worktrees"),
            root,
        };

        // Seed an existing config that still ships the stock gemini provider,
        // rendered exactly as dux would have written it. The stock block matcher
        // now lives in core (`config_migrate`); this end-to-end test just needs
        // the block on disk to prove `ensure_config` prunes AND persists it.
        let stock_gemini = ProviderCommandConfig {
            command: "gemini".to_string(),
            args: Vec::new(),
            resume_args: Some(vec!["--resume".to_string()]),
            resume_wait_timeout_ms: None,
            install_hint: Some("brew install gemini-cli".to_string()),
            forward_scroll: dux_core::config::ScrollForwarding::Auto,
            web_dragdrop_paste: None,
            cli: None,
            track_conversations: None,
            track_status: None,
            approval_hook: None,
        };
        let mut body = render_default_config();
        render_provider_config(&mut body, "gemini", &stock_gemini);
        fs::write(&paths.config_path, &body).expect("seed config");
        assert!(
            fs::read_to_string(&paths.config_path)
                .unwrap()
                .contains("[providers.gemini]"),
            "precondition: the seeded config carries a gemini block"
        );

        let config = ensure_config(&paths).expect("ensure");

        // The pruned block must be gone from disk and not re-added in memory.
        let saved = fs::read_to_string(&paths.config_path).expect("read");
        assert!(
            !saved.contains("[providers.gemini]"),
            "stock gemini block should be pruned from the persisted config: {saved}"
        );
        assert!(
            config.providers.get("gemini").is_none(),
            "gemini must not be re-added as a default after pruning"
        );
        assert!(
            config.providers.get("claude").is_some(),
            "other providers must survive the prune"
        );
    }
}

/// The legacy `exit_interactive` key, folded into `toggle_fullscreen`.
///
/// These tests run through `ensure_config` end to end (parse, migrate, persist,
/// re-parse) because the bug they pin is a STARTUP failure: an older dux wrote
/// `exit_interactive = ["ctrl-g"]` as an active row, and once ctrl-g became the
/// `toggle_fullscreen` default, `validate_keys` refused to start.
#[cfg(test)]
mod legacy_exit_interactive_tests {
    use super::*;

    fn temp_paths(root: std::path::PathBuf) -> dux_core::config::DuxPaths {
        dux_core::config::DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            worktrees_root: root.join("worktrees"),
            root,
        }
    }

    /// A config as an older dux would have written it: `[keys]` carries an
    /// ACTIVE `exit_interactive` row (dux stores resolved defaults as real
    /// values), optionally alongside a `toggle_fullscreen` row, and none of the
    /// rows for actions that dux did not have yet.
    fn config_with_legacy_row(legacy_row: &str, toggle_row: Option<&str>) -> String {
        let mut out = String::new();
        for line in render_default_config().lines() {
            if line.starts_with("cycle_terminal_layout = ") {
                continue;
            }
            if line.starts_with("toggle_fullscreen = ") {
                match toggle_row {
                    Some(row) => {
                        out.push_str(row);
                        out.push('\n');
                    }
                    None => continue,
                }
                continue;
            }
            out.push_str(line);
            out.push('\n');
            if line.trim() == "[keys]" {
                out.push_str(legacy_row);
                out.push('\n');
                // Deliberately BELOW the legacy row: a comment written above a
                // key is that key's decor in TOML and leaves with it, which is
                // right, since it describes the row being folded away.
                out.push_str("# A comment the user wrote themselves.\n");
            }
        }
        out
    }

    fn seeded_config(body: &str) -> (tempfile::TempDir, dux_core::config::DuxPaths, Config) {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let paths = temp_paths(dir.path().to_path_buf());
        fs::write(&paths.config_path, body).expect("seed config");
        let config = ensure_config(&paths).expect("ensure_config must not fail on a legacy key");
        (dir, paths, config)
    }

    /// Every config generated before the fullscreen-toggle merge carries
    /// `exit_interactive = ["ctrl-g"]`, which now collides with
    /// `toggle_fullscreen`'s own ctrl-g default and aborts startup.
    #[test]
    fn an_old_generated_config_binding_ctrl_g_to_exit_interactive_still_starts() {
        let body = config_with_legacy_row("exit_interactive = [\"ctrl-g\"]", None);
        let (_dir, _paths, config) = seeded_config(&body);

        if let Err(msg) = validate_keys(&config.keys) {
            panic!("a pre-merge config must still start; got:\n{msg}");
        }
        assert_eq!(
            config.keys.bindings.get("toggle_fullscreen"),
            Some(&vec!["ctrl-g".to_string()]),
            "the legacy binding must land on toggle_fullscreen"
        );
        assert!(
            !config.keys.bindings.contains_key("exit_interactive"),
            "the legacy key must not survive the load"
        );
    }

    /// The fold persists: the file on disk converges, and the user's own
    /// comments survive the comment-preserving rewrite.
    #[test]
    fn the_fold_is_written_back_and_preserves_user_comments() {
        let body = config_with_legacy_row("exit_interactive = [\"ctrl-g\"]", None);
        let (_dir, paths, _config) = seeded_config(&body);

        let saved = fs::read_to_string(&paths.config_path).expect("read");
        assert!(
            !saved.contains("exit_interactive"),
            "the legacy key must be gone from disk:\n{saved}"
        );
        assert!(
            saved
                .lines()
                .any(|l| l.trim() == "toggle_fullscreen = [\"ctrl-g\"]"),
            "the folded binding must be on disk as toggle_fullscreen:\n{saved}"
        );
        assert!(
            saved.contains("# A comment the user wrote themselves."),
            "the rewrite must preserve user comments:\n{saved}"
        );
    }

    /// Each folded row's log line names its own action and what it does.
    #[test]
    fn a_renamed_close_terminal_row_logs_its_own_sentence() {
        let fold = FOLDED_KEY_ACTIONS
            .iter()
            .find(|fold| fold.legacy == "delete_terminal")
            .expect("the close action's old name folds");
        assert_eq!(
            fold.rename_sentence(),
            "[keys] \"delete_terminal\" is now called \"close_terminal\"; renamed your binding \
             to \"close_terminal\", which closes the selected terminal"
        );
    }

    /// A binding written under the close action's old name keeps starting dux
    /// and keeps working under the new one.
    #[test]
    fn a_delete_terminal_row_becomes_close_terminal() {
        let (_dir, _paths, config) = seeded_config("[keys]\ndelete_terminal = [\"ctrl-k\"]\n");
        assert!(validate_keys(&config.keys).is_ok());
        assert_eq!(
            config.keys.bindings.get("close_terminal"),
            Some(&vec!["ctrl-k".to_string()])
        );
        assert!(!config.keys.bindings.contains_key("delete_terminal"));
    }

    /// A CUSTOM exit key migrates, and gains the enter-fullscreen half: that is
    /// the point of the merge.
    #[test]
    fn a_custom_exit_key_migrates_and_now_toggles_fullscreen() {
        let body = config_with_legacy_row("exit_interactive = [\"ctrl-e\"]", None);
        let (_dir, _paths, config) = seeded_config(&body);

        assert!(validate_keys(&config.keys).is_ok());
        assert_eq!(
            config.keys.bindings.get("toggle_fullscreen"),
            Some(&vec!["ctrl-e".to_string()]),
            "a custom exit key becomes the fullscreen toggle key"
        );

        let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&config.keys);
        let ctrl_e = crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('e'),
            crossterm::event::KeyModifiers::CONTROL,
        );
        for scope in [
            crate::keybindings::BindingScope::Interactive,
            crate::keybindings::BindingScope::Center,
            crate::keybindings::BindingScope::Left,
        ] {
            assert_eq!(
                bindings.lookup(&ctrl_e, scope),
                Some(crate::keybindings::Action::ToggleFullscreen),
                "ctrl-e must toggle fullscreen in {scope:?}"
            );
        }
    }

    /// Both keys set: the two lists are unioned and deduped rather than one
    /// silently winning.
    #[test]
    fn both_keys_present_union_and_dedupe() {
        let body = config_with_legacy_row(
            "exit_interactive = [\"ctrl-e\", \"ctrl-g\"]",
            Some("toggle_fullscreen = [\"ctrl-g\"]"),
        );
        let (_dir, _paths, config) = seeded_config(&body);

        assert!(validate_keys(&config.keys).is_ok());
        assert_eq!(
            config.keys.bindings.get("toggle_fullscreen"),
            Some(&vec!["ctrl-g".to_string(), "ctrl-e".to_string()]),
            "the destination keeps its own keys first, then gains the legacy extras once"
        );
    }

    /// A user who deliberately UNBOUND the old action wrote an empty row. That
    /// says nothing about the surviving action, so folding it must not silently
    /// take ctrl-g away from the fullscreen toggle.
    #[test]
    fn an_empty_legacy_row_does_not_unbind_the_surviving_action() {
        let body = config_with_legacy_row("exit_interactive = []", None);
        let (_dir, paths, config) = seeded_config(&body);

        assert!(validate_keys(&config.keys).is_ok());
        let bindings = crate::keybindings::RuntimeBindings::from_keys_config(&config.keys);
        assert_eq!(
            bindings.label_for(crate::keybindings::Action::ToggleFullscreen),
            "Ctrl-g",
            "the fullscreen toggle must keep its default key"
        );
        let saved = fs::read_to_string(&paths.config_path).expect("read");
        assert!(
            !saved.contains("exit_interactive"),
            "the empty legacy row is still dropped:\n{saved}"
        );
    }

    /// The fold is not a licence to ignore real conflicts: a genuinely doubled
    /// key still refuses to start.
    #[test]
    fn a_real_conflict_still_fails_after_the_fold() {
        // The legacy row also carries the macro bar's own chord, so the fold
        // hands `toggle_fullscreen` a key that genuinely collides.
        let body = config_with_legacy_row("exit_interactive = [\"ctrl-g\", \"ctrl-\\\\\"]", None);
        let dir = tempfile::TempDir::new().expect("tempdir");
        let paths = temp_paths(dir.path().to_path_buf());
        fs::write(&paths.config_path, &body).expect("seed config");

        // The start's own check of `[keys]` (one of the start checks) refuses it.
        let err = format!(
            "{:#}",
            ensure_config(&paths).expect_err("a real conflict must still be reported")
        );
        assert!(
            err.contains("open_macro_bar") && err.contains("toggle_fullscreen"),
            "expected the macro-bar conflict, got:\n{err}"
        );
    }
}

#[cfg(test)]
mod conversation_settings_render_tests {
    use super::*;

    /// The comment block custom-agents.md quotes is the text dux writes.
    #[test]
    fn the_docs_quote_the_comments_dux_writes() {
        let mut written = String::new();
        render_provider_conversation_settings(
            &mut written,
            &ProviderCommandConfig {
                command: "codex".to_string(),
                ..ProviderCommandConfig::default()
            },
        );
        let docs = include_str!("../../../website/docs/custom-agents.md");
        let explanations: Vec<&str> = written
            .lines()
            .filter(|line| {
                line.starts_with("# ")
                    && !line.starts_with("# cli =")
                    && !line.starts_with("# track_conversations =")
                    && !line.starts_with("# track_status =")
                    && !line.starts_with("# approval_hook =")
            })
            .collect();
        assert!(explanations.len() >= 10, "{written}");
        for line in explanations {
            assert!(docs.contains(&format!("{line}\n")), "the docs lack: {line}");
        }
    }

    /// The comment on `cli_variables`, built from the list of CLIs, names each CLI's
    /// variables as a person reads them.
    #[test]
    fn the_cli_variables_comment_names_each_clis_own_variables() {
        let rendered = render_default_config();
        assert!(
            rendered.contains(
                "# The launched CLI's own variables: ANTHROPIC_* and CLAUDE_* for Claude, OPENAI_*\n\
                 # and CODEX_* for Codex, OPENCODE_*, COPILOT_* with GH_TOKEN, GITHUB_TOKEN and\n\
                 # GH_HOST, GROK_* and XAI_*, AGY_*, ANTIGRAVITY_* and GEMINI_*. A command dux\n\
                 # does not recognise gets none of these.\n\
                 cli_variables = "
            ),
            "{rendered}"
        );
    }

    /// The comments under a provider fit its CLI: the `cli` example names that
    /// CLI where dux knows it, and the Codex-only hook stands only under Codex.
    #[test]
    fn the_comments_under_a_provider_fit_its_cli() {
        let mut config = Config::default();
        config.providers.ensure_defaults();
        config.providers.commands.insert(
            "custom".to_string(),
            ProviderCommandConfig {
                command: "my-agent".to_string(),
                ..ProviderCommandConfig::default()
            },
        );
        let rendered = render_config_documented(&config);
        let block_of = |name: &str| {
            let start = rendered
                .find(&format!("[providers.{name}]\n"))
                .unwrap_or_else(|| panic!("no block for {name}"));
            let rest = &rendered[start + 1..];
            let end = rest.find("\n[").unwrap_or(rest.len());
            rest[..end].to_string()
        };

        for cli in ["claude", "codex", "opencode", "copilot", "grok", "agy"] {
            let block = block_of(cli);
            assert!(
                block.contains(&format!("# cli = \"{cli}\"\n")),
                "{cli} names its own CLI:\n{block}"
            );
            assert_eq!(
                block.contains("approval_hook"),
                cli == "codex",
                "the hook stands only under codex, not {cli}:\n{block}"
            );
        }
        let custom = block_of("custom");
        assert!(custom.contains("# cli = \"claude\"\n"), "{custom}");
        assert!(!custom.contains("approval_hook"), "{custom}");
    }

    /// A fresh config writes `track_conversations` and `track_status` as values and `cli` as an
    /// example, and a wrapper's `cli` survives the round trip.
    #[test]
    fn generated_config_writes_and_reads_back_the_conversation_settings() {
        let mut config = Config::default();
        config.providers.ensure_defaults();
        let wrapper = config
            .providers
            .commands
            .get_mut("claude")
            .expect("claude is shipped");
        wrapper.command = "work-claude".to_string();
        wrapper.cli = Some("claude".to_string());
        config
            .providers
            .commands
            .get_mut("codex")
            .expect("codex is shipped")
            .track_conversations = Some(false);
        config
            .providers
            .commands
            .get_mut("opencode")
            .expect("opencode is shipped")
            .track_status = Some(false);
        let rendered = render_config_documented(&config);
        assert!(
            rendered.contains("# cli = \"opencode\"\n"),
            "the example for the others names their own CLI"
        );
        assert!(rendered.contains("[providers.agy]\n"));

        let parsed: Config = toml::from_str(&rendered).expect("parses back");
        let commands = &parsed.providers.commands;
        assert_eq!(commands["claude"].cli.as_deref(), Some("claude"));
        assert_eq!(commands["opencode"].cli, None);
        assert_eq!(commands["codex"].track_conversations, Some(false));
        assert_eq!(commands["agy"].track_conversations, Some(true));
        assert_eq!(commands["opencode"].track_status, Some(false));
        assert_eq!(commands["claude"].track_status, Some(true));
        assert_eq!(commands["agy"].track_status, Some(true));
        assert_eq!(commands["codex"].approval_hook, Some(true));
        assert_eq!(commands["claude"].approval_hook, None);
    }
}

#[cfg(test)]
mod web_dragdrop_paste_render_tests {
    use super::*;

    /// The generated config must SHOW the setting with its default value and
    /// explain itself in place.
    /// Rendered and parsed back rather than asserted from the format string, so a
    /// broken escape shows up as a failing test instead of an unparseable config.
    #[test]
    fn generated_config_documents_and_carries_web_dragdrop_paste() {
        let config = Config::default();
        let rendered = render_config_documented(&config);

        // The value dux ships for each provider, written out rather than implied.
        assert!(
            rendered.contains("web_dragdrop_paste = \"bare\""),
            "the bare providers must render their value"
        );
        assert!(
            rendered.contains("web_dragdrop_paste = \"single_quoted\""),
            "codex must render its measured value"
        );
        // All four forms are named in the comment, so a user picking one never
        // has to leave the file to find out what the options are.
        for form in [
            "bare",
            "single_quoted",
            "double_quoted",
            "backslash_escaped",
        ] {
            assert!(
                rendered.contains(&format!("#   {form}")),
                "the comment must list the {form} form"
            );
        }
        // The worked example, which is the part that does most of the explaining.
        // Pinned verbatim, because a worked example that is subtly wrong is worse
        // than none: these four strings are what the web's `pastePayload` actually
        // produces for that sample path, and the same four appear on the docs
        // pages, so a change to any of them fails here.
        assert!(
            rendered.contains("A file at:  /home/you/My Project/it's here.png  goes out as"),
            "the comment must show a sample path"
        );
        for line in [
            r"#   bare               /home/you/My Project/it's here.png",
            r"#   single_quoted      '/home/you/My Project/it'\''s here.png'",
            "#   double_quoted      \"/home/you/My Project/it's here.png\"",
            r"#   backslash_escaped  /home/you/My\ Project/it\'s\ here.png",
        ] {
            assert!(
                rendered.contains(line),
                "the worked example must carry this line verbatim: {line}"
            );
        }
        // The reader who is here because a drop did not attach needs BOTH
        // directions, since either kind of wrongness sends them to this setting.
        assert!(
            rendered.contains("probably wants it quoted"),
            "the comment must say what an unattached plain-text path means"
        );
        assert!(
            rendered.contains("probably wants it bare"),
            "the comment must say what a mangled path means"
        );
        // A terminal never reads this, and a reader will otherwise wonder why
        // their terminal ignores it.
        assert!(
            rendered.contains("a terminal runs a shell"),
            "the comment must say the terminal case is not covered by this setting"
        );
        // The line that saves most readers from the rest of it.
        assert!(
            rendered.contains("You almost certainly do not need to touch this"),
            "the comment must say up front that the shipped value is measured"
        );
        // The web-only reason, which is why the key carries a `web_` prefix.
        assert!(
            rendered.contains("terminal emulator's job"),
            "the comment must say why this is web-only"
        );
        // What a wrong value costs, so nobody reads it as dangerous.
        assert!(
            rendered.contains("not attached automatically"),
            "the comment must say what getting it wrong looks like"
        );

        let parsed: Config = toml::from_str(&rendered).expect("rendered config must parse");
        assert_eq!(
            parsed.providers.commands["codex"].resolved_web_dragdrop_paste(),
            dux_core::config::WebDragDropPaste::SingleQuoted
        );
        assert_eq!(
            parsed.providers.commands["claude"].resolved_web_dragdrop_paste(),
            dux_core::config::WebDragDropPaste::Bare
        );
    }
}

#[cfg(test)]
mod port_zero_and_deprecated_key_start_tests {
    use super::*;

    #[test]
    fn the_terminal_ui_still_starts_with_a_background_server_on_port_zero() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let paths = dux_core::config::DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            worktrees_root: root.join("worktrees"),
            root,
        };
        std::fs::write(
            &paths.config_path,
            "[server]\nport = 0\nserve_while_tui = true\n",
        )
        .unwrap();
        // The terminal UI used to start with this file; only its background
        // server reported that it could not bind.
        let result = ensure_config(&paths)
            .map(|_| ())
            .map_err(|e| format!("{e:#}"));
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn the_one_list_agrees_with_the_terminal_ui_start_on_a_deprecated_key_of_the_wrong_type() {
        install_canonical_renderer();
        for raw in [
            "[defaults]\nprompt_for_name = \"yes\"\n",
            "[server]\nbind = 5\n",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().to_path_buf();
            let paths = dux_core::config::DuxPaths {
                config_path: root.join("config.toml"),
                sessions_db_path: root.join("sessions.sqlite3"),
                lock_path: root.join("dux.lock"),
                socket_path: root.join("dux.sock"),
                worktrees_root: root.join("worktrees"),
                root,
            };
            std::fs::write(&paths.config_path, raw).unwrap();
            let started = ensure_config(&paths)
                .map(|_| ())
                .map_err(|e| format!("{e:#}"));
            let listed =
                dux_core::config::start_refusal(raw, dux_core::config::Surface::TerminalUi);
            assert_eq!(
                started.is_ok(),
                listed.is_none(),
                "for {raw:?}: the start said {started:?}, the one list said {listed:?}"
            );
        }
    }
}

#[cfg(test)]
mod entries_named_password_hash_start_tests {
    use super::*;

    /// An environment variable or a provider that happens to be named
    /// `password_hash` is not a password hash; the terminal UI used to start
    /// with such a file.
    #[test]
    fn the_terminal_ui_starts_with_an_env_variable_or_provider_named_password_hash() {
        for body in [
            "[env]\npassword_hash = \"x\"\n",
            "[providers.password_hash]\ncommand = \"mytool\"\n",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().to_path_buf();
            let paths = DuxPaths {
                config_path: root.join("config.toml"),
                sessions_db_path: root.join("sessions.sqlite3"),
                lock_path: root.join("dux.lock"),
                socket_path: root.join("dux.sock"),
                worktrees_root: root.join("worktrees"),
                root,
            };
            std::fs::write(&paths.config_path, body).unwrap();
            let result = ensure_config(&paths)
                .map(|_| ())
                .map_err(|e| format!("{e:#}"));
            assert!(result.is_ok(), "{body:?}: {result:?}");
        }
    }
}

#[cfg(test)]
mod keys_names_tests {
    use super::*;

    /// A token pasted as a `[keys]` name with a binding as its value is
    /// placed by its line, never quoted, by the terminal UI's own check.
    #[test]
    fn an_unknown_action_name_that_breaks_the_rule_is_placed_by_its_line() {
        install_canonical_renderer();
        let raw = "[keys]\n\"sk-proj-AbCdEf0123456789\" = [\"x\"]\n";
        let problems = dux_core::config::start_problems_of(raw);
        assert_ne!(problems, Vec::<StartProblem>::new());
        for problem in &problems {
            assert!(!problem.message.contains("sk-proj"), "{problem:?}");
        }
        assert!(
            problems
                .iter()
                .any(|problem| problem.message.contains("the entry on line 2 of [keys]")),
            "{problems:?}"
        );
    }

    /// The entry's line already names the table, so the refusal names it once.
    #[test]
    fn an_unknown_action_name_does_not_name_the_table_twice() {
        install_canonical_renderer();
        let raw = "[keys]\n\"Generate Commit Message\" = [\"ctrl-g\"]\n";
        let problems = dux_core::config::start_problems_of(raw);
        let message = problems
            .iter()
            .map(|problem| problem.message.as_str())
            .find(|message| message.contains("unknown action"))
            .expect("the unknown action refusal");
        assert_eq!(
            message.matches("[keys]").count(),
            1,
            "the entry already names its table once: {message}"
        );
    }
}

#[cfg(test)]
mod start_corpus_tests;

#[cfg(test)]
mod inline_section_start_tests;
