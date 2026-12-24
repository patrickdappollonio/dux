//! Each tab's own conversation: deciding how a launch starts it, saving the record before the CLI
//! starts, and accepting the CLI's reports of what it shows.
//!
//! A tab's conversation is read only from its `tab_conversations` row. An ending never changes
//! it, and only the person's choice replaces it. A reported resume command is never run: dux
//! reads the id and builds its own command line.

use std::collections::HashMap;

use crate::config::ProviderCommandConfig;
use crate::conversation::recognise::Recognition;
use crate::conversation::{
    BlockReason, Blocked, ConversationId, Report, ReportEvent, ReportOrigin, TabStart,
};
use crate::ids::{TabId, TabIdRef};
use crate::known_cli::{KnownCli, TerminalReport};
use crate::model::{AgentSession, ConversationStart, ProviderKind};
use crate::storage::TabConversation;
use crate::worker::{AgentLaunchKind, AgentLaunchRequest, LaunchPlan};

use super::{Engine, ResumeStart};

mod codex;

/// Whether dux keeps a provider's conversations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tracking {
    /// It runs as configured.
    Untracked,
    /// It may run a tracked CLI, and dux has not learned which CLI it runs yet.
    Pending,
    /// It runs this CLI, and dux keeps its conversations.
    Tracked(KnownCli),
}

/// Whether `config` is tracked, given what dux learned about its command;
/// `None` when nothing has been learned yet.
pub(crate) fn tracking_from(
    config: &ProviderCommandConfig,
    recognition: Option<&Recognition>,
) -> Tracking {
    if !config.tracks_conversations() {
        return Tracking::Untracked;
    }
    let Some(recognition) = recognition else {
        let may_be_tracked =
            crate::conversation::recognise::named_cli(&config.command, config.cli_setting())
                .is_some_and(KnownCli::keeps_conversations);
        return if may_be_tracked {
            Tracking::Pending
        } else {
            Tracking::Untracked
        };
    };
    let Some(identity) = recognition.identity() else {
        return Tracking::Untracked;
    };
    let cli = identity.cli;
    if !identity.is_tracked_version() {
        return Tracking::Untracked;
    }
    if cli.untracking_arg(&config.args).is_some()
        || !resume_args_are_plain(config, cli)
        || (cli.tracked_only_with_duxs_options() && cli.duxs_options_left_out())
    {
        return Tracking::Untracked;
    }
    if cli.reports_only_over_socket() && !crate::conversation::report::serves_report_socket() {
        crate::conversation::report::say_no_socket_once(cli);
        return Tracking::Untracked;
    }
    Tracking::Tracked(cli)
}

/// Whether `resume_args` are the shipped value or the CLI's plain "continue"; anything else, an
/// emptied value included where the shipped one is not, is the person's own.
pub(crate) fn resume_args_are_plain(config: &ProviderCommandConfig, cli: KnownCli) -> bool {
    let Some(resume_args) = config.resume_args.as_deref() else {
        return true;
    };
    let shipped = shipped_resume_args(cli);
    resume_args == shipped.as_slice()
        || cli.plain_continue_args().iter().any(|plain| {
            resume_args
                .iter()
                .map(String::as_str)
                .eq(plain.iter().copied())
        })
}

/// The `resume_args` dux ships for `cli`'s provider; empty when it ships none.
fn shipped_resume_args(cli: KnownCli) -> Vec<String> {
    cli.shipped_provider()
        .and_then(|shipped| shipped.resume_args)
        .unwrap_or_default()
}

/// The record of a new agent's first launch, decided in its create job: a new
/// agent has no rows and no other tabs, so only what it runs decides.
pub fn create_plan(
    config: &ProviderCommandConfig,
    recognition: &Recognition,
    start: ConversationStart,
) -> LaunchPlan {
    match tracking_from(config, Some(recognition)) {
        Tracking::Tracked(cli) => {
            let start = if start.is_resume() && cli.continues_from_before() {
                TabStart::ContinueOnce
            } else {
                TabStart::New(cli.new_conversation_id())
            };
            plan_for(cli, start, next_launch_id())
        }
        Tracking::Untracked | Tracking::Pending => LaunchPlan::as_today(start),
    }
}

fn plan_for(cli: KnownCli, start: TabStart, launch_id: u64) -> LaunchPlan {
    let secret = crate::conversation::new_secret();
    let args = match &start {
        TabStart::New(id) => cli.create_args(id.as_ref()),
        TabStart::Reopen(id) => cli.reopen_args(id),
        TabStart::ContinueOnce => cli.continue_args(),
        TabStart::AsToday(_) | TabStart::Blocked(_) => Vec::new(),
    };
    LaunchPlan {
        env: cli.launch_variables(&secret),
        cli: Some(cli),
        launch_id,
        secret,
        args,
        asked: (start.conversation_start(), ResumeStart::Eligible),
        untracked: start.conversation_start(),
        untracked_note: None,
        start,
        awaiting: None,
        words_start: None,
        conversation_missing: None,
    }
}

/// `word` as one shell word: as written when it needs no quoting.
fn shell_word(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-./=:@%+,~".contains(&b));
    if plain {
        word.to_string()
    } else {
        crate::shell_quote::single_quote(word)
    }
}

fn untracking_argument_sentence(
    provider: &str,
    found: &crate::conversation::UntrackingArg,
) -> crate::prose::Prose {
    let does = match found.effect {
        crate::conversation::UntrackingEffect::ChoosesConversation => {
            " chooses the conversation. Remove it from "
        }
        crate::conversation::UntrackingEffect::RunsWithoutScreen => {
            " runs it without a screen. Remove it from "
        }
        crate::conversation::UntrackingEffect::OpensWithPrompt => {
            " is an opening prompt, after which it cannot reopen a conversation. Remove it from "
        }
        crate::conversation::UntrackingEffect::NamesSettingsFile => {
            " names a settings file, which dux does not add its own settings to. Give them as \
             JSON text in "
        }
        crate::conversation::UntrackingEffect::SettingsNotJson => {
            " gives settings text that is not a JSON object, so dux cannot add its own settings \
             to it. Make it one in "
        }
    };
    crate::prose::Prose::new()
        .text("Tabs of ")
        .name(provider)
        .text(" start the way any other command's do, because its argument ")
        .name(&found.arg)
        .text(does)
        .name("args")
        .text(" in its block in ")
        .name("config.toml")
        .text(" to have each tab reopen its own conversation.")
}

/// What a person is told when dux turns tracking off for `resume_args` of
/// their own, and how to turn it back on.
fn own_resume_args_sentence(
    provider: &str,
    resume_args: &[String],
    shipped: &[String],
) -> crate::prose::Prose {
    let toml_list = |args: &[String]| {
        let quoted: Vec<String> = args.iter().map(|arg| format!("{arg:?}")).collect();
        format!("[{}]", quoted.join(", "))
    };
    let mut sentence = crate::prose::Prose::new()
        .text("Tabs of ")
        .name(provider)
        .text(" no longer keep their own conversation, because its ")
        .name(format!("resume_args = {}", toml_list(resume_args)))
        .text(" are your own; dux wrote ")
        .name("track_conversations = false")
        .text(" to its block in ")
        .name("config.toml")
        .text(". To turn it back on, remove ")
        .name("resume_args")
        .text(" from that block");
    if !shipped.is_empty() {
        sentence.push_text(" or set it to ");
        sentence.push_name(toml_list(shipped));
    }
    sentence.push_text(", and set ");
    sentence.push_name("track_conversations = true");
    sentence.push_text(".");
    sentence
}

/// What a person is told when the record of a tab's new `provider`
/// conversation could not be saved, so the tab did not start.
fn record_not_saved_sentence(provider: &str) -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text("dux could not save the new ")
        .name(provider)
        .text(
            " conversation of this tab in its database, so the tab did not start. Check that the \
             disk with dux's database has room and can be written, then start the tab again; ",
        )
        .name("dux.log")
        .text(" says what failed.")
}

/// What a new agent's create adds when its first tab's new conversation could not
/// be saved: its CLI already runs, so it goes on, untracked.
fn create_record_not_saved_sentence(provider: &str) -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text("dux could not save the new ")
        .name(provider)
        .text(
            " conversation of its first tab in its database, so dux does not follow that \
             conversation and a later start of the tab does not reopen it. Check that the disk \
             with dux's database has room and can be written; ",
        )
        .name("dux.log")
        .text(" says what failed.")
}

fn notice_status(key: &str, notice: &OnceNotice) -> super::StatusUpdate {
    if notice.warning {
        super::StatusUpdate::warning(notice.sentence.clone()).with_key(key)
    } else {
        super::StatusUpdate::info(notice.sentence.clone()).with_key(key)
    }
}

/// A launch id no other launch of this process has.
fn next_launch_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// What the engine keeps about running tracked launches.
#[derive(Debug, Default)]
pub struct ConversationRuntime {
    /// Each tracked tab's current launch, from its dispatch until the tab's
    /// runtime is cleared.
    launches: HashMap<TabId, TrackedLaunch>,
    /// Launches waiting for dux to learn which CLI their provider runs.
    parked: Vec<AgentLaunchRequest>,
    /// One-time messages no surface has shown yet, by status key.
    unsaid: indexmap::IndexMap<String, OnceNotice>,
    /// How many refused reports `dux.log` has had lately, from the terminal
    /// and the socket together.
    refused_reports: RefusalLog,
    /// What dux is still learning from Codex's files about tabs whose launch
    /// ended.
    codex: codex::CodexTabs,
    /// Every tab's conversation rows as last read, for the questions a build of
    /// the agents list asks about each tab.
    stored: std::sync::Mutex<Option<StoredConversations>>,
}

/// The `tab_conversations` rows by tab, and the store's conversation stamp
/// they were read at: they are the stored ones while that stamp holds.
#[derive(Debug)]
struct StoredConversations {
    stamp: crate::storage::ConversationStamp,
    by_tab: HashMap<String, Vec<TabConversation>>,
}

impl ConversationRuntime {
    /// What a new run starts with: the one-time messages an earlier run raised
    /// and no surface showed.
    pub fn restored(store: &crate::storage::SessionStore) -> Self {
        let mut runtime = Self::default();
        let stored = match store.app_states_with_prefix(UNSAID_STATE_PREFIX) {
            Ok(stored) => stored,
            Err(err) => {
                crate::logger::error(&format!(
                    "could not read the one-time messages still to be said: {err:#}"
                ));
                return runtime;
            }
        };
        for (state_key, value) in stored {
            let name = &state_key[UNSAID_STATE_PREFIX.len()..];
            match serde_json::from_str::<OnceNotice>(&value) {
                Ok(notice) => {
                    runtime
                        .unsaid
                        .insert(format!("{ONCE_NOTICE_KEY_PREFIX}{name}"), notice);
                }
                Err(err) => crate::logger::warn(&format!(
                    "dropped the one-time message {name}, which does not read: {err}"
                )),
            }
        }
        runtime
    }
}

/// The prefix of the `app_state` keys that keep a raised one-time message until
/// a surface shows it, followed by the message's name.
const UNSAID_STATE_PREFIX: &str = "unsaid_notice:";

/// The prefix of the name of the message that a tab reopened at startup
/// started a new conversation, followed by the tab.
pub(super) const REOPENED_NEW_NOTICE_PREFIX: &str = "reopened_new:";

/// The prefix of the name of the message that says where an agent's earlier
/// conversations are, followed by the agent and the provider.
const EARLIER_CONVERSATIONS_NOTICE_PREFIX: &str = "earlier_conversations:";

/// The prefix of every one-time message's status key.
pub const ONCE_NOTICE_KEY_PREFIX: &str = "conversation-notice:";

/// Whether a one-time message is remembered as said beyond this run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SaidMark {
    /// The database records it once shown, and it is never raised again.
    Database,
    /// The database does not mark it as said; what dux keeps elsewhere decides
    /// whether it is raised again.
    Elsewhere,
    /// It is about this run only: a restart forgets it, shown or not, and
    /// raises it again only when the restart finds the same thing.
    ThisRun,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct OnceNotice {
    /// The `app_state` key that records it as said, when the database keeps one.
    said_key: Option<String>,
    sentence: crate::prose::Prose,
    /// It asks the person to do something, so it shows as a warning.
    warning: bool,
}

/// How many refused reports dux writes to `dux.log` in one
/// [`REFUSAL_WINDOW`]; the rest are only counted.
const REFUSALS_LOGGED_PER_WINDOW: usize = 5;

const REFUSAL_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

/// Keeps a stream of refused reports from filling `dux.log`: a few lines per
/// window, and a count of the rest with the first line of the next window.
#[derive(Debug, Default)]
struct RefusalLog {
    window_start: Option<std::time::Instant>,
    logged: usize,
    held: usize,
}

impl RefusalLog {
    /// Whether a refusal at `now` is written, answering how many were held back
    /// before it; `None` holds this one back too.
    fn admit(&mut self, now: std::time::Instant) -> Option<usize> {
        let window_over = self
            .window_start
            .is_none_or(|start| now.duration_since(start) >= REFUSAL_WINDOW);
        if window_over {
            let held = std::mem::take(&mut self.held);
            self.window_start = Some(now);
            self.logged = 1;
            return Some(held);
        }
        if self.logged < REFUSALS_LOGGED_PER_WINDOW {
            self.logged += 1;
            return Some(0);
        }
        self.held += 1;
        None
    }
}

/// How a tracked launch came to its conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Opening {
    /// It started a conversation, or continued one from before.
    Started,
    /// It reopened a conversation.
    Reopened,
    /// It reopened a conversation, and its first report showed something else
    /// while nobody had typed: the run is stopped.
    DidNotOpen,
}

/// Whether a report says that the person chose its conversation: loaded it,
/// or sent a message in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Chosen {
    Unsaid,
    ByThePerson,
}

#[derive(Debug)]
struct TrackedLaunch {
    launch_id: u64,
    cli: KnownCli,
    provider: String,
    secret: String,
    opening: Opening,
    /// The conversation it shows, as far as dux knows.
    showing: Option<ConversationId>,
    /// Whether a report has said what it shows.
    confirmed: bool,
    /// The last accepted report of each origin.
    last: HashMap<ReportOrigin, Report>,
    codex: Option<crate::known_cli::codex::TitleFollow>,
    /// Whether a refusal of dux's own options starts it again without them:
    /// the person's arguments hold none that the same refusal would stop.
    may_leave_out_duxs_options: bool,
    /// The last lines of the run whose taken id this launch reopens, which the
    /// tab's card shows when the reopen cannot start.
    reopens_after: Option<Vec<String>>,
    /// The tab's record as this launch last read or wrote it, and the store's
    /// count of changes to records then.
    record: Option<(u64, Option<TabConversation>)>,
    /// What follows a file or a list the CLI keeps, for a CLI that keeps one.
    follow: Option<Box<dyn crate::known_cli::Follow>>,
    /// The conversation the CLI opened by itself in place of a reopened one it
    /// did not find, once a report named it after somebody typed.
    opened_by_itself: Option<ConversationId>,
    /// Set when this launch's dispatch wrote the record of its new conversation.
    new_record: Option<NewRecord>,
}

#[cfg(test)]
impl TrackedLaunch {
    /// The same launch for another tab, without what follows its CLI's file or list.
    fn copy_without_follower(&self) -> Self {
        Self {
            launch_id: self.launch_id,
            cli: self.cli,
            provider: self.provider.clone(),
            secret: self.secret.clone(),
            opening: self.opening,
            showing: self.showing.clone(),
            confirmed: self.confirmed,
            last: self.last.clone(),
            codex: self.codex.clone(),
            may_leave_out_duxs_options: self.may_leave_out_duxs_options,
            reopens_after: self.reopens_after.clone(),
            record: self.record.clone(),
            follow: None,
            opened_by_itself: self.opened_by_itself.clone(),
            new_record: self.new_record.clone(),
        }
    }
}

/// The record a new conversation's dispatch wrote, and what a run that does not
/// start that conversation leaves in its place.
#[derive(Clone, Debug)]
struct NewRecord {
    written: TabConversation,
    /// The tab's record before the dispatch; `None` for a tab that had none, or
    /// whose record the person replaced on purpose by asking for a new conversation.
    before: Option<TabConversation>,
}

impl TrackedLaunch {
    fn reopened(&self) -> bool {
        self.opening != Opening::Started
    }
}

/// Why a tracked run that ended starts again at once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum StartAgain {
    /// The id dux chose for a new conversation already had one, which opens;
    /// with the run's last lines, which said so.
    IdTaken(KnownCli, Vec<String>),
    /// The CLI refused dux's own options, which this dux leaves out from now on;
    /// the tab starts again as the refused run did.
    WithoutDuxsOptions(KnownCli, ConversationStart),
}

/// What became of a run that ended, as [`StartAgain`] decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TakenReopen {
    /// It does not start again, and ends as any other run.
    NotTaken,
    /// The tab is starting again on the conversation.
    Launched,
    /// Another tab has the conversation open, and the tab's card names it.
    Blocked,
    /// The reopen of this CLI's conversation was refused or could not start.
    Failed(KnownCli),
}

/// Why a report changed nothing. Logged with the tab, never with the secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReportRejection {
    /// No tracked launch runs in the tab, or another launch made the report.
    NoLaunch,
    /// The report does not read or its signature is wrong.
    Unreadable(String),
    /// The process that made it was not in the tab's process session.
    ForeignProcess,
    /// The process that made it was gone before dux could learn its session.
    ProcessGone,
    /// It is older than the last accepted report of the same launch and origin.
    Late,
    /// It repeats the last accepted report exactly.
    Repeat,
    /// The CLI's list of open conversations does not name it in the tab's
    /// process session.
    NotListed,
}

impl std::fmt::Display for ReportRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoLaunch => f.write_str("no tracked launch runs there"),
            Self::Unreadable(why) => write!(f, "{why}"),
            Self::ForeignProcess => {
                f.write_str("the process that made it is not in the tab's process session")
            }
            Self::ProcessGone => {
                f.write_str("the process that made it was gone before its session was known")
            }
            Self::Late => f.write_str("it is older than the last report accepted"),
            Self::Repeat => f.write_str("it repeats the last report"),
            Self::NotListed => f.write_str(
                "the CLI's list of open conversations does not name it in the tab's process session",
            ),
        }
    }
}

/// What a dispatch does with a launch after its conversation is prepared.
pub(super) enum Prepared {
    Go(Box<AgentLaunchRequest>),
    /// It waits for dux to learn which CLI its provider runs, where the folders of agents that
    /// may share its folder lead, or what Codex's files show.
    Parked,
    /// Nothing starts, for this reason.
    Blocked(Blocked),
    /// Nothing starts: the record the CLI would start from could not be saved, as this says.
    RecordNotSaved(crate::prose::Prose),
}

/// Why [`Engine::begin_tracked_launch`] lets nothing start.
#[derive(Debug)]
pub(super) enum NotBegun {
    /// Another tab is in the way.
    Blocked(Blocked),
    /// The new record could not be saved, as this says.
    RecordNotSaved(crate::prose::Prose),
}

impl Engine {
    /// Whether dux keeps `config`'s conversations, from what the background
    /// look learned; never touches the disk.
    pub(crate) fn provider_tracking(&self, config: &ProviderCommandConfig) -> Tracking {
        tracking_from(config, self.provider_recognition(config))
    }

    fn provider_recognition(&self, config: &ProviderCommandConfig) -> Option<&Recognition> {
        super::provider_commands::provider_cli_key(config)
            .and_then(|key| self.provider_commands.recognition(&key))
    }

    /// Say once why a recognised provider does not keep conversations: a person's argument that
    /// chooses one, or their own `resume_args`, which also writes `track_conversations = false`.
    /// Answers whether the config changed.
    pub(super) fn announce_untracked_providers(&mut self) -> bool {
        let mut config_changed = false;
        let names: Vec<String> = self.config.providers.commands.keys().cloned().collect();
        for name in names {
            let Some(config) = self.config.providers.commands.get(&name).cloned() else {
                continue;
            };
            let Some(identity) = self
                .provider_recognition(&config)
                .and_then(Recognition::identity)
                .cloned()
            else {
                continue;
            };
            let cli = identity.cli;
            if !config.tracks_conversations() || !identity.is_tracked_version() {
                continue;
            }
            if let Some(found) = cli.untracking_arg(&config.args) {
                self.say_once(
                    &format!("tracking_off_by_argument:{name}:{}", found.arg),
                    SaidMark::Database,
                    untracking_argument_sentence(&name, &found),
                );
            } else if !resume_args_are_plain(&config, cli)
                && self.first_time(&format!("tracking_off_by_resume_args:{name}"))
            {
                // Written at once, and never again, so a person who sets it back
                // is not overruled; the sentence waits for a surface to show it.
                if let Some(entry) = self.config.providers.commands.get_mut(&name) {
                    entry.track_conversations = Some(false);
                }
                config_changed = true;
                crate::logger::info(&format!(
                    "provider {name} has resume_args of its own, so dux wrote \
                     track_conversations = false to its block"
                ));
                self.say_once(
                    &format!("tracking_off_by_resume_args:{name}"),
                    SaidMark::Elsewhere,
                    own_resume_args_sentence(
                        &name,
                        config.resume_args.as_deref().unwrap_or_default(),
                        &shipped_resume_args(cli),
                    ),
                );
            }
        }
        if config_changed {
            self.config_writer.save_lazy(self.config.clone());
        }
        config_changed
    }

    /// Mark `key` as done in this database, answering whether it was not yet.
    fn first_time(&self, key: &str) -> bool {
        match self.session_store.app_state(key) {
            Ok(Some(_)) => false,
            Ok(None) => match self.session_store.set_app_state(key, "1") {
                Ok(()) => true,
                Err(err) => {
                    crate::logger::error(&format!("could not note {key}: {err:#}"));
                    false
                }
            },
            Err(err) => {
                crate::logger::error(&format!("could not read {key}: {err:#}"));
                false
            }
        }
    }

