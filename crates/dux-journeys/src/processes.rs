//! Reading the container's process table and dux's lock file: which process is
//! the dux under test, and which programs it started.

use std::fmt;

/// The columns a journey asks `ps` for, in the order [`parse_listing`] reads them.
pub const PS_COLUMNS: &str = "pid=,ppid=,sid=,args=";

/// The line a command-line edit of `config.toml` adds to the lock file it holds.
const CONFIG_EDIT_LINE: &str = "holder=config-edit";

/// One row of a `ps -eo pid=,ppid=,sid=,args=` listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    /// The process id.
    pub pid: u32,
    /// The parent's process id.
    pub ppid: u32,
    /// The terminal session the process belongs to.
    pub sid: u32,
    /// The command line.
    pub args: String,
}

impl fmt::Display for Running {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "pid {} parent {} session {}: {}",
            self.pid, self.ppid, self.sid, self.args
        )
    }
}

/// The rows of a `ps` listing in [`PS_COLUMNS`]; a line that does not read is skipped.
#[must_use]
pub fn parse_listing(listing: &str) -> Vec<Running> {
    listing
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let (own, parent, session) = (
                parts.next()?.parse().ok()?,
                parts.next()?.parse().ok()?,
                parts.next()?.parse().ok()?,
            );
            Some(Running {
                pid: own,
                ppid: parent,
                sid: session,
                args: parts.collect::<Vec<_>>().join(" "),
            })
        })
        .collect()
}

/// The pid a dux lock file names as the running dux, or `None` when it names
/// none: the file is empty, or a command-line edit of the config holds it, which
/// is a dux command that ends within moments and not the dux under test.
#[must_use]
pub fn lock_holder(lock_text: &str) -> Option<u32> {
    if lock_text.lines().any(|line| line == CONFIG_EDIT_LINE) {
        return None;
    }
    lock_text.lines().next()?.trim().parse().ok()
}

/// Every process in the terminal session of each program the dux with `dux_pid`
/// started: its direct children that lead a session of their own, with whatever
/// those programs and their shells started and left in that session. A child in
/// dux's own session (a git helper) is not a program.
#[must_use]
pub fn programs_started_by(all: &[Running], dux_pid: u32) -> Vec<Running> {
    let sessions: Vec<u32> = all
        .iter()
        .filter(|p| p.ppid == dux_pid && p.sid == p.pid)
        .map(|p| p.pid)
        .collect();
    all.iter()
        .filter(|p| sessions.contains(&p.sid))
        .cloned()
        .collect()
}

/// The processes of `now` that are in a terminal session `before` held, whether
/// or not they were listed then. The kernel keeps a session number in use while
/// any member runs, so a member is one of the old programs' processes; a session
/// whose leader `now` lists under another command line is a new session that
/// reuses the number, and is left out.
#[must_use]
pub fn survivors(before: &[Running], now: &[Running]) -> Vec<Running> {
    let reused = |sid: u32| {
        let old_leader = before.iter().find(|p| p.pid == sid && p.sid == sid);
        let leader_now = now.iter().find(|p| p.pid == sid && p.sid == sid);
        matches!((old_leader, leader_now), (Some(old), Some(new)) if old.args != new.args)
    };
    now.iter()
        .filter(|p| before.iter().any(|old| old.sid == p.sid) && !reused(p.sid))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "\
    1     0     1 /bin/sh /entrypoint.sh
   10     1     1 dux server
   20    10    20 /bin/sh /usr/local/bin/fake-agent
   21    20    20 sleep 60
   22    21    20 sleep 61
   30    10    30 bash
   40    10    10 git status
   50     1    50 /bin/sh /usr/local/bin/fake-agent
";

    #[test]
    fn a_listing_reads_into_rows_with_the_whole_command_line() {
        let rows = parse_listing(TABLE);
        assert_eq!(rows.len(), 8);
        assert_eq!(
            rows[2],
            Running {
                pid: 20,
                ppid: 10,
                sid: 20,
                args: "/bin/sh /usr/local/bin/fake-agent".into()
            }
        );
        assert_eq!(parse_listing("garbage\n  x 1 1 a\n"), Vec::new());
    }

    #[test]
    fn the_lock_names_the_dux_unless_a_config_edit_holds_it() {
        assert_eq!(
            lock_holder("10\nreload-signal\ncontrol-socket=/x\n"),
            Some(10)
        );
        assert_eq!(lock_holder("77\nholder=config-edit\n"), None);
        assert_eq!(lock_holder(""), None);
    }

    #[test]
    fn programs_include_what_their_sessions_hold_and_nothing_else() {
        let pids: Vec<u32> = programs_started_by(&parse_listing(TABLE), 10)
            .iter()
            .map(|p| p.pid)
            .collect();
        // The grandchildren 21 and 22 are in; dux's git helper 40 and the
        // program of another parent, 50, are out.
        assert_eq!(pids, vec![20, 21, 22, 30]);
    }

    #[test]
    fn a_survivor_is_any_process_now_in_a_session_the_old_programs_held() {
        let before = parse_listing(TABLE);
        let now = parse_listing(
            "\
22 1 20 sleep 61
77 22 20 a child started after the list
21 1 99 sleep 60
88 1 88 /bin/sh /usr/local/bin/fake-agent
",
        );
        let left: Vec<u32> = survivors(&before, &now).iter().map(|p| p.pid).collect();
        // 22 and 77 are in session 20; 21 reuses an old pid and command line
        // in another session, and 88 only shares a command line.
        assert_eq!(left, vec![22, 77]);
    }

    #[test]
    fn a_new_session_that_reuses_a_leaders_number_is_not_a_survivor() {
        let before = parse_listing(TABLE);
        let now = parse_listing("20 1 20 something else\n31 20 20 its child\n");
        assert_eq!(survivors(&before, &now), Vec::new());
    }
}
