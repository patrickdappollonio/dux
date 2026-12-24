//! The one command tree of the `dux` binary: everything the command line
//! accepts is declared here and parsed before a lock is taken or an engine starts.

use std::fmt::Write as _;

use clap::{Args, Parser, Subcommand, ValueEnum};
use dux_core::client::connect::LocalFlag;

const SERVER_ABOUT: &str = "\
Run the dux web UI without the terminal UI. The web UI has one optional
password for one owner, and everyone who gets in shares the one workspace. Set
it with `dux config set server.auth.password`; [server.auth] require decides
who is asked for it (by default everyone but this machine and your tailnet).
With no password, anyone who can reach a non-loopback address controls your
agents and terminals, and dux says so loudly as it starts.";

/// An environment variable dux reads, as `dux --help` and the reference page
/// list it.
#[derive(Debug)]
pub(crate) struct EnvironmentVariable {
    pub name: &'static str,
    /// The description, one entry per line: an entry starting with spaces is a
    /// list item the reference page puts on its own line, others continue the sentence.
    pub lines: &'static [&'static str],
}

pub(crate) const ENVIRONMENT: &[EnvironmentVariable] = &[
    EnvironmentVariable {
        name: "DUX_HOME",
        lines: &[
            "Override the config directory (must be an absolute path).",
            "When unset, defaults to:",
            "  macOS: ~/.dux/",
            "  Linux: $XDG_CONFIG_HOME/dux/ or ~/.config/dux/",
        ],
    },
    EnvironmentVariable {
        name: "DUX_REMOTE",
        lines: &[
            "The saved remote to talk to when neither --remote nor --local",
            "is given. It wins over the default set with `dux remote default`.",
        ],
    },
];

/// Every exit code a command can end with and what it means, success first.
pub(crate) fn exit_codes() -> Vec<(i32, &'static str)> {
    std::iter::once((0, "success"))
        .chain(
            dux_core::client::Exit::ALL
                .iter()
                .map(|exit| (exit.code(), exit.meaning())),
        )
        .collect()
}

/// The widest line of an exit code's row in `dux --help`.
const EXIT_ROW_WIDTH: usize = 77;

/// What `dux --help` prints after the commands: the environment variables,
/// where state lives, and the exit codes.
fn root_after_help() -> String {
    let mut out = String::from("Environment variables:\n");
    let column = ENVIRONMENT
        .iter()
        .map(|var| var.name.len())
        .max()
        .unwrap_or(0);
    for var in ENVIRONMENT {
        for (index, line) in var.lines.iter().enumerate() {
            let name = if index == 0 { var.name } else { "" };
            let _ = writeln!(out, "  {name:<column$}  {line}");
        }
    }
    out.push_str(
        "\n\
First run writes a full default config to config.toml in that directory, and
session state is stored beside it in sessions.sqlite3.

Projects, agents, terminals, `dux reload`, `dux server connections` and
`dux operations` need a running dux: the one on this machine, or a saved
remote. Macros, providers, keys, themes and env read and edit config.toml when
dux is stopped, and `dux server logs` reads server.log. These commands end with
these exit codes:",
    );
    for (code, meaning) in exit_codes() {
        let mut line = format!("  {code} ");
        for word in meaning.split(' ') {
            if line.len() + 1 + word.len() > EXIT_ROW_WIDTH {
                out.push('\n');
                out.push_str(&line);
                line = "    ".to_string();
            }
            line.push(' ');
            line.push_str(word);
        }
        out.push('\n');
        out.push_str(&line);
    }
    out
}

#[derive(Parser, Debug)]
#[command(
    name = "dux",
    version,
    about = "Terminal and web UI for AI worktree sessions, and a command line for their state. Run with no command to launch the terminal UI.",
    after_help = root_after_help()
)]
pub(crate) struct Cli {
    /// Talk to this saved remote instead of the local dux.
    #[arg(long, global = true, value_name = "NAME")]
    pub remote: Option<String>,

    /// Talk to the dux on this machine, whatever a saved default says.
    #[arg(long, global = true, conflicts_with = "remote")]
    pub local: bool,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand, Debug)]
pub(crate) enum Command {
    /// Serve the web UI without the terminal UI, or inspect a running server.
    Server(ServerCmd),
    /// Manage the configuration file on this machine.
    // The help of its subcommands lives in crates/dux-tui/src/config_spec.rs.
    #[command(disable_help_flag = true)]
    Config(ConfigCmd),
    /// Ask the running dux to read its config.toml again and print how it took
    /// it: applied, partly applied, or refused with its settings kept. It
    /// changes no setting, so unlike `dux config` it goes to whichever dux
    /// --remote, `DUX_REMOTE` or the saved default names.
    Reload(ReloadCmd),
    /// Projects dux knows about.
    Projects(ProjectsCmd),
    /// Agents, their tabs and their worktrees.
    Agents(AgentsCmd),
    /// Terminals, project-owned, agent-owned and standalone.
    Terminals(TerminalsCmd),
    /// Macros from config.toml.
    Macros(MacrosCmd),
    /// Providers from config.toml.
    Providers(ProvidersCmd),
    /// Keybindings from config.toml.
    Keys(KeysCmd),
    /// Themes dux can load.
    Themes(ThemesCmd),
    /// The global environment from config.toml.
    Env(EnvCmd),
    /// Saved remote duxes and the sign-ins for them.
    Remote(RemoteCmd),
    /// Look up a change that was started earlier.
    Operations(OperationsCmd),
}

// ---------------------------------------------------------------------------
// server and config
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
#[command(before_help = SERVER_ABOUT)]
pub(crate) struct ServerCmd {
    /// Bind this exact address, overriding [server] host and port. An IP:port
    /// address (hostnames are NOT resolved), e.g. 0.0.0.0:3890.
    #[arg(long, value_name = "ADDR:PORT")]
    pub bind: Option<String>,

    /// Override [server] port only (ignored when --bind is set). dux binds
    /// host:port, and the machine's Tailscale address unless disabled.
    #[arg(long, value_name = "PORT")]
    pub port: Option<u16>,

    /// Skip Tailscale detection this run (serve the configured host only).
    #[arg(long)]
    pub no_tailscale: bool,

    #[command(subcommand)]
    pub command: Option<ServerSub>,
}

impl ServerCmd {
    pub(crate) fn into_overrides(self) -> dux_core::config::ServerCliOverrides {
        dux_core::config::ServerCliOverrides {
            bind: self.bind,
            port: self.port,
            no_tailscale: self.no_tailscale,
        }
    }
}

/// The listener flags only make sense when starting a server, so they are
/// refused beside `logs` and `connections`. The global flags are not.
pub(crate) fn listener_flags_with_subcommand(server: &ServerCmd) -> Result<(), String> {
    let set = server.bind.is_some() || server.port.is_some() || server.no_tailscale;
    if set && server.command.is_some() {
        return Err(
            "--bind, --port and --no-tailscale start a server and cannot be used with a server subcommand"
                .to_string(),
        );
    }
    Ok(())
}

/// Starting a server is always on this machine, so naming a target is a
/// mistake.
pub(crate) fn check_server_start_target(
    remote: Option<&str>,
    local: LocalFlag,
) -> Result<(), String> {
    if remote.is_some() || local == LocalFlag::Given {
        return Err("dux server starts a server on this machine; --remote and --local apply to its logs and connections subcommands".to_string());
    }
    Ok(())
}

/// Starting dux with no command starts the terminal UI on this machine, so
/// naming a target is a mistake.
pub(crate) fn check_terminal_ui_start_target(
    remote: Option<&str>,
    local: LocalFlag,
) -> Result<(), String> {
    if remote.is_some() || local == LocalFlag::Given {
        return Err("dux with no command starts the terminal UI on this machine and takes no target; --remote and --local apply to the commands that talk to a dux".to_string());
    }
    Ok(())
}

/// What `dux [--remote x | --local] config <args>` carries: the global flags
/// that came before the word, and everything after it, byte for byte.
#[derive(Debug)]
pub(crate) struct ConfigInvocation {
    pub remote: Option<String>,
    pub local: bool,
    pub args: Vec<String>,
}

/// Splits off a command line whose command is `config`, after the global flags alone, so clap
/// never sees its words. Any other shape, or one naming both global flags, is left to clap.
pub(crate) fn split_config(args: &[String]) -> Option<ConfigInvocation> {
    let mut remote = None;
    let mut local = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "config" {
            if remote.is_some() && local {
                return None;
            }
            return Some(ConfigInvocation {
                remote,
                local,
                args: args[i + 1..].to_vec(),
            });
        }
        match arg {
            "--local" => local = true,
            "--remote" => {
                i += 1;
                remote = Some(args.get(i)?.clone());
            }
            _ => remote = Some(arg.strip_prefix("--remote=")?.to_string()),
        }
        i += 1;
    }
    None
}

/// What selected the remote a command would talk to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoteSource {
    /// `--remote` on the command line.
    Flag,
    /// The `DUX_REMOTE` environment variable.
    Variable,
    /// The default saved with `dux remote default`.
    SavedDefault,
}

/// `dux config` edits this machine's file, so a selected `remote` is refused unless
/// `--local` is given, naming what selected it and the way out that applies.
pub(crate) fn check_config_target(
    remote: Option<(&str, RemoteSource)>,
    local: LocalFlag,
) -> Result<(), String> {
    let Some((name, source)) = remote else {
        return Ok(());
    };
    if local == LocalFlag::Given {
        return Ok(());
    }
    let start = "dux config edits this machine's config.toml";
    Err(match source {
        RemoteSource::Flag => {
            format!("{start}, and --remote {name} names another machine; run it without --remote")
        }
        RemoteSource::Variable => format!(
            "{start}, and DUX_REMOTE selects {name}; run \"dux --local config …\" to go ahead, \
             or unset DUX_REMOTE"
        ),
        RemoteSource::SavedDefault => format!(
            "{start}, and {name} is the saved default remote; run \"dux --local config …\" to \
             go ahead, or \"dux remote default --unset\" to clear the default"
        ),
    })
}

#[derive(Subcommand, Debug)]
pub(crate) enum ServerSub {
    /// Show the server's log: the last lines of server.log, read from the
    /// file when dux is not running.
    Logs {
        /// Keep printing new lines as they are written, until interrupted.
        #[arg(short = 'f', long)]
        follow: bool,
        /// How many of the last lines to start from.
        #[arg(long, value_name = "N", default_value_t = dux_core::client::server_inspect::DEFAULT_LINES)]
        lines: usize,
    },
    /// The connections attached to the server.
    Connections {
        #[command(subcommand)]
        command: ConnectionsSub,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum ConnectionsSub {
    /// List the connections.
    #[command(visible_alias = "list")]
    Ls(ListFlags),
}

/// `dux config` hands its arguments, untouched, to the config code, which
/// owns every message and exit code of that command.
#[derive(Args, Debug)]
pub(crate) struct ConfigCmd {
    #[arg(
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "ARGS"
    )]
    pub args: Vec<String>,
}

// ---------------------------------------------------------------------------
// flags shared by resource commands
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum Format {
    Table,
    Json,
}