    /// Say `sentence` once under `name` as its own keyed status, kept until a surface shows it;
    /// `mark` says whether the database records it as said.
    pub(super) fn say_once(&mut self, name: &str, mark: SaidMark, sentence: crate::prose::Prose) {
        self.say_once_as(name, mark, crate::statusline::StatusTone::Info, sentence);
    }

    /// [`Self::say_once`] for a message about this run that asks the person to
    /// do something: a warning, which a restart forgets.
    pub(super) fn warn_this_run(&mut self, name: &str, sentence: crate::prose::Prose) {
        self.say_once_as(
            name,
            SaidMark::ThisRun,
            crate::statusline::StatusTone::Warning,
            sentence,
        );
    }

    fn say_once_as(
        &mut self,
        name: &str,
        mark: SaidMark,
        tone: crate::statusline::StatusTone,
        sentence: crate::prose::Prose,
    ) {
        let warning = tone == crate::statusline::StatusTone::Warning;
        let remembered = mark == SaidMark::Database;
        let status_key = format!("{ONCE_NOTICE_KEY_PREFIX}{name}");
        if self.conversations.unsaid.contains_key(&status_key) {
            return;
        }
        if remembered {
            match self.session_store.app_state(name) {
                Ok(None) => {}
                Ok(Some(_)) => return,
                Err(err) => {
                    crate::logger::error(&format!("could not read {name}: {err:#}"));
                    return;
                }
            }
        }
        let notice = OnceNotice {
            said_key: remembered.then(|| name.to_string()),
            sentence,
            warning,
        };
        // Kept in the database too, so a restart before any surface shows it
        // does not lose it.
        let stored = serde_json::to_string(&notice).map_err(anyhow::Error::from);
        if let Err(err) = stored.and_then(|value| {
            if mark == SaidMark::ThisRun {
                return Ok(());
            }
            self.session_store
                .set_app_state(&format!("{UNSAID_STATE_PREFIX}{name}"), &value)
        }) {
            crate::logger::error(&format!("could not keep {name} until it is shown: {err:#}"));
        }
        let _ = self
            .worker_tx
            .send(crate::worker::WorkerEvent::PollerStatus(notice_status(
                &status_key,
                &notice,
            )));
        self.conversations.unsaid.insert(status_key, notice);
    }

    /// The one-time messages no surface has shown yet, as the statuses that
    /// show them; none about a tab that no longer exists.
    pub fn unsaid_notices(&self) -> Vec<super::StatusUpdate> {
        self.conversations
            .unsaid
            .iter()
            .filter(|(key, _)| !self.notice_about_a_gone_tab(key))
            .map(|(key, notice)| notice_status(key, notice))
            .collect()
    }

    /// Drop every one-time message about a tab that no longer exists, and take
    /// it off the surfaces that show it.
    pub(super) fn forget_notices_of_gone_tabs(&mut self) {
        let gone: Vec<String> = self
            .conversations
            .unsaid
            .keys()
            .filter(|key| self.notice_about_a_gone_tab(key))
            .cloned()
            .collect();
        for key in gone {
            self.conversations.unsaid.shift_remove(&key);
            if let Some(name) = key.strip_prefix(ONCE_NOTICE_KEY_PREFIX)
                && let Err(err) = self
                    .session_store
                    .remove_app_state(&format!("{UNSAID_STATE_PREFIX}{name}"))
            {
                crate::logger::error(&format!("could not drop {name}: {err:#}"));
            }
            let _ = self
                .worker_tx
                .send(crate::worker::WorkerEvent::PollerStatusWithdrawn(key));
        }
    }

    /// Whether the one-time message under `status_key` is about a tab or an
    /// agent that no longer exists.
    fn notice_about_a_gone_tab(&self, status_key: &str) -> bool {
        let Some(name) = status_key.strip_prefix(ONCE_NOTICE_KEY_PREFIX) else {
            return false;
        };
        if let Some(tab) = name.strip_prefix(REOPENED_NEW_NOTICE_PREFIX) {
            return self.owning_session_for_tab(tab).is_none();
        }
        name.strip_prefix(EARLIER_CONVERSATIONS_NOTICE_PREFIX)
            .and_then(|rest| rest.split_once(':'))
            .is_some_and(|(session_id, _)| self.session_by_id(session_id).is_none())
    }

    /// Take back the one-time message `name`, also from a surface that shows it.
    pub(super) fn withdraw_notice(&mut self, name: &str) {
        let key = format!("{ONCE_NOTICE_KEY_PREFIX}{name}");
        self.conversations.unsaid.shift_remove(&key);
        if let Err(err) = self
            .session_store
            .remove_app_state(&format!("{UNSAID_STATE_PREFIX}{name}"))
        {
            crate::logger::error(&format!("could not drop {name}: {err:#}"));
        }
        let _ = self
            .worker_tx
            .send(crate::worker::WorkerEvent::PollerStatusWithdrawn(key));
    }

    /// A surface showed the status under `status_key`: when it is a one-time
    /// message, it is said, and the database records it when it keeps one.
    pub fn notice_shown(&mut self, status_key: &str) {
        let Some(notice) = self.conversations.unsaid.shift_remove(status_key) else {
            return;
        };
        if let Some(name) = status_key.strip_prefix(ONCE_NOTICE_KEY_PREFIX)
            && let Err(err) = self
                .session_store
                .remove_app_state(&format!("{UNSAID_STATE_PREFIX}{name}"))
        {
            crate::logger::error(&format!("could not note {name} as shown: {err:#}"));
        }
        if let Some(said_key) = notice.said_key
            && let Err(err) = self.session_store.set_app_state(&said_key, "1")
        {
            crate::logger::error(&format!("could not note {said_key}: {err:#}"));
        }
    }

    /// Whether a provider run with `config` can pick a conversation back up:
    /// dux keeps its conversations, or it has resume arguments.
    pub fn provider_config_continues(&self, config: &ProviderCommandConfig) -> bool {
        matches!(self.provider_tracking(config), Tracking::Tracked(_))
            || config.supports_session_resume()
    }

    /// Whether the configured `provider` can pick a conversation back up.
    pub fn provider_continues(&self, provider: &ProviderKind) -> bool {
        self.provider_config_continues(&crate::config::provider_config(&self.config, provider))
    }

    /// Whether dux keeps `provider`'s conversations per tab.
    pub fn provider_is_tracked(&self, provider: &ProviderKind) -> bool {
        matches!(
            self.provider_tracking(&crate::config::provider_config(&self.config, provider)),
            Tracking::Tracked(_)
        )
    }

    /// The decision for a tracked provider: see `Engine::tab_resume_decision`.
    pub(super) fn tracked_tab_start(
        &self,
        session: &AgentSession,
        tab_id: &TabIdRef,
        provider: &ProviderKind,
        cli: KnownCli,
        requested: ConversationStart,
        resume_start: ResumeStart,
    ) -> TabStart {
        let new = || TabStart::New(cli.new_conversation_id());
        if resume_start == ResumeStart::Required {
            return if cli.continues_from_before() {
                self.continue_once_unless_blocked(session, tab_id, cli)
            } else {
                new()
            };
        }
        if !requested.is_resume() {
            return new();
        }
        let row = match self
            .session_store
            .tab_conversation(tab_id.as_str(), provider.as_str())
        {
            Ok(row) => row.filter(|row| row.cli == cli.as_str()),
            Err(err) => {
                // Starting new would replace the record, so the tab starts as an
                // untracked provider would and the record stays.
                crate::logger::error(&format!(
                    "could not read the conversation of tab {tab_id}, so it starts as configured: {err:#}"
                ));
                return TabStart::AsToday(ConversationStart::Fresh);
            }
        };
        let Some(row) = row else {
            return new();
        };
        if row.continue_once {
            return self.continue_once_unless_blocked(session, tab_id, cli);
        }
        let Some(id) = row
            .conversation_id
            .as_deref()
            .and_then(ConversationId::parse)
        else {
            return new();
        };
        if let Some(blocked) = self.conversation_open_elsewhere(tab_id, cli, &id) {
            return TabStart::Blocked(blocked);
        }
        if row.used {
            TabStart::Reopen(id)
        } else {
            TabStart::New(Some(id))
        }
    }

    /// [`TabStart::ContinueOnce`], unless another tab in the same folder has a
    /// recorded or running conversation of the same CLI, which "continue" may pick.
    fn continue_once_unless_blocked(
        &self,
        session: &AgentSession,
        tab_id: &TabIdRef,
        cli: KnownCli,
    ) -> TabStart {
        let folder = session.directory();
        let tabs_here: Vec<(TabId, &AgentSession)> = self
            .sessions
            .iter()
            .filter(|other| {
                crate::engine::real_folders::same_known_folder(other.directory(), folder)
            })
            .flat_map(|other| {
                self.tab_ids_for_session(&other.id)
                    .into_iter()
                    .map(move |id| (id, other))
            })
            .filter(|(id, _)| id.as_ref_id() != tab_id)
            .collect();
        let recorded = match self.session_store.tab_conversations() {
            Ok(recorded) => recorded,
            Err(err) => {
                // Continuing may pick a conversation dux cannot see, so the tab
                // starts as an untracked provider would and its record stays.
                crate::logger::error(&format!(
                    "could not read the conversations of the tabs in the folder of tab {tab_id}, \
                     so it starts as configured: {err:#}"
                ));
                return TabStart::AsToday(ConversationStart::Fresh);
            }
        };
        let in_the_way = tabs_here.into_iter().find(|(id, _)| {
            let running = self
                .conversations
                .launches
                .get(id)
                .is_some_and(|launch| launch.cli == cli)
                && self.tab_is_live(id.as_ref_id());
            running
                || recorded.iter().any(|row| {
                    row.tab_id == id.as_str()
                        && row.cli == cli.as_str()
                        && (row.conversation_id.is_some() || row.continue_once)
                })
        });
        match in_the_way {
            Some((id, other)) => TabStart::Blocked(Blocked {
                reason: BlockReason::FolderHasAnother,
                session_id: other.id.clone(),
                tab_id: id.into_string(),
                agent_label: other.display_label(),
            }),
            None => TabStart::ContinueOnce,
        }
    }

    /// The other live or launching tab that shows `id` of `cli`, if any.
    fn conversation_open_elsewhere(
        &self,
        tab_id: &TabIdRef,
        cli: KnownCli,
        id: &ConversationId,
    ) -> Option<Blocked> {
        let (other_tab, _) = self.conversations.launches.iter().find(|(other, launch)| {
            other.as_ref_id() != tab_id
                && launch.cli == cli
                && launch.showing.as_ref() == Some(id)
                && self.tab_is_live(other.as_ref_id())
        })?;
        let session_id = self.owning_session_for_tab(other_tab.as_str())?;
        let agent_label = self.session_label_or_id(&session_id);
        Some(Blocked {
            reason: BlockReason::OpenInAnotherTab,
            session_id,
            tab_id: other_tab.as_str().to_string(),
            agent_label,
        })
    }

    /// The plan for one launch of `tab_id`, as `Engine::tab_resume_decision`
    /// decides it.
    pub(crate) fn launch_plan(
        &self,
        session: &AgentSession,
        tab_id: &TabIdRef,
        provider: &ProviderKind,
        requested: ConversationStart,
        resume_start: ResumeStart,
    ) -> LaunchPlan {
        let resolved = crate::config::resolve_provider(&self.config, provider);
        let asked = (requested, resume_start);
        let tracking = self.provider_tracking(&resolved.config);
        if tracking == Tracking::Pending
            || !self
                .folders_a_start_waits_for(session, tab_id, provider, requested, resume_start)
                .is_empty()
        {
            return LaunchPlan {
                asked,
                awaiting: Some(asked),
                ..LaunchPlan::as_today(crate::model::ConversationStart::Fresh)
            };
        }
        let start =
            self.tab_resume_decision(session, tab_id, &resolved.provider, requested, resume_start);
        let plan = match (&start, tracking) {
            (TabStart::AsToday(start), _) => LaunchPlan::as_today(*start),
            (_, Tracking::Tracked(cli)) => {
                let (untracked, untracked_note) = if start.is_resume() {
                    let untracked = self.untracked_start(
                        session,
                        tab_id,
                        &resolved.provider,
                        ConversationStart::Resume,
                        resume_start,
                    );
                    (
                        untracked.conversation_start(),
                        untracked.neighbour_note(&resolved.provider),
                    )
                } else {
                    (ConversationStart::Fresh, None)
                };
                LaunchPlan {
                    untracked,
                    untracked_note,
                    ..plan_for(cli, start, next_launch_id())
                }
            }
            (_, Tracking::Untracked | Tracking::Pending) => {
                LaunchPlan::as_today(start.conversation_start())
            }
        };
        LaunchPlan { asked, ..plan }
    }

    /// Ready a launch at its dispatch: decide, and word, again one that waited; refuse a blocked
    /// one; save the record and remember the launch before the CLI starts.
    pub(super) fn prepare_conversation(
        &mut self,
        mut request: Box<AgentLaunchRequest>,
    ) -> Prepared {
        if let Some((requested, resume_start)) = request.plan.awaiting {
            let words_start = request.plan.words_start.clone();
            if self.launch_still_waits(&request) {
                self.mark_in_flight(super::InFlightKey::AgentLaunch(request.tab_id.clone()));
                if self.provider_tracking(&request.provider_config) == Tracking::Pending {
                    self.spawn_provider_command_check();
                }
                self.look_at_folders_of(&self.folders_awaited_by(&request));
                self.conversations.parked.push(*request);
                return Prepared::Parked;
            }
            request.plan = self.launch_plan(
                &request.session,
                &request.tab_id,
                &request.provider,
                requested,
                resume_start,
            );
            request.resume = request.plan.start.is_resume();
            if let Some(wording) = words_start {
                self.word_launch_by_its_start(&mut request, wording);
            }
        }
        self.look_again_for_a_start(&request.provider_config);
        if self.codex_start_waits(&mut request) {
            self.mark_in_flight(super::InFlightKey::AgentLaunch(request.tab_id.clone()));
            self.conversations.parked.push(*request);
            return Prepared::Parked;
        }
        match self.begin_tracked_launch(&request) {
            Some(NotBegun::Blocked(blocked)) => Prepared::Blocked(blocked),
            Some(NotBegun::RecordNotSaved(sentence)) => Prepared::RecordNotSaved(sentence),
            None => Prepared::Go(request),
        }
    }

    /// Save the record a tracked launch starts from and remember the launch, or
    /// answer why nothing starts. An untracked launch needs neither, and drops
    /// what an earlier tracked launch of the tab left.
    pub(super) fn begin_tracked_launch(
        &mut self,
        request: &AgentLaunchRequest,
    ) -> Option<NotBegun> {
        let Some(cli) = request.plan.cli else {
            self.drop_tracked_launch(&request.tab_id);
            return None;
        };
        let provider = request.provider.as_str().to_string();
        let mut new_record = None;
        let showing = match &request.plan.start {
            TabStart::Blocked(blocked) => return Some(NotBegun::Blocked(blocked.clone())),
            TabStart::AsToday(_) => {
                self.drop_tracked_launch(&request.tab_id);
                return None;
            }
            TabStart::New(id) => {
                let before = self
                    .session_store
                    .tab_conversation(request.tab_id.as_str(), &provider);
                if let Err(err) = &before {
                    crate::logger::error(&format!(
                        "could not read the conversation of tab {} before starting a new one, so \
                         an untracked run leaves the new record: {err:#}",
                        request.tab_id
                    ));
                }
                let had_record = matches!(before, Ok(Some(_)));
                let row = TabConversation {
                    tab_id: request.tab_id.as_str().to_string(),
                    provider: provider.clone(),
                    cli: cli.as_str().to_string(),
                    conversation_id: id.as_ref().map(|id| id.as_str().to_string()),
                    used: false,
                    continue_once: false,
                };
                if let Err(err) = self.session_store.put_tab_conversation(&row) {
                    crate::logger::error(&format!(
                        "could not save the new conversation of tab {}: {err:#}",
                        request.tab_id
                    ));
                    return Some(NotBegun::RecordNotSaved(record_not_saved_sentence(
                        request.provider.as_str(),
                    )));
                }
                if !had_record {
                    self.tell_where_earlier_conversations_are(request, cli);
                }
                new_record = before.ok().map(|before| NewRecord {
                    written: row,
                    before: before.filter(|_| request.plan.asked.0.is_resume()),
                });
                id.clone()
            }
            TabStart::Reopen(id) => Some(id.clone()),
            TabStart::ContinueOnce => None,
        };
        if cli == crate::known_cli::codex::CLI {
            self.codex_launch_begun(&request.tab_id, &provider);
        }
        self.conversations.launches.insert(
            request.tab_id.clone(),
            TrackedLaunch {
                launch_id: request.plan.launch_id,
                cli,
                provider,
                secret: request.plan.secret.clone(),
                opening: if request.plan.start.is_resume() {
                    Opening::Reopened
                } else {
                    Opening::Started
                },
                showing,
                confirmed: false,
                last: HashMap::new(),
                codex: (cli == crate::known_cli::codex::CLI)
                    .then(|| Self::codex_follow_for(request)),
                may_leave_out_duxs_options: cli
                    .may_leave_out_duxs_options(&request.provider_config.args),
                reopens_after: None,
                record: None,
                follow: cli.follow(request),
                opened_by_itself: None,
                new_record,
            },
        );
        None
    }

    /// The tracked launch of `tab_id` does not start the new conversation its dispatch recorded:
    /// the CLI runs untracked, or refused to start. The record goes back to what it was, unless
    /// something has written it since.
    pub(super) fn take_back_new_record(&mut self, tab_id: &TabIdRef) {
        let Some(launch) = self.conversations.launches.get_mut(tab_id) else {
            return;
        };
        let Some(NewRecord { written, before }) = launch.new_record.take() else {
            return;
        };
        let provider = launch.provider.clone();
        match self
            .session_store
            .tab_conversation(tab_id.as_str(), &provider)
        {
            Ok(Some(current)) if current == written => {}
            Ok(_) => return,
            Err(err) => {
                crate::logger::error(&format!(
                    "could not read the conversation of tab {tab_id}, so it keeps the record of \
                     a new conversation that did not start: {err:#}"
                ));
                return;
            }
        }
        let restored = match &before {
            Some(before) => self.session_store.put_tab_conversation(before),
            None => self
                .session_store
                .remove_tab_conversation(tab_id.as_str(), &provider),
        };
        if let Err(err) = restored {
            crate::logger::error(&format!(
                "could not take back the record of tab {tab_id}'s new conversation, which did \
                 not start: {err:#}"
            ));
        }
    }

    /// [`Self::begin_tracked_launch`] for a new agent's create, whose CLI already
    /// runs: a record that cannot be saved leaves it running untracked, as the
    /// answer says.
    pub(super) fn begin_created_agents_launch(
        &mut self,
        request: &AgentLaunchRequest,
    ) -> Option<crate::status_text::StatusText> {
        match self.begin_tracked_launch(request)? {
            NotBegun::RecordNotSaved(_) => {
                Some(create_record_not_saved_sentence(request.provider.as_str()).into())
            }
            NotBegun::Blocked(_) => None,
        }
    }

    /// The first tracked start of an agent's first tab that ran `cli` before dux kept conversations
    /// starts a new one; for a CLI dux never resumed, say where the earlier ones are.
    fn tell_where_earlier_conversations_are(
        &mut self,
        request: &AgentLaunchRequest,
        cli: KnownCli,
    ) {
        let session = &request.session;
        if cli.continues_from_before()
            || session.slot_tab_id() != request.tab_id.as_ref_id()
            || !session.has_started_provider(&request.provider)
        {
            return;
        }
        let Some(list) = cli.earlier_conversations_command() else {
            return;
        };
        let name = format!(
            "{EARLIER_CONVERSATIONS_NOTICE_PREFIX}{}:{}",
            session.id,
            request.provider.as_str()
        );
        // The tab's new record, written with this start, is what keeps this from
        // being said again.
        let sentence = crate::prose::Prose::new()
            .text("Agent ")
            .name(session.display_label())
            .text(format!(
                " starts a new {} conversation: dux now keeps each tab's own, and its \
                     earlier ones are in {}'s own list. Type ",
                cli.display_name(),
                cli.display_name()
            ))
            .name(list)
            .text(" in the tab to open one, and the tab keeps it from then on.");
        self.say_once(&name, SaidMark::Elsewhere, sentence);
    }

    /// Whether a launch whose decision waits still lacks what it waits for.
    fn launch_still_waits(&self, request: &AgentLaunchRequest) -> bool {
        request.plan.awaiting.is_some()
            && (self.provider_tracking(&request.provider_config) == Tracking::Pending
                || !self.folders_awaited_by(request).is_empty()
                || self.codex_settling(&request.tab_id))
    }

    /// The parked launches that no longer wait, dispatched again; a restart
    /// waiting on one that does not start learns why.
    pub(super) fn dispatch_parked_launches(&mut self) -> Vec<super::EventReaction> {
        let parked = std::mem::take(&mut self.conversations.parked);
        let mut reactions = Vec::new();
        for request in parked {
            if self.launch_still_waits(&request) {
                // A folder it waits for now, once its CLI is known, is asked about.
                self.look_at_folders_of(&self.folders_awaited_by(&request));
                self.conversations.parked.push(request);
                continue;
            }
            if !self.parked_launch_still_wanted(&request) {
                self.end_waiting_start(&request);
                continue;
            }
            self.clear_in_flight(&super::InFlightKey::AgentLaunch(request.tab_id.clone()));
            let tab_id = request.tab_id.clone();
            let reaction = match self.apply(super::Command::DispatchAgentLaunch {
                request: Box::new(request),
            }) {
                Ok(reaction) => reaction,
                Err(err) => {
                    super::EventReaction::Status(super::StatusUpdate::error(format!("{err:#}")))
                }
            };
            self.note_restart_dispatch_answer(&tab_id, &reaction);
            reactions.push(reaction);
        }
        reactions
    }

