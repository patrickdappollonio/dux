//! Every answer [`KnownCli`] gives, for every CLI, against the match over the
//! CLIs that gave it before the CLIs had traits, kept in [`reference`] as it was.
//!
//! The inputs reach each CLI's arm and the branches inside it. Leaving dux's
//! plugin folder out changes the whole test process, so that one answer is
//! compared only for the CLIs without a folder; for the others the folder is
//! known by the person's options it keeps.

use serde_json::json;

use super::*;
use crate::conversation::helper::HelperEnv;
use crate::conversation::report;

/// The match over the CLIs as it answered each question, with the values of the
/// constants it read written in.
mod reference {
    use super::super::*;
    use crate::conversation::settle_duxs_args;

    pub(super) const fn as_str(cli: KnownCli) -> &'static str {
        match cli {
            KnownCli::Claude => "claude",
            KnownCli::Codex => "codex",
            KnownCli::OpenCode => "opencode",
            KnownCli::Copilot => "copilot",
            KnownCli::Grok => "grok",
            KnownCli::Agy => "agy",
        }
    }

    pub(super) const fn display_name(cli: KnownCli) -> &'static str {
        match cli {
            KnownCli::Claude => "Claude",
            KnownCli::Codex => "Codex",
            KnownCli::OpenCode => "OpenCode",
            KnownCli::Copilot => "Copilot",
            KnownCli::Grok => "Grok",
            KnownCli::Agy => "Antigravity",
        }
    }

    pub(super) fn first_tracked_version(cli: KnownCli) -> Version {
        let parts: &[u32] = match cli {
            KnownCli::Claude => &[2, 1, 348],
            KnownCli::Codex => &[0, 177, 4],
            KnownCli::OpenCode => &[2, 4, 4],
            KnownCli::Copilot => &[1, 0, 127],
            KnownCli::Grok => &[2, 0, 21],
            KnownCli::Agy => &[1, 5, 31],
        };
        Version::new(parts)
    }

    pub(super) const fn update_switch_args(cli: KnownCli) -> &'static [&'static str] {
        match cli {
            KnownCli::Codex => &["-c", "check_for_update_on_startup=false"],
            KnownCli::Copilot => &["--no-auto-update"],
            KnownCli::Claude | KnownCli::OpenCode | KnownCli::Grok | KnownCli::Agy => &[],
        }
    }

    pub(super) const UPDATE_SWITCH_VARIABLES: &[(&str, &str)] = &[
        ("DISABLE_AUTOUPDATER", "1"),
        ("OPENCODE_DISABLE_AUTOUPDATE", "true"),
        ("GROK_DISABLE_AUTOUPDATER", "1"),
        ("AGY_CLI_DISABLE_AUTO_UPDATE", "true"),
    ];

    pub(super) fn continues_from_before(cli: KnownCli) -> bool {
        if cli == KnownCli::Copilot && crate::conversation::test_hooks::COPILOT_CONTINUES.get() {
            return true;
        }
        match cli {
            KnownCli::Claude
            | KnownCli::Codex
            | KnownCli::OpenCode
            | KnownCli::Grok
            | KnownCli::Agy => true,
            KnownCli::Copilot => false,
        }
    }

    pub(super) const fn earlier_conversations_command(cli: KnownCli) -> Option<&'static str> {
        match cli {
            KnownCli::Copilot => Some("/resume"),
            KnownCli::Claude
            | KnownCli::Codex
            | KnownCli::OpenCode
            | KnownCli::Grok
            | KnownCli::Agy => None,
        }
    }

    pub(super) const fn picks_id(cli: KnownCli) -> bool {
        match cli {
            KnownCli::Claude | KnownCli::OpenCode | KnownCli::Copilot | KnownCli::Grok => true,
            KnownCli::Codex | KnownCli::Agy => false,
        }
    }

    pub(super) fn new_conversation_id(cli: KnownCli) -> Option<ConversationId> {
        if !picks_id(cli) {
            return None;
        }
        Some(match cli {
            KnownCli::OpenCode => opencode::OpenCode
                .new_id()
                .expect("OpenCode takes dux's id"),
            KnownCli::Claude
            | KnownCli::Codex
            | KnownCli::Copilot
            | KnownCli::Grok
            | KnownCli::Agy => ConversationId::new_uuid(),
        })
    }

    pub(super) const fn reports_only_over_socket(cli: KnownCli) -> bool {
        match cli {
            KnownCli::Agy => true,
            KnownCli::Claude
            | KnownCli::Codex
            | KnownCli::OpenCode
            | KnownCli::Copilot
            | KnownCli::Grok => false,
        }
    }

    pub(super) const fn first_report_confirms_reopen(cli: KnownCli) -> bool {
        match cli {
            KnownCli::OpenCode | KnownCli::Grok | KnownCli::Agy => true,
            KnownCli::Claude | KnownCli::Codex | KnownCli::Copilot => false,
        }
    }

    pub(super) const fn missing_reopen_opens_another(cli: KnownCli) -> bool {
        match cli {
            KnownCli::Grok => true,
            KnownCli::Claude
            | KnownCli::Codex
            | KnownCli::OpenCode
            | KnownCli::Copilot
            | KnownCli::Agy => false,
        }
    }

    pub(super) fn create_args(cli: KnownCli, id: Option<&ConversationId>) -> Vec<String> {
        match cli {
            KnownCli::Claude => claude::Claude.create_args(id),
            KnownCli::Codex => codex::Codex.create_args(id),
            KnownCli::OpenCode => opencode::OpenCode.create_args(id),
            KnownCli::Copilot => copilot::Copilot.create_args(id),
            KnownCli::Grok => grok::Grok.create_args(id),
            KnownCli::Agy => agy::Agy.create_args(id),
        }
    }

    pub(super) fn reopen_args(cli: KnownCli, id: &ConversationId) -> Vec<String> {
        match cli {
            KnownCli::Claude => claude::Claude.reopen_args(id),
            KnownCli::Codex => codex::Codex.reopen_args(id),
            KnownCli::OpenCode => opencode::OpenCode.reopen_args(id),
            KnownCli::Copilot => copilot::Copilot.reopen_args(id),
            KnownCli::Grok => grok::Grok.reopen_args(id),
            KnownCli::Agy => agy::Agy.reopen_args(id),
        }
    }

    pub(super) fn chosen_id_taken(cli: KnownCli, id: &ConversationId, excerpt: &[String]) -> bool {
        match cli {
            KnownCli::Claude => claude::Claude.says_id_taken(id, excerpt),
            KnownCli::Codex
            | KnownCli::OpenCode
            | KnownCli::Copilot
            | KnownCli::Grok
            | KnownCli::Agy => false,
        }
    }

    pub(super) fn may_leave_out_duxs_options(cli: KnownCli, args: &[String]) -> bool {
        match cli {
            KnownCli::Claude => claude::PLUGIN.may_leave_out(args),
            KnownCli::Grok => grok::PLUGIN.may_leave_out(args),
            KnownCli::Codex | KnownCli::OpenCode | KnownCli::Copilot | KnownCli::Agy => false,
        }
    }

    pub(super) fn refused_duxs_options(cli: KnownCli, excerpt: &[String]) -> bool {
        match cli {
            KnownCli::Claude => excerpt_says(excerpt, "managed settings (disableSideloadFlags)"),
            KnownCli::Grok => excerpt_says(excerpt, "error: unexpected argument '--plugin-dir'"),
            KnownCli::Codex | KnownCli::OpenCode | KnownCli::Copilot | KnownCli::Agy => false,
        }
    }

    pub(super) fn leave_out_duxs_options(cli: KnownCli) -> Option<crate::prose::Prose> {
        match cli {
            KnownCli::Claude => claude::PLUGIN.leave_out(),
            KnownCli::Grok => grok::PLUGIN.leave_out(),
            KnownCli::Codex | KnownCli::OpenCode | KnownCli::Copilot | KnownCli::Agy => None,
        }
    }

    pub(super) const fn tracked_only_with_duxs_options(cli: KnownCli) -> bool {
        match cli {
            KnownCli::Claude => true,
            KnownCli::Codex
            | KnownCli::OpenCode
            | KnownCli::Copilot
            | KnownCli::Grok
            | KnownCli::Agy => false,
        }
    }

    pub(super) fn duxs_options_left_out(cli: KnownCli) -> bool {
        match cli {
            KnownCli::Claude => claude::PLUGIN.left_out(),
            KnownCli::Grok => grok::PLUGIN.left_out(),
            KnownCli::Codex | KnownCli::OpenCode | KnownCli::Copilot | KnownCli::Agy => false,
        }
    }

    pub(super) fn without_duxs_options_notice(cli: KnownCli) -> String {
        format!("without_duxs_options:{}", as_str(cli))
    }

    pub(super) fn prepare_launch(
        cli: KnownCli,
        request: &mut crate::worker::AgentLaunchRequest,
        launch_env: &[(String, String)],
    ) -> LaunchPreparation {
        match cli {
            KnownCli::Claude => settle_plugin_args(cli, request, &claude::PLUGIN),
            KnownCli::Codex => {
                LaunchPreparation::with_args(settle_duxs_args(request, codex::settle_args))
            }
            KnownCli::Grok => settle_plugin_args(cli, request, &grok::PLUGIN),
            KnownCli::OpenCode => opencode::OpenCode.prepare_launch(request, launch_env),
            KnownCli::Agy => agy::Agy.prepare_launch(request, launch_env),
            KnownCli::Copilot => {
                LaunchPreparation::with_args(request.plan.launch_args(&request.provider_config))
            }
        }
    }

    fn settle_plugin_args(
        cli: KnownCli,
        request: &mut crate::worker::AgentLaunchRequest,
        folder: &plugin_folder::PluginFolder,
    ) -> LaunchPreparation {
        let mut notice = None;
        let mut args = settle_duxs_args(request, |_, args| {
            let (args, said) = folder.settle_args(args);
            notice = said;
            args
        });
        if tracked_only_with_duxs_options(cli) && duxs_options_left_out(cli) {
            request.run_untracked();
            args = request.plan.launch_args(&request.provider_config);
        }
        LaunchPreparation {
            warned_this_run: notice.map(|sentence| (without_duxs_options_notice(cli), sentence)),
            ..LaunchPreparation::with_args(args)
        }
    }

    pub(super) fn follow_list(
        cli: KnownCli,
        request: &crate::worker::AgentLaunchRequest,
    ) -> Option<grok::ListFollow> {
        match cli {
            KnownCli::Grok => grok::Grok.follow_list(request),
            KnownCli::Claude
            | KnownCli::Codex
            | KnownCli::OpenCode
            | KnownCli::Copilot
            | KnownCli::Agy => None,
        }
    }

    pub(super) fn resume_command_args(cli: KnownCli, id: &ConversationId) -> Vec<String> {
        match cli {
            KnownCli::Claude => claude::Claude.resume_command_args(id),
            KnownCli::Codex => codex::Codex.resume_command_args(id),
            KnownCli::OpenCode => opencode::OpenCode.resume_command_args(id),
            KnownCli::Copilot => copilot::Copilot.resume_command_args(id),
            KnownCli::Grok => grok::Grok.resume_command_args(id),
            KnownCli::Agy => agy::Agy.resume_command_args(id),
        }
    }

    pub(super) fn launch_variables(cli: KnownCli, secret: &str) -> Vec<(String, String)> {
        match cli {
            KnownCli::Claude => claude::Claude.launch_variables(secret),
            KnownCli::Codex => codex::Codex.launch_variables(secret),
            KnownCli::OpenCode => opencode::OpenCode.launch_variables(secret),
            KnownCli::Copilot => copilot::Copilot.launch_variables(secret),
            KnownCli::Grok => grok::Grok.launch_variables(secret),
            KnownCli::Agy => agy::Agy.launch_variables(secret),
        }
    }

    pub(super) fn continue_args(cli: KnownCli) -> Vec<String> {
        match cli {
            KnownCli::Claude => claude::Claude.continue_args(),
            KnownCli::Codex => codex::Codex.continue_args(),
            KnownCli::OpenCode | KnownCli::Copilot | KnownCli::Grok | KnownCli::Agy => Vec::new(),
        }
    }

    pub(super) fn untracking_arg(cli: KnownCli, args: &[String]) -> Option<UntrackingArg> {
        match cli {
            KnownCli::Claude => claude::Claude.untracking_arg(args),
            KnownCli::Codex => codex::Codex.untracking_arg(args),
            KnownCli::OpenCode => opencode::OpenCode.untracking_arg(args),
            KnownCli::Copilot => copilot::Copilot.untracking_arg(args),
            KnownCli::Grok => grok::Grok.untracking_arg(args),
            KnownCli::Agy => agy::Agy.untracking_arg(args),
        }
    }

    pub(super) const fn plain_continue_args(cli: KnownCli) -> &'static [&'static [&'static str]] {
        match cli {
            KnownCli::Claude | KnownCli::OpenCode | KnownCli::Grok | KnownCli::Agy => &[&["-c"]],
            KnownCli::Codex => &[],
            KnownCli::Copilot => &[&["--continue"]],
        }
    }

    pub(super) fn helper_answer(
        cli: KnownCli,
        input: &serde_json::Value,
        env: &helper::HelperEnv,
    ) -> helper::HelperAnswer {
        if let Some(answer) = helper::test_answer(cli, input) {
            return answer;
        }
        match cli {
            KnownCli::Claude => claude::Claude.read_hook(input, env),
            KnownCli::Codex => codex::Codex.read_hook(input, env),
            KnownCli::OpenCode => opencode::OpenCode.read_hook(input, env),
            KnownCli::Copilot => copilot::Copilot.read_hook(input, env),
            KnownCli::Grok => grok::Grok.read_hook(input, env),
            KnownCli::Agy => agy::Agy.read_hook(input, env),
        }
    }

    pub(super) const fn report_runs_apart(cli: KnownCli) -> bool {
        match cli {
            KnownCli::Agy => true,
            KnownCli::Claude
            | KnownCli::Codex
            | KnownCli::OpenCode
            | KnownCli::Copilot
            | KnownCli::Grok => false,
        }
    }

    pub(super) fn command_to_become(cli: KnownCli) -> Option<String> {
        match cli {
            KnownCli::Agy => agy::Agy.command_to_become(),
            KnownCli::Claude
            | KnownCli::Codex
            | KnownCli::OpenCode
            | KnownCli::Copilot
            | KnownCli::Grok => None,
        }
    }

    pub(super) fn missing_wording(cli: KnownCli, excerpt: &[String]) -> MissingWording {
        let sentences: &[(&str, MissingWording)] = match cli {
            KnownCli::Claude => &[
                ("No conversation found", MissingWording::Gone),
                (
                    "is running in the background",
                    MissingWording::OpenElsewhere,
                ),
            ],
            KnownCli::Codex => &[
                ("No saved session found with ID", MissingWording::Gone),
                ("no rollout found for thread id", MissingWording::Gone),
            ],
            KnownCli::OpenCode => &[],
            KnownCli::Copilot => &[
                ("No session, task, or name matched", MissingWording::Gone),
                ("SessionInUseError", MissingWording::OpenElsewhere),
                ("Session in use", MissingWording::OpenElsewhere),
            ],
            KnownCli::Grok => &[
                ("No session found with ID", MissingWording::Gone),
                (
                    "is open in another Grok window",
                    MissingWording::OpenElsewhere,
                ),
            ],
            KnownCli::Agy => &[("\" not found", MissingWording::Gone)],
        };
        sentences
            .iter()
            .find(|(text, _)| excerpt_says(excerpt, text))
            .map_or(MissingWording::DidNotOpen, |(_, wording)| *wording)
    }
}

