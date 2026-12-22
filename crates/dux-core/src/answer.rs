//! The words every dux answer that is not a 2xx is told apart by: one
//! [`Reason`] per answer, carried in [`REASON_HEADER`], which fixes the HTTP
//! status, a [`Subject`] in [`SUBJECT_HEADER`] where the reason needs one, and
//! [`DonePart`] for every word `x-dux-done` may name.
//! The engine raises [`Refused`] and [`Failed`]; [`reason_of`] reads the
//! reason off any engine error.
//!
//! `tests/fixtures/answer_reasons.json` lists the same reasons, subjects and
//! done parts for the browser and the command line.

use crate::attachments::Blocker;

/// Declares a fieldless enum together with `ALL`, the array of every variant,
/// so a variant can never be left out of the list.
macro_rules! enum_with_all {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $($(#[$vmeta:meta])* $variant:ident),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        $vis enum $name {
            $($(#[$vmeta])* $variant),+
        }

        impl $name {
            /// Every variant, in the order they are declared.
            pub const ALL: [$name; [$($name::$variant),+].len()] = [$($name::$variant),+];
        }
    };
}
pub(crate) use enum_with_all;

/// What a person is told to do about a [`Reason::NotSent`] answer, on the
/// server and on the command line alike. The request is refused while dux is
/// stopping and after its engine has stopped working, and in both only a new
/// dux helps. The sentence it follows names the dux it is about (on the command
/// line, this machine's or the remote by its name), and "it" is that dux.
pub const NOT_SENT_ADVICE: &str = "Restart it, then try again.";

/// The header that names an answer's [`Reason`].
pub const REASON_HEADER: &str = "x-dux-reason";
/// The header that names what kind of thing a reason is about, as a [`Subject`].
pub const SUBJECT_HEADER: &str = "x-dux-subject";

enum_with_all! {
/// Why a dux answered a request with something other than a 2xx.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    /// The request is malformed or a value is out of range; sent again
    /// unchanged it fails the same way.
    Invalid,
    /// A valid sign-in is needed.
    AuthRequired,
    /// The password given to sign in is wrong.
    WrongPassword,
    /// The address is banned.
    Blocked,
    /// The Host, the Origin or a password rule refuses this request from here.
    Forbidden,
    /// What the request names is not there; the [`Subject`] says what kind of thing.
    Unknown,
    /// Something holds what the change needs; nothing changed, and the same
    /// request can succeed shortly.
    InTheWay,
    /// Another agent create or fork holds the one-at-a-time guard; nothing changed.
    CreateInFlight,
    /// What the request was based on changed since the client read it; nothing
    /// changed.
    Changed,
    /// Somebody is attached to terminals the change would end.
    Attached,
    /// The new agent's branch already exists.
    ExistingBranch,
    /// The body is over a limit.
    TooLarge,
    /// dux will not do this as asked; the sentence says what to change.
    Refused,
    /// Text holds a character the chosen encoding cannot store.
    Unmappable,
    /// Another device drives the row.
    Driven,
    /// Too many sign-in attempts.
    RateLimited,
    /// dux's own failure.
    Failed,
    /// Saved to one of the session database and `config.toml` and not the other.
    HalfSaved,
    /// The request never reached the engine; nothing changed.
    NotSent,
    /// The engine took the request and stopped answering; whether it changed
    /// anything is unknown.
    NoAnswer,
    /// A cap is full; nothing changed.
    AtCapacity,
    /// Something dux depends on did not answer in time; nothing changed.
    Unavailable,
    /// `[server.auth]` is unreadable, so protected routes fail closed.
    AuthConfigInvalid,
}
}

impl Reason {
    /// The value of [`REASON_HEADER`] that names it.
    pub fn token(self) -> &'static str {
        match self {
            Reason::Invalid => "invalid",
            Reason::AuthRequired => "auth-required",
            Reason::WrongPassword => "wrong-password",
            Reason::Blocked => "blocked",
            Reason::Forbidden => "forbidden",
            Reason::Unknown => "unknown",
            Reason::InTheWay => "in-the-way",
            Reason::CreateInFlight => "create-in-flight",
            Reason::Changed => "changed",
            Reason::Attached => "attached",
            Reason::ExistingBranch => "existing-branch",
            Reason::TooLarge => "too-large",
            Reason::Refused => "refused",
            Reason::Unmappable => "unmappable",
            Reason::Driven => "driven",
            Reason::RateLimited => "rate-limited",
            Reason::Failed => "failed",
            Reason::HalfSaved => "half-saved",
            Reason::NotSent => "not-sent",
            Reason::NoAnswer => "no-answer",
            Reason::AtCapacity => "at-capacity",
            Reason::Unavailable => "unavailable",
            Reason::AuthConfigInvalid => "auth-config-invalid",
        }
    }

    /// The HTTP status every answer with this reason has.
    pub fn status(self) -> u16 {
        match self {
            Reason::Invalid => 400,
            Reason::AuthRequired | Reason::WrongPassword => 401,
            Reason::Blocked | Reason::Forbidden => 403,
            Reason::Unknown => 404,
            Reason::InTheWay
            | Reason::CreateInFlight
            | Reason::Changed
            | Reason::Attached
            | Reason::ExistingBranch => 409,
            Reason::TooLarge => 413,
            Reason::Refused | Reason::Unmappable => 422,
            Reason::Driven => 423,
            Reason::RateLimited => 429,
            Reason::Failed | Reason::HalfSaved => 500,
            Reason::NotSent
            | Reason::NoAnswer
            | Reason::AtCapacity
            | Reason::Unavailable
            | Reason::AuthConfigInvalid => 503,
        }
    }

    /// The reason `token` names, when it names one.
    pub fn parse(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|reason| reason.token() == token)
    }
}