#[derive(Args, Debug)]
pub(crate) struct ListFlags {
    /// How to print the list: `table` to read, `json` for a script.
    #[arg(long, value_enum, default_value = "table")]
    pub format: Format,
    /// Print only what identifies each row, one per line: an id, a name, a path or a link.
    #[arg(short = 'q', long)]
    pub quiet: bool,
}

/// The `--yes` flag every change takes.
#[derive(Args, Debug)]
pub(crate) struct YesFlag {
    /// Do not ask for confirmation (required without a terminal).
    #[arg(long)]
    pub yes: bool,
}

impl YesFlag {
    /// Whether `--yes` already gave the confirmation.
    pub(crate) fn consent(&self) -> dux_core::client::output::Consent {
        if self.yes {
            dux_core::client::output::Consent::Given
        } else {
            dux_core::client::output::Consent::Ask
        }
    }
}

/// What every change takes: whether to confirm, and how long to wait.
#[derive(Args, Debug)]
pub(crate) struct ChangeFlags {
    #[command(flatten)]
    pub yes: YesFlag,
    #[command(flatten)]
    pub wait: WaitFlags,
}

/// A change to an agent or terminal that another device may be driving, or
/// may have lost its connection while driving.
#[derive(Args, Debug)]
pub(crate) struct GuardedChangeFlags {
    #[command(flatten)]
    pub change: ChangeFlags,
    /// Go ahead even though another device is driving the agent or terminal,
    /// or lost its connection while driving it.
    #[arg(long)]
    pub dangerously_ignore_connected: bool,
}

/// How long to wait for a change that asks nothing first.
#[derive(Args, Debug)]
pub(crate) struct WaitFlags {
    /// Print the operation id and return without waiting for the change.
    #[arg(long)]
    pub no_wait: bool,
    /// Wait at most this many seconds for the change to finish (at most a day).
    /// Not with --no-wait.
    #[arg(long, value_name = "SECONDS", conflicts_with = "no_wait")]
    pub wait_timeout: Option<u64>,
}

/// `dux reload`.
#[derive(Args, Debug)]
pub(crate) struct ReloadCmd {
    #[command(flatten)]
    pub wait: WaitFlags,
}

/// Which startup command log to print.
#[derive(Args, Debug)]
pub(crate) struct StartupLogFlags {
    /// List the logs' names and times, newest first, instead of printing one.
    #[arg(long, conflicts_with = "name")]
    pub list: bool,
    /// Print the log of this name, as --list shows it, instead of the newest.
    #[arg(long, value_name = "LOG")]
    pub name: Option<String>,
}

/// A change whose answer already says how it ended, so there is no operation
/// to follow.
#[derive(Args, Debug)]
pub(crate) struct ConfirmFlags {
    #[command(flatten)]
    pub yes: YesFlag,
}

/// [`ConfirmFlags`] for a change another device may be driving.
#[derive(Args, Debug)]
pub(crate) struct GuardedConfirmFlags {
    #[command(flatten)]
    pub confirm: ConfirmFlags,
    /// Go ahead even though another device is driving the agent,
    /// or lost its connection while driving it.
    #[arg(long)]
    pub dangerously_ignore_connected: bool,
}

/// `dux agents add`: one of a project, `--fork`, `--standalone` or a pull
/// request says where the agent comes from. A pull request may also come with
/// a project, which then names where it goes.
#[derive(Args, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent command-line switches, each its own flag"
)]
#[command(group(
    clap::ArgGroup::new("source")
        .args(["project", "fork", "standalone", "new_folder", "from_pr"])
        .required(true)
        .multiple(true)
))]
pub(crate) struct AddAgentArgs {
    /// The project to create the agent in, on a new branch unless
    /// --from-pr or --from-worktree says otherwise. Not with --fork or
    /// --standalone.
    #[arg(long, value_name = "PROJECT", conflicts_with_all = ["fork", "standalone"])]
    pub project: Option<String>,
    /// The agent's name, which is also its branch's name in a project.
    #[arg(long)]
    pub name: Option<String>,
    /// Create the agent on the branch of that name that already exists. Not
    /// with --from-pr, --from-worktree, --fork or --standalone.
    #[arg(long, conflicts_with_all = ["from_pr", "from_worktree", "fork", "standalone"])]
    pub existing_branch: bool,
    /// Create the agent from this pull request: a number or its address with
    /// --project, or an address or owner/repo#123 alone, which clones the
    /// repository (or adds a checkout of it) when no project has it. Not with
    /// --from-worktree, --fork or --standalone.
    #[arg(
        long,
        value_name = "PR",
        conflicts_with_all = ["from_worktree", "fork", "standalone"]
    )]
    pub from_pr: Option<String>,
    /// The folder to clone the pull request's repository into, or the existing
    /// checkout of it to add as a project, when no project has it. By default
    /// the server's project-browser start folder plus the repository's name.
    /// Needs --from-pr, and not with --project.
    #[arg(
        long,
        value_name = "FOLDER",
        requires = "from_pr",
        conflicts_with = "project"
    )]
    pub path: Option<String>,
    /// Agree to a separate review copy of the pull request when its own branch
    /// cannot be used as it is (it has diverged, is checked out elsewhere, or
    /// could not be compared). Without this such a create is refused and
    /// nothing is made, because pushes from a copy land on the copy's branch
    /// and not on the pull request. Needs --from-pr.
    #[arg(long, requires = "from_pr")]
    pub review_copy: bool,
    /// Create the agent on this worktree the project already has. Needs
    /// --project.
    #[arg(long, value_name = "PATH", requires = "project")]
    pub from_worktree: Option<String>,
    /// Create a standalone agent in this folder of your own, with no project.
    /// Not with --fork.
    #[arg(long, value_name = "FOLDER", conflicts_with = "fork")]
    pub standalone: Option<String>,
    /// Create a standalone agent in a new folder dux creates for it, named
    /// after --name, in the standalone agents folder ([defaults]
    /// `standalone_agents_directory`). A name whose folder is already there is
    /// refused, except a folder dux created for a start that was interrupted:
    /// while it holds only its marker file and nothing uses it, it is used
    /// again. Needs --name.
    #[arg(
        long,
        requires = "name",
        conflicts_with_all = ["project", "fork", "standalone", "from_pr", "from_worktree", "existing_branch", "copy_uncommitted"]
    )]
    pub new_folder: bool,
    /// The provider a standalone agent runs (the global default otherwise).
    /// Not with --project, --fork or --from-pr.
    #[arg(long, value_name = "NAME", conflicts_with_all = ["project", "fork", "from_pr"])]
    pub provider: Option<String>,
    /// Fork this agent: a new worktree from its branch.
    #[arg(long, value_name = "AGENT")]
    pub fork: Option<String>,
    /// Copy the uncommitted changes of the project's checkout into the new
    /// worktree. Not with --from-pr, --from-worktree, --fork or --standalone.
    #[arg(long, conflicts_with_all = ["from_pr", "from_worktree", "fork", "standalone"])]
    pub copy_uncommitted: bool,
    #[command(flatten)]
    pub change: ChangeFlags,
}

/// `dux terminals add`: an agent's, a project's as a new row, a new tab of a
/// terminal row, or a standalone one when none is named.
#[derive(Args, Debug)]
pub(crate) struct AddTerminalArgs {
    /// Open it in this agent's worktree. Not with --project or --row.
    #[arg(long, value_name = "AGENT", conflicts_with_all = ["project", "row"])]
    pub agent: Option<String>,
    /// Open it at this project's root, as a new row. Not with --row.
    #[arg(long, value_name = "PROJECT", conflicts_with = "row")]
    pub project: Option<String>,
    /// Open it as a new tab of this terminal row: the row's id, or the id or
    /// name of a terminal in it. It opens where the row's terminals do.
    #[arg(long, value_name = "ROW")]
    pub row: Option<String>,
    #[command(flatten)]
    pub guarded: GuardedChangeFlags,
}

// ---------------------------------------------------------------------------
// resources
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
pub(crate) struct ProjectsCmd {
    #[command(subcommand)]
    pub command: ProjectsSub,
}