/// The id dux chose, in the shape every CLI takes.
const CHOSEN: &str = "0b6d1f0e-8a2b-4c1d-9e3f-123456789abc";

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_string()).collect()
}

fn chosen() -> ConversationId {
    ConversationId::parse(CHOSEN).expect("a valid id")
}

/// The person's arguments: none, plain options, and each CLI's options and
/// subcommands that choose a conversation, run without a screen, open with a
/// prompt, name settings or are kept from leaving dux's folder out.
const ARGUMENTS: &[&[&str]] = &[
    &[],
    &["--model", "x"],
    &["-c"],
    &["--continue"],
    &["-r"],
    &["--resume=abc"],
    &["--session-id", "abc"],
    &["-n", "name"],
    &["-w"],
    &["--conversation", "abc"],
    &["-p", "hi"],
    &["--print"],
    &["--prompt", "hi"],
    &["--acp"],
    &["--remote"],
    &["--bg"],
    &["-C", "/somewhere"],
    &["--cd", "/somewhere"],
    &["-i", "hi"],
    &["--prompt-interactive", "hi"],
    &["exec"],
    &["resume"],
    &["fork"],
    &["run"],
    &["serve"],
    &["--", "hello"],
    &["hello"],
    &["-m", "exec"],
    &["--settings", "{}"],
    &["--settings", "not json"],
    &["--settings=/home/me/settings.json"],
    &["--plugin-dir", "~/mine"],
    &["--plugin-dir=~/mine"],
    &["--agents", "{}"],
    &["--mcp-config", "x.json"],
];

