//! What every CLI in [`KnownCli::ALL`] is checked for, read from its answers and its
//! [`Samples`]. Each fault is a sentence that says what to change.

use std::path::Path;

use serde_json::Value;

use super::acme;
use crate::conversation::helper::{HelperAnswer, HelperEnv};
use crate::conversation::report::{
    SIGNED_LINE_PREFIX, SocketEvent, SocketReport, TurnStatus, read_signed_line, same_text,
};
use crate::conversation::{ConversationId, Report, ReportEvent, Version};
use crate::known_cli::interface::{ReportSample, Samples, Sent};
use crate::known_cli::{AskedAs, KnownCli, TerminalReport, stand_ins};

/// The secret a hook sample's launch has.
const SECRET: &str = "duxconformancesecret0123456789ab";

/// A secret no sample was signed with.
const OTHER_SECRET: &str = "duxconformanceother0123456789abc";

/// When a hook sample's helper runs, in milliseconds since the Unix epoch.
const HOOK_TIME_MS: u64 = 1_797_355_405_123;

/// Where the kept copies of the files in dux's reporters folder are, laid out as the
/// folder is, with the launcher's path written as [`LAUNCHER`].
const KEPT_REPORTERS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/reporters");

/// What a kept copy has in place of the launcher's path.
const LAUNCHER: &str = "LAUNCHER";

/// The page that tells a person which CLIs dux knows.
const SUPPORTED_AGENTS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../website/docs/supported-agents.md"
);

#[test]
fn every_cli_in_the_list_answers_as_dux_needs() {
    let mut faults = names_of_the_list();
    for cli in KnownCli::ALL.iter().copied() {
        faults.extend(faults_of(cli));
        faults.extend(docs_of(cli));
    }
    assert!(faults.is_empty(), "\n{}\n", faults.join("\n"));
}

#[test]
fn the_smallest_cli_answers_as_dux_needs() {
    let acme = stand_ins::register(&acme::Acme);
    assert_eq!(acme, acme::CLI);
    let faults = faults_of(acme);
    assert!(faults.is_empty(), "\n{}\n", faults.join("\n"));
}

/// What `cli` gets wrong, apart from the list and the docs.
fn faults_of(cli: KnownCli) -> Vec<String> {
    let samples = cli.0.samples();
    let mut faults = names_of(cli);
    faults.extend(version_of(cli, &samples));
    faults.extend(conversations_of(cli));
    faults.extend(reports_of(cli, &samples));
    faults.extend(reporters_of(&samples));
    faults
        .into_iter()
        .map(|fault| format!("{} ({cli}): {fault}", cli.display_name()))
        .collect()
}

/// Every name a CLI goes by: its own, then its other command names.
fn names(cli: KnownCli) -> impl Iterator<Item = &'static str> {
    std::iter::once(cli.as_str()).chain(cli.other_command_names().iter().copied())
}

fn names_of(cli: KnownCli) -> Vec<String> {
    let mut faults: Vec<String> = names(cli)
        .filter(|name| {
            name.is_empty() || name.chars().any(char::is_whitespace) || *name != name.to_lowercase()
        })
        .map(|name| {
            format!(
                "the name {name:?} must be one lower-case word, as a command's file name and a \
                 `cli` setting write it."
            )
        })
        .collect();
    if KnownCli::by_name(cli.as_str()) != Some(cli) {
        faults.push(
            "`KnownCli::by_name` does not find it by its name: add it to `KnownCli::ALL` in \
             `known_cli/mod.rs`."
                .to_string(),
        );
    }
    faults
}

/// The names two CLIs of the list share.
fn names_of_the_list() -> Vec<String> {
    let mut seen: Vec<(&str, KnownCli)> = Vec::new();
    let mut faults = Vec::new();
    for cli in KnownCli::ALL.iter().copied() {
        for name in names(cli) {
            match seen.iter().find(|(taken, _)| *taken == name) {
                Some((_, owner)) => faults.push(format!(
                    "{} ({cli}): the name {name:?} is already {}'s; give each CLI names of its own.",
                    cli.display_name(),
                    owner.display_name()
                )),
                None => seen.push((name, cli)),
            }
        }
    }
    faults
}

fn version_of(cli: KnownCli, samples: &Samples) -> Vec<String> {
    let words: Vec<&str> = samples.version_line.split_whitespace().collect();
    let line = samples.version_line;
    let mut faults = Vec::new();
    let Some(expected) = Version::parse(samples.version) else {
        return vec![format!(
            "the sample version {:?} is not a version dux reads.",
            samples.version
        )];
    };
    let read = cli.version_in(&words, AskedAs::ThisCli);
    if read.as_ref() != Some(&expected) {
        faults.push(format!(
            "`version_in` reads the sample `--version` line {line:?} as {read:?}, not as {expected:?}."
        ));
    }
    for other in KnownCli::ALL.iter().copied().filter(|other| *other != cli) {
        for asked_as in [AskedAs::ThisCli, AskedAs::AnotherCli] {
            if let Some(taken) = other.version_in(&words, asked_as) {
                faults.push(format!(
                    "{}'s `version_in` takes the sample `--version` line {line:?} as its own \
                     version {taken:?}; make the two answers tell the lines apart.",
                    other.display_name()
                ));
                break;
            }
        }
    }
    faults
}

