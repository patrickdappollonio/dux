//! A failed git or `gh` command reaches a status tidied: no advice lines, no
//! doubled full stop, and no more of its output than the limit; a cause dux can
//! tell for itself reads as dux's own sentence.

use super::*;
use crate::command_output::STATUS_OUTPUT_CHARS;

fn git(cwd: &Path, args: &[&str]) {
    let out = test_support::git_command()
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(dir.path(), &["config", "user.name", "t"]);
    git(dir.path(), &["config", "user.email", "t@t"]);
    git(dir.path(), &["commit", "-q", "--allow-empty", "-m", "init"]);
    dir
}

/// A reason far past the limit, as a hook or a long path makes one.
fn long_reason() -> String {
    format!(
        "the check found {} wrong.",
        "x".repeat(STATUS_OUTPUT_CHARS * 2)
    )
}

/// What a status built on `text` must never carry.
pub(crate) fn assert_tidy(text: &str) {
    assert!(!text.contains("hint:"), "an advice line reached it: {text}");
    assert!(!text.contains("fatal:"), "git's prefix reached it: {text}");
    assert!(!text.ends_with(".."), "a doubled full stop: {text}");
    assert!(
        text.contains("the full output is in dux.log"),
        "a long output was not cut: {text}"
    );
    assert!(
        text.chars().count() < STATUS_OUTPUT_CHARS * 2,
        "more than the limit: {} characters",
        text.chars().count()
    );
}

/// A repository at a short path that asks for an extension git does not know,
/// so every git command run there fails naming `extension` in git's own words.
pub(crate) fn repo_needing_extension(extension: &str) -> tempfile::TempDir {
    let repo = repo();
    git(
        repo.path(),
        &["config", "core.repositoryformatversion", "1"],
    );
    git(
        repo.path(),
        &["config", &format!("extensions.{extension}"), "true"],
    );
    repo
}

#[test]
fn a_failed_commit_reaches_its_status_without_advice_and_cut_short() {
    let repo = repo();
    let hook = repo.path().join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        format!(
            "#!/bin/sh\necho 'hint: run the formatter first' >&2\necho 'error: {}' >&2\nexit 1\n",
            long_reason()
        ),
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(repo.path().join("f.txt"), "x\n").unwrap();
    git(repo.path(), &["add", "f.txt"]);

    let error = commit(repo.path(), "m").expect_err("the hook refuses");
    let status = failure_status("Commit failed", &error);

    assert!(
        status
            .message()
            .starts_with("Commit failed: git commit failed: the check found x"),
        "{}",
        status.message()
    );
    assert_tidy(status.message());
}

#[test]
fn a_short_failure_reads_whole_with_one_full_stop() {
    let repo = repo();
    let hook = repo.path().join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        "#!/bin/sh\necho 'hint: see the docs' >&2\necho 'error: lint failed.' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(repo.path().join("f.txt"), "x\n").unwrap();
    git(repo.path(), &["add", "f.txt"]);

    let error = commit(repo.path(), "m").expect_err("the hook refuses");

    assert_eq!(
        failure_status("Commit failed", &error).message(),
        "Commit failed: git commit failed: lint failed."
    );
}

#[test]
fn a_captured_git_failure_carries_no_advice_and_is_cut_short() {
    let repo = repo();
    let alias = format!(
        "alias.refuse=!f() {{ echo 'hint: try again later' >&2; echo 'fatal: {}' >&2; exit 128; }}; f",
        long_reason()
    );

    let error = run_git_capture(repo.path(), &["-c", &alias, "refuse"], "read the thing")
        .expect_err("the alias fails");
    let bounded = run_git_capture_bounded(
        repo.path(),
        &["-c", &alias, "refuse"],
        std::time::Duration::from_secs(30),
        &crate::prose::Prose::new().text("read the thing"),
    )
    .expect_err("the alias fails");

    assert_tidy(failure_status("Could not read it", &error).message());
    assert_tidy(failure_status("Could not read it", &bounded).message());
}