/// A run's last lines: each CLI's sentences for a conversation that did not
/// open, a refusal of dux's folder, the chosen id taken, and none of them.
fn excerpts() -> Vec<Vec<String>> {
    let mut excerpts: Vec<Vec<String>> = [
        "No conversation found with session ID: x",
        "Session x is running in the background",
        "Error: No saved session found with ID x",
        "Error: no rollout found for thread id x",
        "No session, task, or name matched x",
        "SessionInUseError: x",
        "Session in use",
        "No session found with ID x",
        "x is open in another Grok window",
        "Conversation \"x\" not found",
        "Error: --plugin-dir is disabled by your organization's managed settings (disableSideloadFlags)",
        "error: unexpected argument '--plugin-dir' found",
        "nothing that dux reads",
    ]
    .into_iter()
    .map(|line| vec![line.to_string()])
    .collect();
    excerpts.push(vec![format!(
        "Error: Session ID {CHOSEN} is already in use."
    )]);
    excerpts.push(vec![
        "Error: Session ID ".to_string(),
        format!("{CHOSEN} is already in"),
        " use.".to_string(),
    ]);
    excerpts.push(Vec::new());
    excerpts
}

#[test]
fn names_versions_and_update_switches_are_as_the_match_gave() {
    for cli in KnownCli::ALL {
        assert_eq!(cli.as_str(), reference::as_str(cli));
        assert_eq!(cli.to_string(), reference::as_str(cli));
        assert_eq!(cli.display_name(), reference::display_name(cli));
        assert_eq!(KnownCli::parse(reference::as_str(cli)), Some(cli));
        assert_eq!(
            cli.first_tracked_version(),
            reference::first_tracked_version(cli),
            "{cli}"
        );
        assert_eq!(
            cli.update_switch_args(),
            reference::update_switch_args(cli),
            "{cli}"
        );
    }
    for word in ["", "Claude", "claude ", "cursor-agent", "gemini"] {
        assert_eq!(KnownCli::parse(word), None, "{word:?}");
    }
    assert_eq!(
        UPDATE_SWITCH_VARIABLES.to_vec(),
        reference::UPDATE_SWITCH_VARIABLES.to_vec()
    );
}