#[derive(Subcommand, Debug)]
pub(crate) enum ProjectsSub {
    /// List projects.
    #[command(visible_alias = "list")]
    Ls(ListFlags),
    /// Show one project.
    Show {
        /// A project's id or name; a name two projects share is refused with both ids.
        project: String,
    },
    /// Change a project's settings: the provider its new agents use, whether
    /// its agents may reopen when dux starts, and the startup command run in
    /// each new worktree.
    #[command(group(
        clap::ArgGroup::new("setting")
            .args([
                "provider",
                "inherit_provider",
                "auto_reopen",
                "no_auto_reopen",
                "startup_command",
                "no_startup_command",
            ])
            .required(true)
            .multiple(true)
    ))]
    Set {
        /// A project's id or name; a name two projects share is refused with both ids.
        project: String,
        /// The provider new agents in this project run.
        #[arg(long, value_name = "NAME", conflicts_with = "inherit_provider")]
        provider: Option<String>,
        /// Use the global default provider for new agents in this project.
        #[arg(long)]
        inherit_provider: bool,
        /// Allow this project's agents to reopen when dux starts; an agent
        /// reopens only while the global auto-reopen setting is on and the agent
        /// allows it.
        #[arg(long, conflicts_with = "no_auto_reopen")]
        auto_reopen: bool,
        /// Do not reopen this project's agents when dux starts.
        #[arg(long)]
        no_auto_reopen: bool,
        /// The command run in each new agent worktree before its provider
        /// starts.
        #[arg(long, value_name = "COMMAND", conflicts_with = "no_startup_command")]
        startup_command: Option<String>,
        /// Run no startup command in new agent worktrees.
        #[arg(long)]
        no_startup_command: bool,
        #[command(flatten)]
        confirm: ConfirmFlags,
    },
    /// Add a project from a path and print its id last.
    Add {
        /// The folder of the repository to add, on the machine dux runs on.
        path: String,
        /// The project's name (the folder's name by default).
        #[arg(long)]
        name: Option<String>,
        /// Check the repository's default branch out first.
        #[arg(long)]
        checkout_default: bool,
        /// Make a plain folder a git repository first, with a first commit.
        #[arg(long)]
        init: bool,
        #[command(flatten)]
        change: ChangeFlags,
    },
    /// Remove a project. Its agents' worktrees stay on disk unless
    /// --delete-worktrees is given.
    #[command(visible_alias = "remove")]
    Rm {
        /// A project's id or name; a name two projects share is refused with both ids.
        project: String,
        /// Also delete its agents and their worktrees.
        #[arg(long)]
        delete_worktrees: bool,
        #[command(flatten)]
        guarded: GuardedChangeFlags,
    },
    /// Switch a project's folder to another branch and make it the branch new
    /// agents start from. Asks first, naming the project and the branch, and
    /// prints how the checkout ended: git refuses a switch that would lose
    /// uncommitted changes in the folder, and a branch an agent has checked
    /// out cannot be the base.
    SetBase {
        /// A project's id or name; a name two projects share is refused with both ids.
        project: String,
        /// The branch to check out: a local branch, or one only origin has,
        /// which gets a local branch tracking it.
        branch: String,
        #[command(flatten)]
        guarded: GuardedChangeFlags,
    },
    /// The worktrees of a project.
    Worktrees {
        #[command(subcommand)]
        command: WorktreesSub,
    },
    /// The folders a worktree removal left behind.
    Leftovers {
        #[command(subcommand)]
        command: LeftoversSub,
    },
    /// The environment variables a project's agents and terminals start
    /// with, on top of the global ones.
    Env {
        #[command(subcommand)]
        command: ProjectEnvSub,
    },
    /// The startup command a project runs in each new worktree.
    Startup {
        #[command(subcommand)]
        command: ProjectStartupSub,
    },
    /// Place a project among projects.
    Move {
        /// A project's id or name; a name two projects share is refused with both ids.
        project: String,
        /// Where to: `top`, `bottom`, `up`, `down`, or a position counted from 1.
        #[arg(value_name = "TO", value_parser = parse_move_to)]
        to: dux_core::client::workspace::MoveTo,
        #[command(flatten)]
        change: ChangeFlags,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum ProjectEnvSub {
    /// List a project's variable names; values are printed only with --show.
    #[command(visible_alias = "list")]
    Ls {
        /// A project's id or name; a name two projects share is refused with both ids.
        project: String,
        /// Print the values too, which may be secrets.
        #[arg(long)]
        show: bool,
        #[command(flatten)]
        list: ListFlags,
    },
    /// Set one variable of a project, leaving its others as they are; the value
    /// is asked for without echo, or read from stdin, never taken as an
    /// argument. A name or value no agent could start with is refused before
    /// anything is saved, and so is a value with a line break, since the
    /// browser's and the terminal UI's editors hold one variable per line.
    /// Agents and terminals already running keep what they started with.
    Set {
        /// A project's id or name; a name two projects share is refused with both ids.
        project: String,
        /// The variable's name, for example `DATABASE_URL`.
        name: String,
        /// Read the value from standard input.
        #[arg(long)]
        stdin: bool,
        #[command(flatten)]
        confirm: ConfirmFlags,
    },
    /// Remove one variable of a project, leaving its others as they are. Asks
    /// first, naming the project and the variable.
    #[command(visible_alias = "remove")]
    Rm {
        /// A project's id or name; a name two projects share is refused with both ids.
        project: String,
        /// The variable's name, as `dux projects env ls` lists it.
        name: String,
        #[command(flatten)]
        confirm: ConfirmFlags,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum ProjectStartupSub {
    /// Print the newest log of the project's startup command, from any of its
    /// agents' worktrees.
    Logs {
        /// A project's id or name; a name two projects share is refused with both ids.
        project: String,
        #[command(flatten)]
        pick: StartupLogFlags,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum WorktreesSub {
    /// List a project's worktrees.
    #[command(visible_alias = "list")]
    Ls {
        /// A project's id or name; a name two projects share is refused with both ids.
        project: String,
        #[command(flatten)]
        list: ListFlags,
    },
    /// Remove one of a project's worktrees that no agent has, with everything
    /// in its folder. Asks first, naming the project, the folder and the
    /// branch, and says what happens to the branch. With neither
    /// --delete-branch nor --keep-branch, the branch is kept, because the
    /// worktree manager cannot tell who made the branch of a worktree no agent
    /// has. A worktree an agent is using is refused: delete the agent instead.
    /// A worktree you made is refused too, since dux never removes one, and so
    /// is one dux made for another project or outside its worktrees directory.
    #[command(visible_alias = "remove")]
    Rm {
        /// A project's id or name; a name two projects share is refused with both ids.
        project: String,
        /// The worktree: its folder's whole path, the folder's name, or its
        /// branch, as `dux projects worktrees ls` lists them.
        worktree: String,
        /// Delete the worktree's branch too. git refuses a branch another
        /// worktree has checked out, and the output says so.
        #[arg(long, conflicts_with = "keep_branch")]
        delete_branch: bool,
        /// Keep the worktree's branch.
        #[arg(long)]
        keep_branch: bool,
        #[command(flatten)]
        confirm: ConfirmFlags,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum LeftoversSub {
    /// List the folders a worktree removal left behind, with the branches each
    /// keeps, who made them, and whether dux can delete them.
    #[command(visible_alias = "list")]
    Ls {
        /// A project's id or name; a name two projects share is refused with both ids.
        project: String,
        #[command(flatten)]
        list: ListFlags,
    },
    /// Delete one left-over folder, with everything in it. Asks first, naming
    /// the folder and every branch it deletes, and saying which of them dux
    /// did not create; no branch is deleted unless asked for. When dux declines
    /// (something uses the folder, or it is not one dux left), its reason is
    /// printed and nothing is deleted.
    #[command(visible_alias = "remove")]
    Rm {
        /// A project's id or name; a name two projects share is refused with both ids.
        project: String,
        /// The folder: its whole path, its name, or a branch it keeps, as
        /// `dux projects leftovers ls` lists them.
        folder: String,
        /// Delete this branch the folder keeps too, whoever made it; repeat it
        /// for each one.
        #[arg(
            long = "delete-branch",
            value_name = "NAME",
            conflicts_with = "delete_branches"
        )]
        delete_branch: Vec<String>,
        /// Delete every branch the folder keeps that dux created and can
        /// delete. A branch dux did not create, or whose origin it does not
        /// know, is kept unless named with --delete-branch.
        #[arg(long)]
        delete_branches: bool,
        #[command(flatten)]
        confirm: ConfirmFlags,
    },
}

#[derive(Args, Debug)]
pub(crate) struct AgentsCmd {
    #[command(subcommand)]
    pub command: AgentsSub,
}

#[derive(Subcommand, Debug)]
pub(crate) enum AgentsSub {
    /// List agents.
    #[command(visible_alias = "list")]
    Ls {
        /// Only the agents of this project.
        #[arg(long, value_name = "PROJECT")]
        project: Option<String>,
        /// Print only each agent's id and the folder it works in.
        #[arg(long)]
        worktrees: bool,
        #[command(flatten)]
        list: ListFlags,
    },
    /// Show one agent.
    Show {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
    },
    /// Rename an agent. With --rename-branch its git branch takes the new
    /// name too, and the question warns when the branch has a pushed copy or
    /// an open pull request that keeps the old name.
    Rename {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// The new name; it follows the same rules as a branch name.
        #[arg(value_parser = parse_agent_name)]
        name: String,
        /// Rename the agent's git branch to the new name as well.
        #[arg(long)]
        rename_branch: bool,
        #[command(flatten)]
        guarded: GuardedChangeFlags,
    },
    /// Change an agent's settings: the provider it runs and whether it may
    /// reopen when dux starts. A provider change takes effect when the agent
    /// next starts; a running agent keeps its current provider.
    #[command(group(
        clap::ArgGroup::new("setting")
            .args(["provider", "auto_reopen", "no_auto_reopen"])
            .required(true)
            .multiple(true)
    ))]
    Set {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// The provider the agent runs.
        #[arg(long, value_name = "NAME")]
        provider: Option<String>,
        /// Allow this agent to reopen when dux starts; it reopens only while the
        /// global auto-reopen setting is on and its project allows it.
        #[arg(long, conflicts_with = "no_auto_reopen")]
        auto_reopen: bool,
        /// Do not reopen this agent when dux starts.
        #[arg(long)]
        no_auto_reopen: bool,
        #[command(flatten)]
        guarded: GuardedConfirmFlags,
    },
    /// Create an agent and print its id last.
    Add(AddAgentArgs),
    /// Delete an agent. With no branch flag, only the branch dux made for the
    /// agent goes with the worktree, and only while dux can prove it is still
    /// that branch; every other branch is kept. With no folder flag, a
    /// standalone agent's folder goes only when dux created it and no other
    /// agent uses it.
    #[command(visible_alias = "remove")]
    Rm {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// Also remove the agent's worktree.
        #[arg(long)]
        delete_worktree: bool,
        /// Delete the standalone agent's folder too, with everything in it.
        /// Only a folder dux created for the agent can be: for a folder you
        /// chose the delete is refused. With neither --delete-folder nor
        /// --keep-folder, a folder dux created goes and a folder you chose
        /// stays. A folder another agent still uses always stays. Not with
        /// --keep-folder or --delete-worktree.
        #[arg(long, conflicts_with_all = ["keep_folder", "delete_worktree"])]
        delete_folder: bool,
        /// Keep the standalone agent's folder, even one dux created for it.
        #[arg(long)]
        keep_folder: bool,
        /// Delete the branch its worktree is on, at the commit it points at
        /// now. Needs --delete-worktree: git will not delete a branch a
        /// worktree still has checked out. Not with --keep-branch.
        #[arg(long, conflicts_with = "keep_branch", requires = "delete_worktree")]
        delete_branch: bool,
        /// Keep the branch its worktree is on. With --delete-worktree, the
        /// other branches it has been on are still decided as the delete
        /// dialog would tick them, unless --keep-other-branches or
        /// --delete-other-branches says otherwise.
        #[arg(long)]
        keep_branch: bool,
        /// Delete every other branch its worktree has been on, each at the
        /// commit it points at now. Needs --delete-worktree, and not with
        /// --keep-other-branches.
        #[arg(
            long,
            conflicts_with = "keep_other_branches",
            requires = "delete_worktree"
        )]
        delete_other_branches: bool,
        /// Keep every other branch its worktree has been on. With
        /// --delete-worktree, the branch it is on now is still decided as the
        /// delete dialog would tick it, unless --keep-branch or
        /// --delete-branch says otherwise.
        #[arg(long)]
        keep_other_branches: bool,
        #[command(flatten)]
        guarded: GuardedChangeFlags,
    },
    /// Stop everything an agent runs. Its programs are asked to shut down and
    /// given the configured grace to do it, unless --force is given.
    Stop(StopArgs),
    /// Start an agent, picking its conversation back up when its provider can.
    Start(StartArgs),
    /// Recreate an agent's working copy whose folder is gone, by checking its
    /// branch out again at the same path. dux looks at the folder first, and a
    /// folder that is there is refused. A recreate is also refused for an
    /// agent in a worktree you made or in a standalone folder. It is refused
    /// once dux has found a folder at that path that it cannot confirm is the
    /// one it made. It is refused when dux has no live record of the worktree
    /// it made there. It is refused while git still registers a worktree there
    /// that is locked, or that is on a branch dux cannot show it created for
    /// the agent. Asks first, naming the agent, the folder and the branch, and
    /// prints how the checkout ended.
    Recreate(RecreateArgs),
    /// The startup command of an agent's project, as it runs in the agent's
    /// worktree.
    Startup {
        #[command(subcommand)]
        command: AgentStartupSub,
    },
    /// An agent's provider tabs.
    Tabs {
        #[command(subcommand)]
        command: TabsSub,
    },
    /// An agent's pull requests: the ones dux found on the branches its
    /// worktree has been on, and the ones you attached from any repository.
    Prs {
        #[command(subcommand)]
        command: PrsSub,
    },
    /// Place an agent in the sidebar, among the agents and terminal rows a
    /// person sees. It switches the sidebar's sort to your own manual order; a
    /// move that changes nothing says so and leaves the sort alone. Positions
    /// count every row the sidebar shows, and the agents that are not running
    /// count in their group at the bottom even when you have folded it away.
    /// `top` and `bottom` go as far as the sidebar can show the agent, so a
    /// running agent stays above the ones that are not; `up` and `down` move it
    /// one place the sidebar can show, past the next row you see. A position it
    /// cannot show the agent at is refused, naming the ones it can.
    Move {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// Where to: `top`, `bottom`, `up`, `down`, or a position counted from 1
        /// among every agent and terminal row the sidebar shows.
        #[arg(value_name = "TO", value_parser = parse_move_to)]
        to: dux_core::client::workspace::MoveTo,
        #[command(flatten)]
        change: ChangeFlags,
    },
    /// Choose how the sidebar sorts the agents and terminal rows it shows.
    Sort {
        /// The order to sort by: `active` (working and needs-attention rows
        /// first), `updated`, `created`, `name` (A to Z), `name_desc` (Z to A),
        /// or `manual` (the order you placed the rows in by hand).
        #[arg(value_enum)]
        mode: AgentSortArg,
        #[command(flatten)]
        change: ChangeFlags,
    },
}