/// What every shared helper answers for a folder git cannot read.
fn each_helper_s_error(missing: &Path) -> Vec<(&'static str, anyhow::Error)> {
    vec![
        ("current_branch", current_branch(missing).unwrap_err()),
        (
            "current_branch_opt",
            current_branch_opt(missing).unwrap_err(),
        ),
        (
            "remote_default_branch_checked",
            remote_default_branch_checked(missing).unwrap_err(),
        ),
        ("list_worktrees", list_worktrees(missing).unwrap_err()),
        ("head_commit", head_commit(missing).unwrap_err()),
        (
            "origin_has_branch",
            origin_has_branch(missing, "main", None, StartedBy::User).unwrap_err(),
        ),
        (
            "fetch_branch_from_origin",
            fetch_branch_from_origin(missing, "main", None, StartedBy::User).unwrap_err(),
        ),
        (
            "uncommitted_status",
            uncommitted_status(missing).unwrap_err(),
        ),
        ("worktree_is_dirty", worktree_is_dirty(missing).unwrap_err()),
        (
            "unpushed_commit_count",
            unpushed_commit_count(missing, &["main"]).unwrap_err(),
        ),
    ]
}

/// Every helper that turns a failed git command into an error, in a
/// repository at a short path where git's own words run past the limit: each status is cut once,
/// with no prefix, while the error itself keeps every word for the record.
#[test]
fn each_git_helper_s_status_cuts_what_git_printed_and_its_error_keeps_it() {
    let extension = "y".repeat(STATUS_OUTPUT_CHARS * 2);
    let repo = repo_needing_extension(&extension);
    for (helper, error) in each_helper_s_error(repo.path()) {
        let status = failure_status("It failed", &error);
        let text = status.message();
        assert_eq!(
            text.matches("the full output is in dux.log").count(),
            1,
            "{helper} was not cut once: {text}"
        );
        assert!(
            !text.contains("fatal:"),
            "{helper} kept git's prefix: {text}"
        );
        let whole = crate::command_output::with_whole_output(|| format!("{error:#}"));
        assert!(
            whole.contains(&extension),
            "{helper}'s error lost what git said: {whole}"
        );
        assert_tidy(&format!("{error:#}"));
        let kept = status.uncut().expect("the record keeps the whole").plain();
        assert!(
            kept.contains(&extension),
            "{helper}'s record was cut: {kept}"
        );
    }
}

/// The same helpers where git's words fit: one full stop at the end of the
/// status, and no prefix.
#[test]
fn each_git_helper_s_short_status_ends_in_one_full_stop() {
    let repo = repo_needing_extension("shortone");
    for (helper, error) in each_helper_s_error(repo.path()) {
        let text = failure_status("It failed", &error).message().to_string();
        assert!(
            text.contains("shortone") && text.ends_with('.') && !text.ends_with(".."),
            "{helper} did not end in one full stop: {text}"
        );
        assert!(
            !text.contains("fatal:"),
            "{helper} kept git's prefix: {text}"
        );
    }
}

/// A worktree path in git's words that crosses the cut is redacted whole
/// before anything is cut, so no piece of it reaches the answer.
#[test]
fn a_path_crossing_the_cut_is_redacted_before_the_cut() {
    let worktree = PathBuf::from(format!("/somewhere/{}", "p".repeat(80)));
    let said = format!(
        "fatal: {} {}/f.txt is wrong {}",
        "w".repeat(STATUS_OUTPUT_CHARS - 20),
        worktree.display(),
        "t".repeat(STATUS_OUTPUT_CHARS)
    );
    let error: anyhow::Error =
        crate::command_output::CommandFailed::new("git add failed", &worktree, &said).into();

    let shown = failure_reason_redacted(&error, &worktree, None).plain();

    assert!(!shown.contains("/somewhere"), "{shown}");
    assert!(shown.contains("the full output is in dux.log"), "{shown}");
}