/// `variables` without the control socket's path, which is the process's own and
/// which other tests change between two reads.
fn without_socket(variables: Vec<(String, String)>) -> Vec<(String, String)> {
    variables
        .into_iter()
        .filter(|(name, _)| name != report::SOCKET_VARIABLE)
        .collect()
}

#[test]
fn how_conversations_start_and_reopen_is_as_the_match_gave() {
    let id = chosen();
    for cli in KnownCli::ALL {
        assert_eq!(
            cli.continues_from_before(),
            reference::continues_from_before(cli),
            "{cli}"
        );
        assert_eq!(
            cli.earlier_conversations_command(),
            reference::earlier_conversations_command(cli),
            "{cli}"
        );
        let shape = |id: Option<ConversationId>| {
            id.map(|id| (id.as_str().starts_with("ses_"), id.as_str().chars().count()))
        };
        assert_eq!(
            shape(cli.new_conversation_id()),
            shape(reference::new_conversation_id(cli)),
            "{cli}"
        );
        assert_eq!(
            cli.reports_only_over_socket(),
            reference::reports_only_over_socket(cli),
            "{cli}"
        );
        assert_eq!(
            cli.first_report_confirms_reopen(),
            reference::first_report_confirms_reopen(cli),
            "{cli}"
        );
        assert_eq!(
            cli.missing_reopen_opens_another(),
            reference::missing_reopen_opens_another(cli),
            "{cli}"
        );
        assert_eq!(
            cli.create_args(None),
            reference::create_args(cli, None),
            "{cli}"
        );
        assert_eq!(
            cli.create_args(Some(&id)),
            reference::create_args(cli, Some(&id)),
            "{cli}"
        );
        assert_eq!(
            cli.reopen_args(&id),
            reference::reopen_args(cli, &id),
            "{cli}"
        );
        assert_eq!(
            cli.resume_command_args(&id),
            reference::resume_command_args(cli, &id),
            "{cli}"
        );
        assert_eq!(cli.continue_args(), reference::continue_args(cli), "{cli}");
        assert_eq!(
            without_socket(cli.launch_variables("duxtrialtoken0123456789abcdefABCD")),
            without_socket(reference::launch_variables(
                cli,
                "duxtrialtoken0123456789abcdefABCD"
            )),
            "{cli}"
        );
        assert_eq!(
            cli.plain_continue_args(),
            reference::plain_continue_args(cli),
            "{cli}"
        );
    }
}

