//! How dux starts and follows GitHub Copilot CLI conversations.
//!
//! dux chooses a new conversation's id and passes it with `--session-id`, and
//! reopens one with `--resume`. Copilot itself reports the conversation on screen
//! in an `OSC 7577` sequence signed with the secret dux gives it in
//! `OSC7577_TOKEN`, at every switch and at its first message: `<body>:mac=<hex>`,
//! where `<body>` is `pid=<n>:time=<unix seconds>:` and then `clear=1` or
//! `argv=<base64>,…:cwd=<base64>`, and the signature is the hex SHA-256 of
//! `<body>:<secret>`. dux reads only the id of the `--resume=` entry of `argv`
//! and never runs the command it describes.

use base64::Engine as _;
use sha2::{Digest as _, Sha256};

use super::KnownCli;
use super::interface::{Cli, Conversations, FromBefore, UpdateSwitch};
use crate::conversation::{
    ArgNames, ConversationId, MissingWording, Report, ReportEvent, ReportOrigin, UntrackingArg,
    Version,
};

/// The variable Copilot reads its report secret from, and removes from its own
/// environment at start.
const SECRET_VARIABLE: &str = "OSC7577_TOKEN";

/// The update switch: Copilot does not update itself inside dux.
const NO_UPDATE: &str = "--no-auto-update";

/// The person's arguments that choose the conversation.
const CHOOSES_CONVERSATION: ArgNames = ArgNames {
    long: &[
        "--continue",
        "--resume",
        "--session-id",
        "--connect",
        "--name",
        "--worktree",
    ],
    short: &['n'],
};

/// The person's arguments that run Copilot without a screen.
const RUNS_WITHOUT_SCREEN: ArgNames = ArgNames {
    long: &["--prompt", "--acp"],
    short: &['p'],
};

/// Why a Copilot report was not accepted. Never carries the secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReportFault {
    /// The signature does not match this launch's secret.
    Signature,
    /// A field is missing or does not read.
    Malformed(&'static str),
    /// `argv` has no `--resume=` entry with a valid id.
    NoConversation,
}

impl std::fmt::Display for ReportFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Signature => f.write_str("its signature does not match this launch"),
            Self::Malformed(field) => write!(f, "its {field} field does not read"),
            Self::NoConversation => f.write_str("it names no valid conversation id"),
        }
    }
}

/// Read and check one `OSC 7577` payload, the bytes after `7577;`, against the
/// launch's `secret`.
pub(crate) fn read_report(payload: &[u8], secret: &str) -> Result<Report, ReportFault> {
    let text = std::str::from_utf8(payload).map_err(|_| ReportFault::Malformed("text"))?;
    let (body, mac) = text
        .rsplit_once(":mac=")
        .ok_or(ReportFault::Malformed("mac"))?;
    if !crate::conversation::report::same_text(&signature(body, secret), &mac.to_ascii_lowercase())
    {
        return Err(ReportFault::Signature);
    }
    let mut pid = None;
    let mut time = None;
    let mut clear = false;
    let mut argv = None;
    for field in body.split(':') {
        let (key, value) = field.split_once('=').unwrap_or((field, ""));
        match key {
            "pid" => {
                pid = Some(
                    value
                        .parse::<u32>()
                        .map_err(|_| ReportFault::Malformed("pid"))?,
                );
            }
            "time" => {
                time = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| ReportFault::Malformed("time"))?,
                );
            }
            "clear" => clear = value == "1",
            "argv" => argv = Some(value),
            _ => {}
        }
    }
    let time = time.ok_or(ReportFault::Malformed("time"))?;
    let event = if let Some(argv) = argv {
        ReportEvent::Showing {
            id: resumed_id(argv).ok_or(ReportFault::NoConversation)?,
            used: true,
        }
    } else if clear {
        ReportEvent::NothingOpen
    } else {
        return Err(ReportFault::Malformed("argv"));
    };
    Ok(Report {
        origin: ReportOrigin::Feature,
        time_ms: time.saturating_mul(1000),
        pid,
        event,
    })
}

/// The id of the `--resume=` entry of a report's `argv`, a comma-separated list
/// of base64 entries.
fn resumed_id(argv: &str) -> Option<ConversationId> {
    argv.split(',').find_map(|entry| {
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(entry)
            .ok()?;
        let decoded = String::from_utf8(decoded).ok()?;
        ConversationId::parse(decoded.strip_prefix("--resume=")?)
    })
}

/// The hex SHA-256 of `<body>:<secret>`.
fn signature(body: &str, secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(body.as_bytes());
    hasher.update(b":");
    hasher.update(secret.as_bytes());
    crate::text::hex_lower(&hasher.finalize())
}