/// A hook that prints where it runs, in a worktree reached through a
/// symlink: git's words name the resolved folder, and neither the error nor
/// its status shows where the symlink leads.
#[test]
fn gits_own_text_reads_as_inside_a_worktree_reached_through_a_symlink() {
    let repo = repo();
    let hook = repo.path().join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        "#!/bin/sh\necho \"error: $(pwd)/f.txt is not formatted\" >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(repo.path().join("f.txt"), "x\n").unwrap();
    git(repo.path(), &["add", "f.txt"]);
    let links = tempfile::tempdir().unwrap();
    let linked = links.path().join("linked");
    std::os::unix::fs::symlink(repo.path(), &linked).unwrap();

    let error = commit(&linked, "m").expect_err("the hook refuses");

    let resolved = fs::canonicalize(repo.path()).unwrap();
    let resolved = resolved.to_string_lossy();
    let text = format!("{error:#}");
    assert!(text.contains("./f.txt is not formatted"), "{text}");
    assert!(!text.contains(&*resolved), "{text}");
    let status = failure_status("Commit failed", &error);
    assert!(
        !status.message().contains(&*resolved),
        "{}",
        status.message()
    );
}

#[test]
fn a_gh_failure_carries_no_advice_and_is_cut_short() {
    let dir = tempfile::tempdir().unwrap();
    let said = format!("hint: run gh auth login\n{}", long_reason());
    let gh = crate::gh::probe_test_support::stand_in_gh_with_pull_request_and_repository(
        dir.path(),
        &[],
        Err(&said),
        Err(&said),
    );
    let lookup = crate::worker::PullRequestLookup {
        host: "github.com".to_string(),
        owner_repo: "acme/widget".to_string(),
        number: 7,
    };

    let pr = crate::gh::look_up_pull_request(gh.as_os_str(), &lookup).unwrap_err();
    let repository =
        crate::gh::look_up_default_branch(gh.as_os_str(), "github.com", "acme/widget").unwrap_err();

    assert_tidy(pr.message());
    assert!(
        pr.uncut()
            .is_some_and(|whole| whole.plain().contains(&long_reason()[..40])),
        "the record keeps the whole: {pr:?}"
    );
    assert!(!repository.contains("hint:"), "{repository}");
}

/// A local `main` and origin's `main` that have each moved on: one commit here,
/// two there. Answers the bare origin, which the caller keeps alive.
fn diverged(repo: &Path) -> tempfile::TempDir {
    let remote = tempfile::tempdir().unwrap();
    git(remote.path(), &["init", "-q", "--bare", "-b", "main"]);
    git(
        repo,
        &["remote", "add", "origin", remote.path().to_str().unwrap()],
    );
    git(
        repo,
        &["push", "-q", "origin", "refs/heads/main:refs/heads/main"],
    );
    let shared = head_commit(repo).unwrap();
    git(repo, &["commit", "-q", "--allow-empty", "-m", "origin one"]);
    git(repo, &["commit", "-q", "--allow-empty", "-m", "origin two"]);
    git(
        repo,
        &["push", "-q", "origin", "refs/heads/main:refs/heads/main"],
    );
    git(repo, &["reset", "-q", "--hard", &shared]);
    git(repo, &["commit", "-q", "--allow-empty", "-m", "local one"]);
    remote
}