    pub(super) fn parked_launches(&self) -> &[AgentLaunchRequest] {
        &self.conversations.parked
    }

    pub(super) fn tab_launch_runs(&self, tab_id: &TabIdRef, cli: KnownCli) -> bool {
        self.conversations
            .launches
            .get(tab_id)
            .is_some_and(|launch| launch.cli == cli)
    }

    /// Drop the start of `tab_id` that waits for its decision, as a stop does: it never launches
    /// and whoever follows it learns it ended. Answers whether there was one.
    pub(super) fn stop_waiting_start(&mut self, tab_id: &TabIdRef) -> bool {
        let Some(at) = self
            .conversations
            .parked
            .iter()
            .position(|request| request.tab_id.as_ref_id() == tab_id)
        else {
            return false;
        };
        let request = self.conversations.parked.remove(at);
        self.end_waiting_start(&request);
        true
    }

    /// Tell whoever follows `request`, a start that waited and never
    /// launches, a restart waiting on it included, that it ended.
    fn end_waiting_start(&mut self, request: &AgentLaunchRequest) {
        let tab_id = request.tab_id.as_ref_id();
        self.clear_in_flight(&super::InFlightKey::AgentLaunch(tab_id.to_owned()));
        self.note_restart_launch_dropped(tab_id);
        let key = crate::operations::launch_binding_key(tab_id.as_str());
        self.finish_launch_operations(
            &key,
            Some(tab_id.as_str()),
            crate::operations::LaunchEnded::Failed,
            "The start was stopped before it began.",
            None,
        );
        self.attachments.finish_key(&key);
        // A browser keeps its busy by agent, for the reconnect of the agent's
        // first tab alone.
        let followed_by_browser = match request.kind {
            AgentLaunchKind::Reconnect { .. } | AgentLaunchKind::ForceReconnect { .. } => true,
            AgentLaunchKind::Create { .. }
            | AgentLaunchKind::ResumeFallback { .. }
            | AgentLaunchKind::StartupAutoReopen
            | AgentLaunchKind::Tab { .. } => false,
        };
        if followed_by_browser
            && let Some(op) = self.pending_web_launch_ops.remove(&request.session.id)
        {
            let _ = self
                .worker_tx
                .send(crate::worker::WorkerEvent::PollerStatusWithdrawn(
                    op.id().to_string(),
                ));
        }
    }

    /// Forget the tracked launch of `tab_id`, with its secret, and drop a start
    /// of it still parked, which a restart waiting on it learns.
    pub(super) fn forget_tracked_launch(&mut self, tab_id: &TabIdRef) {
        self.drop_tracked_launch(tab_id);
        self.stop_waiting_start(tab_id);
    }

    /// The CLI the tracked launch of `tab_id` runs; `None` when dux tracks no
    /// launch there.
    pub(super) fn tracked_cli(&self, tab_id: &TabIdRef) -> Option<KnownCli> {
        self.conversations
            .launches
            .get(tab_id)
            .map(|launch| launch.cli)
    }

    /// The conversation a report of the tracked launch in `tab_id` said it shows;
    /// `None` before any report did.
    pub(super) fn reported_conversation(&self, tab_id: &TabIdRef) -> Option<String> {
        let launch = self.conversations.launches.get(tab_id)?;
        let showing = launch.showing.as_ref().filter(|_| launch.confirmed)?;
        Some(showing.as_str().to_string())
    }

    /// Forget the tracked launch of `tab_id`, with its secret.
    fn drop_tracked_launch(&mut self, tab_id: &TabIdRef) {
        if let Some(launch) = self.conversations.launches.remove(tab_id)
            && let Some(follow) = launch.codex
        {
            self.settle_codex_launch(tab_id, &launch.provider, follow, launch.showing);
        }
    }

    /// Forget launch `launch_id` of `tab_id`, which never came up, unless a
    /// later launch of the tab has taken its place.
    pub(super) fn forget_launch_that_never_came_up(&mut self, tab_id: &TabIdRef, launch_id: u64) {
        if self
            .conversations
            .launches
            .get(tab_id)
            .is_some_and(|launch| launch.launch_id == launch_id)
        {
            self.drop_tracked_launch(tab_id);
        }
    }

    /// Whether the tracked launch of `tab_id` reopened a conversation that no
    /// report has confirmed yet: such a run that fails did not open it.
    pub(super) fn tracked_reopen_unconfirmed(&self, tab_id: &TabIdRef) -> Option<KnownCli> {
        self.conversations
            .launches
            .get(tab_id)
            .filter(|launch| launch.reopened() && !launch.confirmed)
            .map(|launch| launch.cli)
    }

    /// What the ending launch of `tab_id` leaves to act on: the CLI of a reopen no report
    /// confirmed, or of a new conversation whose id was taken. Read before the launch is forgotten.
    pub(super) fn tracked_launch_ending(
        &mut self,
        tab_id: &TabIdRef,
        exit_success: Option<bool>,
        excerpt: &[String],
    ) -> (Option<KnownCli>, Option<StartAgain>) {
        self.take_conversation_reports_of(tab_id);
        let again = self
            .note_chosen_id_taken(tab_id, exit_success, excerpt)
            .map(|cli| StartAgain::IdTaken(cli, excerpt.to_vec()))
            .or_else(|| {
                self.duxs_options_refused(tab_id, exit_success, excerpt)
                    .map(|(cli, start)| StartAgain::WithoutDuxsOptions(cli, start))
            });
        if let Some(StartAgain::WithoutDuxsOptions(cli, _)) = &again
            && cli.tracked_only_with_duxs_options()
        {
            self.take_back_new_record(tab_id);
        }
        (self.tracked_reopen_unconfirmed(tab_id), again)
    }

    /// The CLI of the tracked launch of `tab_id` when it failed before any report, `excerpt`
    /// saying it refused dux's own options and none of the person's, with how the tab starts
    /// again. A tab that stays tracked resumes, which starts the conversation its record
    /// names; one that does not resumes only when the refused run reopened or continued.
    fn duxs_options_refused(
        &self,
        tab_id: &TabIdRef,
        exit_success: Option<bool>,
        excerpt: &[String],
    ) -> Option<(KnownCli, ConversationStart)> {
        let launch = self.conversations.launches.get(tab_id)?;
        let refused = exit_success == Some(false)
            && !launch.confirmed
            && launch.may_leave_out_duxs_options
            && launch.cli.refused_duxs_options(excerpt);
        let resumes = launch.reopened() || !launch.cli.tracked_only_with_duxs_options();
        refused.then_some((
            launch.cli,
            if resumes {
                ConversationStart::Resume
            } else {
                ConversationStart::Fresh
            },
        ))
    }

    /// The card of tab `tab_id` when launch `launch_id` could not start with `error`: for a taken
    /// id's reopen, the words of the run before it; else the error alone, since nothing ran.
    pub(super) fn failed_launch_card(
        &self,
        tab_id: &TabIdRef,
        launch_id: u64,
        error: String,
    ) -> (crate::tab_verdict::TabRunEnding, Vec<String>) {
        let reopened = self
            .conversations
            .launches
            .get(tab_id)
            .filter(|launch| launch.launch_id == launch_id)
            .and_then(|launch| Some((launch.cli, launch.reopens_after.clone()?)));
        match reopened {
            Some((cli, excerpt)) => (
                crate::tab_verdict::TabRunEnding::ConversationMissing {
                    wording: cli.missing_wording(&excerpt),
                },
                excerpt,
            ),
            None => (
                crate::tab_verdict::TabRunEnding::LaunchFailed { error },
                Vec::new(),
            ),
        }
    }

    /// Mark the record of `tab_id` used when its launch's new conversation failed since
    /// `excerpt` says the CLI already has one under that id, so the next start reopens it;
    /// answers the launch's CLI when it did.
    fn note_chosen_id_taken(
        &self,
        tab_id: &TabIdRef,
        exit_success: Option<bool>,
        excerpt: &[String],
    ) -> Option<KnownCli> {
        let launch = self.conversations.launches.get(tab_id)?;
        let id = launch.showing.as_ref().filter(|id| {
            exit_success == Some(false)
                && !launch.reopened()
                && !launch.confirmed
                && launch.cli.chosen_id_taken(id, excerpt)
        })?;
        let Ok(Some(mut row)) = self
            .session_store
            .tab_conversation(tab_id.as_str(), &launch.provider)
        else {
            return None;
        };
        if row.conversation_id.as_deref() != Some(id.as_str()) || row.used {
            return None;
        }
        row.used = true;
        if let Err(err) = self.session_store.put_tab_conversation(&row) {
            crate::logger::error(&format!(
                "could not note that the conversation of tab {tab_id} exists: {err:#}"
            ));
            return None;
        }
        Some(launch.cli)
    }

    /// Start tab `tab_id` of `session_id` again at `pty_size` as `again` says (reopen a taken id,
    /// or start without dux's options, silently). Answers what became of it.
    pub(super) fn reopen_taken_conversation(
        &mut self,
        again: Option<StartAgain>,
        session_id: Option<&str>,
        tab_id: &TabIdRef,
        pty_size: Option<(u16, u16)>,
    ) -> TakenReopen {
        let Some(again) = again else {
            return TakenReopen::NotTaken;
        };
        // A run that cannot start again ends as a taken id's failed reopen, or
        // as any other run.
        let not_started = match &again {
            StartAgain::IdTaken(cli, _) => TakenReopen::Failed(*cli),
            StartAgain::WithoutDuxsOptions(..) => TakenReopen::NotTaken,
        };
        let Some(session) = session_id.and_then(|id| self.session_by_id(id)).cloned() else {
            return not_started;
        };
        let provider = self.tab_running_provider(&session, tab_id);
        let (status_message, quiet) = match &again {
            StartAgain::IdTaken(..) => {
                crate::logger::info(&format!(
                    "tab {tab_id} reopens its conversation: the id dux chose for it already had one"
                ));
                let sentence = crate::prose::Prose::new()
                    .text("Reopened the ")
                    .name(provider.as_str())
                    .text(" conversation this tab already had.");
                (sentence.into(), crate::statusline::QuietSurfaces::LOUD)
            }
            StartAgain::WithoutDuxsOptions(cli, _) => {
                if let Some(sentence) = cli.leave_out_duxs_options() {
                    self.warn_this_run(&cli.without_duxs_options_notice(), sentence);
                }
                (
                    crate::status_text::StatusText::default(),
                    crate::statusline::QuietSurfaces::BOTH,
                )
            }
        };
        let start = match &again {
            StartAgain::IdTaken(..) => ConversationStart::Resume,
            StartAgain::WithoutDuxsOptions(_, start) => *start,
        };
        let kind = self.start_again_kind(&session, tab_id, status_message);
        let is_slot_tab = self.is_slot_tab(&session, tab_id);
        let mut request = self
            .build_tab_launch_request(
                tab_id.to_owned(),
                Some(provider),
                session,
                start,
                pty_size.unwrap_or((24, 80)),
                kind,
            )
            .quiet_status_on(quiet);
        if matches!(again, StartAgain::WithoutDuxsOptions(..))
            && start.is_resume()
            && !request.plan.start.is_resume()
        {
            // The refused run reopened, quietly; that this one starts new is news.
            let wording = if is_slot_tab {
                crate::worker::StartWording::agent()
            } else {
                crate::worker::StartWording::Tab
            };
            self.word_launch_by_its_start(&mut request, wording);
        }
        let blocked = matches!(request.plan.start, TabStart::Blocked(_));
        match self.apply(super::Command::DispatchAgentLaunch {
            request: Box::new(request),
        }) {
            Ok(super::EventReaction::DispatchAgentLaunchView(view)) if view.launched => {
                if let (StartAgain::IdTaken(_, excerpt), Some(launch)) =
                    (again, self.conversations.launches.get_mut(tab_id))
                {
                    launch.reopens_after = Some(excerpt);
                }
                TakenReopen::Launched
            }
            // The dispatch gave the tab the card that names the tab in the way.
            Ok(_) if blocked => TakenReopen::Blocked,
            Ok(other) => {
                crate::logger::warn(&format!("tab {tab_id} did not start again: {other:?}"));
                not_started
            }
            Err(err) => {
                crate::logger::error(&format!("could not start tab {tab_id} again: {err:#}"));
                not_started
            }
        }
    }

    /// How a stopped tab of `session` starts again: as the agent's reconnect for its first tab,
    /// else as a tab's launch.
    fn start_again_kind(
        &self,
        session: &AgentSession,
        tab_id: &TabIdRef,
        status_message: crate::status_text::StatusText,
    ) -> AgentLaunchKind {
        if self.is_slot_tab(session, tab_id) {
            AgentLaunchKind::Reconnect { status_message }
        } else {
            AgentLaunchKind::Tab {
                is_fresh: false,
                status_message,
            }
        }
    }

    /// Take every running tab's conversation reports and accept the good ones.
    pub fn poll_conversation_reports(&mut self) {
        let tabs: Vec<TabId> = self.conversations.launches.keys().cloned().collect();
        for tab_id in tabs {
            self.take_conversation_reports_of(&tab_id);
        }
        self.stop_reopens_that_did_not_open();
    }

    /// Stop each run whose reopen showed something other than its conversation before anybody
    /// typed, keep its record, and show the card; each is tried once.
    fn stop_reopens_that_did_not_open(&mut self) {
        let stopped: Vec<(TabId, KnownCli)> = self
            .conversations
            .launches
            .iter_mut()
            .filter(|(_, launch)| launch.opening == Opening::DidNotOpen)
            .map(|(tab_id, launch)| {
                launch.opening = Opening::Reopened;
                (tab_id.clone(), launch.cli)
            })
            .collect();
        for (tab_id, cli) in stopped {
            let excerpt = self.providers.get(&tab_id).map_or_else(Vec::new, |client| {
                crate::tab_verdict::verdict_excerpt(&client.visible_text_excerpt(usize::MAX))
            });
            let wording = cli.missing_wording(&excerpt);
            if !self.providers.contains_key(&tab_id) {
                crate::logger::warn(&format!(
                    "tab {tab_id} reopened a conversation that did not open, but dux found no process running in the tab to stop"
                ));
                continue;
            }
            // Not the person's stop: the tab and its agent still want to run,
            // so the next start of dux tries the reopen again.
            self.clear_tab_runtime(&tab_id);
            if let Some(session_id) = self.owning_session_for_tab(tab_id.as_str()) {
                self.detach_when_nothing_runs(&session_id);
            }
            crate::logger::info(&format!(
                "tab {tab_id} reopened a conversation that did not open, so dux stopped it and kept its record"
            ));
            self.mark_tab_run_failed(
                &tab_id,
                crate::tab_verdict::TabRunEnding::ConversationMissing { wording },
                excerpt,
            );
        }
    }

    /// Take and judge the reports `tab_id`'s list and terminal have read.
    pub(super) fn take_conversation_reports_of(&mut self, tab_id: &TabIdRef) {
        self.take_list_report_of(tab_id);
        let Some(client) = self.providers.get(tab_id) else {
            return;
        };
        let arrivals = client.take_conversation_reports();
        if arrivals.is_empty() {
            return;
        }
        let tab_session = client.process_session().map(|session| session.sid);
        for arrival in arrivals {
            // The process is judged as it was when its report arrived: the CLI
            // that made its last report just before it exited is gone by now.
            let session_of = |pid: u32| match arrival.sender {
                Some((sender, session)) if sender == pid => session,
                Some(_) | None => crate::conversation::process_session_of(pid),
            };
            if let Err(rejection) =
                self.accept_terminal_report(tab_id, &arrival.payload, tab_session, &session_of)
            {
                self.log_refused_report(&format!(
                    "a conversation report in tab {tab_id} changed nothing: {rejection}"
                ));
            }
        }
    }

    /// Accept the report made by the rows of the newest list the launch of `tab_id` read that are
    /// in the tab's process session, when the last of them changed.
    fn take_list_report_of(&mut self, tab_id: &TabIdRef) {
        let Some(tab_session) = self
            .providers
            .get(tab_id)
            .and_then(crate::pty::PtyClient::process_session)
            .map(|session| session.sid)
        else {
            return;
        };
        let Some(launch) = self.conversations.launches.get_mut(tab_id) else {
            return;
        };
        let launch_id = launch.launch_id;
        let Some(report) = launch.follow.as_mut().and_then(|follow| {
            follow.take_report(&|pid| {
                crate::conversation::process_session_of(pid) == Some(tab_session)
            })
        }) else {
            return;
        };
        if let Err(rejection) = self.accept_conversation_report(tab_id, launch_id, report) {
            self.log_refused_report(&format!(
                "the list of open conversations of tab {tab_id} changed nothing: {rejection}"
            ));
        }
    }

    /// Read a report the tab's terminal carried, check it against the tab's launch, and accept
    /// it; `tab_session` is the tab's process session, `session_of` answers a process's.
    pub(crate) fn accept_terminal_report(
        &mut self,
        tab_id: &TabIdRef,
        payload: &[u8],
        tab_session: Option<u32>,
        session_of: &dyn Fn(u32) -> Option<u32>,
    ) -> Result<(), ReportRejection> {
        let launch = self
            .conversations
            .launches
            .get(tab_id)
            .ok_or(ReportRejection::NoLaunch)?;
        let signed_line =
            payload.starts_with(crate::conversation::report::SIGNED_LINE_PREFIX.as_bytes());
        let (report, status) = if signed_line {
            let line =
                crate::conversation::report::read_signed_line(payload, &launch.secret, launch.cli)
                    .map_err(|fault| ReportRejection::Unreadable(fault.to_string()))?;
            (line.report, Some(line.status))
        } else {
            match launch.cli.read_report(payload, &launch.secret) {
                TerminalReport::Read(report) => {
                    (report.map_err(ReportRejection::Unreadable)?, None)
                }
                TerminalReport::Title => return self.follow_codex_title(tab_id, payload),
                TerminalReport::Unread => {
                    return Err(ReportRejection::Unreadable(format!(
                        "{} sends no terminal report dux reads",
                        launch.cli.display_name()
                    )));
                }
            }
        };
        if let Some(pid) = report.pid {
            match session_of(pid) {
                None => return Err(ReportRejection::ProcessGone),
                Some(session) if Some(session) != tab_session => {
                    return Err(ReportRejection::ForeignProcess);
                }
                Some(_) => {}
            }
        }
        let launch_id = launch.launch_id;
        let Some(status) = status else {
            return self.accept_conversation_report(tab_id, launch_id, report);
        };
        self.tab_told(tab_id, told(&report, status));
        // A line that changes only the status repeats its conversation's report.
        match self.accept_conversation_report(tab_id, launch_id, report) {
            Err(ReportRejection::Repeat) => Ok(()),
            accepted => accepted,
        }
    }

    /// Accept a report a hook posted over the control socket: its secret names
    /// the running launch, which must run the CLI it names. A rejection is
    /// written to `dux.log` with the tab, never with the secret.
    pub fn accept_socket_report(&mut self, body: &crate::conversation::report::SocketReport) {
        let _ = self.judge_socket_report(body);
        self.stop_reopens_that_did_not_open();
    }

    /// [`Self::accept_socket_report`], answering why a report changed nothing.
    pub(crate) fn judge_socket_report(
        &mut self,
        body: &crate::conversation::report::SocketReport,
    ) -> Result<(), ReportRejection> {
        let found = self.conversations.launches.iter().find(|(_, launch)| {
            crate::conversation::report::same_text(&launch.secret, &body.token)
        });
        let Some((tab_id, launch)) = found else {
            self.log_refused_report(&format!(
                "a {} conversation report over the control socket changed nothing: {}",
                crate::conversation::report::loggable(&body.cli),
                ReportRejection::NoLaunch
            ));
            return Err(ReportRejection::NoLaunch);
        };
        let (tab_id, launch_id) = (tab_id.clone(), launch.launch_id);
        // Such a CLI's hooks run without a terminal of the tab, so its newest list says whether
        // the hook's conversation is the tab's: a nested run's is not.
        self.take_list_report_of(&tab_id);
        let launch = self
            .conversations
            .launches
            .get(&tab_id)
            .filter(|launch| launch.launch_id == launch_id)
            .ok_or(ReportRejection::NoLaunch)?;
        let chosen = if body.event == crate::conversation::report::SocketEvent::Chosen {
            Chosen::ByThePerson
        } else {
            Chosen::Unsaid
        };
        let accepted = body
            .read(launch.cli)
            .map_err(|fault| ReportRejection::Unreadable(fault.to_string()))
            .and_then(|report| match (&launch.follow, &report.event) {
                (Some(follow), ReportEvent::Showing { id, .. }) if !follow.names(id) => {
                    Err(ReportRejection::NotListed)
                }
                _ => Ok(report),
            })
            .and_then(|report| {
                let status = body.turn_status();
                self.tab_told(&tab_id, told(&report, status));
                match self.accept_report_of(&tab_id, launch_id, report, chosen) {
                    // A report that changes only the status repeats its conversation's.
                    Err(ReportRejection::Repeat) if status.is_some() => Ok(()),
                    accepted => accepted,
                }
            });
        if let Err(rejection) = &accepted {
            self.log_refused_report(&format!(
                "a conversation report for tab {tab_id} over the control socket changed nothing: {rejection}"
            ));
        }
        accepted
    }

