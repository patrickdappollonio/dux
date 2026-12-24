//! The processes dux started for an agent, the session each was started in, and
//! their end before that agent's worktree is removed.
//!
//! A session outlives its leader: a background job or a dev server keeps the
//! PTY's session id, so membership follows the session and the parent chain.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a purge waits for a SIGKILL to land, on top of the configured grace;
/// it bounds a process stuck in uninterruptible I/O, not an ordinary shutdown.
pub(crate) const KILL_SETTLE: Duration = Duration::from_secs(3);

/// How often a purge looks at the process table while it waits.
const PURGE_POLL: Duration = Duration::from_millis(50);

/// Slack between the start time dux recorded for a session's leader and the
/// kernel's own; the two normally agree, and this covers the spawn-time fallback.
const START_TIME_SLACK: u64 = 2_000_000_000;

/// The sessions whose leader dux spawned and has not reaped: the pid stays
/// allocated, so the session is led even where the table hides a zombie.
static UNREAPED: std::sync::LazyLock<Mutex<HashSet<ProcessSession>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashSet::new()));

/// dux spawned `session`'s leader as its own child.
pub(crate) fn note_spawned(session: ProcessSession) {
    UNREAPED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(session);
}

/// dux reaped `session`'s leader: from now on its number proves nothing.
pub(crate) fn note_reaped(session: ProcessSession) {
    UNREAPED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&session);
}

fn leader_unreaped(session: &ProcessSession) -> bool {
    UNREAPED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(session)
}

/// What [`judge_cwds`] found about one session's processes and a folder.
#[derive(Debug, PartialEq, Eq)]
enum CwdVerdict<'a> {
    /// Nothing of it stands in the folder.
    Clear,
    /// These processes stand in the folder, each with its own working
    /// directory read, in the order they were listed.
    Inside(Vec<&'a ProcRow>),
    /// Where this process stands could not be read and it may be in the folder:
    /// the nearest readable process above it, or else its session, is there.
    Unknown(&'a ProcRow),
}

/// What stands in a folder among the processes dux started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CwdOccupancy {
    /// These programs have the folder, or a folder inside it, as their current
    /// folder, in the order dux found them.
    Programs(Vec<crate::folder_programs::FolderProgram>),
    /// dux cannot tell whether something stands there; the sentence says why.
    Unsure(crate::prose::Prose),
}

impl CwdOccupancy {
    /// The refusal for one occupant: the first program found, or why dux
    /// cannot tell.
    pub(crate) fn first_reason(self) -> crate::prose::Prose {
        match self {
            Self::Programs(programs) => programs.first().map_or_default(occupant_reason),
            Self::Unsure(reason) => reason,
        }
    }
}

/// "<who> is working in it (<command> (pid N) has it as its current folder);
/// make it leave that folder or close it first".
fn occupant_reason(program: &crate::folder_programs::FolderProgram) -> crate::prose::Prose {
    program
        .under
        .clone()
        .unwrap_or_else(|| crate::prose::Prose::from("a process dux started"))
        .text(format!(
            " is working in it ({} (pid {}) has it as its current folder); make it leave that \
             folder or close it first",
            program.command, program.pid
        ))
}

/// Whether any of `running` stands in the folder. An unreadable process is judged
/// by its nearest readable ancestor in its session, failing closed only there.
fn judge_cwds<'a>(
    inside: &dyn Fn(&std::path::Path) -> bool,
    running: &'a [ProcRow],
    table: &[ProcRow],
    report: &crate::file_drop::CwdReport,
    session_folder: &std::path::Path,
) -> CwdVerdict<'a> {
    let by_pid: HashMap<u32, &ProcRow> = table.iter().map(|row| (row.pid, row)).collect();
    let mut unknown: Option<&'a ProcRow> = None;
    let mut found_inside: Vec<&'a ProcRow> = Vec::new();
    for row in running {
        if let Some(cwd) = report.found.get(&row.pid) {
            if inside(cwd) {
                found_inside.push(row);
            }
            continue;
        }
        if !report.unknown.contains(&row.pid) {
            continue;
        }
        // Up the parent chain, staying in the session, to the first process
        // whose folder could be read.
        let mut seen = HashSet::new();
        let mut parent = row.ppid.and_then(|ppid| by_pid.get(&ppid).copied());
        let mut stand_in: Option<&std::path::PathBuf> = None;
        while let Some(ancestor) = parent {
            if ancestor.sid != row.sid || !seen.insert(ancestor.pid) {
                break;
            }
            if let Some(cwd) = report.found.get(&ancestor.pid) {
                stand_in = Some(cwd);
                break;
            }
            parent = ancestor.ppid.and_then(|ppid| by_pid.get(&ppid).copied());
        }
        // Its own folder is never known: at most possibly in the folder, never
        // `Inside`, which a factory reset acts on by signalling the process.
        let possibly = match stand_in {
            Some(cwd) => inside(cwd),
            None => inside(session_folder),
        };
        if possibly && unknown.is_none() {
            unknown = Some(row);
        }
    }
    if !found_inside.is_empty() {
        return CwdVerdict::Inside(found_inside);
    }
    unknown.map_or(CwdVerdict::Clear, CwdVerdict::Unknown)
}

/// End exactly `rows`, and nothing else of their sessions, then wait up to
/// [`KILL_SETTLE`] past the grace; answers the ones still running.
///
/// # Errors
///
/// Fails when `read_table` fails.
pub fn end_exactly_with(
    rows: &[ProcRow],
    grace: Duration,
    read_table: &dyn Fn() -> Result<Vec<ProcRow>, String>,
) -> Result<Vec<ProcRow>, String> {
    end_exactly_signalling(
        rows,
        grace,
        read_table,
        &[rustix::process::Signal::TERM, rustix::process::Signal::HUP],
    )
}

/// [`end_exactly_with`] sending SIGTERM alone before the grace, and SIGKILL
/// after it: what a person who asked for programs to stop agreed to.
///
/// # Errors
///
/// Fails when `read_table` fails.
pub(crate) fn terminate_exactly_with(
    rows: &[ProcRow],
    grace: Duration,
    read_table: &dyn Fn() -> Result<Vec<ProcRow>, String>,
) -> Result<Vec<ProcRow>, String> {
    end_exactly_signalling(rows, grace, read_table, &[rustix::process::Signal::TERM])
}

fn end_exactly_signalling(
    rows: &[ProcRow],
    grace: Duration,
    read_table: &dyn Fn() -> Result<Vec<ProcRow>, String>,
    first: &[rustix::process::Signal],
) -> Result<Vec<ProcRow>, String> {
    let wanted: HashSet<ProcessIdentity> = rows.iter().map(ProcRow::identity).collect();
    let alive = || -> Result<Vec<ProcRow>, String> {
        Ok(read_table()?
            .into_iter()
            // A zombie has exited: nothing of it is running any more.
            .filter(|row| !row.exited && wanted.contains(&row.identity()))
            .collect())
    };
    let signal = |pid: u32, signal: rustix::process::Signal| {
        if let Some(pid) = rustix::process::Pid::from_raw(pid.cast_signed()) {
            let _ = rustix::process::kill_process(pid, signal);
        }
    };
    let start = Instant::now();
    for row in alive()? {
        for &sent in first {
            signal(row.pid, sent);
        }
    }
    let mut killed = false;
    loop {
        let left = alive()?;
        if left.is_empty() {
            return Ok(left);
        }
        let elapsed = start.elapsed();
        if elapsed >= grace + KILL_SETTLE {
            return Ok(left);
        }
        if elapsed >= grace && !killed {
            for row in &left {
                signal(row.pid, rustix::process::Signal::KILL);
            }
            killed = true;
        }
        std::thread::sleep(PURGE_POLL);
    }
}

/// What a process is now, as far as a group signal needs: when it started,
/// the process group it is in, and whether it has already exited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MemberState {
    pub start_time: u64,
    pub(crate) pgid: u32,
    pub exited: bool,
}

/// [`MemberState`] for `pid`, read now. `None` when it is gone or cannot be
/// read.
#[expect(
    clippy::similar_names,
    reason = "pid, ppid and pgid are the process table's own names for these ids"
)]
pub(crate) fn member_state(pid: u32) -> Option<MemberState> {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let close = stat.rfind(')')?;
        let fields: Vec<&str> = stat.get(close + 1..)?.split_whitespace().collect();
        let pgid: u32 = fields.get(2)?.parse().ok()?;
        let row = parse_linux_stat(pid, &stat)?;
        Some(MemberState {
            start_time: row.start_time,
            pgid,
            exited: row.exited,
        })
    }
    #[cfg(target_os = "macos")]
    {
        let start_time = macos_start(pid)?;
        // SAFETY: getpgid reads a value of the running system.
        let pgid = unsafe { libc::getpgid(libc::pid_t::try_from(pid).ok()?) };
        Some(MemberState {
            start_time,
            pgid: u32::try_from(pgid).ok()?,
            exited: false,
        })
    }
}

/// Whether process group `group` still holds a member dux recorded, alive with
/// the same start time; with none, the id may be reused and must not be signalled.
pub(crate) fn group_reserved_by(
    group: u32,
    recorded: &[ProcessIdentity],
    look: &dyn Fn(u32) -> Option<MemberState>,
) -> bool {
    recorded.iter().any(|identity| {
        identity.boot == current_boot()
            && identity.start_time != UNKNOWN_START
            && look(identity.pid).is_some_and(|now| {
                !now.exited && now.pgid == group && now.start_time == identity.start_time
            })
    })
}

/// A start time the platform would not give (another user's process on macOS);
/// membership then fails closed to the session and parent chain.
pub(crate) const UNKNOWN_START: u64 = 0;

/// A session dux created: a PTY's child or a startup command, both started
/// with `setsid`, so the session id is the leader's pid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ProcessSession {
    /// The session id, which is the leader's pid.
    pub sid: u32,
    /// When the leader started, in nanoseconds since boot (see [`process_start`]):
    /// a clock no wall-clock step can move. Nothing earlier can belong to it.
    pub(crate) started_at: u64,
    /// The machine boot the session was recorded in ([`current_boot`]); a session
    /// from an earlier boot is void, since every pid has been handed out afresh.
    pub boot: u64,
}

impl ProcessSession {
    /// A session whose leader was just spawned with pid `sid`.
    pub fn started_now(sid: u32) -> Self {
        Self {
            sid,
            started_at: process_start(sid).unwrap_or_else(boot_nanos_now),
            boot: current_boot(),
        }
    }

    /// Whether this session was recorded in the boot the machine is in now.
    pub fn is_this_boot(&self) -> bool {
        self.boot == current_boot()
    }
}

/// An identity for the running boot: a hash of the platform's boot id, which
/// changes at every boot and nothing else; read once per process.
pub(crate) fn current_boot() -> u64 {
    static BOOT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *BOOT.get_or_init(|| {
        let id = platform_boot_id()
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| sysinfo::System::boot_time().to_string());
        // FNV-1a: stable across runs and builds, unlike the std hasher.
        id.bytes().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
    })
}

#[cfg(target_os = "linux")]
fn platform_boot_id() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map(|text| text.trim().to_string())
        .ok()
}

#[cfg(target_os = "macos")]
fn platform_boot_id() -> Option<String> {
    let mut buf = [0u8; 128];
    let mut len: libc::size_t = buf.len();
    // SAFETY: the name is NUL-terminated, the buffer and its length describe
    // writable memory, and no new value is set.
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            buf.as_mut_ptr().cast(),
            &raw mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    let text = buf.get(..len.min(buf.len()))?;
    let text = text.split(|byte| *byte == 0).next()?;
    std::str::from_utf8(text)
        .ok()
        .map(|text| text.trim().to_string())
}

/// Now, in nanoseconds since boot on the clock process start times are read in;
/// neither `CLOCK_BOOTTIME` nor the Mach clock steps with the wall clock.
pub(crate) fn boot_nanos_now() -> u64 {
    #[cfg(target_os = "linux")]
    {
        let now = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
        (now.tv_sec.cast_unsigned())
            .saturating_mul(1_000_000_000)
            .saturating_add(now.tv_nsec.cast_unsigned())
    }
    #[cfg(target_os = "macos")]
    {
        #[expect(
            deprecated,
            reason = "libc deprecated its Mach bindings in favour of the mach2 crate, which dux does not depend on"
        )]
        // SAFETY: a plain read of the Mach clock, no arguments.
        let now = unsafe { libc::mach_absolute_time() };
        mach_to_nanos(now)
    }
}

/// When process `pid` started, in nanoseconds since boot (see [`boot_nanos_now`]),
/// or `None` when it is gone or not ours to ask.
pub(crate) fn process_start(pid: u32) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        parse_linux_stat(pid, &stat).map(|row| row.start_time)
    }
    #[cfg(target_os = "macos")]
    {
        macos_start(pid)
    }
}

/// Clock ticks per second, the unit of `/proc/<pid>/stat`'s start time.
#[cfg(target_os = "linux")]
fn clock_ticks_per_second() -> u64 {
    static TICKS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *TICKS.get_or_init(|| {
        // SAFETY: sysconf reads a constant of the running system.
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        u64::try_from(ticks).ok().filter(|t| *t > 0).unwrap_or(100)
    })
}

/// One `/proc/<pid>/stat` line as a row, read from after the last closing
/// parenthesis because the command name may itself contain spaces and parentheses.
#[cfg(any(target_os = "linux", test))]
#[expect(
    clippy::similar_names,
    reason = "pid, ppid and pgid are the process table's own names for these ids"
)]
fn parse_linux_stat_with(pid: u32, stat: &str, ticks_per_second: u64) -> Option<ProcRow> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let name = stat.get(open + 1..close)?.to_string();
    // Fields after the name, numbered from 3 in proc(5): state (3), ppid (4),
    // pgrp (5), session (6), ... starttime (22).
    let fields: Vec<&str> = stat.get(close + 1..)?.split_whitespace().collect();
    let state = fields.first()?;
    let ppid: u32 = fields.get(1)?.parse().ok()?;
    let sid: u32 = fields.get(3)?.parse().ok()?;
    let ticks: u64 = fields.get(19)?.parse().ok()?;
    Some(ProcRow {
        pid,
        ppid: (ppid != 0).then_some(ppid),
        sid: Some(sid),
        // Saturates rather than wraps: only a corrupt stat line could hold a
        // start time past u64 nanoseconds (some 584 years of uptime).
        start_time: u64::try_from(
            u128::from(ticks) * 1_000_000_000 / u128::from(ticks_per_second.max(1)),
        )
        .unwrap_or(u64::MAX),
        name,
        exited: matches!(*state, "Z" | "X" | "x"),
    })
}

#[cfg(target_os = "linux")]
fn parse_linux_stat(pid: u32, stat: &str) -> Option<ProcRow> {
    parse_linux_stat_with(pid, stat, clock_ticks_per_second())
}

/// One process's row from a `/proc/<pid>/stat` read; `None` for a process this
/// read cannot see. A read that does not parse is tried once more, then left out.
#[cfg(target_os = "linux")]
fn linux_stat_row(
    pid: u32,
    read: std::io::Result<Vec<u8>>,
    reread: &mut dyn FnMut() -> std::io::Result<Vec<u8>>,
    ticks_per_second: u64,
) -> Result<Option<ProcRow>, String> {
    use rustix::io::Errno;
    let unseen = |error: &std::io::Error| {
        error.kind() == std::io::ErrorKind::NotFound
            || [Errno::SRCH, Errno::ACCESS, Errno::PERM]
                .iter()
                .any(|errno| error.raw_os_error() == Some(errno.raw_os_error()))
    };
    let parse =
        |stat: &[u8]| parse_linux_stat_with(pid, &String::from_utf8_lossy(stat), ticks_per_second);
    let stat = match read {
        Ok(stat) => stat,
        Err(error) if unseen(&error) => return Ok(None),
        Err(error) => return Err(format!("/proc/{pid}/stat could not be read: {error}")),
    };
    if let Some(row) = parse(&stat) {
        return Ok(Some(row));
    }
    match reread() {
        Ok(again) => {
            let row = parse(&again);
            if row.is_none() {
                crate::logger::warn(&format!(
                    "left process {pid} out of the process list: its /proc/{pid}/stat could \
                     not be understood ({:?})",
                    String::from_utf8_lossy(&again)
                ));
            }
            Ok(row)
        }
        Err(error) if unseen(&error) => Ok(None),
        Err(error) => Err(format!("/proc/{pid}/stat could not be read: {error}")),
    }
}