/// A reason in a body is spelled as its [`Reason::token`].
impl serde::Serialize for Reason {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.token())
    }
}

enum_with_all! {
/// What kind of thing an [`Reason::Unknown`] or [`Reason::Changed`] answer is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Subject {
    /// An agent.
    Session,
    /// A project.
    Project,
    /// An agent's tab.
    Tab,
    /// A terminal.
    Terminal,
    /// A terminal row.
    TerminalRow,
    /// An operation record.
    Operation,
    /// A macro.
    Macro,
    /// An environment variable.
    EnvVar,
    /// A pull request.
    PullRequest,
    /// A worktree.
    Worktree,
    /// A folder.
    Folder,
    /// A file.
    File,
    /// A startup command's log.
    StartupLog,
    /// The release notes for this version.
    ReleaseNotes,
    /// The server log.
    ServerLog,
    /// An API route.
    Route,
    /// An ordered list a move was based on.
    List,
    /// A whole set a save was based on (macros, environment, providers).
    Set,
    /// `config.toml` as the editor read it.
    ConfigFile,
    /// The web password.
    Password,
    /// The paths a batch was based on.
    Paths,
}
}

impl Subject {
    /// The value of [`SUBJECT_HEADER`] that names it.
    pub fn token(self) -> &'static str {
        match self {
            Subject::Session => "session",
            Subject::Project => "project",
            Subject::Tab => "tab",
            Subject::Terminal => "terminal",
            Subject::TerminalRow => "terminal-row",
            Subject::Operation => "operation",
            Subject::Macro => "macro",
            Subject::EnvVar => "env-var",
            Subject::PullRequest => "pull-request",
            Subject::Worktree => "worktree",
            Subject::Folder => "folder",
            Subject::File => "file",
            Subject::StartupLog => "startup-log",
            Subject::ReleaseNotes => "release-notes",
            Subject::ServerLog => "server-log",
            Subject::Route => "route",
            Subject::List => "list",
            Subject::Set => "set",
            Subject::ConfigFile => "config-file",
            Subject::Password => "password",
            Subject::Paths => "paths",
        }
    }

    /// The subject `token` names, when it names one.
    pub fn parse(token: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|subject| subject.token() == token)
    }
}