#[test]
fn a_pull_of_a_diverged_branch_says_so_in_dux_s_words() {
    let repo = repo();
    let _origin = diverged(repo.path());
    let before = head_commit(repo.path()).unwrap();

    let error = pull_current_branch(
        repo.path(),
        &crate::checkout_move::CheckoutMoveGuard::default(),
        None,
        StartedBy::User,
    )
    .expect_err("a diverged branch cannot fast-forward");
    let status = failure_status("Pull from remote failed", &error);

    assert_eq!(
        status.message(),
        "Pull from remote failed: \"main\" has 1 commit that origin lacks and origin has 2 \
         commits that \"main\" lacks, so nothing was pulled. To bring in origin's commits, \
         open a terminal in this checkout and merge origin/main into \"main\", or rebase \
         \"main\" onto origin/main."
    );
    assert_eq!(head_commit(repo.path()).unwrap(), before);
}

#[test]
fn a_commit_under_a_held_index_lock_says_so_in_dux_s_words() {
    let repo = repo();
    fs::write(repo.path().join("f.txt"), "x\n").unwrap();
    git(repo.path(), &["add", "f.txt"]);
    fs::write(repo.path().join(".git/index.lock"), "").unwrap();

    let error = commit(repo.path(), "m").expect_err("the lock is held");

    assert_eq!(
        failure_status("Commit failed", &error).message(),
        "Commit failed: the worktree's index is locked. Another git program, such as the \
         agent, a terminal or an editor, is using this worktree right now. Wait for it to \
         finish, then try again."
    );
}

/// Another git takes the lock after dux's wait found none, so git itself
/// stops on it: that is the lock, said in dux's words.
#[test]
fn a_lock_taken_while_git_runs_is_told_as_the_lock() {
    let repo = repo();
    fs::write(repo.path().join("f.txt"), "x\n").unwrap();
    git(repo.path(), &["add", "f.txt"]);
    let wait = IndexLockWait::before_change(repo.path());
    fs::write(repo.path().join(".git/index.lock"), "").unwrap();
    let output = git_without_auto_maintenance()
        .args(["-C", repo.path().to_str().unwrap(), "commit", "-m", "m"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "git stops on the lock");

    let error = wait.explain(
        git_failure("git commit", repo.path(), &output),
        &output,
        Some(repo.path()),
    );

    assert!(error.downcast_ref::<IndexLocked>().is_some(), "{error:#}");
}

/// git stops a merge on the lock with exit code 1, not 128: a pull under a
/// held lock is still told as the lock, and what git printed is in dux.log.
#[test]
fn a_pull_under_a_held_index_lock_says_so_and_logs_what_git_said() {
    let (origin, repo) = clone_of_local_origin();
    git(repo.path(), &["switch", "-q", "main"]);
    git(
        origin.path(),
        &["commit", "-q", "--allow-empty", "-m", "ahead"],
    );
    let lock = repo.path().join(".git/index.lock");
    fs::write(&lock, "").unwrap();

    let (error, lines) = crate::logger::capture_for_test(|| {
        pull_current_branch(
            repo.path(),
            &crate::checkout_move::CheckoutMoveGuard::default(),
            None,
            StartedBy::User,
        )
        .expect_err("the lock is held")
    });

    assert!(error.downcast_ref::<IndexLocked>().is_some(), "{error:#}");
    assert!(
        failure_status("Pull from remote failed", &error)
            .message()
            .contains("Another git program"),
        "{error:#}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains("Unable to create") && line.contains("index.lock")),
        "git's own words are not in dux.log: {lines:#?}"
    );
}

/// A lock that is there the whole time does not make every failure a lock:
/// git stops on an invalid cleanup mode before it reaches for the lock.
#[test]
fn a_failure_with_another_cause_under_a_lock_keeps_its_own_reason() {
    let repo = repo();
    fs::write(repo.path().join("f.txt"), "x\n").unwrap();
    git(repo.path(), &["add", "f.txt"]);
    git(repo.path(), &["config", "commit.cleanup", "no-such-mode"]);
    fs::write(repo.path().join(".git/index.lock"), "").unwrap();

    let error = commit(repo.path(), "m").expect_err("the cleanup mode is invalid");

    assert!(error.downcast_ref::<IndexLocked>().is_none(), "{error:#}");
    assert!(
        failure_status("Commit failed", &error)
            .message()
            .contains("no-such-mode"),
        "{error:#}"
    );
}

#[test]
fn a_commit_under_a_leftover_index_lock_says_it_may_be_deleted() {
    let repo = repo();
    fs::write(repo.path().join("f.txt"), "x\n").unwrap();
    git(repo.path(), &["add", "f.txt"]);
    let lock = fs::File::create(repo.path().join(".git/index.lock")).unwrap();
    lock.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(120))
        .unwrap();

    let error = commit(repo.path(), "m").expect_err("the lock is held");

    assert_eq!(
        failure_status("Commit failed", &error).message(),
        "Commit failed: the worktree's index is locked. The lock file has been there for \
         over a minute, so it may be left over from a git program that crashed. If nothing \
         is using git in this worktree, delete ./.git/index.lock and try again."
    );
}

