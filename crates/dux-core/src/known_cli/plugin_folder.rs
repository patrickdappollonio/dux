//! The folder of dux's that a CLI loads with `--plugin-dir`: written for each
//! launch, and left out of the CLI's launches once the CLI refuses it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use crate::conversation::LaunchPreparation;
use crate::conversation::launcher::{LauncherRefused, ReporterFile};
use crate::prose::Prose;
use crate::worker::AgentLaunchRequest;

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

/// A launch's arguments with dux's plugin folder settled, and what the person is told
/// the first time the CLI starts without it.
pub(super) type Settled = (Vec<String>, Option<Prose>);

/// How a CLI refuses dux's plugin folder.
pub(super) struct Refusal {
    /// What the CLI says when it refuses the folder, found in a run's last lines.
    pub(super) says: &'static str,
    /// Why it refuses, as a clause after "because".
    pub(super) why: fn() -> Prose,
}

/// What a CLI's tabs do without dux's plugin folder, with the clause that says so
/// after "Until dux restarts, Claude tabs start without it".
pub(super) enum WithoutIt {
    /// dux does not keep their conversations: only the folder's hooks say what a
    /// tab shows.
    Untracked(fn() -> Prose),
    /// dux still follows their conversations another way.
    StillFollowed(fn() -> Prose),
}

impl WithoutIt {
    /// The clause that says what the tabs do.
    fn clause(&self) -> Prose {
        match self {
            Self::Untracked(clause) | Self::StillFollowed(clause) => clause(),
        }
    }
}

/// One CLI's plugin folder and what dux says when the CLI starts without it.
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
    /// The CLI's name as a sentence says it.
    cli_name: &'static str,
    /// How the CLI refuses the folder.
    refusal: Refusal,
    /// What the CLI's tabs do without the folder.
    without_it: WithoutIt,
    left_out: AtomicBool,
}

/// Why dux could not use a plugin folder.
enum Unusable {
    /// The launches have no home folder.
    NoHome,
    /// The reporters folder or something in it is not as dux keeps it.
    Refused(LauncherRefused),
}

