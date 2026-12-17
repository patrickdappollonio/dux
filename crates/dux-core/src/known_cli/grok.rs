//! How dux starts and follows Grok conversations.
//!
//! dux chooses a new conversation's id for `--session-id` and reopens with
//! `--resume`. Grok keeps a list of the conversations its running processes have
//! open, `active_sessions.json` in its home folder, whose rows name each
//! conversation and the process that has it. One worker per launch checks the list's
//! modification time every quarter of a second and reads it when it changed; the
//! engine keeps the rows whose process is in the tab's own process session, and the
//! last of them is the conversation the tab shows. The list works in every folder,
//! so it alone covers a new, reopened, forked or picked conversation.
//!
//! Every start also gets `--plugin-dir`: a folder of dux's with `SessionStart` and
//! `UserPromptSubmit` hooks that run the report launcher. Grok runs them only in a folder the
//! person trusted, and says nothing on screen when it does not. A hook runs under Grok's agent
//! host, which has no terminal of the tab, so the helper posts its report to the control socket,
//! and dux takes it only when the list names its conversation in the tab's process session. A hook
//! catches what the list does not show: a return to a conversation still open in the same Grok, at
//! its next message.
//!
//! A conversation Grok starts with `/new` inside a reopened one loads the hooks only
//! of the folders given at that launch, and a reopened conversation keeps the folders
//! it was made with, so every start gets the folder; Grok prints one line about it
//! each time. The folder's path and text are the same for every version and install,
//! and dux never removes it. A Grok that does not know `--plugin-dir` refuses to start
//! with it; the tab then starts the same conversation again without the folder, and
//! this dux leaves it out of Grok's launches from then on, as it does when it cannot
//! write the folder. The tabs stay tracked through the list.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::KnownCli;
use super::interface::{
    Cli, Conversations, Follow, FromBefore, MissingReopen, OwnBlock, ShippedProvider, UpdateSwitch,
};
use super::plugin_folder::{PLUGIN_DIR_OPTION, PluginFolder, Refusal, WithoutIt};
use crate::config::WebDragDropPaste;
use crate::conversation::helper::{HelperAnswer, HelperEnv};
use crate::conversation::launcher::ReporterFile;
use crate::conversation::report::SocketEvent;
use crate::conversation::{
    ArgNames, ConversationId, MissingWording, Report, ReportEvent, ReportOrigin, UntrackingArg,
    Version,
};

/// What Grok says when it does not know [`PLUGIN_DIR_OPTION`].
const PLUGIN_DIR_REFUSED: &str = "error: unexpected argument '--plugin-dir'";

/// The plugin folder's name inside the reporters folder.
const PLUGIN_FOLDER: &str = "grok";

/// The plugin's manifest, where Grok looks for it in the folder.
const PLUGIN_MANIFEST: ReporterFile<'static> = ReporterFile {
    path: "plugin.json",
    text: b"{\"name\":\"dux\",\"version\":\"1\",\"description\":\"Tells dux which conversation this tab shows\"}\n",
    mode: crate::file_modes::PRIVATE_FILE_MODE,
};

/// The update switch: Grok does not update itself inside dux.
const NO_UPDATE: (&str, &str) = ("GROK_DISABLE_AUTOUPDATER", "1");

/// The variable that moves Grok's home folder, which holds its list.
const HOME_VARIABLE: &str = "GROK_HOME";

/// Grok's home folder inside the person's home when [`HOME_VARIABLE`] is unset.
const DEFAULT_HOME: &str = ".grok";

/// The list of the conversations Grok's processes have open, in its home.
const LIST_FILE: &str = "active_sessions.json";

/// How often the worker looks at the list's modification time.
const LIST_INTERVAL: Duration = Duration::from_millis(250);

/// The person's arguments that choose the conversation or where it runs.
const CHOOSES_CONVERSATION: ArgNames = ArgNames {
    long: &[
        "--continue",
        "--resume",
        "--session-id",
        "--fork-session",
        "--cwd",
        "--worktree",
    ],
    short: &['c', 'r', 's', 'w'],
};

/// The person's arguments that run Grok without a screen.
const RUNS_WITHOUT_SCREEN: ArgNames = ArgNames {
    long: &["--single", "--prompt-file", "--prompt-json"],
    short: &['p'],
};

/// The options that take a value as the next word. `-p`, `-r` and `-w` take
/// an optional one, and each of them turns tracking off by itself.
const OPTIONS_WITH_VALUE: &[&str] = &[
    "--add-dir",
    "--agent",
    "--agents",
    "--allow",
    "--allowedTools",
    "--allowed-tools",
    "--cwd",
    "--debug-file",
    "--deny",
    "--disallowedTools",
    "--disallowed-tools",
    "--json-schema",
    "--leader-socket",
    "-m",
    "--model",
    "--max-turns",
    "--output-format",
    "--permission-mode",
    "--plugin-dir",
    "--prompt-file",
    "--prompt-json",
    "--reasoning-effort",
    "--effort",
    "--rules",
    "-s",
    "--session-id",
    "--sandbox",
    "--system-prompt",
    "--system-prompt-file",
    "--system-prompt-override",
    "--tools",
    "--worktree-ref",
    "--ref",
];