/// `dux agents stop`.
#[derive(Args, Debug)]
pub(crate) struct StopArgs {
    /// An agent's id or name; a name two agents share is refused with both ids.
    pub agent: String,
    /// End every program the agent runs at once, without waiting for them
    /// to shut down. Whatever they were doing is cut off.
    #[arg(long)]
    pub force: bool,
    #[command(flatten)]
    pub guarded: GuardedChangeFlags,
}

impl StopArgs {
    /// Whether `--force` asks for the stop that ends everything at once.
    pub(crate) fn force(&self) -> dux_core::client::workspace::Force {
        if self.force {
            dux_core::client::workspace::Force::Forced
        } else {
            dux_core::client::workspace::Force::Polite
        }
    }
}

/// `dux agents start`.
#[derive(Args, Debug)]
pub(crate) struct StartArgs {
    /// An agent's id or name; a name two agents share is refused with both ids.
    pub agent: String,
    /// End the provider if it is running and start it fresh, without
    /// resuming its conversation.
    #[arg(long)]
    pub force: bool,
    #[command(flatten)]
    pub guarded: GuardedChangeFlags,
}

impl StartArgs {
    /// Whether `--force` asks for a fresh start without the conversation.
    pub(crate) fn force(&self) -> dux_core::client::workspace::Force {
        if self.force {
            dux_core::client::workspace::Force::Forced
        } else {
            dux_core::client::workspace::Force::Polite
        }
    }
}

/// `dux agents recreate`.
#[derive(Args, Debug)]
pub(crate) struct RecreateArgs {
    /// An agent's id or name; a name two agents share is refused with both ids.
    pub agent: String,
    /// Also stop the agent's running tabs whose program cannot follow the
    /// recreated folder, and start them again once it is back.
    #[arg(long)]
    pub restart_tabs: bool,
    #[command(flatten)]
    pub guarded: GuardedChangeFlags,
}

impl RecreateArgs {
    /// Whether `--restart-tabs` asks for the running tabs to be restarted.
    pub(crate) fn restart(&self) -> dux_core::client::workspace::RestartTabs {
        if self.restart_tabs {
            dux_core::client::workspace::RestartTabs::Restart
        } else {
            dux_core::client::workspace::RestartTabs::Leave
        }
    }
}

#[derive(Subcommand, Debug)]
pub(crate) enum AgentStartupSub {
    /// Run the project's startup command again in an agent's worktree, and
    /// print how the run ended. Its output goes to the agent's startup command
    /// logs. With --no-wait it prints the operation id, and says on standard
    /// error that the run started and how to read its log.
    Rerun {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        #[command(flatten)]
        guarded: GuardedChangeFlags,
    },
    /// Print the newest log of the startup command in an agent's worktree. A
    /// standalone agent has no startup command, so it has no logs.
    Logs {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        #[command(flatten)]
        pick: StartupLogFlags,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum PrsSub {
    /// List an agent's pull requests in its order, the one its banner shows
    /// first, then the hidden ones. Each row's id is the pull request's link,
    /// which every other `prs` command accepts.
    #[command(visible_alias = "list")]
    Ls {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        #[command(flatten)]
        list: ListFlags,
    },
    /// Attach a pull request to an agent, beside the ones it has. It can come
    /// from any repository, and stays until you detach it.
    Attach {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// The pull request: its link, `owner/repo#123`, or (for a project
        /// agent) just `123` or `'#123'`, quoted since a shell reads a word
        /// starting with `#` as a comment. A standalone agent has no
        /// repository of its own, so a bare number is refused.
        #[arg(value_name = "REF")]
        reference: String,
        #[command(flatten)]
        change: ChangeFlags,
    },
    /// Detach a pull request you attached. One dux also found on the agent's
    /// branches stays in the list, as found.
    Detach {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// One of the agent's pull requests: its link, `owner/repo#123`, or
        /// just `123` (or `'#123'`, quoted, since a shell reads a word starting
        /// with `#` as a comment); a number two of them share is refused with
        /// both links.
        #[arg(value_name = "REF")]
        reference: String,
        #[command(flatten)]
        change: ChangeFlags,
    },
    /// Hide a pull request dux found, until you unhide it. It keeps its place
    /// in your own order.
    Hide {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// One of the agent's pull requests: its link, `owner/repo#123`, or
        /// just `123` (or `'#123'`, quoted, since a shell reads a word starting
        /// with `#` as a comment); a number two of them share is refused with
        /// both links.
        #[arg(value_name = "REF")]
        reference: String,
        #[command(flatten)]
        change: ChangeFlags,
    },
    /// Show a hidden pull request again, in the place it had.
    Unhide {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// One of the agent's pull requests: its link, `owner/repo#123`, or
        /// just `123` (or `'#123'`, quoted, since a shell reads a word starting
        /// with `#` as a comment); a number two of them share is refused with
        /// both links.
        #[arg(value_name = "REF")]
        reference: String,
        #[command(flatten)]
        change: ChangeFlags,
    },
    /// Choose how an agent's pull requests are ordered. Your own order is kept
    /// while the order is automatic, so choosing `manual` again brings it back.
    Sort {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// `auto` (or `automatic`): open, draft, merged, closed, newest first.
        /// `manual`: your own order, with pull requests found later after the
        /// ones you placed.
        #[arg(value_enum)]
        mode: PrSortArg,
        #[command(flatten)]
        change: ChangeFlags,
    },
    /// Move one of an agent's shown pull requests in its order. A move made
    /// while the order is automatic switches to your own order, starting from
    /// the order it was in, and replaces any order you had saved.
    Move {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// One of the agent's pull requests: its link, `owner/repo#123`, or
        /// just `123` (or `'#123'`, quoted, since a shell reads a word starting
        /// with `#` as a comment); a number two of them share is refused with
        /// both links.
        #[arg(value_name = "REF")]
        reference: String,
        /// Where to: `top`, `up`, `down`, or a position counted from 1.
        #[arg(value_name = "TO", value_parser = parse_move_target)]
        to: dux_core::wire::PullRequestMove,
        #[command(flatten)]
        change: ChangeFlags,
    },
    /// List every branch a project agent's worktree has been on, the one
    /// checked out now first and the rest newest first, with the names each
    /// had before a rename and its pull requests, then the pull requests that
    /// are on none of them: the ones you attached, and any dux found on a
    /// branch not listed. Refused for a standalone agent.
    Branches {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        #[command(flatten)]
        list: ListFlags,
    },
}

/// The orders `dux agents prs sort` chooses between.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum PrSortArg {
    /// Open, draft, merged, closed, newest first.
    #[value(alias = "automatic")]
    Auto,
    /// Your own order.
    Manual,
}

impl From<PrSortArg> for dux_core::wire::PullRequestSort {
    fn from(arg: PrSortArg) -> Self {
        match arg {
            PrSortArg::Auto => Self::Automatic,
            PrSortArg::Manual => Self::Manual,
        }
    }
}

/// A name a rename can use: not empty, since an empty name cannot be a branch.
fn parse_agent_name(text: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err(
            "An agent name cannot be empty. Type the name to rename the agent to.".to_string(),
        );
    }
    Ok(text.to_string())
}

/// `top`, `up`, `down`, or a position counted from 1.
fn parse_move_target(text: &str) -> Result<dux_core::wire::PullRequestMove, String> {
    use dux_core::wire::{PullRequestMove, PullRequestMoveNamed};
    match text {
        "top" => Ok(PullRequestMove::Named(PullRequestMoveNamed::Top)),
        "up" => Ok(PullRequestMove::Named(PullRequestMoveNamed::Up)),
        "down" => Ok(PullRequestMove::Named(PullRequestMoveNamed::Down)),
        _ => match text.parse::<usize>() {
            Ok(position) if position >= 1 => Ok(PullRequestMove::Position(position)),
            _ => Err("use top, up, down, or a position counted from 1".to_string()),
        },
    }
}

/// The orders `dux agents sort` chooses between, each exactly as the engine
/// spells it.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum AgentSortArg {
    /// Working and needs-attention rows first, then the most recently updated.
    Active,
    /// Most recently updated first.
    Updated,
    /// Most recently created first.
    Created,
    /// By name, A to Z.
    Name,
    /// By name, Z to A.
    #[value(name = "name_desc")]
    NameDesc,
    /// The order you placed the rows in by hand.
    Manual,
}

impl AgentSortArg {
    /// The name the parser accepts for this mode, which is what the dux is sent.
    pub(crate) fn name(self) -> String {
        self.to_possible_value()
            .expect("no sort mode is skipped")
            .get_name()
            .to_string()
    }
}

/// `top`, `bottom`, `up`, `down`, or a position counted from 1.
fn parse_move_to(text: &str) -> Result<dux_core::client::workspace::MoveTo, String> {
    use dux_core::client::workspace::MoveTo;
    match text {
        "top" => Ok(MoveTo::Top),
        "bottom" => Ok(MoveTo::Bottom),
        "up" => Ok(MoveTo::Up),
        "down" => Ok(MoveTo::Down),
        _ => text
            .parse::<std::num::NonZeroUsize>()
            .map(MoveTo::Position)
            .map_err(|_| "use top, bottom, up, down, or a position counted from 1".to_string()),
    }
}

#[derive(Subcommand, Debug)]
pub(crate) enum TabsSub {
    /// List an agent's tabs.
    #[command(visible_alias = "list")]
    Ls {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        #[command(flatten)]
        list: ListFlags,
    },
    /// Add a tab to an agent.
    Add {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// The provider the tab runs (the project's by default).
        #[arg(long, value_name = "NAME")]
        provider: Option<String>,
        #[command(flatten)]
        guarded: GuardedChangeFlags,
    },
    /// Close a tab. A tab already closing, whose program has not exited yet, is
    /// force-stopped at once.
    #[command(visible_alias = "remove")]
    Rm {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// A tab's id or the label the tab strip shows it under.
        tab: String,
        #[command(flatten)]
        guarded: GuardedChangeFlags,
    },
    /// Change the provider one tab runs. It takes effect when the tab next
    /// starts; a running tab keeps its current provider until then.
    Set {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// A tab's id or the label the tab strip shows it under.
        tab: String,
        /// The provider the tab runs.
        #[arg(long, value_name = "NAME")]
        provider: String,
        #[command(flatten)]
        guarded: GuardedConfirmFlags,
    },
    /// Start a tab.
    Start {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// A tab's id or the label the tab strip shows it under.
        tab: String,
        #[command(flatten)]
        guarded: GuardedChangeFlags,
    },
    /// Stop a tab.
    Stop {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// A tab's id or the label the tab strip shows it under.
        tab: String,
        #[command(flatten)]
        guarded: GuardedChangeFlags,
    },
    /// Make a tab the agent's first tab: the one that starts and resumes the
    /// agent, whose provider becomes the agent's. Nothing restarts.
    MakeFirst {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// A tab's id or the label the tab strip shows it under.
        tab: String,
        #[command(flatten)]
        guarded: GuardedChangeFlags,
    },
    /// Move a tab among an agent's tabs.
    Move {
        /// An agent's id or name; a name two agents share is refused with both ids.
        agent: String,
        /// A tab's id or the label the tab strip shows it under.
        tab: String,
        /// Where to: `top`, `bottom`, `up`, `down`, or a position counted from 1.
        #[arg(value_name = "TO", value_parser = parse_move_to)]
        to: dux_core::client::workspace::MoveTo,
        #[command(flatten)]
        guarded: GuardedChangeFlags,
    },
}