/// Mach absolute time in nanoseconds.
#[cfg(target_os = "macos")]
#[expect(
    deprecated,
    reason = "libc deprecated its Mach bindings in favour of the mach2 crate, which dux does not depend on"
)]
fn mach_to_nanos(abstime: u64) -> u64 {
    static TIMEBASE: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();
    let (numer, denom) = *TIMEBASE.get_or_init(|| {
        let mut info = libc::mach_timebase_info { numer: 0, denom: 0 };
        // SAFETY: fills the struct it is handed.
        let rc = unsafe { libc::mach_timebase_info(&raw mut info) };
        if rc == 0 && info.denom != 0 {
            (info.numer, info.denom)
        } else {
            (1, 1)
        }
    });
    // Saturates rather than wraps, as the Linux start time does: only some 584
    // years of uptime would leave a value past u64 nanoseconds.
    u64::try_from(u128::from(abstime) * u128::from(numer) / u128::from(denom)).unwrap_or(u64::MAX)
}

/// A process's start on the Mach absolute clock, in nanoseconds.
#[cfg(target_os = "macos")]
fn macos_start(pid: u32) -> Option<u64> {
    let pid = libc::c_int::try_from(pid).ok()?;
    // SAFETY: zeroed is a valid value for this plain-data struct, and the
    // kernel writes at most its size for the V2 flavor.
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is the V2 struct the V2 flavor fills, and it lives
    // for the whole call.
    let rc = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V2,
            (&raw mut info).cast::<libc::rusage_info_t>(),
        )
    };
    (rc == 0).then(|| mach_to_nanos(info.ri_proc_start_abstime))
}

/// One process, identified across two looks at the table: a pid alone can be
/// reused, a pid with its start time cannot (in practice).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ProcessIdentity {
    /// The process id.
    pub pid: u32,
    /// When it started, in nanoseconds since boot; 0 when the platform would not say.
    pub start_time: u64,
    /// The machine boot it was recorded in ([`current_boot`]); an identity from
    /// another boot is void, however well its pid and start time match.
    #[serde(default)]
    pub boot: u64,
}

/// One row of the process table, as much of it as these questions need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcRow {
    /// The process id.
    pub pid: u32,
    /// The parent's pid, when known.
    pub ppid: Option<u32>,
    /// `None` when the process exited between the listing and the question.
    pub sid: Option<u32>,
    /// When it started, in nanoseconds since boot (see [`process_start`]); 0
    /// when the platform would not say (another user's process on macOS).
    pub start_time: u64,
    /// The process's name.
    pub name: String,
    /// A zombie has exited: it holds no files and writes nothing.
    pub exited: bool,
}

impl ProcRow {
    /// The process as told apart from a later one that reuses its pid.
    pub fn identity(&self) -> ProcessIdentity {
        ProcessIdentity {
            pid: self.pid,
            start_time: self.start_time,
            boot: current_boot(),
        }
    }
}

/// Every live process that belongs to one of `sessions`, or was `known` from an
/// earlier look, together with all of their live descendants.
pub fn members(
    table: &[ProcRow],
    sessions: &[ProcessSession],
    known: &[ProcessIdentity],
    self_pid: u32,
) -> Vec<ProcRow> {
    let by_pid: HashMap<u32, &ProcRow> = table.iter().map(|row| (row.pid, row)).collect();
    // A session counts by its number only while its recorded leader is alive with
    // the recorded identity; after that only processes recorded by identity count.
    let led: HashMap<u32, u64> = sessions
        .iter()
        .filter(|session| session.is_this_boot())
        .filter(|session| {
            // A zombie leader still counts: its pid stays allocated until reaped,
            // so the session number cannot be handed out again.
            leader_unreaped(session)
                || by_pid.get(&session.sid).is_some_and(|leader| {
                    leader.sid == Some(leader.pid)
                        && (leader.start_time == UNKNOWN_START
                            || (leader.start_time.saturating_add(START_TIME_SLACK)
                                >= session.started_at
                                && leader.start_time
                                    <= session.started_at.saturating_add(START_TIME_SLACK)))
                })
        })
        .map(|session| {
            (
                session.sid,
                session.started_at.saturating_sub(START_TIME_SLACK),
            )
        })
        .collect();
    let known: HashSet<ProcessIdentity> = known.iter().copied().collect();
    let eligible = |row: &ProcRow| !row.exited && row.pid != self_pid && row.pid > 1;

    let mut children: HashMap<u32, Vec<&ProcRow>> = HashMap::new();
    for row in table {
        if let Some(ppid) = row.ppid {
            children.entry(ppid).or_default().push(row);
        }
    }

    let mut found: Vec<ProcRow> = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    let mut queue: Vec<&ProcRow> = table
        .iter()
        .filter(|row| {
            row.sid
                .and_then(|sid| led.get(&sid))
                .is_some_and(|earliest| {
                    row.start_time == UNKNOWN_START || row.start_time >= *earliest
                })
                || known.contains(&row.identity())
        })
        .collect();
    while let Some(row) = queue.pop() {
        if !seen.insert(row.pid) {
            continue;
        }
        if eligible(row) {
            found.push(row.clone());
        }
        // Descendants by parent chain, each started no earlier than its parent, so
        // a reused pid is not taken for ours; a zombie's children are still followed.
        if let Some(kids) = children.get(&row.pid) {
            queue.extend(
                kids.iter().copied().filter(|kid| {
                    kid.start_time == UNKNOWN_START || kid.start_time >= row.start_time
                }),
            );
        }
    }
    found.sort_by_key(|row| row.pid);
    found
}

/// The processes still running in `session` when its leader was seen to exit,
/// recorded as the session's evidence from then on. Blocking: a worker's call.
pub(crate) fn survivors_at_leader_exit(session: ProcessSession) -> Vec<ProcessIdentity> {
    if !session.is_this_boot() {
        return Vec::new();
    }
    let earliest = session.started_at.saturating_sub(START_TIME_SLACK);
    read_process_table()
        .iter()
        .filter(|row| {
            !row.exited
                && row.sid == Some(session.sid)
                && (row.start_time == UNKNOWN_START || row.start_time >= earliest)
                && row.pid != std::process::id()
        })
        .map(ProcRow::identity)
        .collect()
}

/// The process table, read off the platform. Blocking file and syscall work:
/// call it from a worker thread, never the UI thread.
pub fn read_process_table() -> Vec<ProcRow> {
    crate::engine::destructive_guard::assert_off_engine_thread("reading the process table");
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        entries
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
            .filter_map(|pid| {
                let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
                parse_linux_stat(pid, &stat)
            })
            .collect()
    }
    #[cfg(target_os = "macos")]
    {
        use sysinfo::{ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};
        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing(),
        );
        sys.processes()
            .iter()
            .filter(|(_, process)| process.thread_kind().is_none())
            .map(|(pid, process)| ProcRow {
                pid: pid.as_u32(),
                ppid: process.parent().map(sysinfo::Pid::as_u32),
                sid: process.session_id().map(sysinfo::Pid::as_u32),
                start_time: macos_start(pid.as_u32()).unwrap_or(UNKNOWN_START),
                name: process.name().to_string_lossy().into_owned(),
                exited: matches!(
                    process.status(),
                    ProcessStatus::Zombie | ProcessStatus::Dead
                ),
            })
            .collect()
    }
}

/// [`read_process_table`] that fails when the table cannot be read, rather than
/// answering no processes; a process vanishing mid-read is not a failure.
///
/// # Errors
///
/// Fails when the process table cannot be listed or a process's entry cannot be read or understood.
pub fn read_process_table_strict() -> Result<Vec<ProcRow>, String> {
    crate::engine::destructive_guard::assert_off_engine_thread("reading the process table");
    #[cfg(test)]
    if TABLE_UNREADABLE.get() {
        return Err("/proc could not be listed: Too many open files (os error 24)".to_string());
    }
    #[cfg(target_os = "linux")]
    {
        let ticks_per_second = clock_ticks_per_second();
        let entries = std::fs::read_dir("/proc")
            .map_err(|error| format!("/proc could not be listed: {error}"))?;
        let mut rows = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| format!("/proc could not be listed: {error}"))?;
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            let path = format!("/proc/{pid}/stat");
            let read = std::fs::read(&path);
            if let Some(row) =
                linux_stat_row(pid, read, &mut || std::fs::read(&path), ticks_per_second)?
            {
                rows.push(row);
            }
        }
        non_empty_table(rows)
    }
    #[cfg(target_os = "macos")]
    {
        non_empty_table(read_process_table())
    }
}

#[cfg(test)]
thread_local! {
    /// Makes [`read_process_table_strict`] fail on this thread, the way it does
    /// when dux has run out of file descriptors.
    static TABLE_UNREADABLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// dux is always in the table, so an empty one was not read.
fn non_empty_table(rows: Vec<ProcRow>) -> Result<Vec<ProcRow>, String> {
    if rows.is_empty() {
        Err("the process list came back empty".to_string())
    } else {
        Ok(rows)
    }
}

/// A process of this user working in one of the folders handed to
/// [`occupants_of`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Occupant {
    /// The process id.
    pub pid: u32,
    /// The command it runs.
    pub command: String,
    /// The directory it is working in.
    pub cwd: std::path::PathBuf,
}

/// Every inspectable process of the current user in `table` (this one excluded)
/// working in or under one of `folders`. Blocking.
///
/// # Errors
///
/// Fails when a process's owner or working directory cannot be read.
pub fn occupants_of(
    table: &[ProcRow],
    folders: &[std::path::PathBuf],
) -> Result<Vec<Occupant>, String> {
    let me = rustix::process::geteuid().as_raw();
    let mut mine: Vec<&ProcRow> = Vec::new();
    for row in table
        .iter()
        .filter(|row| !row.exited && row.pid != std::process::id())
    {
        if process_uid(row.pid)? == Some(me) {
            mine.push(row);
        }
    }
    let pids: Vec<u32> = mine.iter().map(|row| row.pid).collect();
    let report = crate::file_drop::process_cwds(&pids);
    let folders: Vec<std::path::PathBuf> = folders
        .iter()
        .flat_map(|folder| crate::worktree_ops::spellings(folder))
        .collect();
    Ok(mine
        .into_iter()
        .filter_map(|row| {
            let cwd = report.found.get(&row.pid)?;
            crate::worktree_ops::known_under(&folders, cwd).then(|| Occupant {
                pid: row.pid,
                command: row.name.clone(),
                cwd: cwd.clone(),
            })
        })
        .collect())
}

/// Who owns a process: `None` when it is gone.
fn process_uid(pid: u32) -> Result<Option<u32>, String> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        match std::fs::metadata(format!("/proc/{pid}")) {
            Ok(meta) => Ok(Some(meta.uid())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("who owns process {pid} could not be read: {error}")),
        }
    }
    #[cfg(target_os = "macos")]
    {
        // The short BSD info, which the kernel answers for another user's process
        // too; `libc` declares neither it nor its struct, so both follow `<sys/proc_info.h>`.
        const PROC_PIDT_SHORTBSDINFO: libc::c_int = 13;
        #[repr(C)]
        #[expect(
            clippy::struct_field_names,
            reason = "the fields mirror <sys/proc_info.h>, prefix included"
        )]
        struct ProcBsdShortInfo {
            pbsi_pid: u32,
            pbsi_ppid: u32,
            pbsi_pgid: u32,
            pbsi_status: u32,
            pbsi_comm: [libc::c_char; 16],
            pbsi_flags: u32,
            pbsi_uid: libc::uid_t,
            pbsi_gid: libc::gid_t,
            pbsi_ruid: libc::uid_t,
            pbsi_rgid: libc::gid_t,
            pbsi_svuid: libc::uid_t,
            pbsi_svgid: libc::gid_t,
            pbsi_rfu: u32,
        }
        const _: () = assert!(std::mem::size_of::<ProcBsdShortInfo>() == 64);
        let size = std::mem::size_of::<ProcBsdShortInfo>();
        let size_arg = libc::c_int::try_from(size)
            .expect("the 64-byte struct size asserted above fits in a c_int");
        // SAFETY: zeroed is a valid value for this plain-data struct.
        let mut info: ProcBsdShortInfo = unsafe { std::mem::zeroed() };
        let Ok(raw) = libc::c_int::try_from(pid) else {
            return Ok(None);
        };
        // SAFETY: the buffer is exactly the struct the flavor fills, and its
        // size is passed with it.
        let written = unsafe {
            libc::proc_pidinfo(
                raw,
                PROC_PIDT_SHORTBSDINFO,
                0,
                (&raw mut info).cast::<libc::c_void>(),
                size_arg,
            )
        };
        if usize::try_from(written).ok() == Some(size) {
            return Ok(Some(info.pbsi_uid));
        }
        let error = std::io::Error::last_os_error();
        // ESRCH is the kernel saying the process is gone, which includes one
        // already exiting that signal 0 still finds for a moment.
        if error.raw_os_error() == Some(libc::ESRCH) || !crate::file_drop::process_can_answer(pid) {
            Ok(None)
        } else {
            Err(format!("who owns process {pid} could not be read: {error}"))
        }
    }
}

/// The live members of `sessions` and their descendants right now, as identities,
/// so a later look finds one whose parent link has since been cut. Blocking.
pub fn snapshot(sessions: &[ProcessSession]) -> Vec<ProcessIdentity> {
    members(&read_process_table(), sessions, &[], std::process::id())
        .iter()
        .map(ProcRow::identity)
        .collect()
}

/// What a purge has to work with. The real one reads the platform's process
/// table and sends real signals; tests substitute a scripted one.
pub trait ProcessOps {
    /// The current process table.
    ///
    /// # Errors
    ///
    /// Fails when the table cannot be read.
    fn table(&mut self) -> Result<Vec<ProcRow>, String>;
    /// Sends `signal` to `pid`; a process already gone is not an error.
    fn signal(&mut self, pid: u32, signal: rustix::process::Signal);
    /// The current time.
    fn now(&self) -> Instant;
    /// Waits for `duration`.
    fn sleep(&mut self, duration: Duration);
}

/// The platform's process table and signals.
pub(crate) struct SystemProcesses;

impl ProcessOps for SystemProcesses {
    fn table(&mut self) -> Result<Vec<ProcRow>, String> {
        read_process_table_strict()
    }

    fn signal(&mut self, pid: u32, signal: rustix::process::Signal) {
        if let Some(pid) = rustix::process::Pid::from_raw(pid.cast_signed()) {
            // ESRCH (already gone) is the ordinary race with a process exiting;
            // the next look at the table says whether it went.
            let _ = rustix::process::kill_process(pid, signal);
        }
    }

    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// How a purge ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PurgeOutcome {
    /// Nothing is left. `stopped` counts the processes it had to ask.
    Clean {
        /// How many processes it had to ask to stop.
        stopped: usize,
    },
    /// These were still running after SIGKILL and the settle wait.
    Survivors(Vec<ProcRow>),
    /// The process table could not be read, so what is still running is not
    /// known; the reason says why.
    Unreadable(String),
}

/// End every process in `sessions`, `known`, and below either: SIGTERM and
/// SIGHUP, SIGKILL whatever is left after `grace`, then wait up to
/// [`KILL_SETTLE`] more. Bounded by `grace + KILL_SETTLE`. Blocking.
pub fn purge(
    ops: &mut dyn ProcessOps,
    sessions: &[ProcessSession],
    known: &[ProcessIdentity],
    grace: Duration,
) -> PurgeOutcome {
    if sessions.is_empty() && known.is_empty() {
        return PurgeOutcome::Clean { stopped: 0 };
    }
    let self_pid = std::process::id();
    let start = ops.now();
    let kill_at = start + grace;
    let give_up_at = kill_at + KILL_SETTLE;
    let mut asked: HashSet<ProcessIdentity> = HashSet::new();
    loop {
        let now = ops.now();
        let table = match ops.table() {
            Ok(table) => table,
            Err(why) => return PurgeOutcome::Unreadable(why),
        };
        let alive = members(&table, sessions, known, self_pid);
        if alive.is_empty() {
            return PurgeOutcome::Clean {
                stopped: asked.len(),
            };
        }
        if now >= give_up_at {
            return PurgeOutcome::Survivors(alive);
        }
        for row in &alive {
            if asked.insert(row.identity()) {
                ops.signal(row.pid, rustix::process::Signal::TERM);
                ops.signal(row.pid, rustix::process::Signal::HUP);
            }
            if now >= kill_at {
                ops.signal(row.pid, rustix::process::Signal::KILL);
            }
        }
        ops.sleep(PURGE_POLL);
    }
}