/// Grok's subcommands. The first word of `args` that is neither an option nor
/// an option's value is one of these or a prompt, which Grok sends at once.
const SUBCOMMANDS: &[&str] = &[
    "about",
    "agent",
    "agent-host",
    "ah",
    "automations",
    "bedrock",
    "clone",
    "cloud",
    "completions",
    "dashboard",
    "doctor",
    "du",
    "disk-usage",
    "env",
    "export",
    "generate-rule",
    "rule",
    "help",
    "inspect",
    "leader",
    "login",
    "logout",
    "mcp",
    "memory",
    "models",
    "persist",
    "plugin",
    "sessions",
    "setup",
    "team",
    "trace",
    "update",
    "usage",
    "version",
    "v",
    "whoami",
    "worker",
    "worktree",
    "wrap",
];

/// The hook's report of the conversation its input names, chosen when Grok loaded
/// it or the person sent a message in it; none for a subagent's prompt.
fn hook_report(input: &Value) -> Option<crate::conversation::helper::HookReport> {
    if input.get("subagentType").is_some() {
        return None;
    }
    let event = match input
        .get("hook_event_name")
        .or_else(|| input.get("hookEventName"))?
        .as_str()?
    {
        "SessionStart" | "session_start" => match input.get("source").and_then(Value::as_str) {
            Some("load" | "resume") => SocketEvent::Chosen,
            _ => SocketEvent::Used,
        },
        "UserPromptSubmit" | "user_prompt_submit" => SocketEvent::Chosen,
        _ => return None,
    };
    let id = input
        .get("sessionId")
        .or_else(|| input.get("session_id"))?
        .as_str()?;
    let id = ConversationId::parse(id)?;
    Some(crate::conversation::helper::HookReport {
        event,
        id: Some(id.to_string()),
        transcript_path: None,
        status: None,
    })
}

/// The plugin's hooks, each running the launcher at `launcher` with the argument
/// `grok`; Grok runs a hook's command as a program, not through a shell.
fn plugin_hooks(launcher: &Path) -> String {
    super::plugin_folder::hooks_text(serde_json::json!({
        "type": "command",
        "command": launcher.to_string_lossy(),
        "args": [Grok.name()],
    }))
}

/// Grok's plugin folder, which a Grok that does not know `--plugin-dir` refuses.
pub(super) static PLUGIN: PluginFolder = PluginFolder::new(
    PLUGIN_FOLDER,
    PLUGIN_MANIFEST,
    plugin_hooks,
    &[PLUGIN_DIR_OPTION],
    "Grok",
    Refusal {
        says: PLUGIN_DIR_REFUSED,
        why: plugin_dir_unknown,
    },
    WithoutIt::StillFollowed(followed_by_the_list),
);

/// Why Grok refuses the plugin folder.
fn plugin_dir_unknown() -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text("this Grok does not know ")
        .name(PLUGIN_DIR_OPTION)
}

/// What Grok tabs do without the plugin folder: the list still says which
/// conversation each tab shows, but for what only a hook catches.
fn followed_by_the_list() -> crate::prose::Prose {
    crate::prose::Prose::new().text(
        ". dux still follows each tab's conversation through Grok's list of open \
         conversations, which misses only a return to a conversation the same Grok still has \
         open: the tab then keeps the conversation it left.",
    )
}

/// One row of Grok's list: a conversation and the process that has it open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ListRow {
    /// The conversation.
    pub id: ConversationId,
    /// The Grok process that has it open.
    pub pid: u32,
}

/// The list as one read found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ListSnapshot {
    /// Its rows, in the list's order.
    pub rows: Vec<ListRow>,
    /// The file's modification time, in milliseconds since the Unix epoch.
    pub mtime_ms: u64,
}

/// The rows of the list's text, with only each row's id and process; a row without
/// either or with an id dux refuses is left out. `None` when it is not a JSON list.
pub(crate) fn list_rows(text: &str) -> Option<Vec<ListRow>> {
    let Value::Array(rows) = serde_json::from_str::<Value>(text).ok()? else {
        return None;
    };
    Some(
        rows.iter()
            .filter_map(|row| {
                let id = ConversationId::parse(row.get("session_id")?.as_str()?)?;
                let pid = u32::try_from(row.get("pid")?.as_u64()?).ok()?;
                Some(ListRow { id, pid })
            })
            .collect(),
    )
}

/// What a launch's worker shares with the engine: the newest list it read, until
/// taken, with the number of the look that read it, and how many looks it has made.
#[derive(Default)]
struct ListShared {
    latest: Mutex<Option<(ListSnapshot, u64)>>,
    looks: AtomicU64,
}