#[derive(Args, Debug)]
pub(crate) struct TerminalsCmd {
    #[command(subcommand)]
    pub command: TerminalsSub,
}

#[derive(Subcommand, Debug)]
pub(crate) enum TerminalsSub {
    /// List terminals.
    #[command(visible_alias = "list")]
    Ls(ListFlags),
    /// Open a terminal and print its id last: in an agent's worktree, at a
    /// project's root as a new row, as a new tab of a terminal row with --row,
    /// or a standalone one when none is named.
    Add(AddTerminalArgs),
    /// Close a terminal, or with --row the whole terminal row it is a tab of. A
    /// terminal already closing, whose shell has not exited yet, is force-stopped
    /// at once, and so are the tabs of a row already closing.
    #[command(visible_alias = "remove")]
    Rm {
        /// A terminal's id or its name in the list; a name two terminals share is
        /// refused with both ids. With --row, a terminal row's id works too.
        terminal: String,
        /// Close the whole terminal row, every tab of it, not one terminal.
        #[arg(long)]
        row: bool,
        #[command(flatten)]
        guarded: GuardedChangeFlags,
    },
    /// Place a project or standalone terminal row in the sidebar, among the
    /// agents and the other terminal rows. It switches the sidebar's sort to
    /// your own manual order; a move that changes nothing says so and leaves
    /// the sort alone. Positions count every row the sidebar shows, and the
    /// agents that are not running count in their group at the bottom even
    /// when you have folded it away. `top` and `bottom` go as far as the sidebar
    /// can show the row; `up` and `down` move it one place the sidebar can show,
    /// past the next row you see. A position it cannot show the row at is
    /// refused, naming the ones it can.
    Move {
        /// A terminal's id or the label the terminal list shows it under; a
        /// terminal row's id works too, for a row with several tabs.
        terminal: String,
        /// Where to: `top`, `bottom`, `up`, `down`, or a position counted from 1.
        #[arg(value_name = "TO", value_parser = parse_move_to)]
        to: dux_core::client::workspace::MoveTo,
        #[command(flatten)]
        change: ChangeFlags,
    },
}

#[derive(Args, Debug)]
pub(crate) struct ProvidersCmd {
    #[command(subcommand)]
    pub command: ProvidersSub,
}

#[derive(Subcommand, Debug)]
pub(crate) enum ProvidersSub {
    /// List the providers, built-in and your own.
    #[command(visible_alias = "list")]
    Ls(ListFlags),
    /// Show one provider and the command it runs.
    Show {
        /// The provider's name, as `dux providers ls` lists it.
        name: String,
    },
    /// Add a provider: a program dux runs for agents. Settings not given take
    /// their defaults.
    Add(AddProviderArgs),
    /// Change one or more settings of a provider, built-in ones included;
    /// settings not given stay as they are, and --arg or --resume-arg replaces
    /// the whole list it names.
    Edit(EditProviderArgs),
    /// Rename a provider of your own. The default for new agents moves to the
    /// new name with it. With dux running, so does every project, agent and tab
    /// that uses it; with dux stopped, only the projects in config.toml do, and
    /// agents and tabs keep the old name until a running dux changes them.
    Rename {
        /// The provider's name now.
        name: String,
        /// Its new name: ASCII letters, digits, hyphens and underscores.
        new_name: String,
        #[command(flatten)]
        guarded: ProviderGuardFlags,
    },
    /// Remove a provider of your own. With dux running, every project, agent
    /// and tab that uses it moves to the default provider for new agents, and
    /// a running one keeps it until it restarts; with dux stopped, only the
    /// projects in config.toml move, and agents and tabs keep the removed name
    /// until a running dux changes them.
    #[command(visible_alias = "remove")]
    Rm {
        /// The provider's name, as `dux providers ls` lists it.
        name: String,
        /// The provider that becomes the default for new agents. Required when
        /// the one removed is the default.
        #[arg(long, value_name = "PROVIDER")]
        default: Option<String>,
        #[command(flatten)]
        guarded: ProviderGuardFlags,
    },
    /// Make a provider the default for new agents.
    SetDefault {
        /// The provider's name, as `dux providers ls` lists it.
        name: String,
        #[command(flatten)]
        confirm: ConfirmFlags,
    },
}

/// [`ConfirmFlags`] for a provider change that moves what agents use.
#[derive(Args, Debug)]
pub(crate) struct ProviderGuardFlags {
    #[command(flatten)]
    pub confirm: ConfirmFlags,
    /// Go ahead even though another device is driving an agent that uses the
    /// provider, or lost its connection while driving it.
    #[arg(long)]
    pub dangerously_ignore_connected: bool,
}

/// The words `--cli` takes: `auto`, then every CLI dux knows.
fn cli_choices() -> clap::builder::PossibleValuesParser {
    clap::builder::PossibleValuesParser::new(
        std::iter::once("auto").chain(
            dux_core::known_cli::KnownCli::ALL
                .iter()
                .copied()
                .map(dux_core::known_cli::KnownCli::as_str),
        ),
    )
}

/// The settings `dux providers add` and `dux providers edit` take.
#[derive(Args, Debug)]
pub(crate) struct ProviderSettingsArgs {
    /// An argument every launch passes to the program; repeat it for each, in
    /// order.
    #[arg(long = "arg", value_name = "ARG", allow_hyphen_values = true)]
    pub args: Vec<String>,
    /// Pass the program no arguments. Not with --arg.
    #[arg(long, conflicts_with = "args")]
    pub no_args: bool,
    /// An argument added when dux resumes an earlier conversation; repeat it
    /// for each, in order.
    #[arg(long = "resume-arg", value_name = "ARG", allow_hyphen_values = true)]
    pub resume_args: Vec<String>,
    /// Resume with no added arguments, for a program that cannot resume a
    /// conversation. Not with --resume-arg.
    #[arg(long, conflicts_with = "resume_args")]
    pub no_resume_args: bool,
    /// How long, in milliseconds, a resumed launch may show nothing before dux
    /// stops it and starts a fresh conversation; 0 waits as long as it takes.
    #[arg(long, value_name = "MS")]
    pub resume_wait_timeout: Option<u64>,
    /// The hint dux shows when the program is not found, such as how to
    /// install it.
    #[arg(long, value_name = "TEXT")]
    pub install_hint: Option<String>,
    /// Show no install hint. Not with --install-hint.
    #[arg(long, conflicts_with = "install_hint")]
    pub no_install_hint: bool,
    /// Whether scrolling in the agent pane goes to the program; auto sends it
    /// there when the program asks for the mouse or owns the whole screen.
    #[arg(long, value_name = "WHEN", value_parser = ["auto", "always"])]
    pub forward_scroll: Option<String>,
    /// How the web UI writes the path of a file dropped or pasted into the
    /// program's prompt.
    #[arg(
        long,
        value_name = "FORMAT",
        value_parser = ["bare", "single_quoted", "double_quoted", "backslash_escaped"]
    )]
    pub file_drop_paste: Option<String>,
    /// The CLI the program runs, for a wrapper whose name is not the CLI's:
    /// dux asks it for its version and builds the command line itself. auto
    /// lets the program's file name decide.
    #[arg(
        long,
        value_name = "CLI",
        value_parser = cli_choices()
    )]
    pub cli: Option<String>,
    /// Whether each tab of a CLI dux knows keeps its own conversation; with no,
    /// the CLI runs like any other command.
    #[arg(long, value_name = "YES_OR_NO", value_parser = ["yes", "no"])]
    pub track_conversations: Option<String>,
    /// Whether dux shows the status each tab's CLI reports (working, needs you,
    /// failed, idle); with no, it keeps the status it works out from the screen.
    /// Applies to a tab at its next start.
    #[arg(long, value_name = "YES_OR_NO", value_parser = ["yes", "no"])]
    pub track_status: Option<String>,
    /// Codex only: whether dux passes Codex its conversation hook, which Codex
    /// asks once to approve; yes after a decline makes Codex ask again.
    #[arg(long, value_name = "YES_OR_NO", value_parser = ["yes", "no"])]
    pub approval_hook: Option<String>,
}

impl ProviderSettingsArgs {
    /// The settings given, with `command` as the program to run.
    pub(crate) fn settings(
        &self,
        command: Option<String>,
    ) -> dux_core::client::providers::Settings {
        let list =
            |given: &[String], none: bool| (none || !given.is_empty()).then(|| given.to_vec());
        dux_core::client::providers::Settings {
            command,
            args: list(&self.args, self.no_args),
            resume_args: list(&self.resume_args, self.no_resume_args),
            resume_wait_timeout_ms: self.resume_wait_timeout,
            install_hint: if self.no_install_hint {
                Some(None)
            } else {
                self.install_hint.clone().map(Some)
            },
            forward_scroll: self.forward_scroll.as_deref().map(|when| {
                if when == "always" {
                    dux_core::config::ScrollForwarding::Always
                } else {
                    dux_core::config::ScrollForwarding::Auto
                }
            }),
            file_drop_paste: self.file_drop_paste.clone(),
            cli: self
                .cli
                .as_deref()
                .map(|cli| (cli != "auto").then(|| cli.to_string())),
            track_conversations: self
                .track_conversations
                .as_deref()
                .map(|answer| answer == "yes"),
            track_status: self.track_status.as_deref().map(|answer| answer == "yes"),
            approval_hook: self.approval_hook.as_deref().map(|answer| answer == "yes"),
        }
    }
}

/// `dux providers add`.
#[derive(Args, Debug)]
pub(crate) struct AddProviderArgs {
    /// The new provider's name: ASCII letters, digits, hyphens and underscores.
    pub name: String,
    /// The program dux runs for it, found on PATH or given as a path.
    #[arg(long, value_name = "PROGRAM")]
    pub command: String,
    #[command(flatten)]
    pub settings: ProviderSettingsArgs,
    #[command(flatten)]
    pub confirm: ConfirmFlags,
}