/// GitHub Copilot CLI.
#[derive(Debug)]
pub(super) struct Copilot;

/// GitHub Copilot CLI, as one of the CLIs dux knows.
pub const CLI: KnownCli = KnownCli::new(&Copilot);

impl Cli for Copilot {
    fn name(&self) -> &'static str {
        "copilot"
    }

    fn display_name(&self) -> &'static str {
        "Copilot"
    }

    fn update_switch(&self) -> UpdateSwitch {
        UpdateSwitch { args: &[NO_UPDATE] }
    }

    fn launch_variables(&self, secret: &str) -> Vec<(String, String)> {
        vec![(SECRET_VARIABLE.to_string(), secret.to_string())]
    }

    fn conversations(&self) -> Option<&dyn Conversations> {
        Some(self)
    }
}

impl Conversations for Copilot {
    fn first_version(&self) -> Version {
        Version::new(&[1, 0, 127])
    }

    fn create_args(&self, id: Option<&ConversationId>) -> Vec<String> {
        id.map(|id| format!("--session-id={id}"))
            .into_iter()
            .chain([NO_UPDATE.to_string()])
            .collect()
    }

    fn reopen_args(&self, id: &ConversationId) -> Vec<String> {
        vec![format!("--resume={id}"), NO_UPDATE.to_string()]
    }

    fn untracking_arg(&self, args: &[String]) -> Option<UntrackingArg> {
        crate::conversation::first_untracking_arg(args, &CHOOSES_CONVERSATION, &RUNS_WITHOUT_SCREEN)
    }

    /// Copilot's shipped `resume_args` are empty, so there is no earlier
    /// conversation to continue.
    fn agent_from_before(&self) -> FromBefore {
        FromBefore::StartsNew {
            earlier_list: Some("/resume"),
        }
    }

    fn resume_command_args(&self, id: &ConversationId) -> Vec<String> {
        vec![format!("--resume={id}")]
    }

    /// The shipped `resume_args` are empty.
    fn plain_continue(&self) -> &'static [&'static [&'static str]] {
        &[&["--continue"]]
    }

    fn missing_sentences(&self) -> &'static [(&'static str, MissingWording)] {
        &[
            ("No session, task, or name matched", MissingWording::Gone),
            ("SessionInUseError", MissingWording::OpenElsewhere),
            ("Session in use", MissingWording::OpenElsewhere),
        ]
    }
}

/// Copilot whose agents from before continue their earlier conversation once, for
/// tests of continuing once that follow Copilot's reports.
#[cfg(test)]
pub(crate) mod continuing {
    use super::{
        Cli, ConversationId, Conversations, Copilot, FromBefore, KnownCli, MissingWording,
        UntrackingArg, UpdateSwitch, Version,
    };

    /// The stand-in, equal to Copilot by name.
    pub(crate) const CLI: KnownCli = KnownCli::new(&Continuing);

    #[derive(Debug)]
    struct Continuing;

    impl Cli for Continuing {
        fn name(&self) -> &'static str {
            Copilot.name()
        }

        fn display_name(&self) -> &'static str {
            Copilot.display_name()
        }

        fn update_switch(&self) -> UpdateSwitch {
            Copilot.update_switch()
        }

        fn launch_variables(&self, secret: &str) -> Vec<(String, String)> {
            Copilot.launch_variables(secret)
        }

        fn conversations(&self) -> Option<&dyn Conversations> {
            Some(self)
        }
    }

    impl Conversations for Continuing {
        fn first_version(&self) -> Version {
            Copilot.first_version()
        }

        fn create_args(&self, id: Option<&ConversationId>) -> Vec<String> {
            Copilot.create_args(id)
        }

        fn reopen_args(&self, id: &ConversationId) -> Vec<String> {
            Copilot.reopen_args(id)
        }

        fn untracking_arg(&self, args: &[String]) -> Option<UntrackingArg> {
            Copilot.untracking_arg(args)
        }

        fn agent_from_before(&self) -> FromBefore {
            FromBefore::Continues
        }

        fn resume_command_args(&self, id: &ConversationId) -> Vec<String> {
            Copilot.resume_command_args(id)
        }

        fn plain_continue(&self) -> &'static [&'static [&'static str]] {
            Copilot.plain_continue()
        }

        fn missing_sentences(&self) -> &'static [(&'static str, MissingWording)] {
            Copilot.missing_sentences()
        }
    }
}