/// The test switch that makes Copilot continue an agent's earlier conversation
/// is answered as before.
#[test]
fn copilot_continues_from_before_while_the_test_switch_is_on() {
    crate::conversation::test_hooks::COPILOT_CONTINUES.set(true);
    let answers: Vec<_> = KnownCli::ALL
        .into_iter()
        .map(|cli| {
            (
                cli.continues_from_before(),
                reference::continues_from_before(cli),
            )
        })
        .collect();
    crate::conversation::test_hooks::COPILOT_CONTINUES.set(false);
    for (cli, (answer, reference)) in KnownCli::ALL.into_iter().zip(answers) {
        assert_eq!(answer, reference, "{cli}");
    }
}

#[test]
fn the_persons_arguments_are_read_as_the_match_read_them() {
    for cli in KnownCli::ALL {
        for args in ARGUMENTS {
            let args = words(args);
            assert_eq!(
                cli.untracking_arg(&args),
                reference::untracking_arg(cli, &args),
                "{cli} {args:?}"
            );
            assert_eq!(
                cli.may_leave_out_duxs_options(&args),
                reference::may_leave_out_duxs_options(cli, &args),
                "{cli} {args:?}"
            );
        }
    }
}

#[test]
fn a_runs_last_lines_are_read_as_the_match_read_them() {
    let id = chosen();
    for cli in KnownCli::ALL {
        for excerpt in excerpts() {
            assert_eq!(
                cli.missing_wording(&excerpt),
                reference::missing_wording(cli, &excerpt),
                "{cli} {excerpt:?}"
            );
            assert_eq!(
                cli.chosen_id_taken(&id, &excerpt),
                reference::chosen_id_taken(cli, &id, &excerpt),
                "{cli} {excerpt:?}"
            );
            assert_eq!(
                cli.refused_duxs_options(&excerpt),
                reference::refused_duxs_options(cli, &excerpt),
                "{cli} {excerpt:?}"
            );
        }
    }
}