/// The newest list a launch's worker read, until the engine takes it.
#[derive(Clone)]
pub(crate) struct ListWatch {
    shared: Arc<ListShared>,
}

impl std::fmt::Debug for ListWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ListWatch").finish_non_exhaustive()
    }
}

impl ListWatch {
    fn empty() -> Self {
        Self {
            shared: Arc::default(),
        }
    }

    /// How many looks the worker has made. Read before [`Self::take`]: a look
    /// counts only once the list it read can be taken.
    fn looks(&self) -> u64 {
        self.shared.looks.load(Ordering::Acquire)
    }

    /// The list read since the last take, if any, with the number of the look
    /// that read it.
    fn take(&self) -> Option<(ListSnapshot, u64)> {
        self.shared
            .latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Hand the engine `snapshot` as if the worker had read it.
    #[cfg(test)]
    pub(crate) fn offer(&self, snapshot: ListSnapshot) {
        record_look(&self.shared, Some(snapshot));
    }

    /// Count a look of the worker that found the list unchanged.
    #[cfg(test)]
    pub(crate) fn look_again(&self) {
        record_look(&self.shared, None);
    }

    /// A watch no worker feeds, for tests that offer the lists themselves.
    #[cfg(test)]
    pub(crate) fn for_tests() -> Self {
        Self::empty()
    }
}

/// Count one look of the worker, which read `snapshot` when the list changed.
fn record_look(shared: &ListShared, snapshot: Option<ListSnapshot>) {
    let look = shared.looks.load(Ordering::Acquire) + 1;
    if let Some(snapshot) = snapshot {
        *shared.latest.lock().unwrap_or_else(PoisonError::into_inner) = Some((snapshot, look));
    }
    shared.looks.store(look, Ordering::Release);
}

/// Whether `dux.log` has said that Grok's list cannot be read, since it last
/// could be, while this dux runs.
static SAID_UNREADABLE: AtomicBool = AtomicBool::new(false);

/// Start the worker that reads the list at the path `path_of` answers for the
/// launch of tab `tab`. It ends once every handle of the answer is dropped.
fn watch_list(
    path_of: impl FnOnce() -> Option<PathBuf> + Send + 'static,
    tab: String,
) -> ListWatch {
    let watch = ListWatch::empty();
    let shared = Arc::downgrade(&watch.shared);
    let started = std::thread::Builder::new()
        .name("grok-list".to_string())
        .spawn(move || watch_loop(path_of, &shared, &tab));
    if let Err(err) = started {
        crate::logger::warn(&format!(
            "dux could not start reading Grok's list of open conversations: {err}"
        ));
    }
    watch
}

fn watch_loop(path_of: impl FnOnce() -> Option<PathBuf>, shared: &Weak<ListShared>, tab: &str) {
    let Some(path) = path_of() else {
        crate::logger::info(&format!(
            "tab {tab} does not read Grok's list of open conversations: its launch has neither \
             {HOME_VARIABLE} nor HOME"
        ));
        return;
    };
    let mut seen = None;
    loop {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let snapshot = look_at_list(&path, &mut seen, &SAID_UNREADABLE, tab);
        record_look(&shared, snapshot);
        drop(shared);
        std::thread::sleep(LIST_INTERVAL);
    }
}

/// One look at the list at `path` for tab `tab`: the list when it changed since `seen`.
/// An unreadable list is said in `dux.log` once until a list is read again (`said`); a
/// missing one is not.
fn look_at_list(
    path: &Path,
    seen: &mut Option<SystemTime>,
    said: &AtomicBool,
    tab: &str,
) -> Option<ListSnapshot> {
    match read_list(path, seen) {
        Ok(snapshot) => {
            if snapshot.is_some() {
                said.store(false, Ordering::Relaxed);
            }
            snapshot
        }
        Err(why) => {
            if !said.swap(true, Ordering::Relaxed) {
                crate::logger::info(&format!(
                    "tab {tab} cannot read Grok's list of open conversations at {}: {why}",
                    path.display()
                ));
            }
            None
        }
    }
}

/// The list at `path` when its modification time differs from `seen`, which
/// becomes it once the list parses; `Ok(None)` when it is unchanged or does not
/// exist.
fn read_list(path: &Path, seen: &mut Option<SystemTime>) -> Result<Option<ListSnapshot>, String> {
    let absent = |err: &std::io::Error| err.kind() == std::io::ErrorKind::NotFound;
    let modified = match std::fs::metadata(path).and_then(|meta| meta.modified()) {
        Ok(modified) => modified,
        Err(err) if absent(&err) => return Ok(None),
        Err(err) => return Err(err.to_string()),
    };
    if *seen == Some(modified) {
        return Ok(None);
    }
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if absent(&err) => return Ok(None),
        Err(err) => return Err(err.to_string()),
    };
    // Marked seen only once it parses: a list read while Grok was still writing
    // it can keep the same time when the write ends.
    let rows = list_rows(&text).ok_or_else(|| "it is not a list".to_string())?;
    *seen = Some(modified);
    let mtime_ms = modified
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_millis()).ok())
        .unwrap_or(0);
    Ok(Some(ListSnapshot { rows, mtime_ms }))
}