enum_with_all! {
/// A part of a multi-step request that took effect before the request stopped,
/// carried in `x-dux-done`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DonePart {
    /// The agent's name.
    Title,
    /// The default or agent provider.
    Provider,
    /// Whether the agent reopens when dux starts.
    AutoReopen,
    /// Whether the project's agents reopen when dux starts.
    AutoReopenAgents,
    /// The project's startup command.
    StartupCommand,
    /// The project's environment variables.
    Env,
    /// Detaching a pull request succeeded in memory before persistence failed.
    Detach,
    /// Hiding a pull request succeeded in memory before persistence failed.
    Hide,
    /// Showing a pull request succeeded in memory before persistence failed.
    Show,
    /// Changing pull-request sort succeeded in memory before persistence failed.
    Sort,
    /// Moving a pull request succeeded in memory before persistence failed.
    Move,
    /// Reordering pull requests succeeded in memory before persistence failed.
    Order,
    /// Some paths in a batch succeeded before the rest were refused.
    Paths,
    /// The worktree was removed before its branch deletion was refused.
    Worktree,
    /// The Tailscale mode was saved before the listener failed to follow.
    Mode,
    /// The left-over folder was removed before a branch deletion was refused.
    Folder,
    /// Part of the left-over folder was removed before deletion stopped.
    FolderPartly,
    /// The file was written before the new setting could take effect.
    File,
    /// Git unregistered the worktree before removing its folder failed.
    Registration,
}
}

impl DonePart {
    /// The value of `x-dux-done` that names it.
    pub fn token(self) -> &'static str {
        match self {
            DonePart::Title => "title",
            DonePart::Provider => "provider",
            DonePart::AutoReopen => "auto_reopen",
            DonePart::AutoReopenAgents => "auto_reopen_agents",
            DonePart::StartupCommand => "startup_command",
            DonePart::Env => "env",
            DonePart::Detach => "detach",
            DonePart::Hide => "hide",
            DonePart::Show => "show",
            DonePart::Sort => "sort",
            DonePart::Move => "move",
            DonePart::Order => "order",
            DonePart::Paths => "paths",
            DonePart::Worktree => "worktree",
            DonePart::Mode => "mode",
            DonePart::Folder => "folder",
            DonePart::FolderPartly => "folder-partly",
            DonePart::File => "file",
            DonePart::Registration => "registration",
        }
    }

    /// How a status sentence names this part in words.
    pub fn words(self) -> &'static str {
        match self {
            DonePart::Title => "the name",
            DonePart::Provider => "the provider",
            DonePart::AutoReopen | DonePart::AutoReopenAgents => "the startup auto-reopen setting",
            DonePart::StartupCommand => "the startup command",
            DonePart::Env => "the environment",
            DonePart::Detach => "detaching the pull request",
            DonePart::Hide => "hiding the pull request",
            DonePart::Show => "showing the pull request",
            DonePart::Sort => "the pull request sort order",
            DonePart::Move => "moving the pull request",
            DonePart::Order => "the pull request order",
            DonePart::Paths => "some paths",
            DonePart::Worktree => "the worktree",
            DonePart::Mode => "the Tailscale mode",
            DonePart::Folder => "the folder",
            DonePart::FolderPartly => "part of the folder",
            DonePart::File => "the file",
            DonePart::Registration => "the worktree registration",
        }
    }

    /// The part `token` names, when it names one.
    pub fn parse(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|part| part.token() == token)
    }
}

/// A change the engine will not make, with the reason a route answers it by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    /// Why.
    pub reason: Reason,
    /// What kind of thing it is about, when the reason names one.
    pub subject: Option<Subject>,
    /// The request field to blame, when one is.
    pub field: Option<String>,
    /// What happened and what the person can do next.
    pub message: String,
    /// Structured prose segments for `message`, when it carries names as chips.
    pub segments: Option<Vec<crate::prose::ProseSegment>>,
}