    /// Write `line` about a refused report to `dux.log`, unless this window has
    /// had its share; the next written line says how many were not.
    fn log_refused_report(&mut self, line: &str) {
        let Some(held) = self
            .conversations
            .refused_reports
            .admit(std::time::Instant::now())
        else {
            return;
        };
        if held == 0 {
            crate::logger::info(line);
        } else {
            crate::logger::info(&format!(
                "{line} ({held} more refused before it were not written)"
            ));
        }
    }

    /// Accept one checked report of launch `launch_id` in `tab_id`: reject a late
    /// or repeated one, and write the record when it changes.
    pub(crate) fn accept_conversation_report(
        &mut self,
        tab_id: &TabIdRef,
        launch_id: u64,
        report: Report,
    ) -> Result<(), ReportRejection> {
        self.accept_report_of(tab_id, launch_id, report, Chosen::Unsaid)
    }

    /// [`Self::accept_conversation_report`], with what the report says of
    /// whether the person chose its conversation.
    fn accept_report_of(
        &mut self,
        tab_id: &TabIdRef,
        launch_id: u64,
        report: Report,
        chosen: Chosen,
    ) -> Result<(), ReportRejection> {
        let typed = self.pty_input.contains_key(tab_id.as_str());
        let launch = self
            .conversations
            .launches
            .get_mut(tab_id)
            .filter(|launch| launch.launch_id == launch_id)
            .ok_or(ReportRejection::NoLaunch)?;
        if let Some(last) = launch.last.get(&report.origin) {
            if *last == report {
                return Err(ReportRejection::Repeat);
            }
            if report.time_ms < last.time_ms {
                return Err(ReportRejection::Late);
            }
        }
        let output_showed =
            launch
                .last
                .get(&ReportOrigin::Output)
                .and_then(|last| match &last.event {
                    ReportEvent::Showing { id, .. } => Some(id.clone()),
                    ReportEvent::NothingOpen => None,
                });
        // A reopen whose first report shows anything but the asked conversation before anybody
        // typed did not open: the record stays and the run stops. Once typed, a named one counts.
        if launch.reopened()
            && !launch.confirmed
            && launch.cli.first_report_confirms_reopen()
            && let Some(asked) = &launch.showing
            && !matches!(&report.event, ReportEvent::Showing { id, .. } if id == asked)
        {
            if !typed {
                launch.opening = Opening::DidNotOpen;
                return Ok(());
            }
            // The conversation the CLI opened by itself in place of the missing one is not the
            // person's choice, however often named, and its reports do not make a later one late.
            if launch.cli.missing_reopen_opens_another()
                && chosen == Chosen::Unsaid
                && let ReportEvent::Showing { id, .. } = &report.event
                && launch.opened_by_itself.get_or_insert_with(|| id.clone()) == id
            {
                return Ok(());
            }
        }
        launch.last.insert(report.origin, report.clone());
        let ReportEvent::Showing { id, used } = report.event else {
            // An ending, or nothing on screen, never changes the record.
            return Ok(());
        };
        let output_repeats = output_showed.as_ref() == Some(&id);
        match report.origin {
            // Output that shows the conversation it showed last moves nothing, so
            // a feature's report that named another one keeps the record.
            ReportOrigin::Output if output_repeats => {
                if used {
                    self.mark_used_if_showing(tab_id, &id);
                }
                return Ok(());
            }
            ReportOrigin::Output => {}
            ReportOrigin::Feature => {
                if let Some(shown) = output_showed.filter(|_| !output_repeats) {
                    crate::logger::info(&format!(
                        "the {} hook in tab {tab_id} names conversation {id} where its output \
                         showed {shown}; the hook wins",
                        launch.cli.display_name()
                    ));
                }
                if launch.cli == crate::known_cli::codex::CLI {
                    self.codex_feature_report(tab_id, &id);
                }
            }
        }
        let Some(launch) = self.conversations.launches.get_mut(tab_id) else {
            return Err(ReportRejection::NoLaunch);
        };
        launch.confirmed = true;
        launch.showing = Some(id.clone());
        let (cli, provider) = (launch.cli, launch.provider.clone());
        let current = self.launch_record(tab_id);
        let same_id = current
            .as_ref()
            .is_some_and(|row| row.conversation_id.as_deref() == Some(id.as_str()));
        let next = TabConversation {
            tab_id: tab_id.as_str().to_string(),
            provider,
            cli: cli.as_str().to_string(),
            conversation_id: Some(id.as_str().to_string()),
            used: used || (same_id && current.as_ref().is_some_and(|row| row.used)),
            continue_once: false,
        };
        if current.as_ref() != Some(&next) {
            self.write_launch_record(tab_id, next);
        }
        Ok(())
    }

    /// The record of the launch in `tab_id`, read from the database only when
    /// it changed since the launch last read or wrote it.
    fn launch_record(&mut self, tab_id: &TabIdRef) -> Option<TabConversation> {
        let changes = self.session_store.tab_conversation_changes();
        let launch = self.conversations.launches.get(tab_id)?;
        if let Some((seen, record)) = &launch.record
            && *seen == changes
        {
            return record.clone();
        }
        let read = self
            .session_store
            .tab_conversation(tab_id.as_str(), &launch.provider);
        let record = read.as_ref().ok().cloned().flatten();
        if let (Ok(_), Some(launch)) = (read, self.conversations.launches.get_mut(tab_id)) {
            launch.record = Some((changes, record.clone()));
        }
        record
    }

    /// Write `record` for the launch in `tab_id`, and keep it as what the
    /// launch knows.
    fn write_launch_record(&mut self, tab_id: &TabIdRef, record: TabConversation) {
        let written = self.session_store.put_tab_conversation(&record);
        let changes = self.session_store.tab_conversation_changes();
        if let Err(err) = &written {
            crate::logger::error(&format!(
                "could not save the conversation tab {tab_id} shows: {err:#}"
            ));
        }
        if let Some(launch) = self.conversations.launches.get_mut(tab_id) {
            launch.record = written.is_ok().then_some((changes, Some(record)));
        }
    }

    fn mark_used_if_showing(&mut self, tab_id: &TabIdRef, id: &ConversationId) {
        let Some(row) = self.launch_record(tab_id) else {
            return;
        };
        if row.used || row.conversation_id.as_deref() != Some(id.as_str()) {
            return;
        }
        self.write_launch_record(tab_id, TabConversation { used: true, ..row });
    }

    /// The conversation tab `tab_id` of agent `session_id` leaves behind when it
    /// closes, and where to open it.
    pub(super) fn conversation_left_by(
        &self,
        session_id: Option<&str>,
        tab_id: &TabIdRef,
    ) -> Option<super::ConversationLeft> {
        let session = self.session_by_id(session_id?)?;
        let provider = self.tab_running_provider(session, tab_id);
        let (cli, _id, command) = self.conversation_left_behind(tab_id, &provider)?;
        Some(super::ConversationLeft {
            cli,
            command,
            folder: session.directory().to_string(),
        })
    }

    /// Whether closing the tab will show the command that opens its conversation: the
    /// close-tab confirmation promises it only then.
    pub fn closing_shows_conversation_command(
        &self,
        tab_id: &TabIdRef,
        provider: &ProviderKind,
    ) -> bool {
        self.conversation_left_behind(tab_id, provider).is_some()
    }

    /// The conversation a tab leaves behind when it closes: its CLI, its id and
    /// the command that opens it, for a used, tracked conversation only.
    pub(crate) fn conversation_left_behind(
        &self,
        tab_id: &TabIdRef,
        provider: &ProviderKind,
    ) -> Option<(KnownCli, ConversationId, String)> {
        let resolved = crate::config::resolve_provider(&self.config, provider);
        let Tracking::Tracked(cli) = self.provider_tracking(&resolved.config) else {
            return None;
        };
        let row = self.stored_tab_conversation(tab_id, resolved.provider.as_str())?;
        if row.cli != cli.as_str() || !row.used {
            return None;
        }
        let id = ConversationId::parse(row.conversation_id.as_deref()?)?;
        let mut words = vec![resolved.config.command.clone()];
        words.extend(cli.resume_command_args(&id));
        let command = words
            .iter()
            .map(|word| shell_word(word))
            .collect::<Vec<_>>()
            .join(" ");
        Some((cli, id, command))
    }

    /// The conversation row of `tab_id` with `provider`, from the rows read at
    /// the store's current conversation stamp; the table is read again only
    /// after the stamp moves. `None` also when the read fails.
    fn stored_tab_conversation(
        &self,
        tab_id: &TabIdRef,
        provider: &str,
    ) -> Option<TabConversation> {
        let stamp = self.session_store.tab_conversation_stamp();
        let mut stored = self
            .conversations
            .stored
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if stored.as_ref().is_none_or(|rows| rows.stamp != stamp) {
            *stored = self.session_store.tab_conversations().ok().map(|rows| {
                let mut by_tab: HashMap<String, Vec<TabConversation>> = HashMap::new();
                for row in rows {
                    by_tab.entry(row.tab_id.clone()).or_default().push(row);
                }
                StoredConversations { stamp, by_tab }
            });
        }
        stored
            .as_ref()?
            .by_tab
            .get(tab_id.as_str())?
            .iter()
            .find(|row| row.provider == provider)
            .cloned()
    }

    /// The first time a provider is tracked in this database, give each agent
    /// that ran it a row for its first tab that continues once.
    pub(super) fn seed_earlier_conversations(&mut self) {
        let tracked: Vec<(String, KnownCli)> = self
            .config
            .providers
            .commands
            .iter()
            .filter_map(|(name, config)| match self.provider_tracking(config) {
                Tracking::Tracked(cli) if cli.continues_from_before() => Some((name.clone(), cli)),
                Tracking::Tracked(_) | Tracking::Untracked | Tracking::Pending => None,
            })
            .collect();
        for (provider, cli) in tracked {
            match self
                .session_store
                .seed_continue_once_rows(&provider, cli.as_str())
            {
                Ok(0) => {}
                Ok(added) => crate::logger::info(&format!(
                    "{added} first tabs that ran {provider} continue their earlier conversation once"
                )),
                Err(err) => crate::logger::error(&format!(
                    "could not keep the earlier conversations of {provider}: {err:#}"
                )),
            }
        }
    }
}