/// `dux providers edit`: at least one setting, or --restore-shipped.
#[derive(Args, Debug)]
#[command(group(
    clap::ArgGroup::new("setting")
        .args([
            "command",
            "restore_shipped",
            "args",
            "no_args",
            "resume_args",
            "no_resume_args",
            "resume_wait_timeout",
            "install_hint",
            "no_install_hint",
            "forward_scroll",
            "file_drop_paste",
            "cli",
            "track_conversations",
            "track_status",
            "approval_hook",
        ])
        .required(true)
        .multiple(true)
))]
pub(crate) struct EditProviderArgs {
    /// The provider's name, as `dux providers ls` lists it.
    pub name: String,
    /// The program dux runs for it, found on PATH or given as a path.
    #[arg(long, value_name = "PROGRAM")]
    pub command: Option<String>,
    /// Put back every setting of a built-in provider as dux ships it; any
    /// other setting given is then applied on top.
    #[arg(long)]
    pub restore_shipped: bool,
    #[command(flatten)]
    pub settings: ProviderSettingsArgs,
    #[command(flatten)]
    pub confirm: ConfirmFlags,
}

#[derive(Args, Debug)]
pub(crate) struct MacrosCmd {
    #[command(subcommand)]
    pub command: MacrosSub,
}

#[derive(Subcommand, Debug)]
pub(crate) enum MacrosSub {
    /// List the macros.
    #[command(visible_alias = "list")]
    Ls(ListFlags),
    /// Show one macro by name.
    Show {
        /// The macro's name, as `dux macros ls` lists it.
        name: String,
    },
    /// Add a macro, or replace the one with that name.
    Add {
        /// The macro's name; an existing macro with this name is replaced.
        name: String,
        /// The text the macro types.
        text: String,
        /// Where the macro is offered: in agents, terminals, or both.
        #[arg(long, default_value = "agent", value_parser = ["agent", "terminal", "both"])]
        surface: String,
        #[command(flatten)]
        change: ChangeFlags,
    },
    /// Remove a macro.
    #[command(visible_alias = "remove")]
    Rm {
        /// The macro's name, as `dux macros ls` lists it.
        name: String,
        #[command(flatten)]
        change: ChangeFlags,
    },
}

#[derive(Args, Debug)]
pub(crate) struct KeysCmd {
    #[command(subcommand)]
    pub command: KeysSub,
}

#[derive(Subcommand, Debug)]
pub(crate) enum KeysSub {
    /// List every action the terminal UI binds and the keys it uses, yours or
    /// the default.
    #[command(visible_alias = "list")]
    Ls(ListFlags),
}

#[derive(Args, Debug)]
pub(crate) struct ThemesCmd {
    #[command(subcommand)]
    pub command: ThemesSub,
}

#[derive(Subcommand, Debug)]
pub(crate) enum ThemesSub {
    /// List the themes dux can load, marking the one ui.theme names.
    #[command(visible_alias = "list")]
    Ls(ListFlags),
}

#[derive(Args, Debug)]
pub(crate) struct EnvCmd {
    #[command(subcommand)]
    pub command: EnvSub,
}

#[derive(Subcommand, Debug)]
pub(crate) enum EnvSub {
    /// List the variables.
    #[command(visible_alias = "list")]
    Ls {
        /// Print the values too, which may be secrets.
        #[arg(long)]
        show: bool,
        #[command(flatten)]
        list: ListFlags,
    },
    /// Set a variable; the value is asked for, or read from stdin.
    Set {
        /// The variable's name, for example `GITHUB_TOKEN`.
        name: String,
        /// Read the value from standard input.
        #[arg(long)]
        stdin: bool,
        #[command(flatten)]
        change: ChangeFlags,
    },
    /// Remove a variable.
    #[command(visible_alias = "remove")]
    Rm {
        /// The variable's name, as `dux env ls` lists it.
        name: String,
        #[command(flatten)]
        change: ChangeFlags,
    },
}

#[derive(Args, Debug)]
pub(crate) struct RemoteCmd {
    #[command(subcommand)]
    pub command: RemoteSub,
}

#[derive(Subcommand, Debug)]
pub(crate) enum RemoteSub {
    /// Save a remote under a name.
    Add {
        /// The name to save the remote under, used with --remote.
        name: String,
        /// The address of the remote dux's web UI, for example
        /// `https://box.tailnet-name.ts.net`.
        url: String,
        /// Allow plain http:// to an address that is neither this machine nor
        /// a Tailscale address. The password then crosses the network
        /// unencrypted, and every login says so.
        #[arg(long)]
        insecure: bool,
    },
    /// List saved remotes.
    #[command(visible_alias = "list")]
    Ls(ListFlags),
    /// Forget a saved remote.
    #[command(visible_alias = "remove")]
    Rm {
        /// The saved remote's name, as `dux remote ls` lists it.
        name: String,
    },
    /// Choose, or with --unset clear, the remote used when none is named.
    Default {
        /// The saved remote's name, as `dux remote ls` lists it. Needed unless
        /// --unset is given.
        #[arg(required_unless_present = "unset")]
        name: Option<String>,
        /// Clear the default remote. Not with a name.
        #[arg(long, conflicts_with = "name")]
        unset: bool,
    },
    /// Sign in to a remote (the selected one when no name is given).
    Login {
        /// The saved remote's name (the selected one when left out).
        name: Option<String>,
        /// Read the password from standard input instead of asking for it.
        #[arg(long)]
        stdin: bool,
    },
    /// Sign out of a remote (the selected one when no name is given).
    Logout {
        /// The saved remote's name (the selected one when left out).
        name: Option<String>,
    },
}

#[derive(Args, Debug)]
pub(crate) struct OperationsCmd {
    #[command(subcommand)]
    pub command: OperationsSub,
}