#[test]
fn dux_s_plugin_folder_is_answered_as_the_match_answered() {
    for cli in KnownCli::ALL {
        assert_eq!(
            cli.tracked_only_with_duxs_options(),
            reference::tracked_only_with_duxs_options(cli),
            "{cli}"
        );
        assert_eq!(
            cli.duxs_options_left_out(),
            reference::duxs_options_left_out(cli),
            "{cli}"
        );
        assert_eq!(
            cli.without_duxs_options_notice(),
            reference::without_duxs_options_notice(cli),
            "{cli}"
        );
    }
    for cli in [
        KnownCli::Codex,
        KnownCli::OpenCode,
        KnownCli::Copilot,
        KnownCli::Agy,
    ] {
        assert_eq!(
            cli.leave_out_duxs_options(),
            reference::leave_out_duxs_options(cli),
            "{cli}"
        );
    }
}

#[test]
fn hooks_are_answered_as_the_match_answered_them() {
    let env = HelperEnv {
        token: Some("duxtrialtoken0123456789abcdefABCD".to_string()),
        time_ms: 1_700_000_000_000,
    };
    let inputs = [
        json!({}),
        json!({ "hook_event_name": "UserPromptSubmit", "session_id": CHOSEN }),
        json!({ "hook_event_name": "SessionStart", "source": "resume", "session_id": CHOSEN }),
        json!({ "hook_event_name": "SessionStart", "source": "startup", "session_id": CHOSEN }),
        json!({ "hook_event_name": "UserPromptSubmit", "session_id": CHOSEN, "agent_id": "a" }),
        json!({ "session_id": CHOSEN, "transcript_path": "/nonexistent/rollout.jsonl" }),
        json!({ "hookEventName": "session_start", "sessionId": CHOSEN, "source": "load" }),
        json!({ "hook_event_name": "UserPromptSubmit", "session_id": CHOSEN, "subagentType": "x" }),
        json!({ "agent_state": "idle", "conversation_id": CHOSEN }),
        json!({ "agent_state": "working", "conversation_id": "" }),
        json!({ "agent_state": "signing_in" }),
    ];
    for cli in KnownCli::ALL {
        for input in &inputs {
            assert_eq!(
                cli.helper_answer(input, &env),
                reference::helper_answer(cli, input, &env),
                "{cli} {input}"
            );
        }
        assert_eq!(
            cli.report_runs_apart(),
            reference::report_runs_apart(cli),
            "{cli}"
        );
        assert_eq!(
            cli.command_to_become(),
            reference::command_to_become(cli),
            "{cli}"
        );
    }
}