/// One line per survivor for a status or a log: `name (pid N)`.
pub fn describe(rows: &[ProcRow]) -> String {
    rows.iter()
        .map(|row| format!("{} (pid {})", row.name, row.pid))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Which sessions a folder lookup returns: the ones standalone agents started,
/// or every other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionStarter {
    /// Sessions a standalone agent started.
    StandaloneAgent,
    /// Sessions anything else started.
    NotAStandaloneAgent,
}

/// The sessions every agent has started, kept while the agent exists, so a
/// worktree removal can end what a closed tab or startup command left behind.
///
/// Runtime only: after a restart nothing guarantees the pid still names a session.
#[derive(Clone, Default)]
pub struct AgentProcessRegistry {
    inner: Arc<Mutex<RegistryInner>>,
}

impl std::fmt::Debug for AgentProcessRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The state sits behind a lock a Debug print must not take, so this
        // says how many handles share it and nothing about what it holds.
        f.debug_struct("AgentProcessRegistry")
            .field("handles", &Arc::strong_count(&self.inner))
            .finish_non_exhaustive()
    }
}

/// A spawn under way (see [`AgentProcessRegistry::begin_spawn`]); dropping it
/// says the spawn has registered its session or given up.
pub struct SpawnTicket {
    registry: AgentProcessRegistry,
    id: u64,
}

impl std::fmt::Debug for SpawnTicket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpawnTicket")
            .field("registry", &self.registry)
            .field("id", &self.id)
            .finish()
    }
}

impl Drop for SpawnTicket {
    fn drop(&mut self) {
        self.registry
            .lock()
            .spawning
            .retain(|(id, _)| *id != self.id);
    }
}

/// What a spawn asks before starting a process in a folder: it announces itself
/// to the registry and only then checks that no removal has claimed the folder.
#[derive(Clone, Default, Debug)]
pub struct SpawnGate {
    registry: AgentProcessRegistry,
    ops: crate::worktree_ops::WorktreeOps,
}

impl SpawnGate {
    /// A gate over `registry` that checks removals through `ops`.
    pub fn new(registry: AgentProcessRegistry, ops: crate::worktree_ops::WorktreeOps) -> Self {
        Self { registry, ops }
    }

    /// The ticket for a spawn in `folder`, kept until the session is registered,
    /// or the refusal when a removal of it or of a folder containing it is under way.
    ///
    /// # Errors
    ///
    /// Fails with that refusal.
    pub fn enter(
        &self,
        folder: &std::path::Path,
    ) -> Result<SpawnTicket, crate::worktree_ops::HoldRefused> {
        let ticket = self.registry.begin_spawn(folder);
        match self.ops.removal_refusal(folder) {
            Some(refused) => Err(refused),
            None => Ok(ticket),
        }
    }
}

/// What a PTY's client runs once its child is gone, and when it records into a
/// registry, which registry and session.
pub(crate) struct LeaderExitHook {
    run: Box<dyn FnOnce() + Send>,
    recording: Option<(AgentProcessRegistry, ProcessSession)>,
}

impl LeaderExitHook {
    /// Run it.
    pub(crate) fn run(self) {
        (self.run)();
    }

    /// The registry and session it records into, if any.
    pub(crate) fn recording(&self) -> Option<(AgentProcessRegistry, ProcessSession)> {
        self.recording.clone()
    }
}

impl<F: ?Sized + FnOnce() + Send + 'static> From<Box<F>> for LeaderExitHook {
    fn from(run: Box<F>) -> Self {
        Self {
            run: Box::new(run),
            recording: None,
        }
    }
}

/// How long an occupancy look waits for a record of what an exited leader
/// left running to be written. Writing one is a look at the process table.
pub(crate) const RECORDING_WAIT: Duration = Duration::from_secs(10);

/// How long a removal waits for a spawn in its folder to register its session; a
/// spawn takes milliseconds, and one still unregistered after this counts as running.
pub(crate) const SPAWN_WAIT: Duration = Duration::from_secs(10);

/// One write for the registry's writer thread, numbered in the order the
/// registry changed.
enum WriteJob {
    /// The whole registry, into its own table.
    Registry {
        seq: u64,
        stored: Vec<StoredSession>,
    },
    /// What the registry knows in a pending removal's folder, merged into
    /// its row.
    Pending {
        seq: u64,
        row: String,
        snapshot: RegistrySnapshot,
    },
}

/// The first pause before a failed database write is tried again, and the
/// longest it grows to.
const WRITE_RETRY_FIRST: Duration = Duration::from_millis(100);
const WRITE_RETRY_MAX: Duration = Duration::from_secs(2);

/// How far the writer thread has got.
#[derive(Default)]
struct WriterProgress {
    /// The highest change number written (or given up on, with a warning).
    done: Mutex<u64>,
    advanced: std::sync::Condvar,
}

/// The registry's database writer: one thread with one long-lived connection, so a
/// locked database can slow writes but never the engine's thread.
struct RegistryWriter {
    tx: std::sync::mpsc::Sender<WriteJob>,
    progress: Arc<WriterProgress>,
}

impl RegistryWriter {
    fn spawn(db_path: std::path::PathBuf) -> Option<Self> {
        let (tx, rx) = std::sync::mpsc::channel::<WriteJob>();
        let progress = Arc::new(WriterProgress::default());
        let thread_progress = Arc::clone(&progress);
        std::thread::Builder::new()
            .name("process-registry-writer".to_string())
            .spawn(move || Self::run(&db_path, &rx, &thread_progress))
            .map_err(|err| {
                crate::logger::warn(&format!(
                    "could not start saving the process sessions dux starts: {err}"
                ));
            })
            .ok()?;
        Some(Self { tx, progress })
    }

    fn run(
        db_path: &std::path::Path,
        rx: &std::sync::mpsc::Receiver<WriteJob>,
        progress: &WriterProgress,
    ) {
        let mut store: Option<crate::storage::SessionStore> = None;
        // What is waiting to be written: a failed write stays here and is retried
        // with a growing pause, so nothing counts as saved until it is in.
        let mut registry: Option<(u64, Vec<StoredSession>)> = None;
        let mut merges: std::collections::VecDeque<(u64, String, RegistrySnapshot)> =
            std::collections::VecDeque::new();
        let mut highest = 0;
        let mut backoff = WRITE_RETRY_FIRST;
        let mut open = true;
        loop {
            let nothing_waiting = registry.is_none() && merges.is_empty();
            if nothing_waiting {
                if !open {
                    return;
                }
                match rx.recv() {
                    Ok(job) => Self::take(job, &mut registry, &mut merges, &mut highest),
                    // Every registry handle is gone and everything is written.
                    Err(_) => return,
                }
            } else if open {
                // Something failed: wait before trying again, taking whatever
                // arrives meanwhile.
                match rx.recv_timeout(backoff) {
                    Ok(job) => Self::take(job, &mut registry, &mut merges, &mut highest),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => open = false,
                }
            } else {
                std::thread::sleep(backoff);
            }
            for job in rx.try_iter() {
                Self::take(job, &mut registry, &mut merges, &mut highest);
            }
            if store.is_none() {
                match crate::storage::SessionStore::open_live(db_path) {
                    Ok(opened) => store = Some(opened),
                    Err(err) => crate::logger::warn(&format!(
                        "could not open the session database to save the process sessions dux \
                         started; trying again: {err:#}"
                    )),
                }
            }
            let mut failed = store.is_none();
            if let Some(store) = &store {
                while let Some((_, row, snapshot)) = merges.front() {
                    match store.merge_pending_removal_registry(row, snapshot) {
                        Ok(()) => {
                            merges.pop_front();
                        }
                        Err(err) => {
                            crate::logger::warn(&format!(
                                "could not keep a pending removal current with what runs in its \
                                 folder; trying again: {err:#}"
                            ));
                            failed = true;
                            break;
                        }
                    }
                }
                if !failed && let Some((_, stored)) = &registry {
                    match store.replace_process_registry(stored) {
                        Ok(()) => registry = None,
                        Err(err) => {
                            crate::logger::warn(&format!(
                                "could not save the process sessions dux started; trying \
                                 again: {err:#}"
                            ));
                            failed = true;
                        }
                    }
                }
            }
            // Everything numbered below the oldest write still waiting is in.
            let oldest_waiting = merges
                .front()
                .map(|(seq, ..)| *seq)
                .into_iter()
                .chain(registry.as_ref().map(|(seq, _)| *seq))
                .min();
            let through = oldest_waiting.map_or(highest, |seq| seq.saturating_sub(1));
            {
                let mut done = progress
                    .done
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *done = (*done).max(through);
                progress.advanced.notify_all();
            }
            backoff = if failed {
                (backoff * 2).min(WRITE_RETRY_MAX)
            } else {
                WRITE_RETRY_FIRST
            };
        }
    }

    /// File one job: a whole registry replaces the one waiting (the latest
    /// wins), a merge joins the queue in order.
    fn take(
        job: WriteJob,
        registry: &mut Option<(u64, Vec<StoredSession>)>,
        merges: &mut std::collections::VecDeque<(u64, String, RegistrySnapshot)>,
        highest: &mut u64,
    ) {
        match job {
            WriteJob::Registry { seq, stored } => {
                *highest = (*highest).max(seq);
                // The registry waiting keeps its OLDER number: the record is
                // not saved through it until a write of the newer one lands.
                let seq = registry.as_ref().map_or(seq, |(older, _)| *older);
                *registry = Some((seq, stored));
            }
            WriteJob::Pending { seq, row, snapshot } => {
                *highest = (*highest).max(seq);
                merges.push_back((seq, row, snapshot));
            }
        }
    }
}

#[derive(Default)]
struct RegistryInner {
    /// Per session, the members dux saw running when its leader exited; the only
    /// evidence a leaderless session's members are dux's.
    survivors: HashMap<ProcessSession, Vec<ProcessIdentity>>,
    /// Each owner's sessions, with the folder each was started in.
    sessions: HashMap<String, Vec<(ProcessSession, std::path::PathBuf)>>,
    /// Sessions of agents already deleted, kept (bounded) so a removal of their
    /// folder still ends what they left behind.
    retired: std::collections::VecDeque<(ProcessSession, std::path::PathBuf)>,
    /// Agents whose startup command is running right now, and whether the
    /// agent has been deleted under it.
    startup_runs: HashMap<String, bool>,
    /// Owners that are standalone agents: no removal ends their sessions, and
    /// while they run they occupy the folder they are in.
    standalone_owners: HashSet<String>,
    /// Retired sessions whose owner was a standalone agent.
    retired_standalone: HashSet<ProcessSession>,
    /// The session database: the registry is written there on every change and
    /// read back at the next start.
    pending_store: Option<std::path::PathBuf>,
    /// The writer thread, once a database is attached.
    writer: Option<RegistryWriter>,
    /// The number of the latest change handed to the writer.
    queued: u64,
    /// Leader-exit recordings started and not yet written, by session: a
    /// removal reading what was recorded for a session waits for these first.
    recording: HashMap<ProcessSession, usize>,
    /// Spawns under way, each with the folder it starts in, so a removal can wait
    /// for one before it looks and never miss a session running there.
    spawning: Vec<(u64, std::path::PathBuf)>,
    spawn_seq: u64,
    /// The pending removals being kept current, by row id, with the folder each
    /// removes; a later start then ends exactly the set the live run would have.
    pending_folders: HashMap<String, std::path::PathBuf>,
    /// What to call each session's processes in a sentence, for the ones dux can
    /// name; a session read back from an earlier run has none.
    labels: HashMap<ProcessSession, crate::prose::Prose>,
    /// A prune of ended sessions is running because a list went past its cap.
    cap_prune_running: bool,
    /// The registry went past a cap with every session still live, and that
    /// has been logged.
    cap_overrun_logged: bool,
    /// The session of each agent's startup command that is running right now.
    startup_sessions: HashMap<String, ProcessSession>,
    /// Told, in a sentence, when a deleted agent's startup command would not
    /// stop (the engine raises it as a warning), and the grace it is given.
    startup_stop: Option<(Duration, StartupStopNotice)>,
    /// Test builds only: saving was stopped, so no writer starts again.
    #[cfg(any(test, feature = "test-support"))]
    saving_stopped: bool,
}

/// Who is told, in a sentence, that a deleted agent's startup command would
/// not stop.
type StartupStopNotice = Arc<dyn Fn(String) + Send + Sync>;

/// One registered session as a pending removal's row records it: the session, its
/// folder, and whether a standalone agent owns it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RegistryEntry {
    /// The session.
    pub session: ProcessSession,
    /// The folder it was started in.
    pub folder: std::path::PathBuf,
    /// Whether it belongs to a standalone agent, whose sessions are never ended.
    pub standalone: bool,
}

/// One registry entry as the registry's own table keeps it across restarts.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredSession {
    /// The agent (or `UNOWNED_PTYS`) it belongs to; `None` once retired.
    pub owner: Option<String>,
    /// The session.
    pub session: ProcessSession,
    /// The folder it was started in.
    pub folder: std::path::PathBuf,
    /// Whether it belongs to a standalone agent, whose sessions are never ended.
    pub standalone: bool,
    /// Its processes still running after an attempt to end them.
    pub survivors: Vec<ProcessIdentity>,
    /// What its processes are called in a sentence, so a refusal after a
    /// restart still names what is standing in a folder. A saved label this
    /// build cannot read is dropped and the entry kept.
    #[serde(default, deserialize_with = "readable_label")]
    pub label: Option<crate::prose::Prose>,
}

fn readable_label<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<crate::prose::Prose>, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Readable(Option<crate::prose::Prose>),
        Unreadable(serde::de::IgnoredAny),
    }
    Ok(
        match <Saved as serde::Deserialize>::deserialize(deserializer)? {
            Saved::Readable(label) => label,
            Saved::Unreadable(_) => None,
        },
    )
}

/// The part of the registry a removal of one folder depends on, rebuilt at the
/// next start so the resumed removal asks the same questions.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RegistrySnapshot {
    /// The registered sessions the removal depends on.
    pub entries: Vec<RegistryEntry>,
    /// Each session's processes still running after an attempt to end them.
    pub survivors: Vec<(ProcessSession, Vec<ProcessIdentity>)>,
}

impl RegistrySnapshot {
    /// Everything in `self` and in `other`, each entry and identity once.
    pub fn merge(&mut self, other: &RegistrySnapshot) {
        for entry in &other.entries {
            if !self
                .entries
                .iter()
                .any(|known| known.session == entry.session)
            {
                self.entries.push(entry.clone());
            } else if entry.standalone {
                // Owner kind is for life: once standalone, always standalone.
                for known in &mut self.entries {
                    if known.session == entry.session {
                        known.standalone = true;
                    }
                }
            }
        }
        for (session, identities) in &other.survivors {
            match self
                .survivors
                .iter_mut()
                .find(|(known, _)| known == session)
            {
                Some((_, known)) => {
                    for identity in identities {
                        if !known.contains(identity) {
                            known.push(*identity);
                        }
                    }
                }
                None => self.survivors.push((*session, identities.clone())),
            }
        }
    }
}

/// The registry key for a PTY that belongs to no agent: never purged, registered
/// so a deleted agent's reused session number is recognised as somebody else's.
pub const UNOWNED_PTYS: &str = "\u{0}unowned";

/// How many sessions of deleted agents are remembered before the ones
/// confirmed ended are dropped. A soft cap: see [`SESSIONS_PER_AGENT`].
const RETIRED_SESSIONS: usize = 1024;