/// A clone whose origin is another local repository.
fn clone_of_local_origin() -> (tempfile::TempDir, tempfile::TempDir) {
    let origin = repo();
    let clone = tempfile::tempdir().unwrap();
    git(
        origin.path(),
        &[
            "clone",
            "-q",
            origin.path().to_str().unwrap(),
            clone.path().to_str().unwrap(),
        ],
    );
    git(clone.path(), &["config", "user.name", "t"]);
    git(clone.path(), &["config", "user.email", "t@t"]);
    git(clone.path(), &["switch", "-q", "-c", "feature"]);
    (origin, clone)
}

#[test]
fn a_push_stopped_at_the_network_limit_says_so_in_dux_s_words() {
    let (_origin, repo) = clone_of_local_origin();
    git(
        repo.path(),
        &[
            "config",
            "remote.origin.receivepack",
            "sleep 20; git receive-pack",
        ],
    );

    let error = push(
        repo.path(),
        Some(std::time::Duration::from_millis(300)),
        StartedBy::User,
    )
    .expect_err("origin does not answer in time");

    assert_eq!(
        failure_status("Push to remote failed", &error).message(),
        "Push to remote failed: git push did not finish within 1 second, so dux stopped it. \
         Check the connection to origin and try again, or give it longer with \
         network_timeout_seconds under [git] in config.toml."
    );
}

/// An HTTP origin that answers every request by asking for a password.
fn origin_wanting_a_password() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().take(8) {
            let Ok(mut stream) = stream else { return };
            let mut request = [0_u8; 4096];
            let _ = std::io::Read::read(&mut stream, &mut request);
            let _ = std::io::Write::write_all(
                &mut stream,
                b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"dux\"\r\n\
                  Content-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    format!("http://{address}/repo.git")
}

#[test]
fn a_push_origin_refused_to_sign_in_says_so_in_dux_s_words() {
    let (_origin, repo) = clone_of_local_origin();
    git(
        repo.path(),
        &["remote", "set-url", "origin", &origin_wanting_a_password()],
    );
    git(repo.path(), &["config", "credential.helper", ""]);
    git(repo.path(), &["config", "core.askPass", "false"]);

    // Nothing on the desktop may be asked for the password, whatever the
    // environment or the developer's own git configuration names.
    let error = push_in(
        repo.path(),
        Some(std::time::Duration::from_secs(30)),
        StartedBy::User,
        &[
            ("GIT_ASKPASS", ""),
            ("SSH_ASKPASS", ""),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_SYSTEM", "/dev/null"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_COUNT", "0"),
            ("GIT_CONFIG_PARAMETERS", ""),
        ],
    )
    .expect_err("origin wants a password");

    assert_eq!(
        failure_status("Push to remote failed", &error).message(),
        "Push to remote failed: origin did not let git push sign in. origin wanted a \
         username or password and nobody was there to type one. Git signs in without asking \
         when a credential helper stores the credential for this host, such as your system \
         keychain, or gh auth setup-git for GitHub."
    );
}