impl Refused {
    /// A request that is malformed, `field` naming the field to blame.
    pub fn invalid(field: Option<&str>, message: impl Into<String>) -> Self {
        Self {
            reason: Reason::Invalid,
            subject: None,
            field: field.map(str::to_string),
            message: message.into(),
            segments: None,
        }
    }

    /// A request naming a `subject` that is not there.
    pub fn unknown(subject: Subject, message: impl Into<String>) -> Self {
        Self {
            reason: Reason::Unknown,
            subject: Some(subject),
            field: None,
            message: message.into(),
            segments: None,
        }
    }

    /// A change based on a `subject` that has changed since it was read.
    pub fn changed(subject: Subject, message: impl Into<String>) -> Self {
        Self {
            reason: Reason::Changed,
            subject: Some(subject),
            field: None,
            message: message.into(),
            segments: None,
        }
    }

    /// A change dux will not make as asked, [`Reason::Refused`].
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            reason: Reason::Refused,
            subject: None,
            field: None,
            message: message.into(),
            segments: None,
        }
    }

    /// A refusal built from structured prose, so every surface draws its names as chips.
    pub fn prose(prose: crate::prose::Prose) -> Self {
        let message = prose.plain();
        Self {
            reason: Reason::Refused,
            subject: None,
            field: None,
            message,
            segments: Some(prose.into_segments()),
        }
    }

    /// A refusal built from a [`crate::status_text::StatusText`], keeping its
    /// parts when it has them so every surface draws each name as a chip.
    pub fn status(text: crate::status_text::StatusText) -> Self {
        let (message, segments) = text.into_parts();
        Self {
            reason: Reason::Refused,
            subject: None,
            field: None,
            message,
            segments,
        }
    }

    /// An in-the-way conflict built from structured prose, keeping its names as chips.
    pub fn in_the_way_prose(prose: crate::prose::Prose) -> Self {
        let message = prose.plain();
        Self {
            reason: Reason::InTheWay,
            subject: None,
            field: None,
            message,
            segments: Some(prose.into_segments()),
        }
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refused {}

/// dux's own failure while carrying out a change, such as a program that could
/// not be launched or a pseudo-terminal that could not be opened, answered as
/// [`Reason::Failed`]. It reads as the error it wraps, causes included.
#[derive(Debug)]
pub struct Failed(pub anyhow::Error);

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for Failed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

/// What [`reason_of`] reads off an engine error, beside its sentence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reasoned {
    /// Why.
    pub reason: Reason,
    /// What kind of thing it is about, when the reason names one.
    pub subject: Option<Subject>,
    /// The request field to blame, when one is.
    pub field: Option<String>,
    /// The operation record the error names: the one in the way, or the one a
    /// half-saved change ended.
    pub operation: Option<String>,
    /// Who is attached to what the change would end.
    pub blockers: Vec<Blocker>,
    /// Structured prose segments for the refusal sentence, when names are chips.
    pub segments: Option<Vec<crate::prose::ProseSegment>>,
}