#[derive(Subcommand, Debug)]
pub(crate) enum OperationsSub {
    /// Show where a change stands.
    Show {
        /// The operation id a change printed when it started.
        id: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("dux").chain(args.iter().copied()))
    }

    fn server(args: &[&str]) -> ServerCmd {
        let mut all = vec!["server"];
        all.extend_from_slice(args);
        match parse(&all).expect("parses").command {
            Some(Command::Server(s)) => s,
            other => panic!("expected server, got {other:?}"),
        }
    }

    fn error_text(args: &[&str]) -> String {
        parse(args).expect_err("must not parse").to_string()
    }

    #[test]
    fn bare_dux_has_no_command() {
        assert!(parse(&[]).unwrap().command.is_none());
    }

    #[test]
    fn server_with_no_flags_has_no_overrides() {
        let o = server(&[]).into_overrides();
        assert!(o.bind.is_none());
        assert!(o.port.is_none());
        assert!(!o.no_tailscale);
    }

    #[test]
    fn server_port_parses_in_both_spellings() {
        assert_eq!(server(&["--port", "9090"]).port, Some(9090));
        assert_eq!(server(&["--port=7000"]).port, Some(7000));
    }

    #[test]
    fn server_port_must_be_a_port_number() {
        assert!(error_text(&["server", "--port", "70000"]).contains("--port"));
    }

    #[test]
    fn server_bind_parses_and_is_refused_twice() {
        assert_eq!(
            server(&["--bind", "0.0.0.0:8888"]).bind.as_deref(),
            Some("0.0.0.0:8888")
        );
        assert!(
            error_text(&["server", "--bind", "a:1", "--bind", "b:2"])
                .contains("cannot be used multiple times")
        );
    }

    #[test]
    fn server_no_tailscale_sets_its_field() {
        assert!(server(&["--no-tailscale"]).no_tailscale);
    }

    #[test]
    fn server_flags_that_were_removed_are_unknown() {
        for flag in [
            "--listen",
            "--disable-auth",
            "--insecure-allow-remote",
            "--acme-domain",
            "--no-acme",
            "--dangerously-listen-http",
        ] {
            assert!(
                error_text(&["server", flag]).contains(flag),
                "{flag} should be named as unknown"
            );
        }
    }

    #[test]
    fn server_flag_without_its_value_is_named() {
        assert!(error_text(&["server", "--bind"]).contains("--bind"));
    }

    #[test]
    fn server_inspection_commands_carry_no_listener_flags() {
        assert!(parse(&["server", "logs", "-f"]).is_ok());
        assert!(parse(&["server", "connections", "ls"]).is_ok());
        let logs = |args: &[&str]| match server(args).command {
            Some(ServerSub::Logs { follow, lines }) => (follow, lines),
            other => panic!("expected logs, got {other:?}"),
        };
        assert_eq!(logs(&["logs"]), (false, 100));
        assert_eq!(logs(&["logs", "-f", "--lines", "5"]), (true, 5));
        assert!(error_text(&["server", "logs", "--lines", "many"]).contains("--lines"));
    }

    #[test]
    fn server_help_carries_the_password_and_shared_workspace_story() {
        let help = error_text(&["server", "--help"]);
        for needle in [
            "password",
            "shares",
            "dux config set server.auth.password",
            "require",
        ] {
            assert!(help.contains(needle), "missing {needle}:\n{help}");
        }
        assert!(!help.contains("no login"), "{help}");
    }

    #[test]
    fn top_level_help_ends_with_the_variables_and_the_exit_codes_word_for_word() {
        use clap::CommandFactory as _;
        let after = Cli::command()
            .get_after_help()
            .map(ToString::to_string)
            .expect("after help");
        assert_eq!(
            after,
            "\
Environment variables:
  DUX_HOME    Override the config directory (must be an absolute path).
              When unset, defaults to:
                macOS: ~/.dux/
                Linux: $XDG_CONFIG_HOME/dux/ or ~/.config/dux/
  DUX_REMOTE  The saved remote to talk to when neither --remote nor --local
              is given. It wins over the default set with `dux remote default`.

First run writes a full default config to config.toml in that directory, and
session state is stored beside it in sessions.sqlite3.

Projects, agents, terminals, `dux reload`, `dux server connections` and
`dux operations` need a running dux: the one on this machine, or a saved
remote. Macros, providers, keys, themes and env read and edit config.toml when
dux is stopped, and `dux server logs` reads server.log. These commands end with
these exit codes:
  0  success
  1  the change failed or partly failed, what was named does not exist, the
     password is wrong, this address is banned, or `[server.auth]` is broken
     on the server
  2  the command line is wrong: a bad flag, a name two things share, an
     unknown remote
  3  refused: dux understood the request and did not do it; the sentence it
     printed says why and what to do next
  4  dux isn't running, or does not answer (including a read, sign-in or
     sign-out answered 502, 503 or 504 with no dux reason, or a change
     answered 503 with no dux reason)
  5  the remote asks for its password and this machine needs a sign-in there
     (none saved, or the saved one ended); sign in with `dux remote login`
  6  the outcome is unknown: the wait ran out and the change keeps running,
     or a change was sent and its answer was lost, said dux stopped answering
     before reporting the outcome, was a 500, 502 or 504 with no dux reason,
     or was a success answer that is not the one a change gets"
        );
    }

    #[test]
    fn config_arguments_pass_through_untouched() {
        let cli = parse(&[
            "config",
            "set",
            "ui.left_width_pct",
            "-1",
            "--bogus",
            "--help",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Config(c)) => assert_eq!(
                c.args,
                ["set", "ui.left_width_pct", "-1", "--bogus", "--help"]
            ),
            other => panic!("expected config, got {other:?}"),
        }
    }

    #[test]
    fn remote_and_local_exclude_each_other() {
        assert!(parse(&["--remote", "a", "--local", "projects", "ls"]).is_err());
        assert!(parse(&["--local", "projects", "ls"]).is_ok());
        assert!(parse(&["projects", "ls", "--remote", "a"]).is_ok());
    }

    #[test]
    fn ls_and_rm_have_their_aliases() {
        assert!(parse(&["agents", "list"]).is_ok());
        assert!(parse(&["agents", "remove", "a"]).is_ok());
        assert!(parse(&["agents", "tabs", "list", "a"]).is_ok());
        assert!(parse(&["agents", "prs", "list", "a"]).is_ok());
    }

    #[test]
    fn remote_default_wants_a_name_or_unset_but_not_both() {
        assert!(parse(&["remote", "default"]).is_err());
        assert!(parse(&["remote", "default", "box"]).is_ok());
        assert!(parse(&["remote", "default", "--unset"]).is_ok());
        assert!(parse(&["remote", "default", "box", "--unset"]).is_err());
    }

    #[test]
    fn global_flags_are_accepted_at_every_depth() {
        for args in [
            &["--remote", "a", "server", "logs"][..],
            &["server", "--remote", "a", "logs"][..],
            &["server", "logs", "--remote", "a"][..],
            &["server", "connections", "ls", "--remote", "a"][..],
            &["agents", "tabs", "ls", "x", "--local"][..],
            &["agents", "prs", "--remote", "a", "ls", "x"][..],
            &["agents", "prs", "branches", "x", "--local"][..],
        ] {
            assert!(parse(args).is_ok(), "{args:?}");
        }
    }

    #[test]
    fn listener_flags_are_refused_beside_a_subcommand_but_global_flags_are_not() {
        let with_port = server_cmd(&["server", "--port", "9", "logs"]);
        assert!(listener_flags_with_subcommand(&with_port).is_err());
        let with_remote = server_cmd(&["server", "--remote", "a", "logs"]);
        assert!(listener_flags_with_subcommand(&with_remote).is_ok());
        let plain = server_cmd(&["server", "--port", "9"]);
        assert!(listener_flags_with_subcommand(&plain).is_ok());
    }

    fn server_cmd(args: &[&str]) -> ServerCmd {
        match parse(args).unwrap().command {
            Some(Command::Server(s)) => s,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_selected_remote_refuses_config_unless_local() {
        let default = Some(("box", RemoteSource::SavedDefault));
        assert_eq!(
            check_config_target(default, LocalFlag::Absent),
            Err(
                "dux config edits this machine's config.toml, and box is the saved default \
                 remote; run \"dux --local config …\" to go ahead, or \"dux remote default \
                 --unset\" to clear the default"
                    .to_string()
            )
        );
        assert_eq!(check_config_target(None, LocalFlag::Absent), Ok(()));
        assert_eq!(check_config_target(None, LocalFlag::Given), Ok(()));
        assert_eq!(check_config_target(default, LocalFlag::Given), Ok(()));
    }

    const ACCEPTED_CHANGES: &[&[&str]] = &[
        &["macros", "add", "m", "hello", "--surface", "both"],
        &["macros", "remove", "m"],
        &["env", "set", "T", "--stdin"],
        &["env", "rm", "T"],
        &["projects", "add", "/src/app", "--name", "app", "--init"],
        &["projects", "rm", "app", "--delete-worktrees"],
        &[
            "agents",
            "add",
            "--project",
            "app",
            "--name",
            "a",
            "--existing-branch",
        ],
        &["agents", "add", "--project", "app", "--from-pr", "42"],
        &["agents", "add", "--from-pr", "42"],
        &[
            "agents",
            "add",
            "--from-pr",
            "octo/app#42",
            "--path",
            "/src/app",
        ],
        &["agents", "add", "--from-pr", "octo/app#42", "--review-copy"],
        &[
            "agents",
            "add",
            "--project",
            "app",
            "--from-pr",
            "42",
            "--review-copy",
        ],
        &[
            "agents",
            "add",
            "--project",
            "app",
            "--from-worktree",
            "/w/x",
        ],
        &[
            "agents",
            "add",
            "--standalone",
            "/src/x",
            "--provider",
            "codex",
        ],
        &["agents", "add", "--fork", "a", "--name", "b"],
        &["agents", "add", "--new-folder", "--name", "otter"],
        &[
            "agents",
            "add",
            "--new-folder",
            "--name",
            "otter",
            "--provider",
            "codex",
        ],
        &["agents", "rm", "a", "--delete-folder"],
        &["agents", "rm", "a", "--keep-folder"],
        &["agents", "ls", "--worktrees", "--project", "app"],
        &["agents", "rename", "a", "new-name"],
        &[
            "agents",
            "rename",
            "a",
            "new-name",
            "--rename-branch",
            "--yes",
        ],
        &["agents", "set", "a", "--provider", "codex"],
        &["agents", "set", "a", "--auto-reopen"],
        &["agents", "set", "a", "--no-auto-reopen", "--yes"],
        &[
            "agents",
            "set",
            "a",
            "--provider",
            "codex",
            "--auto-reopen",
            "--dangerously-ignore-connected",
        ],
        &["agents", "tabs", "set", "a", "t", "--provider", "codex"],
        &["projects", "set", "app", "--provider", "codex"],
        &["projects", "set", "app", "--inherit-provider"],
        &["projects", "set", "app", "--auto-reopen"],
        &["projects", "set", "app", "--no-auto-reopen"],
        &["projects", "set", "app", "--startup-command", "make setup"],
        &["projects", "set", "app", "--no-startup-command", "--yes"],
        &[
            "projects",
            "set",
            "app",
            "--provider",
            "codex",
            "--auto-reopen",
            "--startup-command",
            "make setup",
        ],
        &["agents", "rm", "a", "--delete-worktree", "--keep-branch"],
        &["agents", "rm", "a", "--keep-branch"],
        &[
            "agents",
            "rm",
            "a",
            "--delete-worktree",
            "--delete-branch",
            "--delete-other-branches",
        ],
        &["agents", "rm", "a", "--keep-other-branches"],
        &[
            "agents",
            "tabs",
            "stop",
            "a",
            "t",
            "--dangerously-ignore-connected",
        ],
        &["terminals", "add", "--agent", "a"],
        &["terminals", "add"],
        &["agents", "prs", "sort", "a", "automatic"],
        &["agents", "prs", "sort", "a", "auto", "--yes"],
        &["agents", "prs", "move", "a", "418", "2"],
        &["agents", "prs", "move", "a", "#418", "top", "--no-wait"],
        &["reload"],
        &["reload", "--wait-timeout", "5"],
        &["reload", "--no-wait", "--remote", "box"],
        &["projects", "set-base", "app", "develop"],
        &[
            "projects",
            "set-base",
            "app",
            "develop",
            "--yes",
            "--no-wait",
            "--dangerously-ignore-connected",
        ],
        &["projects", "startup", "logs", "app"],
        &["projects", "startup", "logs", "app", "--list"],
        &["projects", "startup", "logs", "app", "--name", "run.log"],
        &["agents", "recreate", "a"],
        &["agents", "recreate", "a", "--restart-tabs", "--yes"],
        &["agents", "stop", "a", "--force"],
        &[
            "agents",
            "start",
            "a",
            "--force",
            "--dangerously-ignore-connected",
        ],
        &["agents", "startup", "rerun", "a", "--no-wait"],
        &["agents", "startup", "rerun", "a", "--wait-timeout", "60"],
        &["agents", "startup", "logs", "a"],
        &["agents", "startup", "logs", "a", "--list"],
        &["agents", "startup", "logs", "a", "--name", "run.log"],
        &["projects", "move", "p", "top"],
        &["projects", "move", "p", "bottom"],
        &["agents", "move", "a", "up"],
        &["agents", "move", "a", "down", "--remote", "box"],
        &["agents", "move", "a", "3"],
        &["agents", "sort", "active"],
        &["agents", "sort", "updated"],
        &["agents", "sort", "created"],
        &["agents", "sort", "name"],
        &["agents", "sort", "name_desc"],
        &["agents", "sort", "manual"],
        &["agents", "tabs", "move", "a", "t", "bottom"],
        &["terminals", "move", "t", "top"],
        &["projects", "move", "p", "top", "--yes"],
        &["agents", "move", "a", "top", "--yes"],
        &["agents", "move", "a", "up", "--wait-timeout", "5"],
        &["agents", "sort", "manual", "--yes", "--no-wait"],
        &[
            "agents",
            "tabs",
            "move",
            "a",
            "t",
            "bottom",
            "--wait-timeout",
            "5",
        ],
        &["terminals", "move", "t", "bottom", "--no-wait"],
        &["projects", "env", "ls", "app", "--show", "--format", "json"],
        &["projects", "env", "list", "app"],
        &["projects", "env", "set", "app", "T", "--stdin", "--yes"],
        &["projects", "env", "rm", "app", "T", "--yes"],
        &["projects", "env", "remove", "app", "T"],
        &["projects", "worktrees", "rm", "app", "feat"],
        &[
            "projects",
            "worktrees",
            "remove",
            "app",
            "/wt/feat",
            "--delete-branch",
            "--yes",
        ],
        &[
            "projects",
            "worktrees",
            "rm",
            "app",
            "feat",
            "--keep-branch",
        ],
        &["projects", "leftovers", "ls", "app", "--format", "json"],
        &["projects", "leftovers", "rm", "app", "/wt/feat", "--yes"],
        &[
            "projects",
            "leftovers",
            "rm",
            "app",
            "feat",
            "--delete-branch",
            "a",
            "--delete-branch",
            "b",
        ],
        &[
            "projects",
            "leftovers",
            "rm",
            "app",
            "feat",
            "--delete-branches",
        ],
    ];

    const REFUSED_CHANGES: &[&[&str]] = &[
        &["agents", "add", "--name", "a"],
        &["agents", "add", "--fork", "a", "--copy-uncommitted"],
        &["agents", "add", "--project", "app", "--fork", "a"],
        &["agents", "add", "--from-pr", "42", "--fork", "a"],
        &["agents", "add", "--from-pr", "42", "--standalone", "/src/x"],
        &["agents", "add", "--from-pr", "42", "--provider", "codex"],
        &["agents", "add", "--path", "/src/app"],
        &["agents", "add", "--project", "app", "--path", "/src/app"],
        &[
            "agents",
            "add",
            "--project",
            "app",
            "--from-pr",
            "42",
            "--path",
            "/src/app",
        ],
        &["agents", "add", "--project", "app", "--review-copy"],
        &["agents", "add", "--project", "app", "--provider", "codex"],
        &[
            "agents",
            "add",
            "--project",
            "app",
            "--from-pr",
            "42",
            "--existing-branch",
        ],
        &["agents", "rename", "a", ""],
        &["agents", "rename", "a", "  "],
        &["agents", "set", "a"],
        &["agents", "set", "a", "--auto-reopen", "--no-auto-reopen"],
        &["agents", "tabs", "set", "a", "t"],
        &["projects", "set", "app"],
        &[
            "projects",
            "set",
            "app",
            "--provider",
            "codex",
            "--inherit-provider",
        ],
        &[
            "projects",
            "set",
            "app",
            "--auto-reopen",
            "--no-auto-reopen",
        ],
        &[
            "projects",
            "set",
            "app",
            "--startup-command",
            "make setup",
            "--no-startup-command",
        ],
        &["agents", "rm", "a", "--delete-branch", "--keep-branch"],
        &["agents", "rm", "a", "--delete-branch"],
        &["agents", "add", "--new-folder"],
        &[
            "agents",
            "add",
            "--new-folder",
            "--name",
            "a",
            "--standalone",
            "/x",
        ],
        &[
            "agents",
            "add",
            "--new-folder",
            "--name",
            "a",
            "--project",
            "app",
        ],
        &["agents", "rm", "a", "--delete-folder", "--keep-folder"],
        &["agents", "rm", "a", "--delete-folder", "--delete-worktree"],
        &[
            "agents",
            "rm",
            "a",
            "--delete-worktree",
            "--delete-other-branches",
            "--keep-other-branches",
        ],
        &["agents", "rm", "a", "--delete-other-branches"],
        &["terminals", "add", "--agent", "a", "--project", "p"],
        &["agents", "prs", "move", "a", "418", "0"],
        &["agents", "prs", "move", "a", "418", "sideways"],
        &["agents", "prs", "sort", "a", "sideways"],
        &["reload", "--no-wait", "--wait-timeout", "5"],
        &["reload", "--yes"],
        &["projects", "set-base", "app"],
        &[
            "agents", "startup", "logs", "a", "--list", "--name", "run.log",
        ],
        &["agents", "startup", "logs", "a", "--follow"],
        &[
            "projects", "startup", "logs", "app", "--list", "--name", "run.log",
        ],
        &[
            "agents",
            "startup",
            "rerun",
            "a",
            "--no-wait",
            "--wait-timeout",
            "5",
        ],
        &[
            "agents",
            "recreate",
            "a",
            "--no-wait",
            "--wait-timeout",
            "5",
        ],
        &["projects", "move", "p", "0"],
        &["projects", "move", "p", "sideways"],
        &["agents", "move", "a"],
        &["agents", "move", "a", "0"],
        &["agents", "move", "a", "sideways"],
        &["agents", "sort", "sideways"],
        &["agents", "tabs", "move", "a", "t", "sideways"],
        &["terminals", "move", "t", "sideways"],
        &["projects", "env", "set", "app", "T", "the-value"],
        &["projects", "env", "set", "app"],
        &["projects", "env", "rm", "app"],
        &["projects", "env", "set", "app", "T", "--no-wait"],
        &[
            "projects",
            "worktrees",
            "rm",
            "app",
            "feat",
            "--delete-branch",
            "--keep-branch",
        ],
        &["projects", "worktrees", "rm", "app"],
        &[
            "projects",
            "worktrees",
            "rm",
            "app",
            "feat",
            "--dangerously-ignore-connected",
        ],
        &[
            "projects",
            "leftovers",
            "rm",
            "app",
            "feat",
            "--delete-branch",
            "a",
            "--delete-branches",
        ],
        &[
            "projects",
            "leftovers",
            "rm",
            "app",
            "feat",
            "--delete-branch",
        ],
    ];

    #[test]
    fn resource_changes_parse_and_conflicting_flags_are_refused() {
        for args in ACCEPTED_CHANGES {
            assert!(parse(args).is_ok(), "{args:?}");
        }
        for args in REFUSED_CHANGES {
            assert!(parse(args).is_err(), "{args:?} should be refused");
        }
    }

    fn provider_settings(args: &[&str]) -> dux_core::client::providers::Settings {
        let mut all = vec!["providers"];
        all.extend_from_slice(args);
        let Some(Command::Providers(cmd)) = parse(&all).expect("parses").command else {
            panic!("expected providers");
        };
        match cmd.command {
            ProvidersSub::Add(add) => add.settings.settings(Some(add.command)),
            ProvidersSub::Edit(edit) => edit.settings.settings(edit.command),
            other => panic!("expected add or edit, got {other:?}"),
        }
    }

    #[test]
    fn approval_hook_alone_is_an_edit_read_as_yes_or_no() {
        assert_eq!(
            provider_settings(&["edit", "codex", "--approval-hook", "no"]).approval_hook,
            Some(false)
        );
        assert_eq!(
            provider_settings(&["edit", "codex", "--approval-hook", "yes"]).approval_hook,
            Some(true)
        );
    }

    #[test]
    fn provider_settings_are_read_as_typed_and_an_edit_needs_one() {
        use dux_core::client::providers::Settings;
        assert_eq!(
            provider_settings(&[
                "add",
                "mine",
                "--command",
                "my-cli",
                "--arg",
                "--fast",
                "--arg",
                "-v",
            ]),
            Settings {
                command: Some("my-cli".into()),
                args: Some(vec!["--fast".into(), "-v".into()]),
                ..Settings::default()
            }
        );
        assert_eq!(
            provider_settings(&[
                "edit",
                "mine",
                "--no-args",
                "--no-resume-args",
                "--no-install-hint",
                "--forward-scroll",
                "auto",
                "--resume-wait-timeout",
                "0",
                "--file-drop-paste",
                "double_quoted",
                "--cli",
                "auto",
                "--track-conversations",
                "no",
            ]),
            Settings {
                command: None,
                args: Some(Vec::new()),
                resume_args: Some(Vec::new()),
                resume_wait_timeout_ms: Some(0),
                install_hint: Some(None),
                forward_scroll: Some(dux_core::config::ScrollForwarding::Auto),
                file_drop_paste: Some("double_quoted".into()),
                cli: Some(None),
                track_conversations: Some(false),
                track_status: None,
                approval_hook: None,
            }
        );
        assert_eq!(
            provider_settings(&["edit", "mine", "--cli", "claude"]).cli,
            Some(Some("claude".to_string()))
        );
        assert_eq!(
            provider_settings(&["edit", "mine", "--forward-scroll", "always"]).forward_scroll,
            Some(dux_core::config::ScrollForwarding::Always)
        );

        for refused in [
            &["providers", "edit", "mine"][..],
            &["providers", "add", "mine"],
            &[
                "providers",
                "add",
                "mine",
                "--command",
                "x",
                "--arg",
                "a",
                "--no-args",
            ],
            &["providers", "edit", "mine", "--file-drop-paste", "quoted"],
            &["providers", "edit", "mine", "--forward-scroll", "never"],
            &["providers", "rename", "mine"],
            &["providers", "set-default"],
        ] {
            let error = parse(refused).expect_err("refused");
            assert_eq!(error.exit_code(), 2, "{refused:?}");
        }
        for accepted in [
            &["providers", "edit", "codex", "--restore-shipped", "--yes"][..],
            &[
                "providers",
                "rename",
                "mine",
                "yours",
                "--dangerously-ignore-connected",
            ],
            &[
                "providers",
                "remove",
                "mine",
                "--default",
                "claude",
                "--yes",
            ],
            &["providers", "set-default", "claude", "--yes"],
        ] {
            assert!(parse(accepted).is_ok(), "{accepted:?}");
        }
    }

    #[test]
    fn track_status_is_read_as_typed_and_counts_as_a_setting_to_edit() {
        assert_eq!(
            provider_settings(&["edit", "mine", "--track-status", "no"]).track_status,
            Some(false)
        );
        assert_eq!(
            provider_settings(&["add", "mine", "--command", "x", "--track-status", "yes"])
                .track_status,
            Some(true)
        );
        let error = parse(&["providers", "edit", "mine", "--track-status", "maybe"])
            .expect_err("only yes or no");
        assert_eq!(error.exit_code(), 2);
    }

    #[test]
    fn an_unknown_move_or_sort_lists_what_is_accepted() {
        let move_error = error_text(&["agents", "move", "a", "sideways"]);
        assert!(
            move_error.contains("use top, bottom, up, down, or a position counted from 1"),
            "{move_error}"
        );
        let sort_error = error_text(&["agents", "sort", "sideways"]);
        assert!(sort_error.contains("possible values"), "{sort_error}");
        for mode in [
            "active",
            "updated",
            "created",
            "name",
            "name_desc",
            "manual",
        ] {
            assert!(
                sort_error.contains(mode),
                "{mode} missing from {sort_error}"
            );
        }
    }

    #[test]
    fn the_sort_parser_accepts_exactly_the_engine_s_modes() {
        let engine: Vec<&str> = dux_core::config_effective::AGENT_SORTS
            .iter()
            .map(|(name, _)| *name)
            .collect();
        let parser: Vec<String> = AgentSortArg::value_variants()
            .iter()
            .filter_map(ValueEnum::to_possible_value)
            .map(|accepted| accepted.get_name().to_string())
            .collect();
        assert_eq!(parser, engine);
    }

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(std::string::ToString::to_string).collect()
    }

    #[test]
    fn config_is_split_off_before_clap_sees_what_follows() {
        let split = split_config(&strings(&["config", "--local", "--", "--remote=x"])).unwrap();
        assert_eq!(split.remote, None);
        assert!(!split.local);
        assert_eq!(split.args, ["--local", "--", "--remote=x"]);

        let split = split_config(&strings(&["--remote", "box", "config", "path"])).unwrap();
        assert_eq!(split.remote.as_deref(), Some("box"));
        assert_eq!(split.args, ["path"]);

        let split = split_config(&strings(&["--remote=box", "config"])).unwrap();
        assert_eq!(split.remote.as_deref(), Some("box"));
        assert_eq!(split.args, Vec::<String>::new());

        let split = split_config(&strings(&["--local", "config", "get", "a"])).unwrap();
        assert!(split.local);
    }

    #[test]
    fn only_a_leading_config_word_is_split_off() {
        assert!(split_config(&strings(&["server", "config"])).is_none());
        assert!(split_config(&strings(&["agents", "config"])).is_none());
        assert!(split_config(&strings(&["--remote"])).is_none());
        assert!(split_config(&strings(&[])).is_none());
        assert!(split_config(&strings(&["--local", "--remote", "a", "config"])).is_none());
    }

    #[test]
    fn a_server_start_refuses_a_selected_target() {
        let msg = "dux server starts a server on this machine; --remote and --local apply to its logs and connections subcommands";
        assert_eq!(
            check_server_start_target(Some("x"), LocalFlag::Absent),
            Err(msg.to_string())
        );
        assert_eq!(
            check_server_start_target(None, LocalFlag::Given),
            Err(msg.to_string())
        );
        assert_eq!(check_server_start_target(None, LocalFlag::Absent), Ok(()));
    }

    #[test]
    fn starting_the_terminal_ui_refuses_a_selected_target() {
        let msg = "dux with no command starts the terminal UI on this machine and takes no target; --remote and --local apply to the commands that talk to a dux";
        assert_eq!(
            check_terminal_ui_start_target(Some("box"), LocalFlag::Absent),
            Err(msg.to_string())
        );
        assert_eq!(
            check_terminal_ui_start_target(None, LocalFlag::Given),
            Err(msg.to_string())
        );
        assert_eq!(
            check_terminal_ui_start_target(None, LocalFlag::Absent),
            Ok(())
        );
    }

    #[test]
    fn a_wait_cannot_be_both_skipped_and_bounded() {
        assert!(parse(&["agents", "rm", "a", "--no-wait", "--wait-timeout", "5"]).is_err());
    }
}