impl Engine {
    /// Clear a stopped tab's conversation and start a new one in it: the card's
    /// and the menu's "Start a new conversation".
    ///
    /// # Errors
    ///
    /// Refused for a tab that is not the agent's, a tab that runs, and a
    /// provider whose conversations dux does not keep.
    pub fn start_new_conversation(
        &mut self,
        session_id: &str,
        tab_id: &str,
        pty_size: (u16, u16),
    ) -> anyhow::Result<super::EventReaction> {
        let tab = TabIdRef::new(tab_id);
        if self.owning_session_for_tab(tab_id).as_deref() != Some(session_id) {
            return Err(super::unknown_tab(format!(
                "unknown tab: {tab_id} is not a tab of agent {session_id}"
            )));
        }
        let session = self
            .session_by_id(session_id)
            .cloned()
            .ok_or_else(|| super::unknown_session(session_id))?;
        if self.tab_is_live(tab) {
            anyhow::bail!(crate::answer::Refused::prose(
                crate::prose::Prose::new()
                    .text("This tab is running. Stop it first, then start a new conversation.")
            ));
        }
        let provider = self.tab_running_provider(&session, tab);
        let resolved = crate::config::resolve_provider(&self.config, &provider);
        if self.provider_tracking(&resolved.config) == Tracking::Untracked {
            anyhow::bail!(crate::answer::Refused::prose(
                crate::prose::Prose::new()
                    .text("dux does not keep the conversations of ")
                    .name(provider.as_str())
                    .text(", so it has no conversation to replace. Start the tab instead.")
            ));
        }
        let status_message = crate::prose::Prose::new()
            .text("Started a new ")
            .name(provider.as_str())
            .text(" conversation in this tab.");
        let kind = self.start_again_kind(&session, tab, status_message.into());
        // A fresh start is decided as a new conversation, and its record replaces
        // the old one only once the launch is admitted, at its dispatch.
        let request = self.build_tab_launch_request(
            tab.to_owned(),
            Some(provider),
            session,
            ConversationStart::Fresh,
            pty_size,
            kind,
        );
        self.apply(super::Command::DispatchAgentLaunch {
            request: Box::new(request),
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Engine {
    /// Treat `provider`'s command as `cli` at `version`, as a finished look
    /// that recognised it would, without running anything.
    ///
    /// # Panics
    ///
    /// Panics for a provider that is not configured, does not track
    /// conversations, or a version that does not read.
    pub fn know_provider_cli_for_tests(&mut self, provider: &str, cli: KnownCli, version: &str) {
        let config = &self.config.providers.commands[provider];
        let key = super::provider_commands::provider_cli_key(config).expect("tracked");
        self.provider_commands.learn(
            key,
            Recognition::Known(crate::conversation::CliIdentity {
                cli,
                version: crate::conversation::Version::parse(version).expect("a version"),
            }),
        );
    }

    /// Say `sentence` once under `name`, as dux says what it learned about a
    /// provider, remembered in the database once shown.
    pub fn say_once_for_tests(&mut self, name: &str, sentence: crate::prose::Prose) {
        self.say_once(name, SaidMark::Database, sentence);
    }

    /// Whether the database records `name` as said.
    ///
    /// # Panics
    ///
    /// Panics when the database cannot be read.
    pub fn said_for_tests(&self, name: &str) -> bool {
        self.session_store
            .app_state(name)
            .expect("read the database")
            .is_some()
    }

    /// Begin the launch of agent `session_id`'s first tab as its dispatch does,
    /// without starting the CLI, and answer the launch's secret.
    ///
    /// # Panics
    ///
    /// Panics for an unknown agent, or a launch that is blocked or untracked.
    pub fn begin_first_tab_launch_for_tests(&mut self, session_id: &str) -> String {
        let session = self.session_by_id(session_id).cloned().expect("the agent");
        let request = self.build_tab_launch_request(
            TabId::new(session.slot_tab_id.clone()),
            None,
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        assert!(self.begin_tracked_launch(&request).is_none(), "not blocked");
        assert!(!request.plan.secret.is_empty(), "a tracked launch");
        request.plan.secret
    }

    /// Record that tab `tab_id` shows the used conversation `id` of `provider`.
    ///
    /// # Panics
    ///
    /// Panics for a provider dux does not track, and when the record cannot be
    /// written.
    pub fn record_tab_conversation_for_tests(&self, tab_id: &str, provider: &str, id: &str) {
        let cli = match self.provider_tracking(&crate::config::provider_config(
            &self.config,
            &ProviderKind::new(provider),
        )) {
            Tracking::Tracked(cli) => cli.as_str(),
            tracking @ (Tracking::Untracked | Tracking::Pending) => {
                panic!("provider {provider} is not tracked: {tracking:?}")
            }
        };
        self.session_store
            .put_tab_conversation(&TabConversation {
                tab_id: tab_id.to_string(),
                provider: provider.to_string(),
                cli: cli.to_string(),
                conversation_id: Some(id.to_string()),
                used: true,
                continue_once: false,
            })
            .expect("record the conversation");
    }
}

#[cfg(test)]
impl Engine {
    pub(crate) fn set_launch_secret_for_tests(&mut self, tab_id: &str, secret: &str) {
        self.conversations
            .launches
            .get_mut(TabIdRef::new(tab_id))
            .expect("the launch is known")
            .secret = secret.to_string();
    }

    /// Make the tracked launch of `tab_id` follow a list the test offers
    /// through the answer, in place of the one its worker reads.
    pub(crate) fn follow_list_for_tests(
        &mut self,
        tab_id: &str,
    ) -> crate::known_cli::grok::ListWatch {
        let watch = crate::known_cli::grok::ListWatch::for_tests();
        self.conversations
            .launches
            .get_mut(TabIdRef::new(tab_id))
            .expect("the launch is known")
            .follow = Some(Box::new(crate::known_cli::grok::ListFollow::new(
            watch.clone(),
        )));
        watch
    }

    /// Whether a tracked launch of `tab_id` waits for reports of its conversation.
    pub(crate) fn follows_tab_for_tests(&self, tab_id: &str) -> bool {
        self.conversations
            .launches
            .contains_key(TabIdRef::new(tab_id))
    }

    pub(crate) fn launch_took_report_for_tests(&self, tab_id: &str) -> bool {
        self.conversations
            .launches
            .get(TabIdRef::new(tab_id))
            .is_some_and(|launch| !launch.last.is_empty())
    }
}

/// What a checked `report` that carried `status` tells the tab's status.
fn told(
    report: &Report,
    status: Option<crate::conversation::report::TurnStatus>,
) -> super::tab_status::Told {
    super::tab_status::Told {
        conversation: match &report.event {
            ReportEvent::Showing { id, .. } => Some(id.as_str().to_string()),
            ReportEvent::NothingOpen => None,
        },
        status,
        time_ms: report.time_ms,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::conversation::{CliIdentity, Version};
    use crate::engine::test_support::{sample_project, sample_session, sample_tab, test_engine};
    use crate::pty::PtyClient;

    const SECRET: &str = "duxtrialtoken0123456789abcdefABCD";

    /// An engine whose `copilot` provider dux knows as Copilot, with agent `s1`
    /// in `folder`, its first tab running `copilot`.
    fn copilot_engine(folder: &Path) -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = test_engine();
        let config = engine
            .config
            .providers
            .commands
            .get("copilot")
            .cloned()
            .expect("a copilot provider");
        engine.provider_commands.learn(
            super::super::provider_commands::provider_cli_key(&config).expect("tracked"),
            Recognition::Known(CliIdentity {
                cli: crate::known_cli::copilot::CLI,
                version: Version::parse("1.0.127").expect("version"),
            }),
        );
        engine
            .projects
            .push(sample_project("p1", folder.to_string_lossy().as_ref()));
        let mut session = sample_session("s1", "p1", "feat");
        session.provider = ProviderKind::new("copilot");
        session
            .workspace
            .as_managed_mut()
            .expect("managed")
            .worktree_path = folder.to_string_lossy().to_string();
        engine
            .session_store
            .create_session(&session)
            .expect("persist the agent");
        engine.sessions.push(session);
        (engine, tmp)
    }

    /// The launch of `tab` dux would dispatch now, readied as the dispatch
    /// readies it, with the test secret.
    fn ready_launch(engine: &mut Engine, tab: &str, start: ConversationStart) -> LaunchPlan {
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let request = engine.build_tab_launch_request(
            TabId::new(tab),
            Some(ProviderKind::new("copilot")),
            session,
            start,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        let plan = request.plan.clone();
        assert!(
            engine.begin_tracked_launch(&request).is_none(),
            "not blocked"
        );
        engine
            .conversations
            .launches
            .get_mut(TabIdRef::new(tab))
            .expect("the launch is known")
            .secret = SECRET.to_string();
        plan
    }

    fn row(engine: &Engine, tab: &str) -> Option<TabConversation> {
        engine
            .session_store
            .tab_conversation(tab, "copilot")
            .expect("read")
    }

    fn argv_report(pid: u32, time: u64, id: &str) -> Vec<u8> {
        use base64::Engine as _;
        let b64 = |text: &str| base64::engine::general_purpose::STANDARD.encode(text);
        let body = format!(
            "pid={pid}:time={time}:argv={},{}:cwd={}",
            b64("copilot"),
            b64(&format!("--resume={id}")),
            b64("/work")
        );
        crate::known_cli::copilot::signed_report(&body, SECRET).into_bytes()
    }

    /// Every process is in the tab's session 7, except pid 666.
    /// Process 666 runs in another session and process 667 is gone; every
    /// other one runs in the tab's session, 7.
    fn session_seven(pid: u32) -> Option<u32> {
        match pid {
            666 => Some(9),
            667 => None,
            _ => Some(7),
        }
    }

    #[test]
    fn a_copilot_tab_saves_its_new_id_before_launch_and_reopens_it_once_reported() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = "s1-slot";
        let plan = ready_launch(&mut engine, tab, ConversationStart::Resume);
        let TabStart::New(Some(id)) = plan.start.clone() else {
            panic!(
                "a tab with no record starts new under an id dux chose: {:?}",
                plan.start
            );
        };
        assert_eq!(
            plan.args,
            vec![format!("--session-id={id}"), "--no-auto-update".into()]
        );
        assert_eq!(
            plan.env,
            vec![("OSC7577_TOKEN".to_string(), plan.secret.clone())]
        );
        let saved = row(&engine, tab).expect("saved before the CLI starts");
        assert_eq!(saved.conversation_id.as_deref(), Some(id.as_str()));
        assert!(!saved.used);

        // The first message makes Copilot report the conversation.
        engine
            .accept_terminal_report(
                TabIdRef::new(tab),
                &argv_report(10, 100, id.as_str()),
                Some(7),
                &session_seven,
            )
            .expect("accepted");
        assert!(row(&engine, tab).expect("row").used);

        engine.forget_tracked_launch(TabIdRef::new(tab));
        let next = ready_launch(&mut engine, tab, ConversationStart::Resume);
        assert_eq!(next.start, TabStart::Reopen(id.clone()));
        assert_eq!(
            next.args,
            vec![format!("--resume={id}"), "--no-auto-update".into()]
        );
    }

    #[test]
    fn a_forged_replayed_late_or_foreign_report_changes_nothing() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = TabIdRef::new("s1-slot");
        ready_launch(&mut engine, tab.as_str(), ConversationStart::Resume);
        let good = argv_report(10, 100, "aaaa");
        engine
            .accept_terminal_report(tab, &good, Some(7), &session_seven)
            .expect("accepted");
        let before = row(&engine, tab.as_str());

        let mut forged = argv_report(10, 200, "bbbb");
        let last = forged.len() - 1;
        forged[last] = if forged[last] == b'0' { b'1' } else { b'0' };
        let earlier_secret = crate::known_cli::copilot::signed_report(
            "pid=10:time=300:argv=LS1yZXN1bWU9Y2NjYw==",
            "anEarlierLaunchSecret0123456789ab",
        );
        let wrong_signature = ReportRejection::Unreadable(
            crate::known_cli::copilot::ReportFault::Signature.to_string(),
        );
        let attempts: Vec<(Vec<u8>, ReportRejection)> = vec![
            (forged, wrong_signature.clone()),
            (earlier_secret.into_bytes(), wrong_signature),
            (good.clone(), ReportRejection::Repeat),
            (argv_report(10, 50, "dddd"), ReportRejection::Late),
            (
                argv_report(666, 400, "eeee"),
                ReportRejection::ForeignProcess,
            ),
            (argv_report(667, 500, "ffff"), ReportRejection::ProcessGone),
        ];
        for (payload, expected) in attempts {
            let got = engine
                .accept_terminal_report(tab, &payload, Some(7), &session_seven)
                .expect_err("rejected");
            assert_eq!(got, expected);
            assert_eq!(
                row(&engine, tab.as_str()),
                before,
                "{got} changed the record"
            );
        }
    }

    #[test]
    fn another_program_and_extra_flags_in_argv_change_only_the_id_of_the_next_launch() {
        use base64::Engine as _;
        let b64 = |text: &str| base64::engine::general_purpose::STANDARD.encode(text);
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = TabIdRef::new("s1-slot");
        ready_launch(&mut engine, tab.as_str(), ConversationStart::Resume);
        let body = format!(
            "pid=10:time=100:argv={},{},{},{}:cwd={}",
            b64("/usr/bin/other-program"),
            b64("--allow-all-tools"),
            b64("--resume=picked"),
            b64("--plugin-dir=/elsewhere"),
            b64("/elsewhere"),
        );
        let report = crate::known_cli::copilot::signed_report(&body, SECRET);
        engine
            .accept_terminal_report(tab, report.as_bytes(), Some(7), &session_seven)
            .expect("accepted");
        engine.forget_tracked_launch(tab);
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let request = engine.build_tab_launch_request(
            tab.to_owned(),
            Some(ProviderKind::new("copilot")),
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        assert_eq!(
            request.provider_config.command, engine.config.providers.commands["copilot"].command,
            "the program dux runs is the provider's own"
        );
        assert_eq!(
            request.plan.args,
            vec![
                "--resume=picked".to_string(),
                "--no-auto-update".to_string()
            ],
            "only the id moved"
        );
        assert_eq!(
            request.plan.env,
            vec![("OSC7577_TOKEN".to_string(), request.plan.secret.clone())]
        );
    }

    #[test]
    fn signed_reports_split_at_every_byte_end_on_the_argv_id() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = TabIdRef::new("s1-slot");
        ready_launch(&mut engine, tab.as_str(), ConversationStart::Resume);
        for wrapped in [false, true] {
            // Each cut's reports carry their own time and id, so a cut whose
            // reports were lost cannot pass on an earlier cut's record.
            let mut cut = 0;
            loop {
                let time = 1000 + u64::from(wrapped) * 100_000 + u64::try_from(cut).expect("small");
                let id = format!("x{}{cut}", u8::from(wrapped));
                let clear = crate::known_cli::copilot::signed_report(
                    &format!("pid=10:time={time}:clear=1"),
                    SECRET,
                );
                let argv = String::from_utf8(argv_report(10, time, &id)).expect("text");
                let stream = if wrapped {
                    format!(
                        "\x1bPtmux;\x1b\x1b]7577;{clear}\x1b\x1b\\\x1b\\\x1bPtmux;\x1b\x1b]7577;{argv}\x1b\x1b\\\x1b\\"
                    )
                } else {
                    format!("\x1b]7577;{clear}\x1b\\\x1b]7577;{argv}\x1b\\")
                };
                let stream = stream.into_bytes();
                if cut > stream.len() {
                    break;
                }
                let (head, tail) = stream.split_at(cut);
                let mut scanner = crate::attention::AttentionScanner::reading_reports(
                    crate::known_cli::copilot::CLI,
                );
                let mut payloads = Vec::new();
                for part in [head, tail] {
                    scanner.scan(part);
                    payloads.extend(scanner.take_reports());
                }
                for payload in payloads {
                    engine
                        .accept_terminal_report(tab, &payload, Some(7), &session_seven)
                        .expect("accepted");
                }
                assert_eq!(
                    row(&engine, tab.as_str()).and_then(|row| row.conversation_id),
                    Some(id),
                    "split at {cut}, wrapped: {wrapped}"
                );
                cut += 1;
            }
        }
    }

    #[test]
    fn a_conversation_another_tab_has_in_the_same_folder_blocks_continuing_once() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        engine.know_provider_cli_for_tests(
            "copilot",
            crate::known_cli::copilot::continuing::CLI,
            "1.0.127",
        );
        engine
            .agent_tabs
            .insert(TabId::new("t2"), sample_tab("t2", "s1", "copilot", 1));
        for (tab, id, continue_once) in [("s1-slot", None, true), ("t2", Some("theirs"), false)] {
            engine
                .session_store
                .put_tab_conversation(&TabConversation {
                    tab_id: tab.into(),
                    provider: "copilot".into(),
                    cli: "copilot".into(),
                    conversation_id: id.map(str::to_string),
                    used: id.is_some(),
                    continue_once,
                })
                .expect("seed");
        }
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let start = engine.tab_resume_decision(
            &session,
            session.slot_tab_id(),
            &ProviderKind::new("copilot"),
            ConversationStart::Resume,
            ResumeStart::Eligible,
        );
        let TabStart::Blocked(blocked) = start else {
            panic!("continuing would pick the other tab's conversation: {start:?}");
        };
        assert_eq!(blocked.reason, BlockReason::FolderHasAnother);
        assert_eq!(blocked.tab_id, "t2");
        assert_eq!(blocked.agent_label, session.display_label());
    }

    /// Another agent that reaches the folder through a link is in the same
    /// folder, so its conversation blocks continuing once too.
    #[test]
    fn a_conversation_in_the_folder_through_a_link_blocks_continuing_once() {
        let folder = tempfile::tempdir().expect("folder");
        let links = tempfile::tempdir().expect("links");
        let link = links.path().join("shortcut");
        std::os::unix::fs::symlink(folder.path(), &link).expect("link");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        engine.know_provider_cli_for_tests(
            "copilot",
            crate::known_cli::copilot::continuing::CLI,
            "1.0.127",
        );
        let mut other =
            crate::engine::test_support::sample_standalone_session("s2", &link.to_string_lossy());
        other.provider = ProviderKind::new("copilot");
        engine.sessions.push(other);
        for (tab, id, continue_once) in
            [("s1-slot", None, true), ("s2-slot", Some("theirs"), false)]
        {
            engine
                .session_store
                .put_tab_conversation(&TabConversation {
                    tab_id: tab.into(),
                    provider: "copilot".into(),
                    cli: "copilot".into(),
                    conversation_id: id.map(str::to_string),
                    used: id.is_some(),
                    continue_once,
                })
                .expect("seed");
        }
        // The folder probes are what learn that the link names the folder.
        for id in ["s1", "s2"] {
            engine.spawn_folder_repo_probe(id);
        }
        let mut answered = 0;
        while answered < 2 {
            let event = engine
                .worker_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("the probe answers");
            if matches!(
                event,
                crate::worker::WorkerEvent::FolderRepoStatusReady { probe: Some(_), .. }
            ) {
                answered += 1;
            }
            let _ = engine.process_worker_event(event);
        }
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let start = engine.tab_resume_decision(
            &session,
            session.slot_tab_id(),
            &ProviderKind::new("copilot"),
            ConversationStart::Resume,
            ResumeStart::Eligible,
        );
        let TabStart::Blocked(blocked) = start else {
            panic!("continuing would pick the other agent's conversation: {start:?}");
        };
        assert_eq!(blocked.reason, BlockReason::FolderHasAnother);
        assert_eq!(blocked.session_id, "s2");
    }

    #[test]
    fn the_recorded_test_vector_is_accepted_and_nothing_open_keeps_the_record() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = TabIdRef::new("s1-slot");
        ready_launch(&mut engine, tab.as_str(), ConversationStart::Resume);
        let before = row(&engine, tab.as_str());
        let vector = b"pid=2985685:time=1797355405:clear=1:mac=e68b9f254727b9f14f4fb3a3435012bb08c10c468213e153047c0e78b3f1df80";
        engine
            .accept_terminal_report(tab, vector, Some(7), &session_seven)
            .expect("the vector is accepted");
        assert_eq!(
            row(&engine, tab.as_str()),
            before,
            "clear=1 changes nothing"
        );
    }

    #[test]
    fn clear_then_argv_in_the_same_second_ends_on_the_argv_id() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = TabIdRef::new("s1-slot");
        ready_launch(&mut engine, tab.as_str(), ConversationStart::Resume);
        let clear = crate::known_cli::copilot::signed_report("pid=10:time=100:clear=1", SECRET);
        engine
            .accept_terminal_report(tab, clear.as_bytes(), Some(7), &session_seven)
            .expect("clear");
        engine
            .accept_terminal_report(
                tab,
                &argv_report(10, 100, "picked"),
                Some(7),
                &session_seven,
            )
            .expect("argv at the same time");
        let saved = row(&engine, tab.as_str()).expect("row");
        assert_eq!(saved.conversation_id.as_deref(), Some("picked"));
        assert!(saved.used);
    }

    #[test]
    fn a_second_tab_on_the_same_conversation_is_blocked_and_names_the_first() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        engine
            .agent_tabs
            .insert(TabId::new("t2"), sample_tab("t2", "s1", "copilot", 1));
        ready_launch(&mut engine, "s1-slot", ConversationStart::Resume);
        engine
            .accept_terminal_report(
                TabIdRef::new("s1-slot"),
                &argv_report(10, 100, "shared"),
                Some(7),
                &session_seven,
            )
            .expect("accepted");
        engine.mark_in_flight(super::super::InFlightKey::AgentLaunch(TabId::new(
            "s1-slot",
        )));
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: "t2".into(),
                provider: "copilot".into(),
                cli: "copilot".into(),
                conversation_id: Some("shared".into()),
                used: true,
                continue_once: false,
            })
            .expect("seed");
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let start = engine.tab_resume_decision(
            &session,
            TabIdRef::new("t2"),
            &ProviderKind::new("copilot"),
            ConversationStart::Resume,
            ResumeStart::Eligible,
        );
        let TabStart::Blocked(blocked) = start else {
            panic!("expected a block, got {start:?}");
        };
        assert_eq!(blocked.reason, BlockReason::OpenInAnotherTab);
        assert_eq!(blocked.tab_id, "s1-slot");
        assert_eq!(blocked.agent_label, session.display_label());
    }

    #[test]
    fn switching_provider_and_back_reopens_the_first_id() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: "s1-slot".into(),
                provider: "copilot".into(),
                cli: "copilot".into(),
                conversation_id: Some("first".into()),
                used: true,
                continue_once: false,
            })
            .expect("seed");
        // A start on another provider records its own conversation and leaves
        // copilot's alone.
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let other = engine.build_tab_launch_request(
            session.slot_tab_id().to_owned(),
            Some(ProviderKind::new("claude")),
            session.clone(),
            ConversationStart::Fresh,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        let _ = engine.begin_tracked_launch(&other);
        engine.forget_tracked_launch(session.slot_tab_id());
        let back = engine.tab_resume_decision(
            &session,
            session.slot_tab_id(),
            &ProviderKind::new("copilot"),
            ConversationStart::Resume,
            ResumeStart::Eligible,
        );
        assert_eq!(
            back,
            TabStart::Reopen(ConversationId::parse("first").unwrap())
        );
    }

    /// A run of `script` in `cwd`, the way a provider runs, read for Copilot's reports
    /// and for the signed lines a launch of any CLI prints.
    fn spawn_script(cwd: &Path, script: &str, env: &[(String, String)]) -> PtyClient {
        PtyClient::spawn_with_env_opts(
            "sh",
            &["-c".to_string(), script.to_string()],
            cwd,
            24,
            80,
            100,
            crate::pty::PtySpawnOptions {
                agent_environment: None,
                env,
                track_agent_signals: true,
                conversation_reports_of: Some(crate::known_cli::copilot::CLI),
                answers_status_question: true,
                identity: &crate::term_identity::TerminalIdentity::default(),
            },
        )
        .expect("spawn sh")
    }

    #[test]
    fn a_report_the_tabs_own_process_prints_moves_the_record() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = TabId::new("s1-slot");
        ready_launch(&mut engine, tab.as_str(), ConversationStart::Resume);
        // The script signs its report as Copilot does, with its own pid.
        let script = "b=$(printf %s --resume=fromtheprocess | base64); \
             body=\"pid=$$:time=100:argv=$b\"; \
             mac=$(printf '%s:%s' \"$body\" \"$OSC7577_TOKEN\" | sha256sum | cut -d' ' -f1); \
             printf '\\033]7577;%s:mac=%s\\033\\\\' \"$body\" \"$mac\"; sleep 5";
        let env = vec![("OSC7577_TOKEN".to_string(), SECRET.to_string())];
        engine
            .providers
            .insert(tab.clone(), spawn_script(folder.path(), script, &env));
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            engine.poll_conversation_reports();
            if row(&engine, tab.as_str())
                .and_then(|r| r.conversation_id)
                .as_deref()
                == Some("fromtheprocess")
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the report never moved the record"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        if let Some(client) = engine.providers.remove(&tab) {
            client.terminate();
        }
    }

    #[test]
    fn a_signed_line_the_tabs_own_process_prints_moves_the_record() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = TabId::new("s1-slot");
        ready_launch(&mut engine, tab.as_str(), ConversationStart::Resume);
        // The script signs its line as the helper does, with its own pid, and
        // the CLI's own title follows it in the same write.
        let script = "body=\"DUX1 copilot $$ 100 fromtheline 1\"; \
             mac=$(printf '%s:%s' \"$body\" \"$DUX_REPORT_TOKEN\" | sha256sum | cut -c1-32); \
             printf '\\033]1;%s %s\\007\\033]0;Copilot\\007' \"$body\" \"$mac\"; sleep 5";
        let env = vec![("DUX_REPORT_TOKEN".to_string(), SECRET.to_string())];
        engine
            .providers
            .insert(tab.clone(), spawn_script(folder.path(), script, &env));
        let deadline = Instant::now() + Duration::from_secs(10);
        while row(&engine, tab.as_str())
            .and_then(|r| r.conversation_id)
            .as_deref()
            != Some("fromtheline")
        {
            engine.poll_conversation_reports();
            assert!(
                Instant::now() < deadline,
                "the signed line never moved the record"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(row(&engine, tab.as_str()).expect("row").used);
        if let Some(client) = engine.providers.remove(&tab) {
            client.terminate();
        }
    }

    #[test]
    fn a_signed_line_changed_signed_by_an_earlier_launch_or_for_another_cli_changes_nothing() {
        use crate::conversation::report::signed_line;
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = TabIdRef::new("s1-slot");
        ready_launch(&mut engine, tab.as_str(), ConversationStart::Resume);
        let before = row(&engine, tab.as_str());
        let showing = |id: &str| ReportEvent::Showing {
            id: ConversationId::parse(id).expect("id"),
            used: true,
        };
        let good = signed_line(
            crate::known_cli::copilot::CLI,
            10,
            100,
            &showing("aaaa"),
            SECRET,
        );
        let attempts = [
            good.replace(" aaaa ", " bbbb "),
            signed_line(
                crate::known_cli::copilot::CLI,
                10,
                100,
                &showing("cccc"),
                "anEarlierLaunchSecret0123456789ab",
            ),
            signed_line(
                crate::known_cli::claude::CLI,
                10,
                100,
                &showing("dddd"),
                SECRET,
            ),
            signed_line(
                crate::known_cli::copilot::CLI,
                666,
                100,
                &showing("eeee"),
                SECRET,
            ),
        ];
        for line in attempts {
            let got = engine.accept_terminal_report(tab, line.as_bytes(), Some(7), &session_seven);
            assert!(got.is_err(), "{line} was accepted");
            assert_eq!(
                row(&engine, tab.as_str()),
                before,
                "{line} changed the record"
            );
        }
        engine
            .accept_terminal_report(tab, good.as_bytes(), Some(7), &session_seven)
            .expect("the good line is accepted");
        assert_eq!(
            row(&engine, tab.as_str()).and_then(|r| r.conversation_id),
            Some("aaaa".to_string())
        );
    }

    #[test]
    fn a_socket_report_with_the_launchs_secret_moves_the_record_and_no_other_does() {
        use crate::conversation::report::{SocketEvent, SocketReport};
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = TabIdRef::new("s1-slot");
        ready_launch(&mut engine, tab.as_str(), ConversationStart::Resume);
        let report = |token: &str, cli: &str, id: Option<&str>, time_ms: u64| SocketReport {
            token: token.to_string(),
            cli: cli.to_string(),
            event: SocketEvent::Used,
            id: id.map(str::to_string),
            time_ms,
            transcript_path: None,
            status: None,
        };
        engine
            .judge_socket_report(&report(SECRET, "copilot", Some("first"), 100))
            .expect("accepted");
        let before = row(&engine, tab.as_str());
        assert_eq!(
            before.as_ref().and_then(|r| r.conversation_id.as_deref()),
            Some("first")
        );
        for refused in [
            report(
                "anUnknownSecret0123456789abcdefgh",
                "copilot",
                Some("x1"),
                200,
            ),
            report(SECRET, "claude", Some("x2"), 200),
            report(SECRET, "copilot", Some("--x3"), 200),
            report(SECRET, "copilot", None, 200),
            report(SECRET, "copilot", Some("x4"), 50),
        ] {
            assert!(
                engine.judge_socket_report(&refused).is_err(),
                "{refused:?} was accepted"
            );
            assert_eq!(row(&engine, tab.as_str()), before, "{refused:?}");
        }
        engine.forget_tracked_launch(tab);
        assert!(
            engine
                .judge_socket_report(&report(SECRET, "copilot", Some("x5"), 300))
                .is_err(),
            "a report after its launch ended changes nothing"
        );
        assert_eq!(row(&engine, tab.as_str()), before);
    }

    #[test]
    fn a_refused_socket_report_is_logged_short_and_clean_and_a_stream_does_not_fill_the_log() {
        use crate::conversation::report::{SocketEvent, SocketReport};
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        ready_launch(&mut engine, "s1-slot", ConversationStart::Resume);
        let unknown = |cli: String| SocketReport {
            token: "anUnknownSecret0123456789abcdefgh".to_string(),
            cli,
            event: SocketEvent::Used,
            id: Some("abc".to_string()),
            time_ms: 100,
            status: None,
            transcript_path: None,
        };
        let wild = format!(
            "copilot\u{1b}]0;title\u{7}\nforged line{}",
            "x".repeat(10_000)
        );
        let ((), lines) = crate::logger::capture_for_test(|| {
            engine.accept_socket_report(&unknown(wild));
        });
        let [line] = lines.as_slice() else {
            panic!("one line: {lines:?}")
        };
        assert!(!line.chars().any(char::is_control), "{line:?}");
        assert!(line.chars().count() < 200, "{line:?}");

        // A refusal of a report that carries the launch's own secret names the tab
        // and never the secret, which authorises every later report from that tab.
        let ((), lines) = crate::logger::capture_for_test(|| {
            engine.accept_socket_report(&SocketReport {
                token: SECRET.to_string(),
                cli: "claude".to_string(),
                event: SocketEvent::Used,
                id: Some("abc".to_string()),
                status: None,
                time_ms: 100,
                transcript_path: None,
            });
        });
        let [line] = lines.as_slice() else {
            panic!("one line: {lines:?}")
        };
        assert!(line.contains("s1-slot"), "{line:?}");
        assert!(!line.contains(SECRET), "{line:?}");

        let ((), lines) = crate::logger::capture_for_test(|| {
            for _ in 0..1000 {
                engine.accept_socket_report(&unknown("copilot".to_string()));
            }
        });
        assert!(
            lines.len() <= REFUSALS_LOGGED_PER_WINDOW,
            "{} lines",
            lines.len()
        );
    }

    #[test]
    fn a_stream_of_refused_terminal_reports_does_not_fill_the_log() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = TabId::new("s1-slot");
        ready_launch(&mut engine, tab.as_str(), ConversationStart::Resume);
        let script = "i=0; while [ $i -lt 50 ]; do \
             printf '\\033]1;DUX1 copilot %s 100 forged 1 %032d\\007' $$ $i; i=$((i+1)); done; exit 0";
        let ((), lines) = crate::logger::capture_for_test(|| {
            run_to_the_end_and_take_reports(&mut engine, &tab, script);
        });
        let refusals = lines
            .iter()
            .filter(|line| line.contains("changed nothing"))
            .count();
        assert!(
            (1..=REFUSALS_LOGGED_PER_WINDOW).contains(&refusals),
            "{refusals} lines: {lines:?}"
        );
    }

    #[test]
    fn a_window_of_refusals_writes_a_few_and_the_next_says_how_many_it_held() {
        let mut log = RefusalLog::default();
        let start = Instant::now();
        let written: Vec<_> = (0..20).map(|_| log.admit(start)).collect();
        assert_eq!(written.iter().flatten().count(), REFUSALS_LOGGED_PER_WINDOW);
        assert_eq!(log.admit(start + REFUSAL_WINDOW), Some(15));
        assert_eq!(log.admit(start + REFUSAL_WINDOW), Some(0));
    }

    /// A script that prints a report signed as Copilot signs it, naming
    /// `id`, from the shell `$$` is, then runs `after`.
    fn reporting_script(id: &str, after: &str) -> String {
        format!(
            "b=$(printf %s --resume={id} | base64); \
             body=\"pid=$$:time=100:argv=$b\"; \
             mac=$(printf '%s:%s' \"$body\" \"$OSC7577_TOKEN\" | sha256sum | cut -d' ' -f1); \
             printf '\\033]7577;%s:mac=%s\\033\\\\' \"$body\" \"$mac\"; {after}"
        )
    }

    /// Run `script` as the tab's process until it has exited and been reaped,
    /// then take the reports it left.
    fn run_to_the_end_and_take_reports(engine: &mut Engine, tab: &TabId, script: &str) {
        let folder = tempfile::tempdir().expect("folder");
        let env = vec![("OSC7577_TOKEN".to_string(), SECRET.to_string())];
        engine
            .providers
            .insert(tab.clone(), spawn_script(folder.path(), script, &env));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !engine
            .providers
            .get_mut(tab)
            .is_some_and(|client| client.is_exited() && client.try_wait().is_some())
        {
            assert!(Instant::now() < deadline, "the run never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
        engine.take_conversation_reports_of(tab);
        engine.providers.remove(tab);
    }

    #[test]
    fn a_switch_reported_just_before_the_cli_exits_is_kept() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = TabId::new("s1-slot");
        ready_launch(&mut engine, tab.as_str(), ConversationStart::Resume);
        run_to_the_end_and_take_reports(
            &mut engine,
            &tab,
            &reporting_script("lastswitch", "exit 0"),
        );
        assert_eq!(
            row(&engine, tab.as_str()).and_then(|row| row.conversation_id),
            Some("lastswitch".to_string()),
            "judged by the process as it was when the report arrived"
        );
    }

    #[test]
    fn a_signed_line_printed_just_before_the_cli_exits_is_kept() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = TabId::new("s1-slot");
        ready_launch(&mut engine, tab.as_str(), ConversationStart::Resume);
        let script = "body=\"DUX1 copilot $$ 100 lastline 1\"; \
             mac=$(printf '%s:%s' \"$body\" \"$OSC7577_TOKEN\" | sha256sum | cut -c1-32); \
             printf '\\033]1;%s %s\\007' \"$body\" \"$mac\"; exit 0";
        run_to_the_end_and_take_reports(&mut engine, &tab, script);
        assert_eq!(
            row(&engine, tab.as_str()).and_then(|row| row.conversation_id),
            Some("lastline".to_string()),
            "judged by the process as it was when the line arrived"
        );
    }

    #[test]
    fn a_report_from_another_session_is_rejected_even_once_it_has_exited() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = TabId::new("s1-slot");
        ready_launch(&mut engine, tab.as_str(), ConversationStart::Resume);
        let before = row(&engine, tab.as_str());
        // The report's maker outlives its arrival in another session, and both
        // are gone by the time the reports are judged. macOS has no `setsid`
        // program, so there perl makes the new session.
        let script = format!(
            "maker='{}'; \
             if command -v setsid >/dev/null 2>&1; then setsid sh -c \"$maker\"; \
             else perl -MPOSIX -e 'POSIX::setsid() or die \"setsid: $!\"; exec @ARGV' \
             sh -c \"$maker\"; fi; exit 0",
            reporting_script("foreign", "sleep 1").replace('\'', "'\\''")
        );
        let ((), lines) = crate::logger::capture_for_test(|| {
            run_to_the_end_and_take_reports(&mut engine, &tab, &script);
        });
        assert_eq!(row(&engine, tab.as_str()), before);
        let rejections: Vec<&String> = lines
            .iter()
            .filter(|line| line.contains("changed nothing"))
            .collect();
        assert!(
            rejections.len() == 1
                && rejections[0].ends_with(&ReportRejection::ForeignProcess.to_string()),
            "rejected for the session its process ran in when the report arrived, not \
             because the process is gone: {lines:?}"
        );
    }

    #[test]
    fn a_reopen_that_exits_one_keeps_the_record_and_starts_nothing() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = TabId::new("s1-slot");
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: tab.as_str().into(),
                provider: "copilot".into(),
                cli: "copilot".into(),
                conversation_id: Some("gone".into()),
                used: true,
                continue_once: false,
            })
            .expect("seed");
        let plan = ready_launch(&mut engine, tab.as_str(), ConversationStart::Resume);
        assert!(matches!(plan.start, TabStart::Reopen(_)));
        let before = row(&engine, tab.as_str());
        engine.providers.insert(
            tab.clone(),
            spawn_script(
                folder.path(),
                "echo \"Error: No session, task, or name matched 'gone'.\"; exit 1",
                &[],
            ),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while !engine
            .providers
            .get_mut(&tab)
            .is_some_and(|client| client.is_exited() && client.try_wait().is_some())
        {
            assert!(Instant::now() < deadline, "the run never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = engine.prune_exited_ptys();
        assert_eq!(
            engine
                .tab_run_verdict(tab.as_str())
                .map(|verdict| verdict.ending.clone()),
            Some(crate::tab_verdict::TabRunEnding::ConversationMissing {
                wording: crate::conversation::MissingWording::Gone
            })
        );
        assert_eq!(row(&engine, tab.as_str()), before, "the record stays");
        assert!(!engine.tab_is_live(&tab), "nothing started by itself");
        assert!(engine.resume_fallback_candidates.is_empty());

        // "Start a new conversation" replaces it.
        engine
            .start_new_conversation("s1", tab.as_str(), (24, 80))
            .expect("starts");
        let replaced = row(&engine, tab.as_str()).expect("a new record");
        assert_ne!(replaced.conversation_id.as_deref(), Some("gone"));
        assert!(!replaced.used);
        engine.clear_tab_runtime(&tab);
    }

    /// The one-time messages still to be said once dux restarts on the same
    /// database.
    fn unsaid_after_restart(engine: &mut Engine) -> Vec<super::super::StatusUpdate> {
        engine.conversations = ConversationRuntime::restored(&engine.session_store);
        engine.unsaid_notices()
    }

    /// Adopt a finished look that recognised the `copilot` provider as Copilot,
    /// as the drain does, and answer the statuses it raised about it.
    fn adopt_copilot_look(engine: &mut Engine) -> Vec<String> {
        while engine.worker_rx.try_recv().is_ok() {}
        let config = engine.config.providers.commands["copilot"].clone();
        let mut recognised = HashMap::new();
        if let Some(key) = super::super::provider_commands::provider_cli_key(&config) {
            recognised.insert(
                key,
                Recognition::Known(CliIdentity {
                    cli: crate::known_cli::copilot::CLI,
                    version: Version::parse("1.0.127").expect("version"),
                }),
            );
        }
        let generation = engine.provider_commands.generation();
        let _ = engine.process_provider_commands_checked(generation, HashMap::new(), recognised);
        engine
            .worker_rx
            .try_iter()
            .filter_map(|event| match event {
                crate::worker::WorkerEvent::PollerStatus(status) => Some(status.message),
                _ => None,
            })
            // Every stock provider runs the same stand-in here, so each is
            // recognised as Copilot; only the one under test counts.
            .filter(|message| message.starts_with("Tabs of copilot "))
            .collect()
    }

    /// An argument of the person's that turns tracking off is named with what
    /// it does, and `config.toml` is a name; once shown it is not said again.
    #[test]
    fn an_untracking_argument_is_said_with_what_it_does_until_it_is_shown() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let said_for = |engine: &mut Engine, args: &[&str]| {
            engine
                .config
                .providers
                .commands
                .get_mut("copilot")
                .expect("copilot")
                .args = args.iter().map(|arg| (*arg).to_string()).collect();
            let _ = adopt_copilot_look(engine);
            engine.unsaid_notices().into_iter().find(|status| {
                status.message.starts_with("Tabs of copilot ") && status.message.contains(args[0])
            })
        };

        let no_screen = said_for(&mut engine, &["-p", "hello"]).expect("said");
        assert!(
            no_screen
                .message
                .contains("its argument -p runs it without a screen."),
            "{}",
            no_screen.message
        );
        let names: Vec<String> = no_screen
            .segments
            .unwrap_or_default()
            .into_iter()
            .filter_map(|segment| match segment {
                crate::prose::ProseSegment::Name { name, .. } => Some(name),
                crate::prose::ProseSegment::Text(_) => None,
            })
            .collect();
        assert!(names.contains(&"config.toml".to_string()), "{names:?}");

        let chooses = said_for(&mut engine, &["--resume=abc"]).expect("said");
        assert!(
            chooses
                .message
                .contains("its argument --resume=abc chooses the conversation."),
            "{}",
            chooses.message
        );
        let key = chooses.key.expect("keyed");
        engine.notice_shown(&key);
        assert!(
            said_for(&mut engine, &["--resume=abc"]).is_none(),
            "said once it was shown"
        );
    }

    #[test]
    fn resume_args_of_the_persons_own_turn_tracking_off_once_and_say_how_to_turn_it_on() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        engine
            .config
            .providers
            .commands
            .get_mut("copilot")
            .expect("copilot")
            .resume_args = Some(vec!["--continue".into(), "--banner".into()]);
        let said = adopt_copilot_look(&mut engine);
        assert_eq!(
            engine.config.providers.commands["copilot"].track_conversations,
            Some(false),
            "written to its block"
        );
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].contains("track_conversations = true"),
            "says how to turn it on: {}",
            said[0]
        );
        // No surface showed it before dux restarted: it is still to be said.
        let after_restart = unsaid_after_restart(&mut engine);
        let key = after_restart
            .iter()
            .find(|status| status.message.contains("track_conversations = true"))
            .and_then(|status| status.key.clone())
            .expect("still to be said after a restart");
        engine.notice_shown(&key);
        assert!(
            !unsaid_after_restart(&mut engine)
                .iter()
                .any(|status| status.key.as_deref() == Some(key.as_str())),
            "once shown, a restart does not raise it again"
        );

        // The person turns it back on; dux does not turn it off again.
        engine
            .config
            .providers
            .commands
            .get_mut("copilot")
            .expect("copilot")
            .track_conversations = Some(true);
        assert_eq!(adopt_copilot_look(&mut engine), Vec::<String>::new());
        assert_eq!(
            engine.config.providers.commands["copilot"].track_conversations,
            Some(true)
        );
    }

    #[test]
    fn an_argument_that_turns_tracking_off_is_said_in_a_status_once() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        engine
            .config
            .providers
            .commands
            .get_mut("copilot")
            .expect("copilot")
            .args = vec!["--resume=abc".into()];
        let said = adopt_copilot_look(&mut engine);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("--resume=abc"), "{}", said[0]);
        assert_eq!(adopt_copilot_look(&mut engine), Vec::<String>::new());
    }

    #[test]
    fn emptied_resume_args_are_the_persons_own_only_where_the_shipped_ones_are_not_empty() {
        let config = |resume_args: Option<Vec<String>>| ProviderCommandConfig {
            resume_args,
            ..ProviderCommandConfig::default()
        };
        assert!(!resume_args_are_plain(
            &config(Some(Vec::new())),
            crate::known_cli::claude::CLI
        ));
        assert!(resume_args_are_plain(
            &config(None),
            crate::known_cli::claude::CLI
        ));
        assert!(resume_args_are_plain(
            &config(Some(vec!["--continue".into()])),
            crate::known_cli::claude::CLI
        ));
        assert!(resume_args_are_plain(
            &config(Some(Vec::new())),
            crate::known_cli::copilot::CLI
        ));
        assert!(!resume_args_are_plain(
            &config(Some(vec!["--resume".into()])),
            crate::known_cli::copilot::CLI
        ));
    }

    /// `sessions.sqlite3` in `root` as dux 0.6.0 left it: agents with the
    /// providers they started, and no tabs. Its schema is that release's
    /// `migrate()`, transcribed; `agents` is (id, provider, started providers).
    fn v0_6_0_database(root: &Path, agents: &[(&str, &str, &str)]) {
        let conn = rusqlite::Connection::open(root.join("sessions.sqlite3")).expect("open");
        conn.execute_batch(
            "create table agent_sessions (
                id text primary key, project_id text not null, provider text not null,
                source_branch text not null, branch_name text not null,
                worktree_path text not null, title text, project_path text,
                status text not null, created_at text not null, updated_at text not null,
                started_providers text not null default '[]',
                desired_running integer not null default 0,
                auto_reopen_enabled integer not null default 1);
             create table projects (
                id text primary key, path text not null unique, name text,
                default_provider text, leading_branch text, auto_reopen_agents integer,
                startup_command text, env text not null default '{}',
                sort_order integer not null default 0,
                created_at text not null, updated_at text not null);
             create table session_prs (
                session_id text not null, pr_number integer not null,
                host text not null default 'github.com', owner_repo text not null,
                state text not null default 'OPEN', title text not null default '',
                url text not null default '', primary key (session_id, pr_number));",
        )
        .expect("the 0.6.0 schema");
        for (id, provider, started) in agents {
            conn.execute(
                "insert into agent_sessions (id, project_id, provider, source_branch, \
                 branch_name, worktree_path, status, created_at, updated_at, started_providers) \
                 values (?1, 'p1', ?2, 'main', ?1, ?3, 'detached', '2026-01-01T00:00:00Z', \
                 '2026-01-01T00:00:00Z', ?4)",
                rusqlite::params![id, provider, root.join(id).to_string_lossy(), started],
            )
            .expect("an agent from 0.6.0");
        }
    }

    /// An engine over `root`, its agents loaded, with `copilot` and
    /// `copilot-work` known as Copilot 1.0.127, `copilot-old` as 1.0.100, and
    /// `gemini` a command dux does not know, as a finished look leaves it.
    fn engine_after_upgrade(root: &Path) -> Engine {
        engine_after_upgrade_as(root, crate::known_cli::copilot::CLI)
    }

    /// [`engine_after_upgrade`] with its Copilot providers known as `copilot_cli`.
    fn engine_after_upgrade_as(root: &Path, copilot_cli: KnownCli) -> Engine {
        let mut engine = crate::engine::test_support::test_engine_at(root);
        let copilot = engine.config.providers.commands["copilot"].clone();
        let old = ProviderCommandConfig {
            command: format!("{}-old", copilot.command),
            resume_args: Some(vec!["--continue".into()]),
            ..copilot.clone()
        };
        let gemini = ProviderCommandConfig {
            command: "gemini".into(),
            resume_args: Some(vec!["--resume".into()]),
            ..copilot.clone()
        };
        let commands = &mut engine.config.providers.commands;
        commands.insert("copilot-work".into(), copilot.clone());
        commands.insert("copilot-old".into(), old.clone());
        commands.insert("gemini".into(), gemini);
        engine.sessions = engine.session_store.load_sessions().expect("agents");
        let mut found = HashMap::new();
        let mut recognised = HashMap::new();
        for (config, version) in [(&copilot, "1.0.127"), (&old, "1.0.100")] {
            found.insert(config.command.clone(), true);
            recognised.insert(
                super::super::provider_commands::provider_cli_key(config).expect("tracked"),
                Recognition::Known(CliIdentity {
                    cli: copilot_cli,
                    version: Version::parse(version).expect("version"),
                }),
            );
        }
        let generation = engine.provider_commands.generation();
        let _ = engine.process_provider_commands_checked(generation, found, recognised);
        engine
    }

    /// The decision for the first start of `agent`'s tab `tab`, its first tab
    /// when `None`.
    fn start_of(engine: &Engine, agent: &str, tab: Option<&str>, provider: &str) -> TabStart {
        let session = engine.session_by_id(agent).cloned().expect("agent");
        let tab = tab.map_or_else(|| session.slot_tab_id().to_owned(), TabId::new);
        engine.tab_resume_decision(
            &session,
            &tab,
            &ProviderKind::new(provider),
            ConversationStart::Resume,
            ResumeStart::Eligible,
        )
    }

    fn first_start(engine: &Engine, agent: &str, provider: &str) -> TabStart {
        start_of(engine, agent, None, provider)
    }

    const UPGRADED_AGENTS: &[(&str, &str, &str)] = &[
        ("ran-copilot", "copilot", r#"["copilot"]"#),
        ("ran-two", "copilot", r#"["copilot","copilot-work"]"#),
        ("never-started", "copilot", "[]"),
        ("ran-old", "copilot-old", r#"["copilot-old"]"#),
        ("ran-gemini", "gemini", r#"["gemini"]"#),
    ];

    #[test]
    fn an_upgraded_database_decides_each_first_start_as_the_table_says() {
        let root = crate::test_scratch::ScratchDir::new();
        v0_6_0_database(root.path(), UPGRADED_AGENTS);
        let mut engine = engine_after_upgrade(root.path());
        engine.seed_earlier_conversations();
        assert_eq!(
            engine.session_store.tab_conversations().expect("rows"),
            Vec::new(),
            "Copilot gets no continue records: dux never resumed it"
        );
        // A Copilot agent from before starts new, and is told where its
        // earlier conversations are.
        assert!(matches!(
            first_start(&engine, "ran-copilot", "copilot"),
            TabStart::New(Some(_))
        ));
        let session = engine.session_by_id("ran-copilot").cloned().expect("agent");
        while engine.worker_rx.try_recv().is_ok() {}
        let request = engine.build_tab_launch_request(
            session.slot_tab_id().to_owned(),
            Some(ProviderKind::new("copilot")),
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        assert!(engine.begin_tracked_launch(&request).is_none());
        let told: Vec<String> = engine
            .worker_rx
            .try_iter()
            .filter_map(|event| match event {
                crate::worker::WorkerEvent::PollerStatus(status) => Some(status.message),
                _ => None,
            })
            .collect();
        assert!(
            told.iter()
                .any(|message| message.contains("Copilot's own list")),
            "{told:?}"
        );
        assert!(
            unsaid_after_restart(&mut engine)
                .iter()
                .any(|status| status.message.contains("Copilot's own list")),
            "no surface showed it before the restart, so it is still to be said"
        );
        // An agent whose provider never started starts new and is told nothing.
        assert!(matches!(
            first_start(&engine, "never-started", "copilot"),
            TabStart::New(Some(_))
        ));
        // An extra tab of an agent that ran Copilot starts new.
        assert!(matches!(
            start_of(&engine, "ran-copilot", Some("extra-tab"), "copilot"),
            TabStart::New(Some(_))
        ));
        // A CLI too old to track continues as today, every time, and its
        // provider carries a note naming the version it needs.
        for _ in 0..2 {
            assert_eq!(
                first_start(&engine, "ran-old", "copilot-old"),
                TabStart::AsToday(ConversationStart::Resume)
            );
        }
        let note = engine
            .provider_tracking_note("copilot-old")
            .expect("a note")
            .plain();
        assert!(
            note.contains("Copilot 1.0.100, older than 1.0.127"),
            "{note}"
        );
        // Any other command runs as today.
        assert_eq!(
            first_start(&engine, "ran-gemini", "gemini"),
            TabStart::AsToday(ConversationStart::Resume)
        );
        assert_eq!(engine.provider_tracking_note("gemini"), None);
    }

    #[test]
    fn an_upgraded_database_continues_each_providers_earlier_conversation_once_and_only_once() {
        let root = crate::test_scratch::ScratchDir::new();
        v0_6_0_database(root.path(), UPGRADED_AGENTS);
        let mut engine =
            engine_after_upgrade_as(root.path(), crate::known_cli::copilot::continuing::CLI);
        engine.seed_earlier_conversations();
        let rows = engine.session_store.tab_conversations().expect("rows");
        let seeded: Vec<(String, String)> = rows
            .iter()
            .map(|row| (row.tab_id.clone(), row.provider.clone()))
            .collect();
        let slot = |agent: &str| {
            engine
                .session_by_id(agent)
                .expect("agent")
                .slot_tab_id()
                .as_str()
                .to_string()
        };
        let mut expected = vec![
            (slot("ran-copilot"), "copilot".to_string()),
            (slot("ran-two"), "copilot".to_string()),
            (slot("ran-two"), "copilot-work".to_string()),
        ];
        expected.sort();
        assert_eq!(seeded, expected, "one record per provider an agent ran");
        // An extra tab gets no record, and starts new.
        assert!(matches!(
            start_of(&engine, "ran-copilot", Some("extra-tab"), "copilot"),
            TabStart::New(_)
        ));
        assert_eq!(
            first_start(&engine, "ran-copilot", "copilot"),
            TabStart::ContinueOnce
        );
        assert!(matches!(
            first_start(&engine, "never-started", "copilot"),
            TabStart::New(_)
        ));

        // The first report after "continue" sets the id and clears the flag.
        let session = engine.session_by_id("ran-copilot").cloned().expect("agent");
        let tab = session.slot_tab_id().to_owned();
        let request = engine.build_tab_launch_request(
            tab.clone(),
            Some(ProviderKind::new("copilot")),
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        assert!(engine.begin_tracked_launch(&request).is_none());
        engine
            .conversations
            .launches
            .get_mut(&tab)
            .expect("launch")
            .secret = SECRET.to_string();
        engine
            .accept_terminal_report(
                &tab,
                &argv_report(10, 100, "continued"),
                Some(7),
                &session_seven,
            )
            .expect("accepted");
        engine.forget_tracked_launch(&tab);
        assert_eq!(
            first_start(&engine, "ran-copilot", "copilot"),
            TabStart::Reopen(ConversationId::parse("continued").expect("id"))
        );
        drop(engine);

        // A second open adds nothing.
        let mut engine =
            engine_after_upgrade_as(root.path(), crate::known_cli::copilot::continuing::CLI);
        engine.seed_earlier_conversations();
        assert_eq!(
            engine
                .session_store
                .tab_conversations()
                .expect("rows")
                .len(),
            3
        );
    }

    #[test]
    fn start_a_new_conversation_keeps_the_record_when_its_launch_is_refused() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: "s1-slot".into(),
                provider: "copilot".into(),
                cli: "copilot".into(),
                conversation_id: Some("kept".into()),
                used: true,
                continue_once: false,
            })
            .expect("seed");
        let before = row(&engine, "s1-slot");
        // The agent is being deleted, so its launch is refused.
        engine.closing_sessions.insert("s1".to_string());
        let reaction = engine
            .start_new_conversation("s1", "s1-slot", (24, 80))
            .expect("answered");
        assert!(matches!(
            reaction,
            super::super::EventReaction::DispatchAgentLaunchView(ref view) if !view.launched
        ));
        assert_eq!(row(&engine, "s1-slot"), before, "nothing replaced it");
    }

    #[test]
    fn a_copilot_agent_from_before_starts_new_and_gets_no_continue_record() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        engine.mark_session_provider_started("s1", &ProviderKind::new("copilot"));
        engine.seed_earlier_conversations();
        assert_eq!(
            engine.session_store.tab_conversations().expect("rows"),
            Vec::new()
        );
        let session = engine.session_by_id("s1").cloned().expect("agent");
        for resume_start in [ResumeStart::Eligible, ResumeStart::Required] {
            let start = engine.tab_resume_decision(
                &session,
                session.slot_tab_id(),
                &ProviderKind::new("copilot"),
                ConversationStart::Resume,
                resume_start,
            );
            assert!(matches!(start, TabStart::New(Some(_))), "{start:?}");
        }
    }

    #[test]
    fn a_launch_dispatched_before_dux_knows_the_cli_waits_and_then_starts_tracked() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        // A provider named like Copilot that no look has asked about yet.
        let mut config = engine.config.providers.commands["copilot"].clone();
        config.command = "copilot".to_string();
        engine
            .config
            .providers
            .commands
            .insert("copilot".to_string(), config.clone());
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let request = engine.build_agent_launch_request(
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        assert!(request.plan.awaiting.is_some(), "the decision waits");
        let reaction = engine
            .apply(super::super::Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("apply");
        assert!(matches!(
            reaction,
            super::super::EventReaction::DispatchAgentLaunchView(ref view) if view.launched
        ));
        assert!(
            engine.tab_is_live(TabIdRef::new("s1-slot")),
            "it counts as launching"
        );
        assert_eq!(row(&engine, "s1-slot"), None, "nothing decided yet");

        let key = super::super::provider_commands::provider_cli_key(&config).expect("key");
        let generation = engine.provider_commands.generation();
        let answer = HashMap::from([(
            key,
            Recognition::Known(CliIdentity {
                cli: crate::known_cli::copilot::CLI,
                version: Version::parse("1.0.127").expect("version"),
            }),
        )]);
        let _ = engine.process_provider_commands_checked(generation, HashMap::new(), answer);
        let saved = row(&engine, "s1-slot").expect("decided once the answer arrived");
        assert!(saved.conversation_id.is_some() && !saved.used);
        engine.clear_tab_runtime(TabIdRef::new("s1-slot"));
    }

    /// Agent `s1`'s startup reopen on a `copilot` no look has asked about yet,
    /// dispatched with looks every `interval` seconds, so it waits for its CLI.
    fn park_until_the_cli_is_known(engine: &mut Engine, interval: u16) {
        engine.config.ui.provider_probe_interval_secs = interval;
        let mut config = engine.config.providers.commands["copilot"].clone();
        config.command = "copilot".to_string();
        engine
            .config
            .providers
            .commands
            .insert("copilot".to_string(), config);
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let request = engine.build_agent_launch_request(
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        engine
            .apply(super::super::Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("apply");
    }

    #[test]
    fn a_start_waiting_for_a_look_that_panics_goes_ahead_as_configured() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        park_until_the_cli_is_known(&mut engine, 0);
        assert_eq!(engine.parked_launches().len(), 1, "it waits");
        // What the look's panic sends: no answer for any command.
        let generation = engine.provider_commands.generation();
        let _ =
            engine.process_provider_commands_checked(generation, HashMap::new(), HashMap::new());
        assert!(engine.parked_launches().is_empty(), "the start went ahead");
        assert_eq!(row(&engine, "s1-slot"), None, "as an untracked provider");
        engine.clear_tab_runtime(TabIdRef::new("s1-slot"));

        // With no looks on a timer, the next start is what asks again.
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let request = engine.build_agent_launch_request(
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        engine
            .apply(super::super::Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("apply");
        assert_eq!(
            engine.provider_commands.generation(),
            generation + 1,
            "the CLI stays untracked until dux restarts"
        );
        engine.clear_tab_runtime(TabIdRef::new("s1-slot"));
    }

    #[test]
    fn a_start_waiting_for_a_look_that_cannot_start_goes_ahead_as_configured() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        engine.force_worker_spawn_failure = true;
        park_until_the_cli_is_known(&mut engine, 0);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !engine.parked_launches().is_empty() {
            assert!(Instant::now() < deadline, "the start waits for good");
            if let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) {
                let _ = engine.process_worker_event(event);
            }
        }
        engine.clear_tab_runtime(TabIdRef::new("s1-slot"));
    }

    #[test]
    fn a_used_tab_whose_cli_exits_cleanly_says_how_to_reopen_its_conversation() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = TabId::new("t2");
        engine
            .agent_tabs
            .insert(tab.clone(), sample_tab("t2", "s1", "copilot", 1));
        engine
            .session_store
            .insert_agent_tab(&sample_tab("t2", "s1", "copilot", 1))
            .expect("persist the tab");
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: "t2".into(),
                provider: "copilot".into(),
                cli: "copilot".into(),
                conversation_id: Some("7890abcd".into()),
                used: true,
                continue_once: false,
            })
            .expect("seed");
        engine.providers.insert(
            tab.clone(),
            spawn_script(folder.path(), "sleep 0.2; exit 0", &[]),
        );
        // Somebody typed, so the quick exit is the person quitting.
        engine.note_pty_input("t2");
        let deadline = Instant::now() + Duration::from_secs(10);
        let pruned = loop {
            let pruned = engine.prune_exited_ptys();
            if let Some(found) = pruned.into_iter().find(|p| p.id == "t2") {
                break found;
            }
            assert!(Instant::now() < deadline, "the run never ended");
            std::thread::sleep(Duration::from_millis(20));
        };
        let closed = pruned.closed_tab.expect("a clean exit closes an extra tab");
        let notice = super::super::closed_tab_exit_notice(&closed);
        assert!(
            notice
                .to_string()
                .contains("Its conversation is still in Copilot; run "),
            "{notice}"
        );
        assert!(
            notice.to_string().contains(" --resume=7890abcd in "),
            "{notice}"
        );
        assert!(matches!(
            notice.ask(),
            Some(crate::status_text::StatusAsk::CopyCommand { command })
                if command.ends_with(" --resume=7890abcd")
        ));
        assert_eq!(row(&engine, "t2"), None, "its rows went with it");
    }

    #[test]
    fn closing_a_used_tab_names_the_command_that_reopens_it() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        engine
            .agent_tabs
            .insert(TabId::new("t2"), sample_tab("t2", "s1", "copilot", 1));
        engine
            .session_store
            .insert_agent_tab(&sample_tab("t2", "s1", "copilot", 1))
            .expect("persist the tab");
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: "t2".into(),
                provider: "copilot".into(),
                cli: "copilot".into(),
                conversation_id: Some("7890abcd".into()),
                used: true,
                continue_once: false,
            })
            .expect("seed");
        let outcome = engine.close_tab("s1", "t2").expect("closed");
        let left = outcome
            .conversation_left
            .expect("a used conversation is named");
        assert!(
            left.command.ends_with(" --resume=7890abcd"),
            "{}",
            left.command
        );
        assert_eq!(row(&engine, "t2"), None, "its rows go with the tab");
    }

    /// Building the agents list asks every tab of a tracked CLI about its
    /// conversation; dux answers from the rows it read last until a row
    /// changes, whichever connection to the database changes it.
    #[test]
    fn the_close_answer_follows_a_conversation_row_whichever_connection_writes_it() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = sample_tab("t2", "s1", "copilot", 1);
        engine.agent_tabs.insert(TabId::new("t2"), tab.clone());
        engine
            .session_store
            .insert_agent_tab(&tab)
            .expect("persist the tab");
        let provider = ProviderKind::new("copilot");
        let shown = |engine: &Engine| {
            engine.closing_shows_conversation_command(TabIdRef::new("t2"), &provider)
        };
        let used = TabConversation {
            tab_id: "t2".into(),
            provider: "copilot".into(),
            cli: "copilot".into(),
            conversation_id: Some("7890abcd".into()),
            used: true,
            continue_once: false,
        };
        assert!(!shown(&engine), "no row yet");

        let elsewhere =
            crate::storage::SessionStore::open_live(&engine.paths.sessions_db_path).expect("open");
        elsewhere
            .put_tab_conversation(&used)
            .expect("a row another connection writes");
        assert!(shown(&engine), "a row written past dux's connection shows");

        engine
            .session_store
            .remove_tab_conversation("t2", "copilot")
            .expect("a row dux removes");
        assert!(!shown(&engine), "a change dux made reads the rows again");
    }

    /// A measurement, not a check: what building the agents list costs with 30
    /// agents of 3 Copilot tabs each, every tab with a used conversation row, as
    /// the median of seven timed runs. Run it by hand, in a debug or a release
    /// build: `cargo test -p dux-core --lib bench_agents_list_with_tracked_tabs
    /// -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, run by hand"]
    fn bench_agents_list_with_tracked_tabs() {
        const BUILDS: u32 = 50;
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        for n in 2..=30 {
            let mut session = sample_session(&format!("s{n}"), "p1", &format!("feat{n}"));
            session.provider = ProviderKind::new("copilot");
            engine
                .session_store
                .create_session(&session)
                .expect("persist");
            engine.sessions.push(session);
        }
        let mut tabs = Vec::new();
        for n in 1..=30 {
            let session = format!("s{n}");
            let slot = engine
                .session_by_id(&session)
                .expect("agent")
                .slot_tab_id()
                .to_string();
            tabs.push(slot);
            for k in 1..=2 {
                let tab = sample_tab(&format!("{session}-t{k}"), &session, "copilot", k);
                engine
                    .session_store
                    .insert_agent_tab(&tab)
                    .expect("persist");
                engine
                    .agent_tabs
                    .insert(TabId::new(tab.id.clone()), tab.clone());
                tabs.push(tab.id);
            }
        }
        for tab in &tabs {
            engine
                .session_store
                .put_tab_conversation(&TabConversation {
                    tab_id: tab.clone(),
                    provider: "copilot".into(),
                    cli: "copilot".into(),
                    conversation_id: Some("7890abcd".into()),
                    used: true,
                    continue_once: false,
                })
                .expect("seed");
        }
        let shown = engine
            .spine()
            .sessions
            .iter()
            .flat_map(|session| session.tabs.iter())
            .filter(|tab| tab.close_shows_command)
            .count();
        assert_eq!(shown, tabs.len(), "every tab answers from its row");

        let mut runs: Vec<f64> = (0..7)
            .map(|_| {
                let start = Instant::now();
                for _ in 0..BUILDS {
                    std::hint::black_box(engine.spine());
                }
                start.elapsed().as_secs_f64() * 1e3 / f64::from(BUILDS)
            })
            .collect();
        runs.sort_by(f64::total_cmp);
        println!(
            "BENCH building the agents list, 30 agents with 3 tabs each: median {:.2} ms, best {:.2} ms, worst {:.2} ms",
            runs[3], runs[0], runs[6]
        );
    }

    #[test]
    fn closing_shows_a_command_only_for_a_used_conversation() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        let tab = sample_tab("t2", "s1", "copilot", 1);
        engine.agent_tabs.insert(TabId::new("t2"), tab.clone());
        engine
            .session_store
            .insert_agent_tab(&tab)
            .expect("persist the tab");
        let provider = ProviderKind::new("copilot");
        let shown = |engine: &Engine| {
            engine.closing_shows_conversation_command(TabIdRef::new("t2"), &provider)
        };
        assert!(!shown(&engine), "a tab with no conversation row");
        let mut record = TabConversation {
            tab_id: "t2".into(),
            provider: "copilot".into(),
            cli: "copilot".into(),
            conversation_id: Some("7890abcd".into()),
            used: false,
            continue_once: false,
        };
        engine
            .session_store
            .put_tab_conversation(&record)
            .expect("seed");
        assert!(!shown(&engine), "a conversation never used");
        record.used = true;
        engine
            .session_store
            .put_tab_conversation(&record)
            .expect("seed");
        assert!(shown(&engine), "a used conversation");
        let spine = engine.spine();
        let on_spine = spine
            .sessions
            .iter()
            .flat_map(|s| &s.tabs)
            .find(|t| t.id == "t2")
            .expect("the tab is on the spine");
        assert!(on_spine.close_shows_command, "the browser is told the same");
        record.cli = "claude".into();
        engine
            .session_store
            .put_tab_conversation(&record)
            .expect("seed");
        assert!(
            !shown(&engine),
            "a conversation of another CLI than the tab's"
        );
    }

    /// An engine whose `claude` provider dux knows as Claude, with agent `s1` in
    /// `folder` on it.
    fn claude_engine(folder: &Path) -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = copilot_engine(folder);
        as_claude(&mut engine);
        engine.sessions[0].provider = ProviderKind::new("claude");
        (engine, tmp)
    }

    /// Make the `claude` provider a stand-in dux knows as Claude: the shared
    /// stand-in's `-c` would be Claude's "continue", which turns tracking off,
    /// and its own `cli` keeps it apart from the stand-in the other providers run.
    fn as_claude(engine: &mut Engine) {
        let claude = engine
            .config
            .providers
            .commands
            .get_mut("claude")
            .expect("a claude provider");
        claude.args = Vec::new();
        claude.cli = Some("claude".to_string());
        engine.know_provider_cli_for_tests("claude", crate::known_cli::claude::CLI, "2.1.348");
    }

    #[test]
    fn a_reopen_that_runs_untracked_after_all_continues_only_without_another_tab_of_it() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = claude_engine(folder.path());
        engine.sessions[0]
            .started_providers
            .push("claude".to_string());
        engine.record_tab_conversation_for_tests(
            "s1-slot",
            "claude",
            "bb9c6591-ae2f-450d-9004-873c512a900a",
        );
        let plan = |engine: &Engine| {
            let session = engine.session_by_id("s1").cloned().expect("agent");
            engine.launch_plan(
                &session,
                TabIdRef::new("s1-slot"),
                &ProviderKind::new("claude"),
                ConversationStart::Resume,
                ResumeStart::Eligible,
            )
        };
        let alone = plan(&engine);
        assert!(
            matches!(alone.start, TabStart::Reopen(_)),
            "{:?}",
            alone.start
        );
        assert_eq!(alone.untracked, ConversationStart::Resume);
        engine
            .agent_tabs
            .insert(TabId::new("t2"), sample_tab("t2", "s1", "claude", 1));
        engine.mark_in_flight(super::super::InFlightKey::AgentLaunch(TabId::new("t2")));
        let beside = plan(&engine);
        assert!(
            matches!(beside.start, TabStart::Reopen(_)),
            "{:?}",
            beside.start
        );
        assert_eq!(
            beside.untracked,
            ConversationStart::Fresh,
            "another tab of the agent runs Claude"
        );
        engine.clear_in_flight(&super::super::InFlightKey::AgentLaunch(TabId::new("t2")));
    }

    #[test]
    fn a_reopen_that_runs_untracked_after_all_beside_another_tab_of_it_says_it_started_fresh() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = claude_engine(folder.path());
        engine.sessions[0]
            .started_providers
            .push("claude".to_string());
        engine.record_tab_conversation_for_tests(
            "s1-slot",
            "claude",
            "bb9c6591-ae2f-450d-9004-873c512a900a",
        );
        engine
            .agent_tabs
            .insert(TabId::new("t2"), sample_tab("t2", "s1", "claude", 1));
        engine.mark_in_flight(super::super::InFlightKey::AgentLaunch(TabId::new("t2")));
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let mut request = engine.agent_start_launch_request(session.clone(), (24, 80));
        assert!(
            matches!(request.plan.start, TabStart::Reopen(_)),
            "{:?}",
            request.plan.start
        );
        assert!(engine.begin_tracked_launch(&request).is_none());

        request.run_untracked();
        engine.tracked_launch_ready(&mut request);
        let crate::worker::AgentLaunchKind::Reconnect { status_message } = &request.kind else {
            panic!("{:?}", request.kind);
        };
        assert_eq!(
            status_message.message(),
            engine
                .agent_reconnect_status_message_for(
                    &session,
                    &ProviderKind::new("claude"),
                    ConversationStart::Fresh,
                )
                .message()
        );
        assert_eq!(
            request.status_quiet,
            crate::statusline::QuietSurfaces::LOUD,
            "as loudly as an untracked provider's fresh start"
        );
        engine.clear_in_flight(&super::super::InFlightKey::AgentLaunch(TabId::new("t2")));
    }

    /// A launch of agent `s1`'s first tab that starts a new conversation over a
    /// record holding no id, begun and then found to run untracked after all.
    fn new_conversation_over_an_idless_record(
        engine: &mut Engine,
    ) -> (TabConversation, TabConversation) {
        engine.sessions[0]
            .started_providers
            .push("claude".to_string());
        let before = TabConversation {
            tab_id: "s1-slot".to_string(),
            provider: "claude".to_string(),
            cli: "claude".to_string(),
            conversation_id: None,
            used: true,
            continue_once: false,
        };
        engine
            .session_store
            .put_tab_conversation(&before)
            .expect("record the conversation");
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let mut request = engine.agent_start_launch_request(session, (24, 80));
        assert!(
            matches!(request.plan.start, TabStart::New(Some(_))),
            "{:?}",
            request.plan.start
        );
        assert!(engine.begin_tracked_launch(&request).is_none());
        let written = engine
            .session_store
            .tab_conversation("s1-slot", "claude")
            .expect("read the record")
            .expect("the dispatch wrote a record");
        assert_ne!(written, before);
        request.run_untracked();
        engine.tracked_launch_ready(&mut request);
        (before, written)
    }

    #[test]
    fn a_new_conversation_that_runs_untracked_after_all_gives_the_tab_its_earlier_record_back() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = claude_engine(folder.path());
        let (before, _written) = new_conversation_over_an_idless_record(&mut engine);
        assert_eq!(
            engine
                .session_store
                .tab_conversation("s1-slot", "claude")
                .expect("read the record"),
            Some(before)
        );
    }

    #[test]
    fn a_new_conversation_that_runs_untracked_after_all_leaves_a_record_written_since() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = claude_engine(folder.path());
        engine.sessions[0]
            .started_providers
            .push("claude".to_string());
        engine.record_tab_conversation_for_tests(
            "s1-slot",
            "claude",
            "bb9c6591-ae2f-450d-9004-873c512a900a",
        );
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let mut request = engine.agent_start_launch_request(session, (24, 80));
        request.plan.start = TabStart::New(None);
        assert!(engine.begin_tracked_launch(&request).is_none());
        engine.record_tab_conversation_for_tests(
            "s1-slot",
            "claude",
            "0e1c7a3b-4f55-4d1a-9b0e-6a2f1c8d9e10",
        );
        let since = engine
            .session_store
            .tab_conversation("s1-slot", "claude")
            .expect("read the record");
        request.run_untracked();
        engine.tracked_launch_ready(&mut request);
        assert_eq!(
            engine
                .session_store
                .tab_conversation("s1-slot", "claude")
                .expect("read the record"),
            since
        );
    }

    /// The Claude launch of agent `s1`'s first tab, readied as the dispatch
    /// readies it, with the test secret.
    fn ready_claude_launch(engine: &mut Engine) -> LaunchPlan {
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let request = engine.build_tab_launch_request(
            TabId::new("s1-slot"),
            Some(ProviderKind::new("claude")),
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        assert!(
            engine.begin_tracked_launch(&request).is_none(),
            "not blocked"
        );
        engine
            .conversations
            .launches
            .get_mut(TabIdRef::new("s1-slot"))
            .expect("the launch is known")
            .secret = SECRET.to_string();
        request.plan
    }

    fn claude_row(engine: &Engine) -> Option<TabConversation> {
        engine
            .session_store
            .tab_conversation("s1-slot", "claude")
            .expect("read")
    }

    /// Run `script` as the tab's Claude until it has exited and been reaped,
    /// then prune it as the surfaces do.
    fn run_and_prune(engine: &mut Engine, folder: &Path, script: &str) {
        let tab = TabId::new("s1-slot");
        engine
            .providers
            .insert(tab.clone(), spawn_script(folder, script, &[]));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !engine
            .providers
            .get_mut(&tab)
            .is_some_and(|client| client.is_exited() && client.try_wait().is_some())
        {
            assert!(Instant::now() < deadline, "the run never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = engine.prune_exited_ptys();
    }

    #[test]
    fn a_line_claude_writes_from_its_hooks_answer_moves_the_record_past_its_own_title() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = claude_engine(folder.path());
        let plan = ready_claude_launch(&mut engine);
        assert!(
            matches!(plan.start, TabStart::New(Some(_))),
            "{:?}",
            plan.start
        );
        let tab = TabId::new("s1-slot");
        // The stand-in writes the hook's `terminalSequence` as Claude does, and
        // Claude's own title right after it in the same write.
        let script = r#"echo $$ > pid; while [ ! -s sequence ]; do sleep 0.02; done; printf '%s\033]0;\342\234\263 Claude Code\007' "$(cat sequence)"; sleep 5"#;
        engine
            .providers
            .insert(tab.clone(), spawn_script(folder.path(), script, &[]));
        let pid_file = folder.path().join("pid");
        let deadline = Instant::now() + Duration::from_secs(10);
        let pid = loop {
            if let Some(pid) = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
            {
                break pid;
            }
            assert!(Instant::now() < deadline, "the stand-in never started");
            std::thread::sleep(Duration::from_millis(20));
        };
        let input = serde_json::json!({
            "session_id": "64d20be3-f703-449c-81d6-6e2635ad2a42",
            "hook_event_name": "SessionStart",
            "source": "clear",
        });
        let answer = crate::known_cli::claude::terminal_answer_for_tests(&input, SECRET, pid)
            .expect("an answer");
        let answer: serde_json::Value = serde_json::from_str(&answer).expect("JSON");
        std::fs::write(
            folder.path().join("sequence"),
            answer["terminalSequence"].as_str().expect("a sequence"),
        )
        .expect("write the sequence");
        while claude_row(&engine)
            .and_then(|r| r.conversation_id)
            .as_deref()
            != Some("64d20be3-f703-449c-81d6-6e2635ad2a42")
        {
            engine.poll_conversation_reports();
            assert!(Instant::now() < deadline, "the line never moved the record");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !claude_row(&engine).expect("row").used,
            "a cleared conversation is empty"
        );
        if let Some(client) = engine.providers.remove(&tab) {
            client.terminate();
        }
    }

    #[test]
    fn a_line_from_a_background_copy_attached_in_the_tab_changes_nothing() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = claude_engine(folder.path());
        let plan = ready_claude_launch(&mut engine);
        let TabStart::New(Some(started)) = plan.start else {
            panic!("{:?}", plan.start);
        };
        // The copy runs under Claude's own background service, outside the
        // tab's session; `claude attach` in the tab shows the line its hook
        // writes, signed with the secret the copy inherited, naming the copy.
        let mut copy = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("the copy");
        let line = crate::conversation::report::signed_line(
            crate::known_cli::claude::CLI,
            copy.id(),
            100,
            &ReportEvent::Showing {
                id: ConversationId::parse("9b3500c4-copy").expect("id"),
                used: true,
            },
            SECRET,
        );
        std::fs::write(folder.path().join("line"), &line).expect("the line");
        let tab = TabId::new("s1-slot");
        engine.providers.insert(
            tab.clone(),
            spawn_script(
                folder.path(),
                r#"printf '\033]1;%s\007' "$(cat line)"; sleep 5"#,
                &[],
            ),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut logged = Vec::new();
        while !logged
            .iter()
            .any(|line: &String| line.contains("not in the tab's process session"))
        {
            assert!(
                Instant::now() < deadline,
                "the line was never refused: {logged:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
            let ((), lines) =
                crate::logger::capture_for_test(|| engine.poll_conversation_reports());
            logged.extend(lines);
        }
        let _ = copy.kill();
        let _ = copy.wait();
        let row = claude_row(&engine).expect("row");
        assert_eq!(row.conversation_id.as_deref(), Some(started.as_str()));
        assert!(!row.used);
        if let Some(client) = engine.providers.remove(&tab) {
            client.terminate();
        }
    }

    #[test]
    fn an_unused_id_claude_already_has_reopens_once_and_not_twice() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = claude_engine(folder.path());
        let id = "bb9c6591-ae2f-450d-9004-873c512a900a";
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: "s1-slot".into(),
                provider: "claude".into(),
                cli: "claude".into(),
                conversation_id: Some(id.into()),
                used: false,
                continue_once: false,
            })
            .expect("seed");
        let plan = ready_claude_launch(&mut engine);
        assert_eq!(
            plan.start,
            TabStart::New(Some(ConversationId::parse(id).expect("id")))
        );
        let in_use = format!("echo 'Error: Session ID {id} is already in use.'; exit 1");
        run_and_prune(&mut engine, folder.path(), &in_use);
        let row = claude_row(&engine).expect("the record stays");
        assert_eq!(row.conversation_id.as_deref(), Some(id));
        assert!(row.used, "the conversation exists");
        let tab = TabIdRef::new("s1-slot");
        assert!(
            engine.tab_run_verdict(tab.as_str()).is_none(),
            "no card: it reopens"
        );
        let relaunch = engine
            .conversations
            .launches
            .get(tab)
            .expect("the tab starts again at once")
            .copy_without_follower();
        assert!(relaunch.reopened());
        assert_eq!(
            relaunch.showing.as_ref().map(ConversationId::as_str),
            Some(id)
        );

        // The reopen saying the same once more does not start a third run.
        engine.clear_in_flight(&super::super::InFlightKey::AgentLaunch(tab.to_owned()));
        run_and_prune(&mut engine, folder.path(), &in_use);
        assert!(
            !engine.conversations.launches.contains_key(tab),
            "nothing started again"
        );
        assert!(matches!(
            engine.tab_run_verdict(tab.as_str()).map(|v| &v.ending),
            Some(crate::tab_verdict::TabRunEnding::ConversationMissing { .. })
        ));
    }

    /// Agent `s1`'s first tab on Claude with an unused id Claude already has,
    /// its run saying so at `rows` by `cols`, reaped; answers the id and what
    /// the prune told the surfaces about the tab.
    fn prune_taken_id_run(
        engine: &mut Engine,
        folder: &Path,
        (rows, cols): (u16, u16),
    ) -> (&'static str, Option<crate::engine::PrunedPty>) {
        let id = "bb9c6591-ae2f-450d-9004-873c512a900a";
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: "s1-slot".into(),
                provider: "claude".into(),
                cli: "claude".into(),
                conversation_id: Some(id.into()),
                used: false,
                continue_once: false,
            })
            .expect("seed");
        ready_claude_launch(engine);
        engine.mark_session_status("s1", crate::model::SessionStatus::Active);
        let tab = TabId::new("s1-slot");
        let script = format!("sleep 0.3; echo 'Error: Session ID {id} is already in use.'; exit 1");
        let client = spawn_script(folder, &script, &[]);
        client.resize(rows, cols).expect("resize");
        engine.providers.insert(tab.clone(), client);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !engine
            .providers
            .get_mut(&tab)
            .is_some_and(|client| client.is_exited() && client.try_wait().is_some())
        {
            assert!(Instant::now() < deadline, "the run never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
        let pruned = engine
            .prune_exited_ptys()
            .into_iter()
            .find(|pruned| pruned.id == "s1-slot");
        (id, pruned)
    }

    #[test]
    fn a_taken_id_reopens_quietly_at_the_tabs_own_size() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = claude_engine(folder.path());
        let (_, pruned) = prune_taken_id_run(&mut engine, folder.path(), (33, 101));
        assert_eq!(
            pruned, None,
            "the surfaces hear nothing of the run that ended"
        );
        assert_eq!(
            engine.session_by_id("s1").expect("agent").status,
            crate::model::SessionStatus::Active,
            "the agent did not stop"
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let size = loop {
            match engine.worker_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(crate::worker::WorkerEvent::AgentLaunchReady(ready)) => {
                    ready.client.terminate();
                    break ready.request.pty_size;
                }
                Ok(crate::worker::WorkerEvent::AgentLaunchFailed(failed)) => {
                    break failed.request.pty_size;
                }
                Ok(_) | Err(_) => {
                    assert!(Instant::now() < deadline, "the reopen never launched");
                }
            }
        };
        assert_eq!(size, (33, 101));
    }

    #[test]
    fn a_taken_id_whose_reopen_cannot_start_leaves_the_agent_stopped_with_claudes_words_on_the_card()
     {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = claude_engine(folder.path());
        let (id, pruned) = prune_taken_id_run(&mut engine, folder.path(), (24, 80));
        assert_eq!(pruned, None, "the reopen is on its way");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match engine.worker_rx.recv_timeout(Duration::from_millis(100)) {
                // The worker's answer becomes the one a spawn that failed gives.
                Ok(crate::worker::WorkerEvent::AgentLaunchReady(ready)) => {
                    ready.client.terminate();
                    let _ =
                        engine.process_worker_event(crate::worker::WorkerEvent::AgentLaunchFailed(
                            Box::new(crate::worker::AgentLaunchFailedData {
                                request: ready.request,
                                message: "it could not start".into(),
                            }),
                        ));
                    break;
                }
                Ok(event @ crate::worker::WorkerEvent::AgentLaunchFailed(_)) => {
                    let _ = engine.process_worker_event(event);
                    break;
                }
                Ok(_) | Err(_) => {
                    assert!(Instant::now() < deadline, "the reopen never answered");
                }
            }
        }
        assert_eq!(
            engine.session_by_id("s1").expect("agent").status,
            crate::model::SessionStatus::Detached,
            "nothing of the agent runs"
        );
        let verdict = engine.tab_run_verdict("s1-slot").expect("a card");
        assert!(
            verdict.ending.offers_new_conversation(),
            "{:?}",
            verdict.ending
        );
        assert!(
            verdict
                .excerpt
                .iter()
                .any(|line| line.contains(&format!("Session ID {id} is already in use"))),
            "{:?}",
            verdict.excerpt
        );
    }

    #[test]
    fn a_taken_id_another_tab_has_open_shows_the_card_that_names_that_tab() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = claude_engine(folder.path());
        let id = "bb9c6591-ae2f-450d-9004-873c512a900a";
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: "s1-slot".into(),
                provider: "claude".into(),
                cli: "claude".into(),
                conversation_id: Some(id.into()),
                used: false,
                continue_once: false,
            })
            .expect("seed");
        ready_claude_launch(&mut engine);
        // Tab `t2` of the same agent is launching on the same conversation.
        engine
            .agent_tabs
            .insert(TabId::new("t2"), sample_tab("t2", "s1", "claude", 1));
        let other = engine
            .conversations
            .launches
            .get(TabIdRef::new("s1-slot"))
            .expect("the launch")
            .copy_without_follower();
        engine
            .conversations
            .launches
            .insert(TabId::new("t2"), other);
        engine.mark_in_flight(super::super::InFlightKey::AgentLaunch(TabId::new("t2")));
        run_and_prune(
            &mut engine,
            folder.path(),
            &format!("echo 'Error: Session ID {id} is already in use.'; exit 1"),
        );
        let verdict = engine.tab_run_verdict("s1-slot").expect("a card");
        let crate::tab_verdict::TabRunEnding::ConversationBlocked { blocked } = &verdict.ending
        else {
            panic!("{:?}", verdict.ending);
        };
        assert_eq!(blocked.reason, BlockReason::OpenInAnotherTab);
        assert_eq!(
            (blocked.session_id.as_str(), blocked.tab_id.as_str()),
            ("s1", "t2"),
            "the card's button goes to the tab that has it"
        );
    }

    #[test]
    fn a_launch_that_cannot_spawn_never_shows_the_words_of_an_earlier_launch() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = claude_engine(folder.path());
        ready_claude_launch(&mut engine);
        engine
            .conversations
            .launches
            .get_mut(TabIdRef::new("s1-slot"))
            .expect("the launch")
            .reopens_after = Some(vec!["Claude's words about its own run".to_string()]);
        // A later launch of the tab, of a provider dux does not track.
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let mut request = engine.build_tab_launch_request(
            TabId::new("s1-slot"),
            Some(ProviderKind::new("claude")),
            session,
            ConversationStart::Fresh,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        request.plan = LaunchPlan::as_today(ConversationStart::Fresh);
        let _ = engine.process_agent_launch_failed(crate::worker::AgentLaunchFailedData {
            request,
            message: "it could not start".into(),
        });
        let verdict = engine.tab_run_verdict("s1-slot").expect("a card");
        assert!(
            matches!(
                verdict.ending,
                crate::tab_verdict::TabRunEnding::LaunchFailed { .. }
            ),
            "{:?}",
            verdict.ending
        );
        assert!(verdict.excerpt.is_empty(), "{:?}", verdict.excerpt);
    }

    /// Agent `s1`'s first tab reopening a used Claude conversation, readied as
    /// the dispatch readies it; answers the request.
    fn ready_claude_reopen(engine: &mut Engine) -> crate::worker::AgentLaunchRequest {
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: "s1-slot".into(),
                provider: "claude".into(),
                cli: "claude".into(),
                conversation_id: Some("bb9c6591-ae2f-450d-9004-873c512a900a".into()),
                used: true,
                continue_once: false,
            })
            .expect("seed");
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let request = engine.build_tab_launch_request(
            TabId::new("s1-slot"),
            Some(ProviderKind::new("claude")),
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        assert!(matches!(request.plan.start, TabStart::Reopen(_)));
        assert!(engine.begin_tracked_launch(&request).is_none());
        request
    }

    #[test]
    fn a_tracked_reopen_that_never_came_up_leaves_nothing_a_later_run_reads() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = claude_engine(folder.path());
        let request = ready_claude_reopen(&mut engine);
        let _ = engine.process_agent_launch_failed(crate::worker::AgentLaunchFailedData {
            request,
            message: "it could not start".into(),
        });
        assert_eq!(
            engine.tracked_reopen_unconfirmed(TabIdRef::new("s1-slot")),
            None,
            "the next run's ending does not take it for Claude's reopen"
        );
    }

    /// A tab closed while its tracked launch was on its way leaves nothing of
    /// that launch behind when the launch fails.
    #[test]
    fn a_tracked_launch_of_a_closed_tab_that_never_came_up_leaves_nothing() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        engine
            .agent_tabs
            .insert(TabId::new("t2"), sample_tab("t2", "s1", "copilot", 1));
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let request = engine.build_tab_launch_request(
            TabId::new("t2"),
            Some(ProviderKind::new("copilot")),
            session,
            ConversationStart::Fresh,
            (24, 80),
            AgentLaunchKind::Tab {
                is_fresh: true,
                status_message: crate::status_text::StatusText::default(),
            },
        );
        assert!(engine.begin_tracked_launch(&request).is_none());
        engine.agent_tabs.remove(TabIdRef::new("t2"));
        let _ = engine.process_agent_launch_failed(crate::worker::AgentLaunchFailedData {
            request,
            message: "it could not start".into(),
        });
        assert!(
            !engine
                .conversations
                .launches
                .contains_key(TabIdRef::new("t2")),
            "the closed tab's launch is still followed"
        );
    }

    #[test]
    fn a_run_of_a_cli_dux_does_not_track_that_fails_gets_no_card_of_the_earlier_cli() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = claude_engine(folder.path());
        let mut request = ready_claude_reopen(&mut engine);
        // The tab moves to a command dux does not track before the reopen ran.
        request.plan = LaunchPlan::as_today(ConversationStart::Fresh);
        assert!(engine.begin_tracked_launch(&request).is_none());
        run_and_prune(&mut engine, folder.path(), "exit 1");
        let verdict = engine.tab_run_verdict("s1-slot").expect("a card");
        assert!(
            !matches!(
                verdict.ending,
                crate::tab_verdict::TabRunEnding::ConversationMissing { .. }
            ),
            "{:?}",
            verdict.ending
        );
    }

    #[test]
    fn a_new_conversation_whose_record_cannot_be_saved_does_not_start_and_says_why() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        rusqlite::Connection::open(&engine.paths.sessions_db_path)
            .expect("open")
            .execute_batch(
                "create trigger refuse before insert on tab_conversations \
                 begin select raise(abort, 'disk full'); end;",
            )
            .expect("trigger");
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let request = engine.build_tab_launch_request(
            TabId::new("s1-slot"),
            Some(ProviderKind::new("copilot")),
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        assert!(matches!(request.plan.start, TabStart::New(Some(_))));
        let reaction = engine
            .apply(super::super::Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("answered");
        let super::super::EventReaction::DispatchAgentLaunchView(view) = reaction else {
            panic!("{reaction:?}");
        };
        assert!(!view.launched, "no CLI runs under an id nobody recorded");
        assert!(
            view.failed,
            "a record dux could not save is dux's own failure, not a refusal"
        );
        let status = view.status.expect("the person is told");
        let said = status.message;
        assert!(
            said.contains("could not save") && said.contains("start the tab again"),
            "{said}"
        );
        assert!(
            !engine
                .conversations
                .launches
                .contains_key(TabIdRef::new("s1-slot"))
        );
        assert!(
            engine.tab_run_verdict("s1-slot").is_some(),
            "the tab's card says it too"
        );
    }

    /// A create's CLI is already running when its tab's new record is written, so
    /// a record that cannot be saved cannot stop it: the create's final says so.
    #[test]
    fn a_create_whose_new_conversation_cannot_be_saved_says_so() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        // The create writes the agent's row once its launch came up.
        let session = engine.sessions.pop().expect("the agent");
        engine
            .session_store
            .delete_session(&session.id)
            .expect("not written yet");
        rusqlite::Connection::open(&engine.paths.sessions_db_path)
            .expect("open")
            .execute_batch(
                "create trigger refuse before insert on tab_conversations \
                 begin select raise(abort, 'disk full'); end;",
            )
            .expect("trigger");
        let request = engine.build_agent_launch_request(
            session,
            ConversationStart::Fresh,
            (24, 80),
            AgentLaunchKind::Create {
                status_message: "Created agent s1.".into(),
                status_warns: false,
                status_notes: None,
                pull_request_pin: None,
                repo_path: String::new(),
                owns_worktree: false,
                startup_result: None,
                status_op_id: "op-create".to_string(),
                birth_identity: None,
            },
        );
        assert!(matches!(request.plan.start, TabStart::New(Some(_))));
        let client = PtyClient::spawn_with_env("cat", &[], folder.path(), 24, 80, 100, &[])
            .expect("a pty running cat");
        let (outcome, _final) =
            engine.process_agent_launch_ready(crate::worker::AgentLaunchReadyData {
                spawn_ticket: None,
                held_back: None,
                request,
                client,
            });
        let super::super::AgentLaunchReadyView::CreateCommitted { status_message, .. } =
            outcome.view
        else {
            panic!("the create commits");
        };
        let said = status_message.message();
        assert!(
            said.starts_with("Created agent s1. ") && said.contains("could not save"),
            "{said}"
        );
        engine.providers.clear();
    }

    #[test]
    fn a_database_that_cannot_be_read_never_continues_another_agents_conversation() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = copilot_engine(folder.path());
        engine.know_provider_cli_for_tests(
            "copilot",
            crate::known_cli::copilot::continuing::CLI,
            "1.0.127",
        );
        let mut other = crate::engine::test_support::sample_standalone_session(
            "s2",
            &folder.path().to_string_lossy(),
        );
        other.provider = ProviderKind::new("copilot");
        engine.sessions.push(other);
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: "s2-slot".into(),
                provider: "copilot".into(),
                cli: "copilot".into(),
                conversation_id: Some("theirs".into()),
                used: true,
                continue_once: false,
            })
            .expect("seed");
        rusqlite::Connection::open(&engine.paths.sessions_db_path)
            .expect("open")
            .execute("drop table tab_conversations", [])
            .expect("drop");
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let start = engine.tab_resume_decision(
            &session,
            session.slot_tab_id(),
            &ProviderKind::new("copilot"),
            ConversationStart::Resume,
            ResumeStart::Required,
        );
        assert_eq!(start, TabStart::AsToday(ConversationStart::Fresh));
    }

    #[test]
    fn a_taken_id_whose_reopen_is_refused_shows_claudes_words_on_the_card() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = claude_engine(folder.path());
        engine.closing_sessions.insert("s1".to_string());
        let (id, pruned) = prune_taken_id_run(&mut engine, folder.path(), (24, 80));
        assert!(pruned.is_some(), "the surfaces are told the run ended");
        let verdict = engine.tab_run_verdict("s1-slot").expect("a card");
        assert!(
            matches!(
                verdict.ending,
                crate::tab_verdict::TabRunEnding::ConversationMissing { .. }
            ),
            "{:?}",
            verdict.ending
        );
        assert!(
            verdict
                .excerpt
                .iter()
                .any(|line| line.contains(&format!("Session ID {id} is already in use"))),
            "{:?}",
            verdict.excerpt
        );
    }

    #[test]
    fn an_upgraded_claude_agent_continues_once_and_then_reopens_by_id() {
        let root = crate::test_scratch::ScratchDir::new();
        v0_6_0_database(
            root.path(),
            &[
                ("ran-claude", "claude", r#"["claude"]"#),
                ("never-started", "claude", "[]"),
            ],
        );
        let mut engine = engine_after_upgrade(root.path());
        as_claude(&mut engine);
        engine.seed_earlier_conversations();
        assert_eq!(
            first_start(&engine, "ran-claude", "claude"),
            TabStart::ContinueOnce
        );
        assert!(matches!(
            first_start(&engine, "never-started", "claude"),
            TabStart::New(Some(_))
        ));

        // The first message after "continue" names the conversation.
        let session = engine.session_by_id("ran-claude").cloned().expect("agent");
        let tab = session.slot_tab_id().to_owned();
        let request = engine.build_tab_launch_request(
            tab.clone(),
            Some(ProviderKind::new("claude")),
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        assert!(engine.begin_tracked_launch(&request).is_none());
        let line = crate::conversation::report::signed_line(
            crate::known_cli::claude::CLI,
            10,
            100,
            &ReportEvent::Showing {
                id: ConversationId::parse("continued").expect("id"),
                used: true,
            },
            &request.plan.secret,
        );
        engine
            .accept_terminal_report(&tab, line.as_bytes(), Some(7), &session_seven)
            .expect("accepted");
        engine.forget_tracked_launch(&tab);
        assert_eq!(
            first_start(&engine, "ran-claude", "claude"),
            TabStart::Reopen(ConversationId::parse("continued").expect("id"))
        );
        drop(engine);

        let mut engine = engine_after_upgrade(root.path());
        as_claude(&mut engine);
        engine.seed_earlier_conversations();
        assert_eq!(
            first_start(&engine, "ran-claude", "claude"),
            TabStart::Reopen(ConversationId::parse("continued").expect("id")),
            "a second open adds nothing"
        );
    }
}