/// The first tab's launch of a new agent on `cli`'s provider, tracked.
fn launch_request(
    cli: KnownCli,
) -> (
    crate::worker::AgentLaunchRequest,
    crate::test_scratch::ScratchDir,
) {
    let (mut engine, scratch) = crate::engine::test_support::test_engine();
    let name = cli.as_str();
    // The test command's `-c` would read as a plain "continue" or turn tracking off.
    engine
        .config
        .providers
        .commands
        .get_mut(name)
        .expect("configured")
        .args
        .clear();
    engine.know_provider_cli_for_tests(
        name,
        cli,
        &reference::first_tracked_version(cli).to_string(),
    );
    let mut session = crate::engine::test_support::sample_session("s1", "p1", "feat");
    session.provider = crate::model::ProviderKind::new(name);
    engine.sessions.push(session.clone());
    let request = engine.build_tab_launch_request(
        crate::ids::TabId::new("s1-slot"),
        Some(crate::model::ProviderKind::new(name)),
        session,
        crate::model::ConversationStart::Fresh,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    assert_eq!(request.plan.cli, Some(cli), "the launch is tracked");
    (request, scratch)
}

#[test]
fn a_launch_is_prepared_and_followed_as_the_match_did() {
    for cli in KnownCli::ALL {
        let (request, _scratch) = launch_request(cli);
        let mut theirs = request.clone();
        let mut ours = request;
        let prepared = cli.prepare_launch(&mut ours, &[]);
        let expected = reference::prepare_launch(cli, &mut theirs, &[]);
        assert_eq!(format!("{prepared:?}"), format!("{expected:?}"), "{cli}");
        assert_eq!(
            format!("{:?}", ours.plan),
            format!("{:?}", theirs.plan),
            "{cli}"
        );
        assert_eq!(
            cli.follow_list(&ours).is_some(),
            reference::follow_list(cli, &theirs).is_some(),
            "{cli}"
        );
    }
}