/// The reason an engine error is answered with, read from its type. An error
/// of no type here is [`Reason::Refused`].
pub fn reason_of(error: &anyhow::Error) -> Reasoned {
    let mut reasoned = Reasoned {
        reason: Reason::Refused,
        subject: None,
        field: None,
        operation: None,
        blockers: Vec::new(),
        segments: None,
    };
    if let Some(refused) = error.downcast_ref::<Refused>() {
        reasoned.reason = refused.reason;
        reasoned.subject = refused.subject;
        reasoned.field.clone_from(&refused.field);
        reasoned.segments.clone_from(&refused.segments);
    } else if let Some(attached) = error.downcast_ref::<crate::engine::Attached>() {
        reasoned.reason = Reason::Attached;
        reasoned.blockers.clone_from(&attached.blockers);
    } else if let Some(removed) = error.downcast_ref::<crate::engine::DefaultRemoved>() {
        reasoned.segments = removed.sentence().segments().map(<[_]>::to_vec);
    } else if let Some(refused) = error.downcast_ref::<crate::engine::EnvRefusal>() {
        reasoned.segments = refused.sentence().segments().map(<[_]>::to_vec);
    } else if let Some(driven) = error.downcast_ref::<crate::engine::RowDriven>() {
        reasoned.reason = Reason::Driven;
        reasoned.segments = Some(driven.prose().into_segments());
    } else if let Some(in_the_way) = error.downcast_ref::<crate::operations::InTheWay>() {
        reasoned.reason = Reason::InTheWay;
        reasoned.operation = Some(in_the_way.id.clone());
    } else if error.downcast_ref::<crate::wire::BusyRefusal>().is_some() {
        reasoned.reason = Reason::InTheWay;
    } else if error.downcast_ref::<crate::wire::StaleOrder>().is_some() {
        reasoned.reason = Reason::Changed;
        reasoned.subject = Some(Subject::List);
    } else if error.downcast_ref::<crate::wire::StaleSet>().is_some() {
        reasoned.reason = Reason::Changed;
        reasoned.subject = Some(Subject::Set);
    } else if let Some(partly) = error.downcast_ref::<crate::wire::PartlySaved>() {
        reasoned.reason = Reason::HalfSaved;
        reasoned.operation = Some(partly.record.clone());
    } else if error
        .downcast_ref::<crate::wire::PersistenceError>()
        .is_some()
        || error.downcast_ref::<Failed>().is_some()
    {
        reasoned.reason = Reason::Failed;
    }
    reasoned
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    struct Fixture {
        reasons: Vec<Row>,
        subjects: Vec<String>,
        done_parts: Vec<String>,
    }

    #[derive(serde::Deserialize)]
    struct Row {
        token: String,
        status: u16,
        kind: String,
    }

    fn fixture() -> Fixture {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/answer_reasons.json");
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn every_reason_and_subject_round_trips_and_matches_the_fixture_both_ways() {
        let fixture = fixture();
        for reason in Reason::ALL {
            assert_eq!(Reason::parse(reason.token()), Some(reason));
            let rows: Vec<&Row> = fixture
                .reasons
                .iter()
                .filter(|row| row.token == reason.token())
                .collect();
            assert_eq!(rows.len(), 1, "{reason:?} is listed once in the fixture");
            assert_eq!(rows[0].status, reason.status(), "{reason:?}");
        }
        for row in &fixture.reasons {
            let reason = Reason::parse(&row.token)
                .unwrap_or_else(|| panic!("{} is a reason in the code", row.token));
            assert_eq!(reason.status(), row.status, "{}", row.token);
            assert!(
                [
                    "wrong",
                    "try-again",
                    "driven",
                    "failed",
                    "no-answer",
                    "auth"
                ]
                .contains(&row.kind.as_str()),
                "{}: {}",
                row.token,
                row.kind
            );
        }
        for subject in Subject::ALL {
            assert_eq!(Subject::parse(subject.token()), Some(subject));
            assert_eq!(
                fixture
                    .subjects
                    .iter()
                    .filter(|token| *token == subject.token())
                    .count(),
                1,
                "{subject:?}"
            );
        }
        for token in &fixture.subjects {
            assert!(Subject::parse(token).is_some(), "{token}");
        }
        for part in DonePart::ALL {
            assert_eq!(DonePart::parse(part.token()), Some(part));
            assert_eq!(
                fixture
                    .done_parts
                    .iter()
                    .filter(|token| *token == part.token())
                    .count(),
                1,
                "{part:?}"
            );
        }
        for token in &fixture.done_parts {
            assert!(DonePart::parse(token).is_some(), "{token}");
        }
        assert_eq!(
            DonePart::parse("folder-partly"),
            Some(DonePart::FolderPartly)
        );
        assert_eq!(Reason::parse("not-a-reason"), None);
        assert_eq!(Subject::parse(""), None);
        assert_eq!(DonePart::parse("unknown-part"), None);
    }

    #[test]
    fn an_engine_error_is_answered_by_its_type_and_any_other_is_refused() {
        let reasoned = |error: anyhow::Error| {
            let reasoned = reason_of(&error);
            (reasoned.reason, reasoned.subject, reasoned.operation)
        };
        let blocker = Blocker {
            surface: crate::attachments::Surface::Browser,
            device: None,
            address: None,
            verified: false,
            driving: true,
            target: crate::attachments::Target {
                kind: crate::attachments::TargetKind::Tab,
                id: "t1".to_string(),
                agent: None,
            },
        };
        let attached = reason_of(&anyhow::Error::new(crate::engine::Attached {
            blockers: vec![blocker.clone()],
        }));
        assert_eq!(
            (attached.reason, attached.blockers),
            (Reason::Attached, vec![blocker])
        );
        let driven = crate::engine::RowDriven {
            row: crate::pty_owners::RowKey::Agent("a1".to_string()),
            driver: Some("Firefox on Linux".to_string()),
            reach: crate::engine::Reach::Inside("feat/a".to_string()),
        };
        let driven_reasoned = reason_of(&anyhow::Error::new(driven.clone()));
        assert_eq!(driven_reasoned.reason, Reason::Driven);
        assert_eq!(driven_reasoned.subject, None);
        assert_eq!(driven_reasoned.operation, None);
        assert_eq!(
            driven_reasoned.segments,
            Some(driven.prose().into_segments())
        );
        assert_eq!(
            reasoned(anyhow::Error::new(crate::operations::InTheWay {
                id: "op-1".to_string(),
                kind: crate::operations::OperationKind::ConfigWrite,
            })),
            (Reason::InTheWay, None, Some("op-1".to_string()))
        );
        assert_eq!(
            reasoned(anyhow::Error::new(crate::wire::BusyRefusal("busy".into()))),
            (Reason::InTheWay, None, None)
        );
        assert_eq!(
            reasoned(anyhow::Error::new(crate::wire::StaleOrder)),
            (Reason::Changed, Some(Subject::List), None)
        );
        assert_eq!(
            reasoned(crate::wire::StaleSet::Macros.into()),
            (Reason::Changed, Some(Subject::Set), None)
        );
        assert_eq!(
            reasoned(anyhow::Error::new(crate::wire::PersistenceError(
                "disk".into()
            ))),
            (Reason::Failed, None, None)
        );
        assert_eq!(
            reasoned(anyhow::Error::new(crate::wire::PartlySaved {
                message: "half".into(),
                record: "op-2".into(),
            })),
            (Reason::HalfSaved, None, Some("op-2".to_string()))
        );
        let unknown = reason_of(&anyhow::Error::new(Refused::unknown(
            Subject::Tab,
            "No such tab.",
        )));
        assert_eq!(
            (unknown.reason, unknown.subject),
            (Reason::Unknown, Some(Subject::Tab))
        );
        let invalid = reason_of(&anyhow::Error::new(Refused::invalid(
            Some("sort"),
            "No such sort.",
        )));
        assert_eq!(
            (invalid.reason, invalid.field.as_deref()),
            (Reason::Invalid, Some("sort"))
        );
        assert_eq!(
            reasoned(
                anyhow::Error::new(crate::wire::PersistenceError("x".into()))
                    .context("while saving")
            ),
            (Reason::Failed, None, None),
            "a typed error keeps its reason under added context"
        );
        assert_eq!(
            reasoned(anyhow::anyhow!("an unknown tab, said in words")),
            (Reason::Refused, None, None)
        );
    }

    /// dux's own failure is answered as one under added context, and reads as
    /// the error it wraps, causes included.
    #[test]
    fn a_failure_is_answered_as_failed_and_reads_as_what_it_wraps() {
        let failed = || {
            anyhow::Error::new(Failed(
                anyhow::anyhow!("no such program").context("could not open a terminal"),
            ))
        };
        assert_eq!(
            reason_of(&failed().context("while opening")).reason,
            Reason::Failed
        );
        assert_eq!(
            (failed().to_string(), format!("{:#}", failed())),
            (
                "could not open a terminal".to_string(),
                "could not open a terminal: no such program".to_string()
            )
        );
    }
}