/// The list's path for a launch whose variables `lookup` answers:
/// [`LIST_FILE`] in its `GROK_HOME`, else in `.grok` in its `HOME`.
fn list_path(lookup: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let set = |name: &str| lookup(name).filter(|value| !value.is_empty());
    set(HOME_VARIABLE)
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|home| Path::new(&home).join(DEFAULT_HOME)))
        .map(|home| home.join(LIST_FILE))
}

/// What dux learned from a launch's list: the conversations it names in the
/// tab's process session, and the last of them.
#[derive(Clone, Debug)]
pub(crate) struct ListFollow {
    watch: ListWatch,
    rows: Vec<ConversationId>,
    last: Option<ConversationId>,
    /// A row that became the last one by a row leaving, held until the next
    /// look finds the list as it was.
    held: Option<HeldRow>,
}

/// A row [`ListFollow`] holds: the row, the list's time and the look that read it.
#[derive(Clone, Debug)]
struct HeldRow {
    row: ListRow,
    time_ms: u64,
    look: u64,
}

impl ListFollow {
    /// Follow the list `watch` gets.
    pub(crate) fn new(watch: ListWatch) -> Self {
        Self {
            watch,
            rows: Vec::new(),
            last: None,
            held: None,
        }
    }

    /// Learn from `snapshot`, read by look `look`: the report when the last row whose
    /// process `in_tab` holds changed. A last row already listed when another left is
    /// held: a fork leaves its conversation first, and an exit leaves its rows one by one.
    fn follow(
        &mut self,
        snapshot: &ListSnapshot,
        look: u64,
        in_tab: &dyn Fn(u32) -> bool,
    ) -> Option<Report> {
        let rows: Vec<&ListRow> = snapshot.rows.iter().filter(|row| in_tab(row.pid)).collect();
        let before = std::mem::replace(
            &mut self.rows,
            rows.iter().map(|row| row.id.clone()).collect(),
        );
        self.held = None;
        let last = rows.last().copied();
        if last.map(|row| &row.id) == self.last.as_ref() {
            return None;
        }
        let Some(last) = last else {
            self.last = None;
            return None;
        };
        let a_row_left = before.iter().any(|id| !self.rows.contains(id));
        if a_row_left && before.contains(&last.id) {
            self.held = Some(HeldRow {
                row: last.clone(),
                time_ms: snapshot.mtime_ms,
                look,
            });
            return None;
        }
        self.last = Some(last.id.clone());
        Some(list_report(last.id.clone(), snapshot.mtime_ms))
    }
}

impl Follow for ListFollow {
    /// Take the list read since the last take: the report when the last row whose process
    /// `in_tab` holds changed, or a held row once the worker has looked again.
    fn take_report(&mut self, in_tab: &dyn Fn(u32) -> bool) -> Option<Report> {
        let looks = self.watch.looks();
        if let Some((snapshot, look)) = self.watch.take() {
            return self.follow(&snapshot, look, in_tab);
        }
        let held = self.held.take_if(|held| held.look < looks)?;
        if !in_tab(held.row.pid) {
            return None;
        }
        self.last = Some(held.row.id.clone());
        Some(list_report(held.row.id, held.time_ms))
    }

    /// Whether the last list taken names `id` in the tab's process session.
    fn names(&self, id: &ConversationId) -> bool {
        self.rows.contains(id)
    }
}

/// The report the list makes of `id` at the list's time `time_ms`.
fn list_report(id: ConversationId, time_ms: u64) -> Report {
    Report {
        origin: ReportOrigin::Feature,
        time_ms,
        pid: None,
        event: ReportEvent::Showing { id, used: true },
    }
}

/// Grok Build.
#[derive(Debug)]
pub(super) struct Grok;

/// Grok Build, as one of the CLIs dux knows.
pub const CLI: KnownCli = KnownCli::new(&Grok);