/// A report signed with `secret`, as Copilot writes it, for tests elsewhere.
#[cfg(test)]
pub(crate) fn signed_report(body: &str, secret: &str) -> String {
    format!("{body}:mac={}", signature(body, secret))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "duxtrialtoken0123456789abcdefABCD";
    const BODY: &str = "pid=2985685:time=1797355405:clear=1";
    const MAC: &str = "e68b9f254727b9f14f4fb3a3435012bb08c10c468213e153047c0e78b3f1df80";

    /// What a person sees of Copilot, and what Copilot gets, that no other test reads.
    #[test]
    fn copilots_name_version_switch_earlier_list_resume_command_and_sentences_are_as_shipped() {
        let id = ConversationId::parse("abc").expect("an id");
        assert_eq!(CLI.display_name(), "Copilot");
        assert_eq!(CLI.first_tracked_version(), Version::parse("1.0.127"));
        assert_eq!(CLI.update_switch_args(), ["--no-auto-update"]);
        assert!(!CLI.continues_from_before());
        assert_eq!(CLI.earlier_conversations_command(), Some("/resume"));
        assert_eq!(CLI.plain_continue_args(), [["--continue"]]);
        assert_eq!(CLI.resume_command_args(&id), ["--resume=abc"]);
        for (said, wording) in [
            (
                "No session, task, or name matched abc",
                MissingWording::Gone,
            ),
            ("SessionInUseError: abc", MissingWording::OpenElsewhere),
            ("Session in use", MissingWording::OpenElsewhere),
        ] {
            assert_eq!(CLI.missing_wording(&[said.to_string()]), wording, "{said}");
        }
    }

    fn b64(text: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(text)
    }

    #[test]
    fn the_recorded_test_vector_is_accepted_and_one_changed_byte_is_not() {
        let payload = format!("{BODY}:mac={MAC}");
        let report = read_report(payload.as_bytes(), SECRET).expect("the vector reads");
        assert_eq!(report.event, ReportEvent::NothingOpen);
        assert_eq!(report.pid, Some(2_985_685));
        assert_eq!(report.time_ms, 1_797_355_405_000);

        let forged = payload.replace("2985685", "2985686");
        assert_eq!(
            read_report(forged.as_bytes(), SECRET),
            Err(ReportFault::Signature)
        );
        assert_eq!(
            read_report(payload.as_bytes(), "duxtrialtoken0123456789abcdefABCE"),
            Err(ReportFault::Signature)
        );
    }

    #[test]
    fn only_the_resume_entry_of_argv_names_the_conversation() {
        let body = format!(
            "pid=7:time=10:argv={},{},{},{}:cwd={}",
            b64("/usr/bin/other-program"),
            b64("--allow-all-tools"),
            b64("--resume=2e2f60fe-79df-4267-b7f4-6a4c0694a784"),
            b64("--plugin-dir=/somewhere"),
            b64("/work"),
        );
        let report = read_report(signed_report(&body, SECRET).as_bytes(), SECRET).expect("reads");
        assert_eq!(
            report.event,
            ReportEvent::Showing {
                id: ConversationId::parse("2e2f60fe-79df-4267-b7f4-6a4c0694a784").unwrap(),
                used: true,
            }
        );
    }

    #[test]
    fn an_argv_whose_resume_value_is_not_a_valid_id_is_refused() {
        let body = format!("pid=7:time=10:argv={}", b64("--resume=$(rm -rf ~)"));
        assert_eq!(
            read_report(signed_report(&body, SECRET).as_bytes(), SECRET),
            Err(ReportFault::NoConversation)
        );
    }

    #[test]
    fn the_persons_conversation_choosing_arguments_are_found_in_every_form() {
        let args = |list: &[&str]| list.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        let found = |arg: &str, effect| {
            Some(crate::conversation::UntrackingArg {
                arg: arg.to_string(),
                effect,
            })
        };
        assert_eq!(
            Copilot.untracking_arg(&args(&["--model", "x", "--resume=abc"])),
            found(
                "--resume=abc",
                crate::conversation::UntrackingEffect::ChoosesConversation
            )
        );
        assert_eq!(
            Copilot.untracking_arg(&args(&["-yp"])),
            found(
                "-yp",
                crate::conversation::UntrackingEffect::RunsWithoutScreen
            )
        );
        assert_eq!(
            Copilot.untracking_arg(&args(&["--acp", "-n", "mine"])),
            found(
                "--acp",
                crate::conversation::UntrackingEffect::RunsWithoutScreen
            ),
            "the first one written"
        );
        assert_eq!(Copilot.untracking_arg(&args(&["--model", "gpt"])), None);
        assert_eq!(Copilot.untracking_arg(&args(&["--prompts-dir"])), None);
    }
}