fn conversations_of(cli: KnownCli) -> Vec<String> {
    if !cli.keeps_conversations() {
        return Vec::new();
    }
    let mut faults = Vec::new();
    let chosen = cli.new_conversation_id();
    if let Some(id) = &chosen {
        let args = cli.create_args(Some(id));
        if !args.iter().any(|arg| arg.contains(id.as_str())) {
            faults.push(format!(
                "`create_args` leaves out the id dux chose, {id}: {args:?}."
            ));
        }
    }
    let id = chosen.unwrap_or_else(ConversationId::new_uuid);
    let reopen = cli.reopen_args(&id);
    if !reopen.iter().any(|arg| arg.contains(id.as_str())) {
        faults.push(format!(
            "`reopen_args` leaves out the id it reopens, {id}: {reopen:?}."
        ));
    }
    if cli.untracking_arg(&reopen).is_none() {
        faults.push(format!(
            "`untracking_arg` does not find dux's own reopen arguments {reopen:?} when a person \
             writes them, so dux would add its own and the CLI would get two conversations."
        ));
    }
    if let Some(found) = cli.untracking_arg(&[]) {
        faults.push(format!(
            "`untracking_arg` turns tracking off with no arguments at all, at {:?}.",
            found.arg
        ));
    }
    faults
}

/// What dux read from a report.
#[derive(Debug, PartialEq, Eq)]
struct Read {
    shows: ReportEvent,
    chosen: bool,
    status: Option<TurnStatus>,
}

fn reports_of(cli: KnownCli, samples: &Samples) -> Vec<String> {
    let mut faults = Vec::new();
    if cli.keeps_conversations() && samples.reports.is_empty() {
        faults.push(
            "dux keeps its conversations, so `samples` needs a sample of each kind of report it \
             sends."
                .to_string(),
        );
    }
    for (at, sample) in samples.reports.iter().enumerate() {
        let expected = Read {
            shows: sample.shows.clone(),
            chosen: sample.chosen,
            status: sample.status,
        };
        match read(cli, sample) {
            Ok(read) if read == expected => {}
            Ok(read) => faults.push(format!(
                "report sample {at} reads as {read:?}, not as the sample says, {expected:?}."
            )),
            Err(fault) => faults.push(format!("report sample {at} {fault}.")),
        }
    }
    let has_hook = samples
        .reports
        .iter()
        .any(|sample| matches!(sample.sent, Sent::Hook(_)));
    if has_hook && samples.unread.is_empty() {
        faults.push(
            "`samples` needs a hook input dux reads nothing from, such as an event it does not \
             follow."
                .to_string(),
        );
    }
    for (at, input) in samples.unread.iter().enumerate() {
        if cli.0.read_hook(input, &hook_env()) != HelperAnswer::default() {
            faults.push(format!(
                "unread hook sample {at} still gives a report or prints text; `read_hook` must \
                 answer `HelperAnswer::default()` for it."
            ));
        }
    }
    faults
}

fn hook_env() -> HelperEnv {
    HelperEnv {
        token: Some(SECRET.to_string()),
        time_ms: HOOK_TIME_MS,
    }
}

/// What dux reads from `sample` after its trip from the CLI, or what went wrong; a
/// sample that still reads under [`OTHER_SECRET`] is wrong too.
fn read(cli: KnownCli, sample: &ReportSample) -> Result<Read, String> {
    match &sample.sent {
        Sent::Hook(input) => read_hook(cli, input),
        Sent::Terminal { text, secret } if text.starts_with(SIGNED_LINE_PREFIX) => {
            read_line(cli, text, secret)
        }
        Sent::Terminal { text, secret } => read_terminal(cli, text.as_bytes(), secret),
    }
}

/// A hook's report: posted over the control socket, or a signed line in the text it
/// prints.
fn read_hook(cli: KnownCli, input: &Value) -> Result<Read, String> {
    let answer = cli.0.read_hook(input, &hook_env());
    if let Some(report) = answer.report {
        let body = SocketReport {
            token: SECRET.to_string(),
            cli: cli.as_str().to_string(),
            event: report.event,
            id: report.id,
            time_ms: HOOK_TIME_MS,
            transcript_path: report.transcript_path,
            status: report.status.map(|status| status.word().to_string()),
        };
        let json = serde_json::to_string(&body).map_err(|err| format!("is not JSON: {err}"))?;
        let posted: SocketReport =
            serde_json::from_str(&json).map_err(|err| format!("does not read back: {err}"))?;
        if !same_text(&posted.token, SECRET) || same_text(&posted.token, OTHER_SECRET) {
            return Err("carries another secret than its launch's".to_string());
        }
        let read = posted
            .read(cli)
            .map_err(|fault| format!("is refused: {fault}"))?;
        return Ok(Read {
            shows: read.event,
            chosen: posted.event == SocketEvent::Chosen,
            status: posted.turn_status(),
        });
    }
    match answer.output.as_deref().and_then(signed_line_in) {
        Some(line) => read_line(cli, &line, SECRET),
        None => Err(
            "gives no report: `read_hook` neither posts one nor prints a signed line".to_string(),
        ),
    }
}