impl Cli for Grok {
    fn name(&self) -> &'static str {
        "grok"
    }

    fn display_name(&self) -> &'static str {
        "Grok"
    }

    fn other_command_names(&self) -> &'static [&'static str] {
        &["cursor-agent", "agent-host"]
    }

    fn own_variables(&self) -> &'static [&'static str] {
        &["GROK_*", "XAI_*"]
    }

    fn conversation_marks(&self) -> &'static [&'static str] {
        &["GROK_SESSION_ID"]
    }

    fn update_switch(&self) -> UpdateSwitch {
        UpdateSwitch {
            args: &[],
            variable: Some(NO_UPDATE),
        }
    }

    fn shipped_provider(&self) -> Option<ShippedProvider> {
        Some(ShippedProvider {
            // Grok's --continue resumes the most recent session for the
            // current working directory.
            resume_args: Some(&["--continue"]),
            resume_wait_timeout_ms: Some(3_000),
            install_hint: Some("curl -fsSL https://x.ai/cli/install.sh | bash"),
            // Not measured: assumed to read a pasted path like the Claude
            // CLI. `bare` is also the do-nothing form.
            web_dragdrop_paste: WebDragDropPaste::Bare,
            own_block: OwnBlock::UnsetFilledIn,
        })
    }

    fn follows_recreated_folder(&self) -> bool {
        true
    }

    /// With `TMUX` set, Grok never asks its terminal whether it reads program
    /// status, so it reports none.
    fn withheld_variables(&self) -> &'static [&'static str] {
        &["TMUX", "TMUX_PANE"]
    }

    fn plugin_folder(&self) -> Option<&'static PluginFolder> {
        Some(&PLUGIN)
    }

    fn launch_variables(&self, secret: &str) -> Vec<(String, String)> {
        crate::conversation::report::launch_variables(NO_UPDATE, secret)
    }

    /// Follows the list in the home the launch's own variables give Grok; the worker
    /// reads them.
    fn follow(&self, request: &crate::worker::AgentLaunchRequest) -> Option<Box<dyn Follow>> {
        let cwd = PathBuf::from(request.session.directory());
        let mut env = request.env.clone();
        env.extend(request.plan.env.iter().cloned());
        let identity = request.identity.clone();
        let agent_environment = request.agent_environment.clone();
        Some(Box::new(ListFollow::new(watch_list(
            move || {
                let environment =
                    crate::pty::launch_environment(&cwd, &env, &identity, Some(&agent_environment));
                list_path(&|name: &str| crate::conversation::environment_text(&environment, name))
            },
            request.tab_id.to_string(),
        ))))
    }

    /// Prints nothing.
    fn read_hook(&self, input: &Value, _env: &HelperEnv) -> HelperAnswer {
        HelperAnswer {
            report: hook_report(input),
            output: None,
        }
    }

    fn conversations(&self) -> Option<&dyn Conversations> {
        Some(self)
    }
}

impl Conversations for Grok {
    fn first_version(&self) -> Version {
        Version::new(&[2, 0, 21])
    }

    /// Its `--plugin-dir` joins on the launch worker, in
    /// [`PluginFolder::prepare_launch`], as it does for every start.
    fn create_args(&self, id: Option<&ConversationId>) -> Vec<String> {
        id.map_or_default(|id| vec!["--session-id".to_string(), id.to_string()])
    }

    fn reopen_args(&self, id: &ConversationId) -> Vec<String> {
        vec!["--resume".to_string(), id.to_string()]
    }

    fn untracking_arg(&self, args: &[String]) -> Option<UntrackingArg> {
        crate::conversation::first_untracking_arg_or_subcommand(
            args,
            &CHOOSES_CONVERSATION,
            &RUNS_WITHOUT_SCREEN,
            OPTIONS_WITH_VALUE,
            SUBCOMMANDS,
        )
    }

    fn agent_from_before(&self) -> FromBefore {
        FromBefore::Continues
    }

    fn plain_continue(&self) -> &'static [&'static [&'static str]] {
        &[&["-c"]]
    }

    /// Grok opens a picker over a new conversation of its own, which the list
    /// names about 3.5 s after the launch.
    fn missing_reopen(&self) -> MissingReopen {
        MissingReopen::OpensAnother
    }

    /// Grok stays open after either, so the list's first report decides.
    fn missing_sentences(&self) -> &'static [(&'static str, MissingWording)] {
        &[
            ("No session found with ID", MissingWording::Gone),
            (
                "is open in another Grok window",
                MissingWording::OpenElsewhere,
            ),
        ]
    }
}

#[cfg(test)]
mod launch_tests;

#[cfg(test)]
mod tests {
    use super::super::plugin_folder::{HOOK_EVENTS, PLUGIN_HOOKS_PATH};
    use super::*;
    use crate::conversation::helper::HelperEnv;

    /// What a person sees of Grok that no other test reads.
    #[test]
    fn groks_name_version_plain_continue_and_resume_command_are_as_shipped() {
        let id = ConversationId::parse("abc").expect("an id");
        assert_eq!(CLI.display_name(), "Grok");
        assert_eq!(CLI.first_tracked_version(), Version::parse("2.0.21"));
        assert_eq!(CLI.plain_continue_args(), [["-c"]]);
        assert_eq!(CLI.resume_command_args(&id), ["--resume", "abc"]);
        assert_eq!(
            CLI.missing_wording(&words(&["x is open in another Grok window"])),
            MissingWording::OpenElsewhere
        );
    }

    const FIXTURE: &str = include_str!("../../tests/fixtures/grok_conversations.json");

    fn fixture() -> Value {
        serde_json::from_str(FIXTURE).expect("the fixture reads")
    }

    fn hook(name: &str) -> Value {
        fixture()["hooks"][name].clone()
    }