impl PluginFolder {
    pub(super) const fn new(
        folder: &'static str,
        manifest: ReporterFile<'static>,
        hooks: fn(&Path) -> String,
        options_kept: &'static [&'static str],
        cli_name: &'static str,
        refusal: Refusal,
        without_it: WithoutIt,
    ) -> Self {
        Self {
            folder,
            manifest,
            hooks,
            options_kept,
            cli_name,
            refusal,
            without_it,
            left_out: AtomicBool::new(false),
        }
    }

    /// The plugin folder for the person whose home is `home`, with the launcher its
    /// hooks run, each written first when missing or different; the error says why not.
    pub(super) fn ensure(&self, home: &Path) -> Result<PathBuf, LauncherRefused> {
        let launcher = crate::conversation::launcher::ensure_launcher(home)?;
        let hooks = (self.hooks)(&launcher);
        crate::conversation::launcher::ensure_reporter_folder(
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

    /// [`Self::ensure`] in the launches' home.
    fn for_user(&self) -> Result<PathBuf, Unusable> {
        let home = crate::conversation::launcher::launch_home().ok_or(Unusable::NoHome)?;
        self.ensure(&home).map_err(Unusable::Refused)
    }

    /// Whether a launch with `args` may start again without the folder after the
    /// CLI refuses it: this dux has not left it out already and `args` hold none
    /// of [`Self::options_kept`].
    pub(super) fn may_leave_out(&self, args: &[String]) -> bool {
        !self.left_out.load(Ordering::Relaxed)
            && crate::conversation::first_listed_arg(args, self.options_kept, &[]).is_none()
    }

    /// Whether this dux leaves the folder out of the CLI's launches.
    pub(super) fn left_out(&self) -> bool {
        self.left_out.load(Ordering::Relaxed)
    }

    /// Whether a run's last lines say that the CLI refused the folder.
    pub(super) fn refused(&self, excerpt: &[String]) -> bool {
        crate::conversation::excerpt_says(excerpt, self.refusal.says)
    }

    /// Whether dux keeps the CLI's conversations only with the folder.
    pub(super) const fn conversations_need_it(&self) -> bool {
        match self.without_it {
            WithoutIt::Untracked(_) => true,
            WithoutIt::StillFollowed(_) => false,
        }
    }

    /// Leave the folder out of the CLI's launches while this dux runs, as the CLI
    /// refused it. The first time, the answer is what the person is told, which
    /// `dux.log` gets too.
    pub(super) fn leave_out(&self) -> Option<Prose> {
        let opening = Prose::new()
            .text(format!(
                "{} refused dux's plugin folder, because ",
                self.cli_name
            ))
            .then((self.refusal.why)())
            .text(".");
        self.leave_out_saying(|| self.what_its_tabs_do(opening))
    }

    /// Leave the folder out from now on; the first time, `notice`, logged.
    fn leave_out_saying(&self, notice: impl FnOnce() -> Prose) -> Option<Prose> {
        if self.left_out.swap(true, Ordering::Relaxed) {
            return None;
        }
        let notice = notice();
        crate::logger::warn(&notice.plain());
        Some(notice)
    }

    /// `opening`, then what the CLI's tabs do without the folder.
    fn what_its_tabs_do(&self, opening: Prose) -> Prose {
        opening
            .text(format!(
                " Until dux restarts, {} tabs start without it",
                self.cli_name
            ))
            .then(self.without_it.clause())
    }

    /// dux's `args` with its `--plugin-dir` last, or unchanged when the folder is left
    /// out or cannot be used; it may write the folder, so it runs on the launch worker.
    /// A folder that cannot be used is left out from then on, and the first time the
    /// answer carries what the person is told.
    pub(super) fn settle_args(&self, mut args: Vec<String>) -> Settled {
        if self.left_out() {
            return (args, None);
        }
        match self.for_user() {
            Ok(folder) => {
                args.extend([
                    PLUGIN_DIR_OPTION.to_string(),
                    folder.to_string_lossy().into_owned(),
                ]);
                (args, None)
            }
            // A test process that chose no home has no person to leave the folder out for.
            #[cfg(any(test, feature = "test-support"))]
            Err(Unusable::NoHome) => (args, None),
            Err(why) => {
                let notice = self.leave_out_saying(|| self.unusable_notice(&why));
                (args, notice)
            }
        }
    }

    /// The launch of `request` with the folder joined to dux's arguments, and what the
    /// person is told the first time the CLI named `cli` starts without it. A CLI
    /// whose conversations need the folder runs untracked while it is left out.
    pub(super) fn prepare_launch(
        &self,
        cli: &str,
        request: &mut AgentLaunchRequest,
    ) -> LaunchPreparation {
        let mut notice = None;
        let mut args = crate::conversation::settle_duxs_args(request, |_, args| {
            let (args, said) = self.settle_args(args);
            notice = said;
            args
        });
        if self.conversations_need_it() && self.left_out() {
            request.run_untracked();
            args = request.plan.launch_args(&request.provider_config);
        }
        LaunchPreparation {
            warned_this_run: notice
                .map(|sentence| (super::without_duxs_options_notice(cli), sentence)),
            ..LaunchPreparation::with_args(args)
        }
    }

    /// What the person is told when the folder cannot be used: what happened, why,
    /// what the CLI's tabs do and, where it helps, what to do about it.
    fn unusable_notice(&self, why: &Unusable) -> Prose {
        let starts = format!("{} starts without dux's plugin folder", self.cli_name);
        match why {
            Unusable::NoHome => self.what_its_tabs_do(
                Prose::new().text(format!("dux could not find your home folder, so {starts}.")),
            ),
            Unusable::Refused(refused) => self
                .what_its_tabs_do(
                    Prose::new()
                        .text(format!("{starts}, because "))
                        .then(refused.prose())
                        .text("."),
                )
                .then(what_to_do(refused)),
        }
    }
}

/// What the person can do so that a restarted dux uses the folder `refused` names.
fn what_to_do(refused: &LauncherRefused) -> Prose {
    let path = refused.path().display().to_string();
    match refused {
        LauncherRefused::Link(_)
        | LauncherRefused::OtherOwner(_)
        | LauncherRefused::WritableByOthers(_)
        | LauncherRefused::WrongKind(_) => Prose::new()
            .text(" Remove ")
            .name(path)
            .text(" and restart dux to use the folder again."),
        LauncherRefused::Io(..) => Prose::new().text(" Check that ").name(path).text(
            " can be created and written, and that its disk has room, then restart dux to \
                 use the folder again.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> PluginFolder {
        PluginFolder::new(
            "cli",
            ReporterFile {
                path: "plugin.json",
                text: b"{}\n",
                mode: crate::file_modes::PRIVATE_FILE_MODE,
            },
            |_| String::new(),
            &[],
            "Claude",
            Refusal {
                says: "refused",
                why: Prose::new,
            },
            WithoutIt::StillFollowed(|| Prose::new().text(".")),
        )
    }

    /// The last sentence of what the person is told when the folder at `path`
    /// cannot be used for `why`.
    fn last_sentence(why: LauncherRefused) -> String {
        let told = folder().unusable_notice(&Unusable::Refused(why)).plain();
        let (_, last) = told
            .trim_end_matches('.')
            .rsplit_once(". ")
            .expect("more than one sentence");
        format!("{last}.")
    }

    #[test]
    fn the_last_sentence_says_what_to_do_about_the_folder_dux_could_not_use() {
        let path = std::path::PathBuf::from("/home/me/.config/dux/reporters");
        for refused in [
            LauncherRefused::Link(path.clone()),
            LauncherRefused::OtherOwner(path.clone()),
            LauncherRefused::WritableByOthers(path.clone()),
            LauncherRefused::WrongKind(path.clone()),
        ] {
            assert_eq!(
                last_sentence(refused),
                "Remove /home/me/.config/dux/reporters and restart dux to use the folder again."
            );
        }
        for err in [
            std::io::ErrorKind::StorageFull,
            std::io::ErrorKind::ReadOnlyFilesystem,
            std::io::ErrorKind::NotFound,
        ] {
            assert_eq!(
                last_sentence(LauncherRefused::Io(path.clone(), err.into())),
                "Check that /home/me/.config/dux/reporters can be created and written, and that \
                 its disk has room, then restart dux to use the folder again.",
                "{err}"
            );
        }
    }
}