/// The first signed line in `output`: in a string of its JSON, or in its text.
fn signed_line_in(output: &str) -> Option<String> {
    let texts = match serde_json::from_str::<Value>(output) {
        Ok(json) => strings_of(&json),
        Err(_) => vec![output.to_string()],
    };
    texts.iter().find_map(|text| {
        let start = text.find(SIGNED_LINE_PREFIX)?;
        let line = &text[start..];
        let end = line.find(['\u{7}', '\u{1b}', '\n']).unwrap_or(line.len());
        Some(line[..end].to_string())
    })
}

fn strings_of(json: &Value) -> Vec<String> {
    match json {
        Value::String(text) => vec![text.clone()],
        Value::Array(items) => items.iter().flat_map(strings_of).collect(),
        Value::Object(fields) => fields.values().flat_map(strings_of).collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) => Vec::new(),
    }
}

fn read_line(cli: KnownCli, line: &str, secret: &str) -> Result<Read, String> {
    let read = read_signed_line(line.as_bytes(), secret, cli)
        .map_err(|fault| format!("is refused, {fault}: {line:?}"))?;
    if read_signed_line(line.as_bytes(), OTHER_SECRET, cli).is_ok() {
        return Err(format!("reads under another secret: {line:?}"));
    }
    Ok(Read {
        shows: read.report.event,
        chosen: false,
        status: read.status,
    })
}

fn read_terminal(cli: KnownCli, text: &[u8], secret: &str) -> Result<Read, String> {
    if cli.report_osc().is_none() && !cli.is_report_title(text) {
        return Err(
            "never reaches `read_report`: give `report_osc`, or make `is_report_title` take it"
                .to_string(),
        );
    }
    let report: Report = match cli.read_report(text, secret) {
        TerminalReport::Read(read) => read.map_err(|fault| format!("is refused, {fault}"))?,
        TerminalReport::Title | TerminalReport::Unread => {
            return Err("is not read by `read_report`".to_string());
        }
    };
    if let TerminalReport::Read(Ok(_)) = cli.read_report(text, OTHER_SECRET) {
        return Err("reads under another secret".to_string());
    }
    Ok(Read {
        shows: report.event,
        chosen: false,
        status: None,
    })
}

fn reporters_of(samples: &Samples) -> Vec<String> {
    let Some(write) = samples.reporters else {
        return Vec::new();
    };
    let home = tempfile::tempdir().expect("a home");
    if let Err(refused) = write(home.path()) {
        return vec![format!("its reporters could not be written: {refused}.")];
    }
    let root = crate::conversation::launcher::reporters_dir(home.path());
    let launcher = crate::conversation::launcher::launcher_path(home.path());
    let launcher = launcher.to_string_lossy();
    let mut faults = Vec::new();
    for file in files_under(&root) {
        let place = file.strip_prefix(&root).expect("under the folder");
        let text = std::fs::read_to_string(&file)
            .expect("a reporter is text")
            .replace(launcher.as_ref(), LAUNCHER);
        let kept_path = Path::new(KEPT_REPORTERS).join(place);
        match std::fs::read_to_string(&kept_path) {
            Ok(kept) if kept == text => {}
            Ok(_) => faults.push(format!(
                "reporters/{} differs from its kept copy at {}. Its text may not change once \
                 released: a new text goes under a new path, with a copy of its own.",
                place.display(),
                kept_path.display()
            )),
            Err(_) => faults.push(format!(
                "reporters/{} has no kept copy: copy it to {}, with the launcher's path written \
                 as {LAUNCHER}.",
                place.display(),
                kept_path.display()
            )),
        }
    }
    faults
}

/// Every file under `folder`, in order.
fn files_under(folder: &Path) -> Vec<std::path::PathBuf> {
    let mut entries: Vec<_> = std::fs::read_dir(folder)
        .expect("a folder dux wrote")
        .map(|entry| entry.expect("an entry").path())
        .collect();
    entries.sort();
    entries
        .into_iter()
        .flat_map(|path| {
            if path.is_dir() {
                files_under(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

fn docs_of(cli: KnownCli) -> Vec<String> {
    let page = std::fs::read_to_string(SUPPORTED_AGENTS).expect("the supported agents page");
    let mut faults = Vec::new();
    if !page.contains(cli.display_name()) || !page.contains(&format!("`{cli}`")) {
        faults.push(format!(
            "{} ({cli}): website/docs/supported-agents.md must name it, as {} and as `{cli}`.",
            cli.display_name(),
            cli.display_name()
        ));
    }
    faults
}