    fn env() -> HelperEnv {
        HelperEnv {
            token: Some("t".repeat(32)),
            time_ms: 1,
        }
    }

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| (*word).to_string()).collect()
    }

    #[test]
    fn each_recorded_hook_reports_its_conversation_a_load_or_message_as_chosen_and_a_subagents_nothing()
     {
        let reported = |name: &str| {
            let answer = Grok.read_hook(&hook(name), &env());
            assert_eq!(answer.output, None, "{name} prints nothing");
            answer.report.map(|report| (report.event, report.id))
        };
        let parent = Some("583e913f-ac4e-45f5-a372-1f718ea61663".to_string());
        assert_eq!(reported("start"), Some((SocketEvent::Used, parent.clone())));
        assert_eq!(
            reported("load"),
            Some((SocketEvent::Chosen, parent.clone()))
        );
        assert_eq!(reported("prompt"), Some((SocketEvent::Chosen, parent)));
        assert_eq!(reported("subagent_prompt"), None);
        assert_eq!(reported("stop"), None);
        let mut forged = hook("start");
        forged["sessionId"] = Value::from("--resume");
        assert_eq!(Grok.read_hook(&forged, &env()).report, None);
    }

    #[test]
    fn the_plugin_beside_the_launcher_runs_it_for_each_followed_event_with_one_path_for_every_version()
     {
        use std::os::unix::fs::PermissionsExt as _;
        let home = tempfile::tempdir().expect("home");
        let folder = PLUGIN.ensure(home.path()).expect("the plugin");
        assert_eq!(
            folder,
            crate::conversation::launcher::reporters_dir(home.path()).join(PLUGIN_FOLDER)
        );
        let manifest: Value = serde_json::from_slice(
            &std::fs::read(folder.join(PLUGIN_MANIFEST.path)).expect("the manifest"),
        )
        .expect("JSON");
        assert_eq!(manifest["name"], "dux");
        let text = std::fs::read_to_string(folder.join(PLUGIN_HOOKS_PATH)).expect("the hooks");
        assert!(!text.contains(env!("CARGO_PKG_VERSION")));
        let hooks: Value = serde_json::from_str(&text).expect("JSON");
        let launcher = crate::conversation::launcher::launcher_path(home.path());
        assert_eq!(hooks["hooks"].as_object().expect("events").len(), 2);
        for event in HOOK_EVENTS {
            let groups = hooks["hooks"][event].as_array().expect("a list");
            assert_eq!(groups.len(), 1, "{event}");
            assert_eq!(
                groups[0]["hooks"][0],
                serde_json::json!({
                    "type": "command",
                    "command": launcher.to_string_lossy(),
                    "args": ["grok"],
                    "timeout": 5,
                }),
                "{event}"
            );
        }
        let mode = std::fs::metadata(folder.join(PLUGIN_HOOKS_PATH))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn the_plugin_files_hold_the_same_text_for_every_version() {
        let home = tempfile::tempdir().expect("home");
        let folder = PLUGIN.ensure(home.path()).expect("the plugin");
        let launcher = crate::conversation::launcher::launcher_path(home.path());
        let hooks = r#"{
  "hooks": {
    "SessionStart": [
      {
        "hooks": [
          {
            "args": [
              "grok"
            ],
            "command": "LAUNCHER",
            "timeout": 5,
            "type": "command"
          }
        ]
      }
    ],
    "UserPromptSubmit": [
      {
        "hooks": [
          {
            "args": [
              "grok"
            ],
            "command": "LAUNCHER",
            "timeout": 5,
            "type": "command"
          }
        ]
      }
    ]
  }
}
"#
        .replace("LAUNCHER", &launcher.to_string_lossy());
        assert_eq!(
            std::fs::read_to_string(folder.join(PLUGIN_HOOKS_PATH)).expect("the hooks"),
            hooks
        );
        assert_eq!(
            std::fs::read_to_string(folder.join("plugin.json")).expect("manifest"),
            "{\"name\":\"dux\",\"version\":\"1\",\"description\":\"Tells dux which conversation \
             this tab shows\"}\n"
        );
    }

    #[test]
    fn a_launch_in_a_test_process_that_chose_no_home_writes_nothing() {
        let args = words(&["--model", "grok-4"]);
        assert_eq!(PLUGIN.settle_args(args.clone()), (args, None));
    }

    #[test]
    fn only_groks_refusal_of_the_plugin_folder_counts_and_only_without_the_persons_own() {
        assert!(PLUGIN.refused(&words(&[
            "error: unexpected argument '--plugin-dir' found",
            "",
            "Usage: grok [OPTIONS] [PROMPT]"
        ])));
        assert!(PLUGIN.refused(&words(&[
            "error: unexpected argument '--plu",
            "gin-dir' found"
        ])));
        assert!(!PLUGIN.refused(&words(&["error: unexpected argument '--zzz' found"])));
        assert!(PLUGIN.may_leave_out(&words(&["--model", "grok-4"])));
        assert!(!PLUGIN.may_leave_out(&words(&["--plugin-dir=~/mine"])));
        assert!(!PLUGIN.may_leave_out(&words(&["--plugin-dir", "~/mine"])));
    }

    #[test]
    fn the_persons_conversation_choosing_or_screenless_arguments_and_subcommands_turn_tracking_off()
    {
        use crate::conversation::UntrackingEffect::{ChoosesConversation, RunsWithoutScreen};
        let effect = |list: &[&str]| {
            Grok.untracking_arg(&words(list))
                .map(|found| (found.arg, found.effect))
        };
        assert_eq!(
            effect(&["--model", "x", "--resume=abc"]),
            Some(("--resume=abc".to_string(), ChoosesConversation))
        );
        assert_eq!(
            effect(&["-c"]),
            Some(("-c".to_string(), ChoosesConversation))
        );
        assert_eq!(
            effect(&["--cwd", "/elsewhere"]),
            Some(("--cwd".to_string(), ChoosesConversation))
        );
        assert_eq!(
            effect(&["-p", "hi"]),
            Some(("-p".to_string(), RunsWithoutScreen))
        );
        assert_eq!(
            effect(&["--single"]),
            Some(("--single".to_string(), RunsWithoutScreen))
        );
        assert_eq!(
            effect(&["--model", "grok-4", "sessions"]),
            Some(("sessions".to_string(), RunsWithoutScreen))
        );
        assert_eq!(effect(&["--model", "update"]), None, "an option's value");
        assert_eq!(effect(&["fix", "the", "tests"]), None, "a prompt");
        assert_eq!(effect(&["--plugin-dir", "~/mine", "--trust"]), None);
    }

    #[test]
    fn the_list_is_read_for_ids_and_processes_only_and_a_broken_one_not_at_all() {
        let rows = list_rows(
            r#"[{"session_id":"340b226b-beab-4272-abf1-0ce84f87b204","pid":7,"cwd":"/w","opened_at":"x"},
                {"session_id":"--resume","pid":8},
                {"pid":9},
                {"session_id":"c214f386-ffac-4f82-aa13-25fa7a315944","pid":10}]"#,
        )
        .expect("a list");
        assert_eq!(
            rows.iter()
                .map(|row| (row.id.as_str(), row.pid))
                .collect::<Vec<_>>(),
            [
                ("340b226b-beab-4272-abf1-0ce84f87b204", 7),
                ("c214f386-ffac-4f82-aa13-25fa7a315944", 10)
            ]
        );
        assert_eq!(list_rows("[{\"session_id\":"), None);
        assert_eq!(list_rows("{}"), None);
    }

    #[test]
    fn the_list_is_grok_home_else_dot_grok_in_the_launchs_home() {
        let lookup = |grok_home: Option<&'static str>, home: Option<&'static str>| {
            move |name: &str| match name {
                "GROK_HOME" => grok_home.map(str::to_string),
                "HOME" => home.map(str::to_string),
                _ => None,
            }
        };
        assert_eq!(
            list_path(&lookup(Some("/g"), Some("/h"))),
            Some(PathBuf::from("/g/active_sessions.json"))
        );
        assert_eq!(
            list_path(&lookup(Some(""), Some("/h"))),
            Some(PathBuf::from("/h/.grok/active_sessions.json"))
        );
        assert_eq!(list_path(&lookup(None, None)), None);
    }

    /// The recorded list, step by step, with the recorded Grok's process as
    /// the tab's.
    fn recorded_list() -> Vec<(String, ListSnapshot)> {
        fixture()["list"]
            .as_array()
            .expect("steps")
            .iter()
            .map(|step| {
                (
                    step["step"].as_str().expect("a name").to_string(),
                    ListSnapshot {
                        rows: list_rows(step["text"].as_str().expect("text")).expect("rows"),
                        mtime_ms: step["mtime_ms"].as_u64().expect("a time"),
                    },
                )
            })
            .collect()
    }

    const RECORDED_PID: u32 = 3_639_298;

    #[test]
    fn the_recorded_list_reports_the_last_row_of_the_tabs_process_at_each_change_and_nothing_at_exit()
     {
        let mut follow = ListFollow::new(ListWatch::for_tests());
        let in_tab = |pid: u32| pid == RECORDED_PID;
        let reported: Vec<(String, Option<String>)> = recorded_list()
            .into_iter()
            .zip(1..)
            .map(|((step, snapshot), look)| {
                let report = follow.follow(&snapshot, look, &in_tab).map(|report| {
                    assert_eq!(report.time_ms, snapshot.mtime_ms, "{step}");
                    match report.event {
                        ReportEvent::Showing { id, used } => {
                            assert!(used, "{step}");
                            id.to_string()
                        }
                        ReportEvent::NothingOpen => panic!("{step}"),
                    }
                });
                (step, report)
            })
            .collect();
        let a = "340b226b-beab-4272-abf1-0ce84f87b204";
        let b = "c214f386-ffac-4f82-aa13-25fa7a315944";
        let c = "b34077c0-54d2-4340-a5cb-4d0ffb20e2f6";
        let expected = [
            ("before", None),
            ("start", Some(a)),
            ("new", Some(b)),
            ("fork: the conversation it forks leaves", None),
            ("fork: the fork arrives", Some(c)),
            ("resume a closed conversation", Some(a)),
            ("exit", None),
        ];
        assert_eq!(
            reported,
            expected
                .map(|(step, id)| (step.to_string(), id.map(str::to_string)))
                .to_vec()
        );
    }

    #[test]
    fn rows_of_another_process_are_ignored_and_never_name_a_conversation_in_the_tab() {
        let mut follow = ListFollow::new(ListWatch::for_tests());
        let mut steps = recorded_list().into_iter();
        let (_, before) = steps.next().expect("before");
        let (_, start) = steps.next().expect("start");
        follow.follow(&before, 1, &|_| true);
        let mut theirs = start.clone();
        theirs.rows.push(ListRow {
            id: ConversationId::parse("5d54b0df-16bd-4222-b934-d42c6f9ddbdf").expect("id"),
            pid: 4242,
        });
        let report = follow
            .follow(&theirs, 2, &|pid| pid == RECORDED_PID)
            .expect("a report");
        assert!(matches!(
            report.event,
            ReportEvent::Showing { ref id, .. } if id.as_str() == "340b226b-beab-4272-abf1-0ce84f87b204"
        ));
        assert!(!follow.names(&theirs.rows[1].id));
        assert!(follow.names(&start.rows[0].id));
    }

    #[test]
    fn the_worker_reads_the_list_again_only_when_it_changes_and_ends_with_its_watch() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join(LIST_FILE);
        let write = |text: &str, seconds: u64| {
            std::fs::write(&path, text).expect("write");
            let file = std::fs::File::options()
                .write(true)
                .open(&path)
                .expect("open");
            file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
                .expect("set the time");
        };
        write(
            r#"[{"session_id":"340b226b-beab-4272-abf1-0ce84f87b204","pid":7}]"#,
            1_000,
        );
        let watched = path.clone();
        let watch = watch_list(move || Some(watched), "t1".to_string());
        let next = |what: &str| {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some((snapshot, _)) = watch.take() {
                    return snapshot;
                }
                assert!(std::time::Instant::now() < deadline, "{what} never came");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let first = next("the first read");
        assert_eq!(first.mtime_ms, 1_000_000);
        assert_eq!(first.rows.len(), 1);
        let looks = watch.looks();
        std::thread::sleep(LIST_INTERVAL * 3);
        assert_eq!(watch.take(), None, "unchanged, so not read again");
        assert!(watch.looks() > looks, "each look counts");
        write("[]", 2_000);
        assert_eq!(next("the change").rows, Vec::new());
        let latest = Arc::downgrade(&watch.shared);
        drop(watch);
        let deadline = std::time::Instant::now() + LIST_INTERVAL * 4;
        while latest.upgrade().is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "the worker keeps the list alive after its watch is dropped"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_list_that_cannot_be_read_is_said_once_until_it_could_be_read_and_a_missing_one_is_never_said()
     {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join(LIST_FILE);
        let said = AtomicBool::new(false);
        let mut seen = None;
        let mut second = 0;
        let mut look = |text: Option<&str>| {
            match text {
                Some(text) => {
                    std::fs::write(&path, text).expect("write");
                    second += 1;
                    std::fs::File::options()
                        .write(true)
                        .open(&path)
                        .and_then(|file| {
                            file.set_modified(UNIX_EPOCH + Duration::from_secs(second))
                        })
                        .expect("a time of its own");
                }
                None => {
                    let _ = std::fs::remove_file(&path);
                }
            }
            crate::logger::capture_for_test(|| look_at_list(&path, &mut seen, &said, "t1"))
                .1
                .len()
        };
        assert_eq!(look(None), 0, "no list yet");
        assert_eq!(look(Some("{")), 1);
        assert_eq!(look(Some("not a list")), 0, "said already");
        assert_eq!(look(None), 0, "gone");
        assert_eq!(look(Some("{")), 0, "a missing list is no read");
        assert_eq!(look(Some("[]")), 0);
        assert_eq!(look(Some("{")), 1, "read in between");
    }

    /// A list read while Grok was still writing it is read again, though its
    /// time did not move since.
    #[test]
    fn a_list_read_half_written_is_read_again_at_the_same_time() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join(LIST_FILE);
        let at = UNIX_EPOCH + Duration::from_secs(1);
        let write_at = |text: &str| {
            std::fs::write(&path, text).expect("write");
            std::fs::File::options()
                .write(true)
                .open(&path)
                .and_then(|file| file.set_modified(at))
                .expect("the same time");
        };
        let mut seen = None;
        write_at("[");
        assert!(read_list(&path, &mut seen).is_err(), "half written");
        write_at("[]");
        assert!(
            matches!(read_list(&path, &mut seen), Ok(Some(_))),
            "the whole list is read"
        );
    }
}
