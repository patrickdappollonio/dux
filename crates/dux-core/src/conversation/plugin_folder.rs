//! The folder of dux's that a CLI loads with `--plugin-dir`: written for each
//! launch, and left out of the CLI's launches once the CLI refuses it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use super::launcher::{LauncherRefused, ReporterFile};

/// Where the CLI looks for a plugin's hooks in its folder.
pub(super) const PLUGIN_HOOKS_PATH: &str = "hooks/hooks.json";

/// How long the CLI waits for dux's hook, in seconds.
const HOOK_TIMEOUT_SECONDS: u64 = 5;

/// The hook events dux adds a hook to.
pub(super) const HOOK_EVENTS: [&str; 2] = ["SessionStart", "UserPromptSubmit"];

/// The option that loads a plugin from a folder for one launch.
pub(super) const PLUGIN_DIR_OPTION: &str = "--plugin-dir";

/// The text of the hooks file whose every event in [`HOOK_EVENTS`] runs `hook`
/// for up to [`HOOK_TIMEOUT_SECONDS`].
pub(super) fn hooks_text(mut hook: Value) -> String {
    hook["timeout"] = HOOK_TIMEOUT_SECONDS.into();
    let group = serde_json::json!({ "hooks": [hook] });
    let hooks: serde_json::Map<String, Value> = HOOK_EVENTS
        .iter()
        .map(|event| (event.to_string(), Value::Array(vec![group.clone()])))
        .collect();
    let mut text =
        serde_json::to_string_pretty(&serde_json::json!({ "hooks": hooks })).unwrap_or_default();
    text.push('\n');
    text
}

/// One CLI's plugin folder and what dux says when it cannot use it.
pub(super) struct PluginFolder {
    /// The folder's name inside the reporters folder.
    pub(super) folder: &'static str,
    /// The plugin's manifest, where the CLI looks for it in the folder.
    pub(super) manifest: ReporterFile<'static>,
    /// The hooks file's text for the launcher at the path given.
    pub(super) hooks: fn(&Path) -> String,
    /// The person's options that keep a launch from starting again without the
    /// folder after the CLI refuses it.
    pub(super) options_kept: &'static [&'static str],
    /// The start of the line `dux.log` gets the first time the folder cannot be
    /// used; the reason follows.
    pub(super) unusable_warning: &'static str,
    /// The line `dux.log` gets the first time the folder is left out.
    pub(super) left_out_warning: &'static str,
    said_unusable: AtomicBool,
    left_out: AtomicBool,
}

impl PluginFolder {
    pub(super) const fn new(
        folder: &'static str,
        manifest: ReporterFile<'static>,
        hooks: fn(&Path) -> String,
        options_kept: &'static [&'static str],
        unusable_warning: &'static str,
        left_out_warning: &'static str,
    ) -> Self {
        Self {
            folder,
            manifest,
            hooks,
            options_kept,
            unusable_warning,
            left_out_warning,
            said_unusable: AtomicBool::new(false),
            left_out: AtomicBool::new(false),
        }
    }

    /// The plugin folder for the person whose home is `home`, with the launcher its
    /// hooks run, each written first when missing or different; the error says why not.
    pub(super) fn ensure(&self, home: &Path) -> Result<PathBuf, LauncherRefused> {
        let launcher = super::launcher::ensure_launcher(home)?;
        let hooks = (self.hooks)(&launcher);
        super::launcher::ensure_reporter_folder(
            home,
            self.folder,
            &[
                self.manifest,
                ReporterFile {
                    path: PLUGIN_HOOKS_PATH,
                    text: hooks.as_bytes(),
                    mode: crate::file_modes::PRIVATE_FILE_MODE,
                },
            ],
        )
    }

    /// [`Self::ensure`] in the launches' home; the first time it cannot be used,
    /// `dux.log` says why.
    fn for_user(&self) -> Option<PathBuf> {
        let found = super::launcher::launch_home()
            .ok_or_else(|| "this user has no home folder".to_string())
            .and_then(|home| {
                self.ensure(&home)
                    .map_err(|refused| format!("{refused}; remove it so dux can write it again"))
            });
        found
            .inspect_err(|why| {
                if !self.said_unusable.swap(true, Ordering::Relaxed) {
                    crate::logger::warn(&format!("{}: {why}.", self.unusable_warning));
                }
            })
            .ok()
    }

    /// Whether a launch with `args` may start again without the folder after the
    /// CLI refuses it: this dux has not left it out already and `args` hold none
    /// of [`Self::options_kept`].
    pub(super) fn may_leave_out(&self, args: &[String]) -> bool {
        !self.left_out.load(Ordering::Relaxed)
            && super::first_listed_arg(args, self.options_kept, &[]).is_none()
    }

    /// Leave the folder out of the CLI's launches while this dux runs; the first
    /// time, `dux.log` says so.
    pub(super) fn leave_out(&self) {
        if !self.left_out.swap(true, Ordering::Relaxed) {
            crate::logger::warn(self.left_out_warning);
        }
    }

    /// dux's `args` with its `--plugin-dir` last, or unchanged when the folder cannot
    /// be used or is left out; it may write the folder, so it runs on the launch worker.
    pub(super) fn settle_args(&self, mut args: Vec<String>) -> Vec<String> {
        if self.left_out.load(Ordering::Relaxed) {
            return args;
        }
        if let Some(folder) = self.for_user() {
            args.extend([
                PLUGIN_DIR_OPTION.to_string(),
                folder.to_string_lossy().into_owned(),
            ]);
        }
        args
    }
}