/// How many sessions are remembered per agent before ended ones are dropped; a
/// soft cap, since a session with anything running is never forgotten.
const SESSIONS_PER_AGENT: usize = 256;

impl AgentProcessRegistry {
    fn lock(&self) -> crate::folder_wait::LockedQuietly<'_, RegistryInner> {
        crate::folder_wait::LockedQuietly::lock(&self.inner)
    }

    /// Remember that `session` was started for agent `agent_id` in `folder`.
    pub fn register(&self, agent_id: &str, session: ProcessSession, folder: &std::path::Path) {
        // Recorded as spelled (its parent resolved, its last component kept):
        // containment checks it under every spelling.
        let folder = crate::worktree_ops::lexical_key(folder);
        let mut inner = self.lock();
        // The kernel handed this number to a newer session: whatever was
        // recorded under it before is gone, under every key.
        let older = |(known, _): &(ProcessSession, std::path::PathBuf)| {
            known.sid == session.sid && known.started_at < session.started_at
        };
        for list in inner.sessions.values_mut() {
            list.retain(|entry| !older(entry));
        }
        inner.retired.retain(|entry| !older(entry));
        inner.survivors.retain(|known, _| {
            !(known.sid == session.sid && known.started_at < session.started_at)
        });
        let list = inner.sessions.entry(agent_id.to_string()).or_default();
        if !list.iter().any(|(known, _)| *known == session) {
            list.push((session, folder.clone()));
        }
        drop(inner);
        self.sync_pending(&folder);
        self.enforce_caps();
    }

    /// The key `session` was registered under: the agent dux started it for,
    /// or [`UNOWNED_PTYS`].
    pub(crate) fn owner_of(&self, session: &ProcessSession) -> Option<String> {
        self.lock()
            .sessions
            .iter()
            .find(|(_, list)| list.iter().any(|(known, _)| known == session))
            .map(|(owner, _)| owner.clone())
    }

    /// Remember what to call `session`'s processes in a sentence.
    pub fn label(&self, session: ProcessSession, label: impl Into<crate::prose::Prose>) {
        self.lock().labels.insert(session, label.into());
        self.persist_all();
    }

    /// Whether a list is past its cap.
    fn over_cap(inner: &RegistryInner) -> bool {
        inner.retired.len() > RETIRED_SESSIONS
            || inner
                .sessions
                .values()
                .any(|list| list.len() > SESSIONS_PER_AGENT)
    }

    /// Past a cap, drop the sessions confirmed ended, off the calling thread;
    /// nothing with a live process is dropped, and a standing overrun is logged once.
    fn enforce_caps(&self) {
        {
            let mut inner = self.lock();
            if !Self::over_cap(&inner) || inner.cap_prune_running {
                return;
            }
            inner.cap_prune_running = true;
        }
        let registry = self.clone();
        let spawned = std::thread::Builder::new()
            .name("process-registry-cap".to_string())
            .spawn(move || {
                registry.prune_gone();
                let mut inner = registry.lock();
                inner.cap_prune_running = false;
                if Self::over_cap(&inner) && !inner.cap_overrun_logged {
                    inner.cap_overrun_logged = true;
                    drop(inner);
                    crate::logger::info(
                        "dux is following more process sessions than its usual limit, because \
                         every one of them still has something running; none is forgotten \
                         while it does",
                    );
                }
            });
        if spawned.is_err() {
            self.lock().cap_prune_running = false;
        }
    }

    /// Forget `sessions` everywhere, now that nothing runs in them any more.
    pub fn unregister(&self, sessions: &[ProcessSession]) {
        let folders: Vec<std::path::PathBuf> = {
            let mut inner = self.lock();
            let mut folders = Vec::new();
            for list in inner.sessions.values_mut() {
                list.retain(|(session, folder)| {
                    let gone = sessions.contains(session);
                    if gone {
                        folders.push(folder.clone());
                    }
                    !gone
                });
            }
            inner.sessions.retain(|_, list| !list.is_empty());
            inner.retired.retain(|(session, folder)| {
                let gone = sessions.contains(session);
                if gone {
                    folders.push(folder.clone());
                }
                !gone
            });
            for session in sessions {
                inner.survivors.remove(session);
                inner.labels.remove(session);
                inner.retired_standalone.remove(session);
            }
            folders
        };
        for folder in folders {
            self.sync_pending(&folder);
        }
    }

    /// The first process dux started that stands in `folder` or under it, except
    /// those in `except`; answers structured prose naming it, for a refusal. Blocking.
    pub(crate) fn cwd_occupant(
        &self,
        folder: &std::path::Path,
        except: &[ProcessSession],
    ) -> Option<crate::prose::Prose> {
        let folder = crate::worktree_ops::spellings(folder);
        self.cwd_occupant_where(
            &|dir| crate::worktree_ops::known_under(&folder, dir),
            except,
        )
    }

    /// [`Self::cwd_occupant`] for any place `touches` picks, including a session
    /// started in an accepted folder when the process's own folder is unreadable.
    pub(crate) fn cwd_occupant_where(
        &self,
        touches: &dyn Fn(&std::path::Path) -> bool,
        except: &[ProcessSession],
    ) -> Option<crate::prose::Prose> {
        self.cwd_occupancy_where(touches, except)
            .map(CwdOccupancy::first_reason)
    }

    /// Every process dux started, except those in `except`, that stands in
    /// `folder` or under it, each named with what it runs under; or why dux
    /// cannot tell. Blocking.
    pub(crate) fn cwd_occupancy(
        &self,
        folder: &std::path::Path,
        except: &[ProcessSession],
    ) -> Option<CwdOccupancy> {
        let folder = crate::worktree_ops::spellings(folder);
        self.cwd_occupancy_where(
            &|dir| crate::worktree_ops::known_under(&folder, dir),
            except,
        )
    }

    fn cwd_occupancy_where(
        &self,
        touches: &dyn Fn(&std::path::Path) -> bool,
        except: &[ProcessSession],
    ) -> Option<CwdOccupancy> {
        type Tracked = (
            ProcessSession,
            std::path::PathBuf,
            Vec<ProcessIdentity>,
            Option<crate::prose::Prose>,
        );

        // A leader reaped a moment ago may still have its record in flight.
        if let Err(reason) = self.recordings_settled() {
            return Some(CwdOccupancy::Unsure(crate::prose::Prose::from(
                reason.as_str(),
            )));
        }
        let tracked: Vec<Tracked> = {
            let inner = self.lock();
            let mut all: Vec<(ProcessSession, std::path::PathBuf)> = inner
                .sessions
                .values()
                .flatten()
                .chain(inner.retired.iter())
                .filter(|(session, _)| !except.contains(session))
                .cloned()
                .collect();
            all.sort_by_key(|(session, _)| (session.sid, session.started_at));
            all.dedup_by_key(|(session, _)| *session);
            all.into_iter()
                .map(|(session, started_in)| {
                    (
                        session,
                        started_in,
                        inner.survivors.get(&session).cloned().unwrap_or_default(),
                        inner.labels.get(&session).cloned(),
                    )
                })
                .collect()
        };
        if tracked.is_empty() {
            return None;
        }
        let table = match read_process_table_strict() {
            Ok(table) => table,
            Err(why) => {
                return Some(CwdOccupancy::Unsure(crate::prose::Prose::new().text(
                    format!(
                        "dux could not check whether anything it started is still working \
                         there: the process list could not be read ({why}); try again in a moment"
                    ),
                )));
            }
        };
        let self_pid = std::process::id();
        let mut programs = Vec::new();
        for (session, started_in, known, label) in tracked {
            let running = members(&table, &[session], &known, self_pid);
            if running.is_empty() {
                continue;
            }
            let pids: Vec<u32> = running.iter().map(|row| row.pid).collect();
            let report = crate::file_drop::process_cwds(&pids);
            match judge_cwds(touches, &running, &table, &report, &started_in) {
                CwdVerdict::Clear => {}
                CwdVerdict::Inside(rows) => {
                    programs.extend(rows.into_iter().map(|row| {
                        crate::folder_programs::FolderProgram {
                            pid: row.pid,
                            start_time: row.start_time,
                            command: row.name.clone(),
                            session,
                            under: label.clone(),
                        }
                    }));
                }
                CwdVerdict::Unknown(row) => {
                    let who =
                        label.unwrap_or_else(|| crate::prose::Prose::from("a process dux started"));
                    // A program that stands there and was found first still
                    // names the refusal, as it did before this one was seen.
                    if let Some(first) = programs.into_iter().next() {
                        return Some(CwdOccupancy::Unsure(occupant_reason(&first)));
                    }
                    return Some(CwdOccupancy::Unsure(
                        crate::prose::Prose::new()
                            .text(format!(
                                "dux could not check where its terminals and processes are \
                                 working: it could not read the current folder of {} (pid {}), \
                                 started by ",
                                row.name, row.pid,
                            ))
                            .then(who)
                            .text(format!(
                                " in this folder{}, so it cannot rule out that it is still \
                                 standing here; close it or try again",
                                report
                                    .failure
                                    .as_deref()
                                    .map_or_default(|why| format!(" ({why})"))
                            )),
                    ));
                }
            }
        }
        (!programs.is_empty()).then_some(CwdOccupancy::Programs(programs))
    }

    /// [`Self::register`] for a standalone agent's session (see
    /// `standalone_owners`).
    pub(crate) fn register_standalone(
        &self,
        agent_id: &str,
        session: ProcessSession,
        folder: &std::path::Path,
    ) {
        self.lock().standalone_owners.insert(agent_id.to_string());
        self.register(agent_id, session, folder);
    }

    /// Mark `agent_id` as a standalone agent, so its sessions keep that kind.
    pub(crate) fn mark_standalone(&self, agent_id: &str) {
        let folders: Vec<std::path::PathBuf> = {
            let mut inner = self.lock();
            inner.standalone_owners.insert(agent_id.to_string());
            inner
                .sessions
                .get(agent_id)
                .map_or_default(|list| list.iter().map(|(_, folder)| folder.clone()).collect())
        };
        for folder in folders {
            self.sync_pending(&folder);
        }
    }

    fn is_standalone_entry(
        inner: &RegistryInner,
        owner: Option<&str>,
        session: &ProcessSession,
    ) -> bool {
        owner.is_some_and(|owner| inner.standalone_owners.contains(owner))
            || inner.retired_standalone.contains(session)
    }

    /// Keep the pending removal `row_id` of `folder` current in `db_path`
    /// from now on, and write what the registry already knows into it.
    pub(crate) fn watch_pending(
        &self,
        row_id: &str,
        folder: &std::path::Path,
        db_path: &std::path::Path,
    ) {
        {
            let mut inner = self.lock();
            self.ensure_writer(&mut inner, db_path);
            inner
                .pending_folders
                .insert(row_id.to_string(), crate::worktree_ops::lexical_key(folder));
        }
        self.sync_pending(folder);
    }

    /// Stop keeping `row_id` current: its removal has run.
    pub(crate) fn unwatch_pending(&self, row_id: &str) {
        self.lock().pending_folders.remove(row_id);
    }

    /// Start the writer for `db_path`, if none runs yet.
    fn ensure_writer(&self, inner: &mut RegistryInner, db_path: &std::path::Path) {
        #[cfg(any(test, feature = "test-support"))]
        if inner.saving_stopped {
            return;
        }
        if inner.writer.is_none() {
            #[cfg(any(test, feature = "test-support"))]
            self.stop_saving_with_the_test_folder(db_path);
            inner.pending_store = Some(db_path.to_path_buf());
            inner.writer = RegistryWriter::spawn(db_path.to_path_buf());
        }
    }

    /// Hand the writer one job, numbered now, under the registry's lock, so
    /// the numbers follow the order the registry changed in.
    fn enqueue(inner: &mut RegistryInner, job: impl FnOnce(u64) -> WriteJob) {
        let Some(writer) = &inner.writer else {
            return;
        };
        let seq = inner.queued + 1;
        if writer.tx.send(job(seq)).is_ok() {
            inner.queued = seq;
        }
    }

    /// The write path into the database: every registry change lands here as a job
    /// for the writer thread, which never waits.
    fn sync_pending(&self, changed: &std::path::Path) {
        let mut inner = self.lock();
        if inner.writer.is_none() {
            return;
        }
        let stored = Self::stored_locked(&inner);
        Self::enqueue(&mut inner, |seq| WriteJob::Registry { seq, stored });
        let rows: Vec<(String, std::path::PathBuf)> = inner
            .pending_folders
            .iter()
            .filter(|(_, folder)| crate::worktree_ops::folder_contains(folder, changed))
            .map(|(row, folder)| (row.clone(), folder.clone()))
            .collect();
        for (row, folder) in rows {
            let snapshot = Self::snapshot_in_locked(&inner, &folder);
            Self::enqueue(&mut inner, |seq| WriteJob::Pending { seq, row, snapshot });
        }
    }

    /// Hand the whole registry to the writer. Part of the one write path.
    fn persist_all(&self) {
        let mut inner = self.lock();
        if inner.writer.is_none() {
            return;
        }
        let stored = Self::stored_locked(&inner);
        Self::enqueue(&mut inner, |seq| WriteJob::Registry { seq, stored });
    }

    /// The registry as its table keeps it.
    fn stored_locked(inner: &RegistryInner) -> Vec<StoredSession> {
        let live = inner
            .sessions
            .iter()
            .flat_map(|(owner, list)| list.iter().map(move |entry| (Some(owner.clone()), entry)));
        let retired = inner.retired.iter().map(|entry| (None, entry));
        live.chain(retired)
            .map(|(owner, (session, folder))| StoredSession {
                standalone: Self::is_standalone_entry(inner, owner.as_deref(), session),
                owner,
                session: *session,
                folder: folder.clone(),
                survivors: inner.survivors.get(session).cloned().unwrap_or_default(),
                label: inner.labels.get(session).cloned(),
            })
            .collect()
    }

    /// Wait, at most `timeout`, until every change so far is in the database;
    /// `true` once it is, or at once with no database attached. Blocking.
    pub fn flush(&self, timeout: Duration) -> bool {
        let (target, progress) = {
            let inner = self.lock();
            match &inner.writer {
                Some(writer) => (inner.queued, Arc::clone(&writer.progress)),
                None => return true,
            }
        };
        let deadline = Instant::now() + timeout;
        let mut done = progress
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *done < target {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            done = progress
                .advanced
                .wait_timeout(done, deadline - now)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        true
    }

    /// Test builds only: waits, at most `timeout`, for every recording in flight and every change
    /// handed to the database so far to be written, and from then on writes nothing more, so no
    /// write lands in a test's folder while it is removed. Answers whether all was written.
    ///
    /// # Panics
    ///
    /// Never: the writer's progress is only locked to read or advance it.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn stop_saving_for_tests(&self, timeout: Duration) -> bool {
        self.wait_for_all_recordings(timeout);
        let (target, progress) = {
            let mut inner = self.lock();
            let queued = inner.queued;
            inner.saving_stopped = true;
            match inner.writer.take() {
                Some(writer) => (queued, Arc::clone(&writer.progress)),
                None => return true,
            }
        };
        let deadline = Instant::now() + timeout;
        let mut done = progress
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *done < target {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            done = progress
                .advanced
                .wait_timeout(done, deadline - now)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        true
    }

    /// Test builds only: the writer, which outlives the engine, stops before the test folder
    /// holding `db_path` is removed; a database in no test folder fails the test.
    #[cfg(any(test, feature = "test-support"))]
    fn stop_saving_with_the_test_folder(&self, db_path: &std::path::Path) {
        let registry = self.clone();
        let registered = crate::test_scratch::stop_before_removal_of(db_path, move || {
            if registry.stop_saving_for_tests(Duration::from_secs(10)) {
                Ok(())
            } else {
                Err("the process registry was still saving when the test's folder went".to_string())
            }
        });
        assert!(
            registered || crate::test_scratch::spawned_by_a_test(),
            "the session database {} is in no test folder: make the folder with \
             dux_core::test_scratch::ScratchDir, so the process registry's writer stops before \
             the folder is removed, or set {} on a dux binary the test starts",
            db_path.display(),
            crate::test_scratch::SPAWNED_BY_A_TEST
        );
    }

    /// Attach the session database: read back what an earlier run started in this
    /// boot, write every change from now on, and prune dead sessions off-thread.
    ///
    /// Answers that prune's thread, for a test that must know it has finished.
    pub(crate) fn attach_store(
        &self,
        db_path: &std::path::Path,
    ) -> Option<std::thread::JoinHandle<()>> {
        let loaded = crate::storage::SessionStore::open_live(db_path)
            .and_then(|store| store.load_process_registry());
        {
            let mut inner = self.lock();
            self.ensure_writer(&mut inner, db_path);
            match loaded {
                Ok(stored) => {
                    for entry in stored.into_iter().filter(|e| e.session.is_this_boot()) {
                        let known = (entry.session, entry.folder.clone());
                        if let Some(owner) = &entry.owner {
                            let list = inner.sessions.entry(owner.clone()).or_default();
                            if !list.contains(&known) {
                                list.push(known);
                            }
                            if entry.standalone {
                                inner.standalone_owners.insert(owner.clone());
                            }
                        } else {
                            inner.retired.push_back(known);
                            if entry.standalone {
                                inner.retired_standalone.insert(entry.session);
                            }
                        }
                        if !entry.survivors.is_empty() {
                            inner.survivors.insert(entry.session, entry.survivors);
                        }
                        if let Some(label) = entry.label {
                            inner.labels.insert(entry.session, label);
                        }
                    }
                }
                Err(err) => crate::logger::warn(&format!(
                    "could not read back the process sessions an earlier run started: {err:#}"
                )),
            }
        }
        let registry = self.clone();
        std::thread::Builder::new()
            .name("process-registry-prune".to_string())
            .spawn(move || registry.prune_gone())
            .map_err(|err| {
                crate::logger::debug(&format!("could not prune the process registry: {err}"));
            })
            .ok()
    }

    /// Drop every session nothing of which is still running, and save the result;
    /// a table that cannot be read prunes nothing. Blocking.
    pub(crate) fn prune_gone(&self) {
        self.prune_gone_with(read_process_table_strict);
    }

    /// [`Self::prune_gone`] against the table `read` returns.
    fn prune_gone_with(&self, read: impl FnOnce() -> Result<Vec<ProcRow>, String>) {
        // Only what was registered before the table is read can be judged by it:
        // a later session is missing because it did not exist yet, not because it ended.
        let candidates: HashSet<ProcessSession> = {
            let inner = self.lock();
            inner
                .sessions
                .values()
                .flatten()
                .chain(inner.retired.iter())
                .map(|(session, _)| *session)
                .collect()
        };
        let table = match read() {
            Ok(table) => table,
            Err(why) => {
                crate::logger::warn(&format!(
                    "kept every recorded process session this round, because the process list \
                     could not be read: {why}"
                ));
                return;
            }
        };
        let gone: HashSet<ProcessSession> = {
            let inner = self.lock();
            candidates
                .into_iter()
                .filter(|session| {
                    let known = inner.survivors.get(session).cloned().unwrap_or_default();
                    members(&table, &[*session], &known, std::process::id()).is_empty()
                        && !inner.recording.contains_key(session)
                })
                .collect()
        };
        if gone.is_empty() {
            self.persist_all();
            return;
        }
        {
            let mut inner = self.lock();
            for list in inner.sessions.values_mut() {
                list.retain(|(session, _)| !gone.contains(session));
            }
            inner.retired.retain(|(session, _)| !gone.contains(session));
            inner.survivors.retain(|session, _| !gone.contains(session));
            inner.labels.retain(|session, _| !gone.contains(session));
            inner
                .retired_standalone
                .retain(|session| !gone.contains(session));
        }
        self.persist_all();
    }

    /// Note that a leader-exit recording for `session` has started.
    fn begin_recording(&self, session: ProcessSession) {
        *self.lock().recording.entry(session).or_default() += 1;
    }

    fn end_recording(&self, session: ProcessSession) {
        let mut inner = self.lock();
        if let Some(count) = inner.recording.get_mut(&session) {
            *count -= 1;
            if *count == 0 {
                inner.recording.remove(&session);
            }
        }
    }

    /// Wait, bounded, until every leader-exit recording for `sessions` has been
    /// written, so a removal never reads a record before it lands.
    pub(crate) fn wait_for_recordings(&self, sessions: &[ProcessSession], timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let pending = {
                let inner = self.lock();
                sessions
                    .iter()
                    .any(|session| inner.recording.contains_key(session))
            };
            if !pending {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Announce a spawn in `folder`, taken before the check that nothing forbids
    /// starting there and kept until the session is registered.
    pub(crate) fn begin_spawn(&self, folder: &std::path::Path) -> SpawnTicket {
        let mut inner = self.lock();
        inner.spawn_seq += 1;
        let id = inner.spawn_seq;
        inner
            .spawning
            .push((id, crate::worktree_ops::lexical_key(folder)));
        SpawnTicket {
            registry: self.clone(),
            id,
        }
    }

    /// Wait until no spawn in `folder` or under it is still unregistered; `false`
    /// when `timeout` passed first. Blocking.
    pub(crate) fn wait_for_spawns(&self, folder: &std::path::Path, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let pending =
                self.lock().spawning.iter().any(|(_, started_in)| {
                    crate::worktree_ops::folder_contains(folder, started_in)
                });
            if !pending {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Wait, bounded by [`RECORDING_WAIT`], for every record of what an exited
    /// leader left running; `Err` when one did not settle, so the look fails closed.
    pub(crate) fn recordings_settled(&self) -> Result<(), String> {
        self.recordings_settled_within(RECORDING_WAIT)
    }

    fn recordings_settled_within(&self, timeout: Duration) -> Result<(), String> {
        self.wait_for_all_recordings(timeout);
        if self.lock().recording.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "dux could not confirm what its processes left running there: a record of them \
                 was still being written after {} seconds; try again in a moment",
                timeout.as_secs()
            ))
        }
    }

    /// The running members of `sessions` and of `known`, once every record in
    /// flight has landed. Blocking: reads the process table.
    pub(crate) fn running_members(
        &self,
        sessions: &[ProcessSession],
        known: &[ProcessIdentity],
    ) -> Result<Vec<ProcRow>, String> {
        self.recordings_settled()?;
        let table = read_process_table_strict().map_err(|why| {
            format!(
                "dux could not confirm what its processes are running there: the process list \
                 could not be read ({why}); try again in a moment"
            )
        })?;
        let mut known = known.to_vec();
        known.extend(self.survivors_of(sessions));
        Ok(members(&table, sessions, &known, std::process::id()))
    }

    /// [`Self::wait_for_recordings`] for every recording in flight.
    pub(crate) fn wait_for_all_recordings(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline && !self.lock().recording.is_empty() {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn snapshot_in_locked(inner: &RegistryInner, folder: &std::path::Path) -> RegistrySnapshot {
        let live = inner
            .sessions
            .iter()
            .flat_map(|(owner, list)| list.iter().map(move |entry| (Some(owner.as_str()), entry)));
        let retired = inner.retired.iter().map(|entry| (None, entry));
        let mut snapshot = RegistrySnapshot::default();
        for (owner, (session, started_in)) in live.chain(retired) {
            if !crate::worktree_ops::folder_contains(folder, started_in) {
                continue;
            }
            snapshot.merge(&RegistrySnapshot {
                entries: vec![RegistryEntry {
                    session: *session,
                    folder: started_in.clone(),
                    standalone: Self::is_standalone_entry(inner, owner, session),
                }],
                survivors: inner
                    .survivors
                    .get(session)
                    .map_or_default(|identities| vec![(*session, identities.clone())]),
            });
        }
        snapshot
    }

    /// A registry holding exactly `snapshot`, for a removal finished at the
    /// next start: it answers every question the same way the live run's did.
    pub(crate) fn from_snapshot(snapshot: &RegistrySnapshot) -> Self {
        let registry = Self::default();
        {
            let mut inner = registry.lock();
            for entry in &snapshot.entries {
                inner
                    .retired
                    .push_back((entry.session, entry.folder.clone()));
                if entry.standalone {
                    inner.retired_standalone.insert(entry.session);
                }
            }
            for (session, identities) in &snapshot.survivors {
                inner.survivors.insert(*session, identities.clone());
            }
        }
        registry
    }

    /// Record `identities` as members of `session`, and into any pending removal
    /// of the folder the session runs in.
    pub(crate) fn record_survivors(&self, session: ProcessSession, identities: &[ProcessIdentity]) {
        if identities.is_empty() {
            return;
        }
        let folder = {
            let mut inner = self.lock();
            let entry = inner.survivors.entry(session).or_default();
            for identity in identities {
                if !entry.contains(identity) {
                    entry.push(*identity);
                }
            }
            inner
                .sessions
                .values()
                .flatten()
                .chain(inner.retired.iter())
                .find(|(known, _)| *known == session)
                .map(|(_, folder)| folder.clone())
        };
        if let Some(folder) = folder {
            self.sync_pending(&folder);
        }
    }

    /// The recorded members of each of `sessions`.
    pub(crate) fn survivors_of(&self, sessions: &[ProcessSession]) -> Vec<ProcessIdentity> {
        let inner = self.lock();
        sessions
            .iter()
            .filter_map(|session| inner.survivors.get(session))
            .flatten()
            .copied()
            .collect()
    }

    /// A callback for a PTY's client to run once its child is gone; it records
    /// what is still running in the session, on a thread of its own.
    pub(crate) fn leader_exit_hook(&self, session: ProcessSession) -> LeaderExitHook {
        let registry = self.clone();
        let mut hook = LeaderExitHook::from(Box::new(move || {
            // Noted before the thread starts, on the thread that saw the exit,
            // so a removal dispatched after this point waits for the record.
            registry.begin_recording(session);
            let worker = registry.clone();
            let spawned = std::thread::Builder::new()
                .name("pty-leader-exit".to_string())
                .spawn(move || {
                    let found = survivors_at_leader_exit(session);
                    worker.record_survivors(session, &found);
                    worker.end_recording(session);
                });
            if let Err(err) = spawned {
                registry.end_recording(session);
                crate::logger::debug(&format!(
                    "could not record what session {} left running: {err}",
                    session.sid
                ));
            }
        }));
        hook.recording = Some((self.clone(), session));
        hook
    }

    /// Whether a record of what `session`'s leader left running is still being
    /// written.
    pub(crate) fn recording_in_flight(&self, session: ProcessSession) -> bool {
        self.lock().recording.contains_key(&session)
    }

    /// Every session remembered for `agent_id`.
    pub(crate) fn sessions_of(&self, agent_id: &str) -> Vec<ProcessSession> {
        self.lock()
            .sessions
            .get(agent_id)
            .map_or_default(|list| list.iter().map(|(session, _)| *session).collect())
    }

    /// Every session started in `folder` or anywhere inside it, whoever started
    /// it and whatever its owner; a removal of the folder ends all of them.
    pub(crate) fn sessions_in(&self, folder: &std::path::Path) -> Vec<ProcessSession> {
        self.sessions_in_of_kind(folder, SessionStarter::NotAStandaloneAgent)
    }

    /// Every session, of any owner and kind, whose recorded folder matches.
    pub(crate) fn sessions_matching(
        &self,
        matches: impl Fn(&std::path::Path) -> bool,
    ) -> Vec<ProcessSession> {
        let inner = self.lock();
        let mut found: Vec<ProcessSession> = inner
            .sessions
            .values()
            .flatten()
            .chain(inner.retired.iter())
            .filter(|(_, folder)| matches(folder))
            .map(|(session, _)| *session)
            .collect();
        found.sort_by_key(|session| (session.sid, session.started_at));
        found.dedup();
        found
    }

    /// Every folder dux started something in that it still keeps.
    pub(crate) fn folders(&self) -> Vec<std::path::PathBuf> {
        let inner = self.lock();
        let mut folders: Vec<std::path::PathBuf> = inner
            .sessions
            .values()
            .flatten()
            .chain(inner.retired.iter())
            .map(|(_, folder)| folder.clone())
            .collect();
        folders.sort();
        folders.dedup();
        folders
    }

    /// The folders `sessions` were started in.
    pub(crate) fn folders_of(&self, sessions: &[ProcessSession]) -> Vec<std::path::PathBuf> {
        let inner = self.lock();
        let mut folders: Vec<std::path::PathBuf> = inner
            .sessions
            .values()
            .flatten()
            .chain(inner.retired.iter())
            .filter(|(session, _)| sessions.contains(session))
            .map(|(_, folder)| folder.clone())
            .collect();
        folders.sort();
        folders.dedup();
        folders
    }

    /// The sessions standalone agents started in `folder` or inside it, live or
    /// retired. Never ended by a removal; while they run they occupy the folder.
    pub(crate) fn standalone_sessions_in(&self, folder: &std::path::Path) -> Vec<ProcessSession> {
        self.sessions_in_of_kind(folder, SessionStarter::StandaloneAgent)
    }

    fn sessions_in_of_kind(
        &self,
        folder: &std::path::Path,
        starter: SessionStarter,
    ) -> Vec<ProcessSession> {
        let standalone = starter == SessionStarter::StandaloneAgent;
        let inner = self.lock();
        let live = inner
            .sessions
            .iter()
            .flat_map(|(owner, list)| list.iter().map(move |entry| (Some(owner.as_str()), entry)));
        let retired = inner.retired.iter().map(|entry| (None, entry));
        let mut found: Vec<ProcessSession> = live
            .chain(retired)
            .filter(|(_, (_, started_in))| crate::worktree_ops::folder_contains(folder, started_in))
            .filter(|(owner, (session, _))| {
                Self::is_standalone_entry(&inner, *owner, session) == standalone
            })
            .map(|(_, (session, _))| *session)
            .collect();
        found.sort_by_key(|session| session.sid);
        found.dedup();
        found
    }

    /// Forget a deleted agent, handing back what it had and flagging a startup
    /// command still running for it, so that run stops quietly.
    ///
    /// A session whose id was handed out again afterwards is left out.
    pub(crate) fn forget_agent(&self, agent_id: &str) -> Vec<ProcessSession> {
        let mut inner = self.lock();
        if let Some(deleted) = inner.startup_runs.get_mut(agent_id) {
            *deleted = true;
        }
        // A running startup command goes with the agent; a run that registers its
        // session after this mark ends it itself.
        let mut unstopped = None;
        if let Some(startup) = inner.startup_sessions.get(agent_id).copied() {
            let stop = inner.startup_stop.clone();
            let notice = stop.as_ref().map(|(_, notice)| Arc::clone(notice));
            let registry = self.clone();
            if let Err(err) = std::thread::Builder::new()
                .name("startup-command-stop".to_string())
                .spawn(move || registry.end_startup_session(startup, stop))
            {
                unstopped = Some((err, notice));
            }
        }
        let mine = inner.sessions.remove(agent_id).unwrap_or_default();
        let mine: Vec<(ProcessSession, std::path::PathBuf)> = mine
            .into_iter()
            .filter(|(session, _)| {
                !inner.sessions.values().flatten().any(|(other, _)| {
                    other.sid == session.sid && other.started_at > session.started_at
                })
            })
            .collect();
        let standalone = inner.standalone_owners.remove(agent_id);
        for entry in &mine {
            inner.retired.push_back(entry.clone());
            if standalone {
                inner.retired_standalone.insert(entry.0);
            }
        }
        let folders: Vec<std::path::PathBuf> =
            mine.iter().map(|(_, folder)| folder.clone()).collect();
        drop(inner);
        if let Some((err, notice)) = unstopped {
            let sentence = format!(
                "A deleted agent's startup command was not stopped, because dux could not start \
                 the thread that stops it ({err}). Stop it yourself."
            );
            crate::logger::warn(&sentence);
            if let Some(notice) = notice {
                notice(sentence);
            }
        }
        for folder in folders {
            self.sync_pending(&folder);
        }
        self.enforce_caps();
        mine.into_iter().map(|(session, _)| session).collect()
    }

    /// Claim the one startup-command run an agent may have at a time. `None`
    /// while another run is in progress; the guard releases the claim on drop.
    pub(crate) fn begin_startup_run(&self, agent_id: &str) -> Option<StartupRunGuard> {
        let mut inner = self.lock();
        if inner.startup_runs.contains_key(agent_id) {
            return None;
        }
        inner.startup_runs.insert(agent_id.to_string(), false);
        Some(StartupRunGuard {
            registry: self.clone(),
            agent_id: agent_id.to_string(),
        })
    }

    /// Whether an agent's startup command is running right now.
    pub fn startup_running(&self, agent_id: &str) -> bool {
        self.lock().startup_runs.contains_key(agent_id)
    }

    /// Who is told when a deleted agent's startup command would not stop,
    /// and the grace such a command is given.
    pub(crate) fn on_startup_stop_failure(
        &self,
        grace: Duration,
        notice: impl Fn(String) + Send + Sync + 'static,
    ) {
        self.lock().startup_stop = Some((grace, Arc::new(notice)));
    }

    /// End a deleted agent's startup command and what it started. Blocking:
    /// a worker thread's call.
    fn end_startup_session(
        &self,
        startup: ProcessSession,
        stop: Option<(Duration, StartupStopNotice)>,
    ) {
        let grace = stop.as_ref().map_or(KILL_SETTLE, |(grace, _)| *grace);
        let known = self.survivors_of(&[startup]);
        let sentence = match purge(&mut SystemProcesses, &[startup], &known, grace) {
            PurgeOutcome::Clean { .. } => return,
            PurgeOutcome::Survivors(left) => format!(
                "A deleted agent's startup command would not stop: {} still running. Stop it \
                 yourself.",
                describe(&left)
            ),
            PurgeOutcome::Unreadable(why) => format!(
                "dux could not tell whether a deleted agent's startup command stopped, because \
                 the process list could not be read ({why}). Check for it and stop it yourself."
            ),
        };
        crate::logger::warn(&sentence);
        if let Some((_, notice)) = stop {
            notice(sentence);
        }
    }

    /// The session of `agent_id`'s startup command, while it runs.
    pub fn startup_session_of(&self, agent_id: &str) -> Option<ProcessSession> {
        self.lock().startup_sessions.get(agent_id).copied()
    }
}

/// The claim on an agent's one startup-command run, released when dropped.
#[derive(Debug)]
pub struct StartupRunGuard {
    registry: AgentProcessRegistry,
    agent_id: String,
}

impl StartupRunGuard {
    /// Register the run's session, or end it at once and answer `true` when the
    /// agent was deleted first. Blocking in that case. The spawn `spawning`
    /// announced is let go once the session is registered and before it is
    /// ended, so a removal waiting for the spawn finds the session and ends it
    /// itself rather than waiting out that ending's grace.
    pub(crate) fn register_session(
        &self,
        session: ProcessSession,
        folder: &std::path::Path,
        spawning: Option<SpawnTicket>,
    ) -> bool {
        self.registry.register(&self.agent_id, session, folder);
        let (deleted, stop) = {
            let mut inner = self.registry.lock();
            inner
                .startup_sessions
                .insert(self.agent_id.clone(), session);
            (
                inner
                    .startup_runs
                    .get(&self.agent_id)
                    .copied()
                    .unwrap_or(false),
                inner.startup_stop.clone(),
            )
        };
        drop(spawning);
        if deleted {
            self.registry.end_startup_session(session, stop);
        }
        deleted
    }

    /// Announce the run's spawn in `folder`; `None` when the agent was deleted
    /// first, and nothing may start.
    pub(crate) fn begin_spawn(&self, folder: &std::path::Path) -> Option<SpawnTicket> {
        let ticket = self.registry.begin_spawn(folder);
        (!self.agent_deleted()).then_some(ticket)
    }

    /// What to call the run's processes in a sentence.
    pub fn label(&self, session: ProcessSession, label: impl Into<crate::prose::Prose>) {
        self.registry.label(session, label);
    }

    /// Record what the run's session still has running now that its leader,
    /// the command, has exited. Blocking: the run's own worker thread.
    pub(crate) fn record_survivors(&self, session: ProcessSession) {
        let found = survivors_at_leader_exit(session);
        self.registry.record_survivors(session, &found);
    }

    /// Run `prepare` (creating the run's log folder) unless the agent has been
    /// deleted, under the same lock the delete marks it under; `None` when deleted.
    pub(crate) fn unless_deleted<T>(&self, prepare: impl FnOnce() -> T) -> Option<T> {
        let inner = self.registry.lock();
        if inner
            .startup_runs
            .get(&self.agent_id)
            .copied()
            .unwrap_or(false)
        {
            return None;
        }
        let prepared = prepare();
        drop(inner);
        Some(prepared)
    }

    /// Whether the agent was deleted while this run was in progress.
    pub(crate) fn agent_deleted(&self) -> bool {
        self.registry
            .lock()
            .startup_runs
            .get(&self.agent_id)
            .copied()
            .unwrap_or(false)
    }
}

impl Drop for StartupRunGuard {
    fn drop(&mut self) {
        let mut inner = self.registry.lock();
        inner.startup_sessions.remove(&self.agent_id);
        let deleted = inner.startup_runs.remove(&self.agent_id).unwrap_or(false);
        if deleted {
            // The agent's own forget already ran; a session registered after
            // it moves to the retired list, still findable by its folder.
            let late = inner.sessions.remove(&self.agent_id).unwrap_or_default();
            let folders: Vec<std::path::PathBuf> =
                late.iter().map(|(_, folder)| folder.clone()).collect();
            inner.retired.extend(late);
            drop(inner);
            for folder in folders {
                self.registry.sync_pending(&folder);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spawn_ticket_holds_a_look_in_its_folder_until_it_drops() {
        let registry = AgentProcessRegistry::default();
        let folder = std::path::Path::new("/work/wt");
        let ticket = registry.begin_spawn(&folder.join("sub"));
        assert!(!registry.wait_for_spawns(folder, Duration::from_millis(30)));
        assert!(
            registry.wait_for_spawns(std::path::Path::new("/work/other"), Duration::ZERO),
            "a spawn elsewhere holds nothing up"
        );
        drop(ticket);
        assert!(registry.wait_for_spawns(folder, Duration::ZERO));
    }

    #[test]
    fn a_spawn_gate_refuses_a_folder_already_being_removed_and_lets_go() {
        let registry = AgentProcessRegistry::default();
        let ops = crate::worktree_ops::WorktreeOps::new();
        let gate = SpawnGate::new(registry.clone(), ops.clone());
        let folder = std::path::Path::new("/work/wt");
        let _removal = ops.announce_removal(folder);
        assert!(gate.enter(&folder.join("inner")).is_err());
        assert!(
            registry.wait_for_spawns(folder, Duration::ZERO),
            "a refused spawn leaves no ticket behind"
        );
        assert!(gate.enter(std::path::Path::new("/work/other")).is_ok());
    }

    /// One second on the boot-relative clock start times are kept in.
    const SEC: u64 = 1_000_000_000;

    #[expect(
        clippy::similar_names,
        reason = "pid, ppid and pgid are the process table's own names for these ids"
    )]
    fn row(pid: u32, ppid: u32, sid: u32) -> ProcRow {
        ProcRow {
            pid,
            ppid: Some(ppid),
            sid: Some(sid),
            start_time: 1_000 * SEC,
            name: format!("p{pid}"),
            exited: false,
        }
    }

    fn session(sid: u32) -> ProcessSession {
        ProcessSession {
            sid,
            started_at: 1_000 * SEC,
            boot: current_boot(),
        }
    }

    fn pids(rows: &[ProcRow]) -> Vec<u32> {
        rows.iter().map(|r| r.pid).collect()
    }

    #[test]
    fn a_corrupt_start_time_at_the_top_of_the_range_does_not_overflow() {
        let mut leader = row(4200, 1, 4200);
        leader.start_time = u64::MAX;
        let mut recorded = session(4200);
        recorded.started_at = u64::MAX;
        let found = members(&[leader], &[recorded], &[], 1);
        assert_eq!(pids(&found), vec![4200]);
    }

    #[test]
    fn a_stat_line_is_read_from_after_the_last_parenthesis() {
        // A command name may hold spaces and parentheses of its own.
        let stat = "4242 (my (odd) name) S 1 4242 4241 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 \
                    12345 0 0";
        let row = parse_linux_stat_with(4242, stat, 100).unwrap();
        assert_eq!(row.name, "my (odd) name");
        assert_eq!(row.ppid, Some(1));
        assert_eq!(row.sid, Some(4241));
        assert_eq!(
            row.start_time, 123_450_000_000,
            "12345 ticks at 100 per second"
        );
        assert!(!row.exited);
        let zombie =
            parse_linux_stat_with(7, "7 (z) Z 1 7 7 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 9 0", 100)
                .unwrap();
        assert!(zombie.exited);
    }

    /// Nothing to end needs no process table, so a table that cannot be read
    /// does not hold up a removal that had nothing running.
    #[test]
    fn a_purge_of_no_targets_never_reads_the_table() {
        TABLE_UNREADABLE.set(true);
        let outcome = purge(&mut SystemProcesses, &[], &[], Duration::ZERO);
        TABLE_UNREADABLE.set(false);
        assert_eq!(outcome, PurgeOutcome::Clean { stopped: 0 });
    }

    /// One process the strict read cannot use does not make the whole table
    /// unreadable: a process hidden from this user is skipped, and a command
    /// name that is not UTF-8 is still a row.
    #[test]
    #[cfg(target_os = "linux")]
    fn the_strict_read_skips_a_hidden_process_and_keeps_an_odd_name() {
        for errno in [rustix::io::Errno::ACCESS, rustix::io::Errno::PERM] {
            let hidden = std::io::Error::from_raw_os_error(errno.raw_os_error());
            assert_eq!(
                linux_stat_row(9, Err(hidden), &mut no_reread, 100),
                Ok(None)
            );
        }
        let stat = b"9 (name\xff) S 1 9 9 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 5 0".to_vec();
        let row = linux_stat_row(9, Ok(stat), &mut no_reread, 100)
            .unwrap()
            .unwrap();
        assert_eq!((row.pid, row.ppid, row.sid), (9, Some(1), Some(9)));
        assert_eq!(row.name, "name\u{fffd}");
        let broken = || std::io::Error::from_raw_os_error(rustix::io::Errno::IO.raw_os_error());
        assert!(linux_stat_row(9, Err(broken()), &mut no_reread, 100).is_err());
    }

    /// A read that does not parse is looked at once more before it counts:
    /// a process that exited mid-read is gone, one that was caught mid-write
    /// reads whole the second time, and one that still does not parse is left
    /// out rather than making the whole table, and so every removal on the
    /// machine, unreadable.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_stat_that_does_not_parse_is_read_again_before_it_counts() {
        let whole = || Ok(b"9 (sh) S 1 9 9 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 5 0".to_vec());
        let gone = || Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        for torn in [Vec::new(), b"9 (sh) S 1".to_vec()] {
            assert_eq!(
                linux_stat_row(9, Ok(torn.clone()), &mut || gone(), 100),
                Ok(None)
            );
            let row = linux_stat_row(9, Ok(torn.clone()), &mut || whole(), 100).unwrap();
            assert_eq!(row.map(|row| row.sid), Some(Some(9)));
            assert_eq!(
                linux_stat_row(9, Ok(torn.clone()), &mut || Ok(torn.clone()), 100),
                Ok(None)
            );
        }
        let broken = || {
            Err(std::io::Error::from_raw_os_error(
                rustix::io::Errno::IO.raw_os_error(),
            ))
        };
        assert!(linux_stat_row(9, Ok(Vec::new()), &mut || broken(), 100).is_err());
    }

    #[cfg(target_os = "linux")]
    /// A second read that fails the table, standing in where a read that
    /// parsed or failed outright must not be read again.
    fn no_reread() -> std::io::Result<Vec<u8>> {
        Err(std::io::Error::other("read again"))
    }

    /// A session's recorded start and the process table's are read off the
    /// same boot-relative clock, so the leader is recognised exactly, whatever
    /// the wall clock does in between.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_session_recorded_now_is_led_by_its_own_leader() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        let recorded = ProcessSession::started_now(pid);
        let start = process_start(pid).unwrap();
        let table = read_process_table();
        let row = table.iter().find(|row| row.pid == pid).cloned();
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(
            recorded.started_at, start,
            "recorded from the kernel's own start"
        );
        assert_eq!(row.map(|row| row.start_time), Some(start));
        assert!(start <= boot_nanos_now());
    }

    /// The cap drops only sessions confirmed ended: one with a live process
    /// is kept however many newer ones there are.
    #[test]
    fn the_cap_forgets_only_sessions_that_have_ended() {
        let registry = AgentProcessRegistry::default();
        let folder = std::path::PathBuf::from("/tmp/dux-cap-test");
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let live = ProcessIdentity {
            pid: child.id(),
            start_time: process_start(child.id()).unwrap_or(0),
            boot: current_boot(),
        };
        let first = ProcessSession {
            sid: 5_000_000,
            started_at: SEC,
            boot: current_boot(),
        };
        registry.register("a", first, &folder);
        registry.record_survivors(first, &[live]);
        for n in 1..=u32::try_from(SESSIONS_PER_AGENT).expect("a small cap") + 10 {
            registry.register(
                "a",
                ProcessSession {
                    sid: 5_000_000 + n,
                    started_at: SEC,
                    boot: current_boot(),
                },
                &folder,
            );
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while registry.sessions_of("a").len() > SESSIONS_PER_AGENT && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let left = registry.sessions_of("a");
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            left.len() <= SESSIONS_PER_AGENT,
            "back under the cap: {}",
            left.len()
        );
        assert!(left.contains(&first), "the live one stayed");
    }

    /// A process whose folder cannot be read (a `sudo` child) is judged by
    /// the nearest readable ancestor in its session: the shell that ran it.
    #[test]
    fn an_unreadable_folder_is_judged_by_the_shell_that_ran_it() {
        let folder = crate::worktree_ops::path_key(std::path::Path::new("/work/wt"));
        let shell = row(100, 1, 100);
        let sudo = row(101, 100, 100);
        let table = vec![shell.clone(), sudo.clone()];
        let running = table.clone();
        let mut report = crate::file_drop::CwdReport::default();
        report.unknown.push(101);
        // The shell stands elsewhere: the sudo child is not in the way.
        report
            .found
            .insert(100, std::path::PathBuf::from("/home/me"));
        assert_eq!(
            judge_cwds(
                &|dir| crate::worktree_ops::folder_contains(&folder, dir),
                &running,
                &table,
                &report,
                std::path::Path::new("/repo")
            ),
            CwdVerdict::Clear
        );
        // The shell stands in the worktree: it is in the way itself.
        report
            .found
            .insert(100, std::path::PathBuf::from("/work/wt/src"));
        assert_eq!(
            judge_cwds(
                &|dir| crate::worktree_ops::folder_contains(&folder, dir),
                &running,
                &table,
                &report,
                std::path::Path::new("/repo")
            ),
            CwdVerdict::Inside(vec![&running[0]])
        );
    }

    /// After its leader is reaped, a group is signalled only while a member
    /// dux recorded is alive in it, still the same process.
    #[test]
    fn a_reaped_leaders_group_is_reserved_only_by_a_live_recorded_member() {
        let boot = current_boot();
        let member = ProcessIdentity {
            pid: 501,
            start_time: 7_000,
            boot,
        };
        let state = |pgid: u32, start_time: u64, exited: bool| {
            move |pid: u32| {
                (pid == 501).then_some(MemberState {
                    start_time,
                    pgid,
                    exited,
                })
            }
        };
        assert!(
            group_reserved_by(500, &[member], &state(500, 7_000, false)),
            "a live recorded member in the group holds its id"
        );
        assert!(
            !group_reserved_by(500, &[], &state(500, 7_000, false)),
            "nothing recorded: nothing is signalled"
        );
        assert!(
            !group_reserved_by(500, &[member], &|_| None),
            "the member is gone: the group may be empty"
        );
        assert!(
            !group_reserved_by(500, &[member], &state(500, 9_000, false)),
            "its pid now names another process (a different start time)"
        );
        assert!(
            !group_reserved_by(500, &[member], &state(777, 7_000, false)),
            "it moved to another group"
        );
        assert!(
            !group_reserved_by(500, &[member], &state(500, 7_000, true)),
            "it has exited"
        );
        let unchecked = ProcessIdentity {
            start_time: UNKNOWN_START,
            ..member
        };
        assert!(
            !group_reserved_by(500, &[unchecked], &state(500, UNKNOWN_START, false)),
            "a member whose identity cannot be checked does not count"
        );
        let other_boot = ProcessIdentity {
            boot: boot.wrapping_add(1),
            ..member
        };
        assert!(
            !group_reserved_by(500, &[other_boot], &state(500, 7_000, false)),
            "a record from another boot names nothing"
        );
    }

    /// A look waits for a record still being written and, when it does not
    /// land in time, fails closed: it never calls the place clear.
    #[test]
    fn a_look_fails_closed_while_a_record_is_still_being_written() {
        let registry = AgentProcessRegistry::default();
        assert!(registry.recordings_settled_within(Duration::ZERO).is_ok());
        let session = ProcessSession {
            sid: 4242,
            started_at: 1,
            boot: current_boot(),
        };
        registry.begin_recording(session);
        let refused = registry
            .recordings_settled_within(Duration::from_millis(30))
            .expect_err("still being written");
        assert!(refused.contains("still being written"), "{refused}");
        registry.end_recording(session);
        assert!(registry.recordings_settled_within(Duration::ZERO).is_ok());
    }

    /// A process whose own folder cannot be read is never judged inside, even
    /// when its shell stands in the folder.
    #[test]
    fn a_process_whose_folder_cannot_be_read_is_never_counted_inside() {
        let folder = crate::worktree_ops::path_key(std::path::Path::new("/work/wt"));
        let shell = row(100, 1, 100);
        let job = row(101, 100, 100);
        let table = vec![shell.clone(), job.clone()];
        let mut report = crate::file_drop::CwdReport::default();
        report.unknown.push(101);
        report
            .found
            .insert(100, std::path::PathBuf::from("/work/wt/src"));
        // The job judged on its own.
        let verdict = judge_cwds(
            &|dir| crate::worktree_ops::folder_contains(&folder, dir),
            &table[1..=1],
            &table,
            &report,
            std::path::Path::new("/work/wt"),
        );
        assert!(
            !matches!(verdict, CwdVerdict::Inside(_)),
            "a process whose own folder could not be read is put among those a reset ends: \
             {verdict:?}"
        );
    }

    /// With nothing readable above it in its session, an unreadable process
    /// fails closed only when its session was started in or under the folder.
    #[test]
    fn an_unreadable_folder_with_no_readable_ancestor_fails_closed_only_for_its_own_folder() {
        let folder = crate::worktree_ops::path_key(std::path::Path::new("/work/wt"));
        let lone = row(200, 1, 200);
        let table = vec![lone.clone()];
        let running = table.clone();
        let mut report = crate::file_drop::CwdReport::default();
        report.unknown.push(200);
        assert_eq!(
            judge_cwds(
                &|dir| crate::worktree_ops::folder_contains(&folder, dir),
                &running,
                &table,
                &report,
                std::path::Path::new("/elsewhere")
            ),
            CwdVerdict::Clear,
            "a session started elsewhere does not block this folder"
        );
        assert_eq!(
            judge_cwds(
                &|dir| crate::worktree_ops::folder_contains(&folder, dir),
                &running,
                &table,
                &report,
                std::path::Path::new("/work/wt/x")
            ),
            CwdVerdict::Unknown(&running[0]),
            "a session started inside it may still be standing there"
        );
    }

    /// A startup run whose agent was deleted before it registered its
    /// session ends that session at once.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_session_registered_after_the_delete_is_ended_at_once() {
        use std::os::unix::process::CommandExt;
        let registry = AgentProcessRegistry::default();
        let guard = registry.begin_startup_run("agent").unwrap();
        let _ = registry.forget_agent("agent");
        let mut command = std::process::Command::new("sleep");
        command.arg("30");
        // SAFETY: `setsid` is async-signal-safe and touches no Rust state.
        unsafe {
            command.pre_exec(|| {
                rustix::process::setsid().map_err(std::io::Error::from)?;
                Ok(())
            });
        }
        let mut child = command.spawn().unwrap();
        let session = ProcessSession::started_now(child.id());
        let ended = guard.register_session(session, std::path::Path::new("/tmp"), None);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut gone = false;
        while Instant::now() < deadline {
            if child.try_wait().ok().flatten().is_some() {
                gone = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(ended, "the registration said it ended the session");
        assert!(gone, "the deleted agent's startup command was ended");
    }

    /// A spawn announced before the delete is let go as soon as its session is
    /// registered, so a removal waiting for it is not held for the grace the
    /// deleted agent's command gets to stop.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_late_registration_lets_its_spawn_go_before_the_command_is_ended() {
        use std::os::unix::process::CommandExt;
        let registry = AgentProcessRegistry::default();
        registry.on_startup_stop_failure(Duration::from_secs(3), |_| {});
        let folder = std::path::Path::new("/tmp");
        let guard = registry.begin_startup_run("agent").unwrap();
        let spawning = guard.begin_spawn(folder).expect("not deleted yet");
        let _ = registry.forget_agent("agent");
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "trap '' TERM HUP; while :; do sleep 1; done"]);
        // SAFETY: `setsid` is async-signal-safe and touches no Rust state.
        unsafe {
            command.pre_exec(|| {
                rustix::process::setsid().map_err(std::io::Error::from)?;
                Ok(())
            });
        }
        let mut child = command.spawn().unwrap();
        let session = ProcessSession::started_now(child.id());
        let ending = std::thread::spawn(move || {
            guard.register_session(session, folder, Some(spawning));
        });
        let let_go = registry.wait_for_spawns(folder, Duration::from_secs(1));
        let still_running = child.try_wait().ok().flatten().is_none();
        ending.join().unwrap();
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            let_go,
            "the spawn was let go once the session was registered"
        );
        assert!(still_running, "the command was still being ended then");
    }

    /// A zombie leader still leads: its pid is allocated until it is reaped,
    /// so the session number cannot have been reused, and a job holding
    /// the leader's output (which keeps it unreaped) is still a member.
    #[test]
    fn a_zombie_leader_still_leads_its_session() {
        let mut leader = row(100, 1, 100);
        leader.exited = true;
        let table = vec![leader, row(101, 1, 100)];
        assert_eq!(pids(&members(&table, &[session(100)], &[], 9)), vec![101]);
    }

    /// A start time the platform would not give fails closed: such a process
    /// is a member through its session or its parent chain.
    #[test]
    fn an_unknown_start_time_counts_as_a_member() {
        let mut theirs = row(101, 1, 100);
        theirs.start_time = UNKNOWN_START;
        let mut their_child = row(102, 101, 102);
        their_child.start_time = UNKNOWN_START;
        let mut leader = row(100, 1, 100);
        leader.start_time = UNKNOWN_START;
        let table = vec![leader, theirs.clone(), their_child.clone()];
        assert_eq!(
            pids(&members(&table, &[session(100)], &[], 9)),
            vec![100, 101, 102],
            "an unreadable leader, member and descendant all count"
        );
        // A session whose leader is gone is still trusted only through what
        // was recorded: an unknown start time does not make a stranger ours.
        let table = vec![theirs, their_child];
        assert_eq!(
            members(&table, &[session(100)], &[], 9),
            Vec::<ProcRow>::new()
        );
    }

    /// A session registered while the prune is reading the process table is
    /// missing from that table because it did not exist yet: it is kept.
    #[test]
    fn the_prune_keeps_a_session_registered_after_its_table_was_read() {
        let registry = AgentProcessRegistry::default();
        let folder = std::path::PathBuf::from("/tmp/dux-prune-test");
        let old = ProcessSession {
            sid: 4_000_001,
            started_at: SEC,
            boot: current_boot(),
        };
        let fresh = ProcessSession {
            sid: 4_000_002,
            started_at: 2 * SEC,
            boot: current_boot(),
        };
        registry.register("a", old, &folder);
        registry.prune_gone_with(|| {
            registry.register("b", fresh, &folder);
            Ok(vec![row(1, 0, 1)])
        });
        let left = registry.sessions_in(&folder);
        assert_eq!(
            left,
            vec![fresh],
            "the old session is gone, the fresh one kept"
        );
    }
    #[test]
    fn members_are_the_session_and_everything_below_it() {
        let table = vec![
            row(100, 1, 100), // the leader
            row(101, 100, 100),
            row(102, 101, 102), // called setsid, still a child
            row(103, 102, 102),
            row(200, 1, 200), // somebody else
        ];
        assert_eq!(
            pids(&members(&table, &[session(100)], &[], 9)),
            vec![100, 101, 102, 103]
        );
    }

    /// The shell is gone and its background job was reparented to init. The
    /// job is still dux's through what was recorded when the shell exited,
    /// and never through the session number alone.
    #[test]
    fn a_session_outlives_its_leader_through_what_was_recorded_at_its_exit() {
        let job = row(101, 1, 100);
        let table = vec![job.clone(), row(200, 1, 200)];
        assert_eq!(
            pids(&members(&table, &[session(100)], &[job.identity()], 9)),
            vec![101]
        );
        assert!(
            members(&table, &[session(100)], &[], 9).is_empty(),
            "never on the number alone"
        );
    }

    #[test]
    fn a_reused_session_id_names_somebody_else() {
        let mut leader = row(100, 1, 100);
        leader.start_time = 5_000 * SEC;
        let table = vec![leader, row(101, 100, 100)];
        assert_eq!(
            members(&table, &[session(100)], &[], 9),
            Vec::<ProcRow>::new()
        );
    }

    #[test]
    fn a_known_process_is_found_after_its_parent_link_is_cut() {
        let table = vec![row(102, 1, 102), row(103, 102, 102)];
        let known = [ProcessIdentity {
            pid: 102,
            start_time: 1_000 * SEC,
            boot: current_boot(),
        }];
        assert_eq!(
            pids(&members(&table, &[session(100)], &known, 9)),
            vec![102, 103]
        );
        // The same pid with another start time is a different process.
        let stale = [ProcessIdentity {
            pid: 102,
            start_time: 999 * SEC,
            boot: current_boot(),
        }];
        assert_eq!(
            members(&table, &[session(100)], &stale, 9),
            Vec::<ProcRow>::new()
        );
    }

    #[test]
    fn a_session_from_another_boot_is_void() {
        let table = vec![row(100, 1, 100), row(101, 100, 100)];
        let earlier_boot = ProcessSession {
            boot: current_boot().wrapping_add(1),
            ..session(100)
        };
        assert_eq!(
            members(&table, &[earlier_boot], &[], 9),
            Vec::<ProcRow>::new()
        );
    }

    #[test]
    fn nothing_that_started_before_the_session_is_in_it() {
        let mut before = row(101, 1, 100);
        before.start_time = 900 * SEC;
        let table = vec![row(100, 1, 100), before, row(102, 1, 100)];
        assert_eq!(
            pids(&members(&table, &[session(100)], &[], 9)),
            vec![100, 102]
        );
    }

    /// A session whose leader is gone is never trusted on its number, in this
    /// run or at the next start: the number may belong to a later, unrelated
    /// program by now. Only the processes recorded by identity, and what they
    /// started after them, are members.
    #[test]
    fn a_leaderless_session_needs_recorded_identities() {
        let mut reused = row(500, 1, 100);
        reused.start_time = 5_000 * SEC;
        let mine = row(101, 1, 100);
        let child_of_mine = row(102, 101, 100);
        let mut older_than_its_parent = row(103, 101, 100);
        older_than_its_parent.start_time = 500 * SEC;
        let table = vec![reused, mine.clone(), child_of_mine, older_than_its_parent];
        let recorded = [mine.identity()];
        assert_eq!(
            pids(&members(&table, &[session(100)], &recorded, 9)),
            vec![101, 102],
            "a child that started before its parent is a reused pid, not ours"
        );
        assert!(
            members(&table, &[session(100)], &[], 9).is_empty(),
            "never on the number alone"
        );
        // With its own leader still there, the session counts by number.
        let table = vec![row(100, 1, 100), row(101, 100, 100)];
        assert_eq!(
            pids(&members(&table, &[session(100)], &[], 9)),
            vec![100, 101]
        );
    }

    #[test]
    fn a_newer_session_with_the_same_number_replaces_the_old_entry() {
        let registry = AgentProcessRegistry::default();
        let here = std::path::Path::new("/work/a1");
        let old = session(100);
        let newer = ProcessSession {
            started_at: 2_000 * SEC,
            ..session(100)
        };
        registry.register("a1", old, here);
        registry.register("a2", newer, std::path::Path::new("/work/a2"));
        assert_eq!(registry.sessions_of("a1"), Vec::<ProcessSession>::new());
        assert_eq!(registry.sessions_of("a2"), vec![newer]);
    }

    #[test]
    fn zombies_and_dux_itself_are_left_out() {
        let mut zombie = row(101, 100, 100);
        zombie.exited = true;
        let table = vec![
            row(100, 1, 100),
            zombie,
            row(9, 100, 100),
            row(104, 101, 100),
        ];
        assert_eq!(
            pids(&members(&table, &[session(100)], &[], 9)),
            vec![100, 104]
        );
    }

    /// A scripted table: each process has a set of signals it dies to and a
    /// clock that only moves when the purge sleeps.
    struct Scripted {
        rows: Vec<(ProcRow, Vec<rustix::process::Signal>)>,
        sent: Vec<(u32, rustix::process::Signal)>,
        clock: Instant,
    }

    impl ProcessOps for Scripted {
        fn table(&mut self) -> Result<Vec<ProcRow>, String> {
            Ok(self.rows.iter().map(|(r, _)| r.clone()).collect())
        }
        fn signal(&mut self, pid: u32, signal: rustix::process::Signal) {
            self.sent.push((pid, signal));
            self.rows
                .retain(|(row, dies_to)| row.pid != pid || !dies_to.contains(&signal));
        }
        fn now(&self) -> Instant {
            self.clock
        }
        fn sleep(&mut self, duration: Duration) {
            self.clock += duration;
        }
    }

    #[test]
    fn purge_asks_first_and_kills_after_the_grace() {
        use rustix::process::Signal;
        let mut ops = Scripted {
            rows: vec![
                (row(100, 1, 100), vec![Signal::TERM]),
                (row(101, 1, 100), vec![Signal::KILL]),
            ],
            sent: Vec::new(),
            clock: Instant::now(),
        };
        // 101 is recorded by identity, so it stays a member after its leader
        // goes on SIGTERM.
        let known = [row(101, 1, 100).identity()];
        let outcome = purge(&mut ops, &[session(100)], &known, Duration::from_secs(1));
        assert_eq!(outcome, PurgeOutcome::Clean { stopped: 2 });
        assert!(ops.sent.contains(&(100, Signal::TERM)));
        assert!(ops.sent.contains(&(101, Signal::HUP)));
        assert!(
            !ops.sent.contains(&(100, Signal::KILL)),
            "a process that went on SIGTERM is never killed"
        );
        assert!(ops.sent.contains(&(101, Signal::KILL)));
    }

    #[test]
    fn purge_gives_up_on_a_process_that_will_not_die_and_names_it() {
        let start = Instant::now();
        let mut ops = Scripted {
            rows: vec![(row(101, 1, 100), Vec::new())],
            sent: Vec::new(),
            clock: start,
        };
        let known = [row(101, 1, 100).identity()];
        let outcome = purge(&mut ops, &[session(100)], &known, Duration::from_secs(1));
        match outcome {
            PurgeOutcome::Survivors(rows) => assert_eq!(pids(&rows), vec![101]),
            other @ (PurgeOutcome::Clean { .. } | PurgeOutcome::Unreadable(_)) => {
                panic!("expected survivors, got {other:?}")
            }
        }
        let waited = ops.clock - start;
        assert!(
            waited >= Duration::from_secs(1) + KILL_SETTLE
                && waited < Duration::from_secs(1) + KILL_SETTLE + Duration::from_secs(1),
            "bounded by the grace plus the settle: {waited:?}"
        );
    }

    #[test]
    fn purge_of_nothing_is_immediate() {
        let mut ops = Scripted {
            rows: vec![(row(200, 1, 200), Vec::new())],
            sent: Vec::new(),
            clock: Instant::now(),
        };
        assert_eq!(
            purge(&mut ops, &[session(100)], &[], Duration::from_secs(5)),
            PurgeOutcome::Clean { stopped: 0 }
        );
        assert_eq!(ops.sent, Vec::<(u32, rustix::process::Signal)>::new());
    }

    #[test]
    fn the_real_table_sees_a_real_session() {
        // A process of our own in a fresh session, found by session id alone.
        let mut child = std::process::Command::new("sh");
        child.args(["-c", "sleep 30"]);
        // SAFETY: `setsid` is async-signal-safe and touches no Rust state.
        unsafe {
            use std::os::unix::process::CommandExt;
            child.pre_exec(|| {
                rustix::process::setsid().map_err(std::io::Error::from)?;
                Ok(())
            });
        }
        let mut child = child.spawn().expect("spawn sh");
        let sid = child.id();
        let found = members(
            &read_process_table(),
            &[ProcessSession::started_now(sid)],
            &[],
            0,
        );
        assert!(found.iter().any(|row| row.pid == sid), "{found:?}");
        let outcome = purge(
            &mut SystemProcesses,
            &[ProcessSession::started_now(sid)],
            &[],
            Duration::from_secs(1),
        );
        let _ = child.wait();
        assert!(matches!(outcome, PurgeOutcome::Clean { .. }), "{outcome:?}");
    }

    /// A session number the kernel handed out again, later, to somebody
    /// else's PTY is not the deleted agent's to end.
    #[test]
    fn a_session_id_reused_elsewhere_is_not_handed_back() {
        let registry = AgentProcessRegistry::default();
        let old = ProcessSession {
            sid: 100,
            started_at: 1_000 * SEC,
            boot: current_boot(),
        };
        let newer = ProcessSession {
            sid: 100,
            started_at: 2_000 * SEC,
            boot: current_boot(),
        };
        let here = std::path::Path::new("/work/a1");
        registry.register("a1", old, here);
        registry.register("a1", session(101), here);
        registry.register(UNOWNED_PTYS, newer, here);
        assert_eq!(registry.forget_agent("a1"), vec![session(101)]);
    }

    #[test]
    fn one_startup_run_per_agent_and_a_delete_is_seen() {
        let registry = AgentProcessRegistry::default();
        let guard = registry.begin_startup_run("a1").expect("first run");
        assert!(
            registry.begin_startup_run("a1").is_none(),
            "a second run is refused"
        );
        assert!(registry.begin_startup_run("a2").is_some(), "per agent");
        guard.register_session(session(100), std::path::Path::new("/work/a1"), None);
        assert!(!guard.agent_deleted());
        assert_eq!(registry.forget_agent("a1"), vec![session(100)]);
        assert!(guard.agent_deleted());
        drop(guard);
        assert!(!registry.startup_running("a1"));
        assert_eq!(registry.sessions_of("a1"), Vec::<ProcessSession>::new());
        assert_eq!(
            registry.sessions_in(std::path::Path::new("/work/a1")),
            vec![session(100)],
            "a deleted agent's session is still found by its folder"
        );
    }

    #[test]
    fn sessions_are_found_by_folder_whoever_started_them() {
        let registry = AgentProcessRegistry::default();
        let shared = std::path::Path::new("/work/shared");
        registry.register("a1", session(100), shared);
        registry.register("a2", session(200), shared);
        registry.register("a2", session(300), std::path::Path::new("/work/other"));
        assert_eq!(
            registry.sessions_in(shared),
            vec![session(100), session(200)]
        );
    }

    /// A removal must keep the worktree when the registry's record could not
    /// be saved before git runs (`record_not_saved`, whose sentence names "the
    /// session database may be busy"). A busy database makes the writer's
    /// write FAIL after SQLite's busy timeout, and the writer must not count
    /// that change as done: `flush` answers "saved" only when the record
    /// reached the database.
    #[test]
    fn flush_does_not_report_saved_when_the_database_was_busy() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let db = tmp.path().join("sessions.sqlite3");
        drop(crate::storage::SessionStore::open(&db).unwrap());
        // Another connection holds the write lock for longer than the busy
        // timeout (a long transaction elsewhere, another process).
        let blocker = rusqlite::Connection::open(&db).unwrap();
        blocker.execute_batch("BEGIN EXCLUSIVE;").unwrap();
        let folder = tmp.path().join("wt");
        std::fs::create_dir_all(&folder).unwrap();
        let registry = AgentProcessRegistry::default();
        registry.watch_pending("agent-1", &folder, &db);
        registry.register("agent-1", session(4242), &folder);
        let saved = registry.flush(Duration::from_secs(20));
        blocker.execute_batch("ROLLBACK;").unwrap();
        let stored = crate::storage::SessionStore::open(&db)
            .unwrap()
            .load_process_registry()
            .unwrap();
        assert!(
            stored.iter().any(|entry| entry.session == session(4242)) || !saved,
            "flush reported the record saved ({saved}) while nothing reached the database: \
             {stored:?}"
        );
    }

    fn proc_row(pid: u32) -> ProcRow {
        ProcRow {
            pid,
            ppid: None,
            sid: Some(pid),
            start_time: 1,
            name: "x".to_string(),
            exited: false,
        }
    }

    /// Stopping a program a person named sends it SIGTERM and nothing else
    /// while it is willing to exit: a program that would treat SIGHUP as
    /// something else never sees one.
    #[test]
    fn terminating_exactly_sends_sigterm_alone() {
        let scratch = crate::test_scratch::ScratchDir::new();
        let hung_up = scratch.path().join("hung-up");
        let ready = scratch.path().join("ready");
        let script = format!(
            "trap 'touch \"{hup}\"' HUP; trap 'exit 0' TERM; touch \"{ready}\"; \
             while :; do sleep 0.05; done",
            hup = hung_up.display(),
            ready = ready.display(),
        );
        let mut child = std::process::Command::new("sh")
            .args(["-c", &script])
            .spawn()
            .expect("spawn the program");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready.exists() {
            assert!(Instant::now() < deadline, "the program never set its traps");
            std::thread::sleep(Duration::from_millis(10));
        }
        let pid = child.id();
        let row = read_process_table_strict()
            .expect("the table")
            .into_iter()
            .find(|row| row.pid == pid)
            .expect("the program is listed");

        let left =
            terminate_exactly_with(&[row], Duration::from_secs(5), &read_process_table_strict)
                .expect("stopped");
        let _ = child.wait();
        assert!(left.is_empty(), "{left:?}");
        assert!(!hung_up.exists(), "the program was sent SIGHUP");
    }

    #[test]
    fn a_process_table_that_cannot_be_read_is_not_taken_for_nothing_running() {
        let rows = [proc_row(4242)];
        assert!(end_exactly_with(&rows, Duration::ZERO, &|| Err("no /proc".to_string())).is_err());
        assert!(non_empty_table(Vec::new()).is_err());
        assert_eq!(non_empty_table(vec![proc_row(1)]).unwrap().len(), 1);
    }

    /// An unreadable process table is not an empty one: nothing is forgotten,
    /// nothing reads as clear, and a purge does not report it stopped
    /// everything.
    #[test]
    fn an_unreadable_process_table_fails_every_guard_closed() {
        let registry = AgentProcessRegistry::default();
        let folder = std::path::PathBuf::from("/tmp/dux-unreadable-table-test");
        // A session nothing runs in, so a readable table would clear it.
        let ended = session(4_000_003);
        registry.register("a", ended, &folder);
        TABLE_UNREADABLE.set(true);
        let occupant = registry.cwd_occupant(&folder, &[]);
        let running = registry.running_members(&[ended], &[]);
        let purged = purge(&mut SystemProcesses, &[ended], &[], Duration::ZERO);
        registry.prune_gone();
        TABLE_UNREADABLE.set(false);
        assert!(
            occupant
                .as_ref()
                .is_some_and(|why| why.plain().contains("Too many open files")),
            "{occupant:?}"
        );
        assert!(running.is_err(), "{running:?}");
        assert!(matches!(purged, PurgeOutcome::Unreadable(_)), "{purged:?}");
        assert_eq!(registry.sessions_in(&folder), vec![ended]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_unrecorded_process_working_in_a_folder_is_found_there_and_not_elsewhere() {
        let tmp = tempfile::tempdir().unwrap();
        let inside = tmp.path().join("in");
        let elsewhere = tmp.path().join("out");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .current_dir(inside.join(""))
            .spawn()
            .unwrap();
        let table = read_process_table_strict().unwrap();
        let found = occupants_of(&table, std::slice::from_ref(&inside)).unwrap();
        let missed = occupants_of(&table, &[elsewhere]).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(
            found
                .iter()
                .any(|who| who.pid == child.id() && who.command == "sleep"),
            "{found:?}"
        );
        assert!(missed.iter().all(|who| who.pid != child.id()));
    }

    #[test]
    fn the_strict_registry_loader_errors_on_a_body_that_does_not_parse() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        let store = crate::storage::SessionStore::open(&db).unwrap();
        assert_eq!(
            store.load_process_registry_strict().unwrap(),
            Vec::<StoredSession>::new()
        );
        store
            .replace_process_registry(&[StoredSession {
                owner: Some("a1".to_string()),
                session: session(4242),
                folder: tmp.path().to_path_buf(),
                standalone: false,
                survivors: Vec::new(),
                label: None,
            }])
            .unwrap();
        assert_eq!(store.load_process_registry_strict().unwrap().len(), 1);

        let raw = rusqlite::Connection::open(&db).unwrap();
        raw.execute(
            "update process_registry set body = 'not json' where id = 1",
            [],
        )
        .unwrap();
        assert!(store.load_process_registry_strict().is_err());
        assert_eq!(
            store.load_process_registry().unwrap(),
            Vec::<StoredSession>::new()
        );
    }

    /// A record saved with a label this build cannot read (here plain text)
    /// keeps its entry and loses only the label.
    #[test]
    fn a_saved_entry_with_an_unreadable_label_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        let store = crate::storage::SessionStore::open(&db).unwrap();
        let kept = StoredSession {
            owner: Some("a1".to_string()),
            session: session(4242),
            folder: tmp.path().to_path_buf(),
            standalone: false,
            survivors: Vec::new(),
            label: None,
        };
        let mut body = serde_json::to_value(vec![&kept]).unwrap();
        body[0]["label"] = serde_json::json!("project terminal \"Terminal 2\" of project \"p\"");
        let raw = rusqlite::Connection::open(&db).unwrap();
        raw.execute(
            "insert into process_registry (id, body) values (1, ?1)",
            [body.to_string()],
        )
        .unwrap();
        assert_eq!(
            store.load_process_registry_strict().unwrap(),
            vec![kept.clone()]
        );
        assert_eq!(store.load_process_registry().unwrap(), vec![kept]);
    }

    /// The writer a registry starts outlives the engine, so a database in a folder
    /// whose removal cannot stop it fails the test.
    #[test]
    #[should_panic(expected = "is in no test folder")]
    fn a_registry_saving_into_a_folder_no_test_removes_safely_fails_the_test() {
        let tmp = tempfile::tempdir().unwrap();
        let _ = AgentProcessRegistry::default().attach_store(&tmp.path().join("sessions.sqlite3"));
    }

    /// A dux binary a test starts makes no test folders, so its registry saves into its
    /// config folder without failing.
    #[test]
    fn a_dux_a_test_starts_saves_into_a_folder_of_no_test() {
        let parent = crate::test_scratch::ScratchDir::new();
        let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "process_sessions::tests::attach_a_registry_outside_any_test_folder",
                "--ignored",
            ])
            .env("TMPDIR", parent.path())
            .env(crate::test_scratch::SPAWNED_BY_A_TEST, "1")
            .output()
            .expect("run the helper process");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{stdout}");
        assert!(
            stdout.contains("test result: ok. 1 passed; 0 failed;"),
            "the helper did not run as the one test of its process: {stdout}"
        );
    }

    /// Run only by `a_dux_a_test_starts_saves_into_a_folder_of_no_test`, in a process of its
    /// own that stands in for the dux binary.
    #[test]
    #[ignore = "helper process for a_dux_a_test_starts_saves_into_a_folder_of_no_test"]
    fn attach_a_registry_outside_any_test_folder() {
        if !crate::test_scratch::spawned_by_a_test() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let registry = AgentProcessRegistry::default();
        let _ = registry.attach_store(&tmp.path().join("sessions.sqlite3"));
        assert!(registry.stop_saving_for_tests(Duration::from_secs(10)));
    }

    /// The persisted registry entry carries the session's label, so a
    /// refusal after a restart still names WHAT is standing in the folder
    /// (here a project terminal), not "a process dux started".
    #[cfg(target_os = "linux")]
    #[test]
    fn a_restart_keeps_what_each_session_is_called() {
        use std::os::unix::process::CommandExt;
        let tmp = crate::test_scratch::ScratchDir::new();
        let db = tmp.path().join("sessions.sqlite3");
        drop(crate::storage::SessionStore::open(&db).unwrap());
        let folder = tmp.path().join("wt");
        std::fs::create_dir_all(&folder).unwrap();
        let mut command = std::process::Command::new("sleep");
        command.arg("30").current_dir(&folder);
        // SAFETY: the hook only calls `setsid`, which is async-signal-safe and
        // allocates nothing, as a pre-exec hook must.
        unsafe {
            command.pre_exec(|| {
                rustix::process::setsid().map_err(std::io::Error::from)?;
                Ok(())
            });
        }
        let mut child = command.spawn().unwrap();
        let session = ProcessSession::started_now(child.id());
        let first = AgentProcessRegistry::default();
        first.attach_store(&db);
        first.register(UNOWNED_PTYS, session, tmp.path());
        first.label(
            session,
            crate::prose::Prose::new()
                .text("project terminal ")
                .quoted("Terminal 2")
                .text(" of project ")
                .quoted("p"),
        );
        assert!(first.flush(Duration::from_secs(10)));
        let live_run = first.cwd_occupant(&folder, &[]).unwrap_or_default();
        // The next start of dux.
        let second = AgentProcessRegistry::default();
        second.attach_store(&db);
        let after_restart = second.cwd_occupant(&folder, &[]).unwrap_or_default();
        let _ = child.kill();
        let _ = child.wait();
        let want_chip = crate::prose::ProseSegment::Name {
            name: "Terminal 2".into(),
            quoted: true,
        };
        assert!(
            live_run.segments().contains(&want_chip),
            "{:?}",
            live_run.segments()
        );
        assert!(
            after_restart.segments().contains(&want_chip),
            "after a restart the refusal no longer keeps the terminal chip: {:?}",
            after_restart.segments()
        );
    }

    /// A registry whose saving was stopped for a test starts no writer again, so nothing is
    /// written into the folder the test then removes.
    #[test]
    fn a_registry_stopped_for_a_test_starts_no_writer_again() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let db = tmp.path().join("sessions.sqlite3");
        drop(crate::storage::SessionStore::open(&db).unwrap());
        let registry = AgentProcessRegistry::default();
        registry.attach_store(&db);
        assert!(registry.stop_saving_for_tests(Duration::from_secs(10)));

        registry.attach_store(&db);
        registry.watch_pending("row", tmp.path(), &db);

        assert!(
            registry.lock().writer.is_none(),
            "a writer started after the stop"
        );
    }

    /// A writer started by keeping a pending removal current, with no database attached,
    /// is stopped before its test folder goes, so its connection does not hold the folder.
    #[test]
    fn a_writer_a_pending_removal_starts_stops_with_the_test_folder() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let path = tmp.path().to_path_buf();
        let db = path.join("sessions.sqlite3");
        drop(crate::storage::SessionStore::open(&db).unwrap());
        let registry = AgentProcessRegistry::default();
        registry.watch_pending("row", &path, &db);
        registry.register("row", session(4242), &path);
        assert!(registry.flush(Duration::from_secs(10)), "the writer saved");

        drop(tmp);

        assert!(
            registry.lock().writer.is_none(),
            "the writer outlived the folder"
        );
        assert!(!path.exists(), "the folder outlived its test");
    }
}
