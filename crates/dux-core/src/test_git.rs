//! Keeps every test repository from signing commits with the developer's key.
//!
//! A developer with `commit.gpgsign = true` in their global git config would
//! otherwise run their signing program (`ssh-keygen` or `gpg`) for every commit
//! a fixture makes, and for every commit the code under test makes inside a
//! fixture, which inherits the test process's environment and so the global
//! config. That is slow, can prompt for a passphrase, and uses a real key for
//! throwaway objects.
//!
//! The fix lives in the repositories rather than in the process: every fixture
//! repository is created from [`FIXTURE_TEMPLATE_DIR`], whose `config` sets
//! `commit.gpgsign` and `tag.gpgsign` to false. Repository config outranks the
//! global file, so the setting holds for every git command run inside the
//! fixture, a production one included, without changing how production code
//! builds its git commands and without a workspace-wide environment variable
//! (which would also reach `cargo run`).
//!
//! [`fixture_git`] is the git command a test uses to build and drive a fixture.
//! It differs from a plain `git` by `GIT_TEMPLATE_DIR`, which git reads solely
//! when it creates a repository (`init`, and `clone` for the copy), so it is
//! safe to use for every fixture command, not just the creating one, and by
//! cutting the command off from the developer's global and system git
//! configuration (hooks path, default branch name, signing, aliases), so a
//! fixture is the same on every machine. A test that needs an identity or a
//! setting sets it in the fixture itself.
//!
//! Compiled only for dux-core's own tests and for the `test-support` feature, so
//! none of it ships.

use std::process::Command;

/// The template directory fixture repositories are created from. It holds only
/// a `config` file, which git copies into the new repository.
pub(crate) const FIXTURE_TEMPLATE_DIR: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/git-template");

/// A `git` command for building or driving a test fixture repository. It reads
/// no global or system git configuration, and any repository it creates never
/// signs.
pub fn fixture_git() -> Command {
    let mut command = Command::new("git");
    keep_fixture_unsigned(&mut command);
    ignore_developer_git_config(&mut command);
    command
}

/// Cuts a `git` command off from the global and system configuration, both the
/// files and the environment channels (`GIT_CONFIG_COUNT` and
/// `GIT_CONFIG_PARAMETERS` can install settings such as `url.*.insteadOf`).
/// The explicit paths (git 2.32 and later) also cover the `$HOME` and
/// `$XDG_CONFIG_HOME` lookups.
fn ignore_developer_git_config(command: &mut Command) -> &mut Command {
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_PARAMETERS")
}

/// Adds a worktree on a new `branch` at `at` to the repository at `repo`, as dux
/// does for an agent of project `project_id`, and records in the session database
/// at `db` that dux made it, with its folder's and its repository's identities, as a
/// create does. Answers the worktree's real path.
///
/// # Panics
///
/// Panics when git or the record fails.
pub fn add_dux_worktree(
    repo: &std::path::Path,
    branch: &str,
    at: &std::path::Path,
    db: &std::path::Path,
    project_id: &str,
) -> std::path::PathBuf {
    if let Some(parent) = at.parent() {
        std::fs::create_dir_all(parent).expect("create the worktree's parent folder");
    }
    let added = fixture_git()
        .current_dir(repo)
        .args(["worktree", "add", "-q", "-b", branch])
        .arg(at)
        .output()
        .expect("run git worktree add");
    assert!(
        added.status.success(),
        "git worktree add {} failed: {}",
        at.display(),
        String::from_utf8_lossy(&added.stderr)
    );
    let real = at.canonicalize().expect("the new worktree's real path");
    let store = crate::storage::SessionStore::open(db).expect("open the session database");
    let path = real.to_string_lossy();
    let claim = store
        .claim_worktree_record(&crate::storage::NewWorktreeRecord {
            project: crate::storage::RecordProject {
                id: project_id,
                name: None,
                path: None,
            },
            path: &path,
            path_in_root: None,
            branch: Some(branch),
            branch_origin: Some(crate::storage::WorktreeBranchOrigin::Created),
        })
        .expect("claim the worktree's record");
    let identity = |folder: &std::path::Path| {
        crate::leftover_folders::folder_identity(folder).expect("read a folder's identity")
    };
    let common = crate::git::work_tree_identity(&real)
        .expect("the new worktree's repository")
        .1;
    store
        .worktree_record_made(claim, &path, identity(&real), identity(&common))
        .expect("record the worktree dux made");
    real
}

/// Records in the session database at `db` that dux made the worktree at
/// `path` for project `project_id`, on `branch`, for a fixture that lists a
/// worktree git never made; [`add_dux_worktree`] makes one with git.
///
/// # Panics
///
/// Panics when the record fails.
pub fn record_dux_worktree(
    db: &std::path::Path,
    project_id: &str,
    path: &std::path::Path,
    branch: Option<&str>,
) {
    use crate::storage::{
        NewWorktreeRecord, RecordProject, SessionStore, WorktreeBranchOrigin, WorktreeOrigin,
        WorktreeRecordedHow,
    };
    let path = path.to_string_lossy();
    SessionStore::open(db)
        .expect("open the session database")
        .record_worktree(
            &NewWorktreeRecord {
                project: RecordProject {
                    id: project_id,
                    name: None,
                    path: None,
                },
                path: &path,
                path_in_root: None,
                branch,
                branch_origin: Some(WorktreeBranchOrigin::Created),
            },
            WorktreeOrigin::Created,
            WorktreeRecordedHow::AtCreate,
        )
        .expect("record the worktree dux made");
}

/// Applies the fixture template to an already-built `git` command, for helpers
/// that build their command some other way (see `git::test_support`).
pub(crate) fn keep_fixture_unsigned(command: &mut Command) -> &mut Command {
    command.env("GIT_TEMPLATE_DIR", FIXTURE_TEMPLATE_DIR)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A global config that signs every commit and tag with a program that does
    /// not exist, so a commit that tries to sign fails loudly instead of
    /// reaching for anybody's key.
    fn signing_global(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("global-gitconfig");
        std::fs::write(
            &path,
            "[commit]\n\tgpgsign = true\n[tag]\n\tgpgsign = true\n\
             [gpg]\n\tformat = ssh\n\
             [gpg \"ssh\"]\n\tprogram = /nonexistent/dux-test-signer\n\
             [user]\n\tsigningkey = /nonexistent/dux-test-key\n\
             \tname = t\n\temail = t@t\n",
        )
        .unwrap();
        path
    }

    /// Point one git invocation at the simulated global config, and at nothing
    /// else, so the developer's own files cannot decide the answer either way.
    fn with_global<'a>(command: &'a mut Command, global: &Path) -> &'a mut Command {
        command
            .env("GIT_CONFIG_GLOBAL", global)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
    }

    fn run(command: &mut Command) -> std::process::Output {
        let out = command.output().expect("run git");
        assert!(
            out.status.success(),
            "git failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    /// What `key` resolves to inside `repo` when the global config signs.
    fn resolved(repo: &Path, global: &Path, key: &str) -> String {
        let mut command = Command::new("git");
        command.arg("-C").arg(repo).args(["config", "--get", key]);
        let out = run(with_global(&mut command, global));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Try one empty commit inside `repo` the way production code would: a plain
    /// `git`, inheriting the (simulated) global config.
    fn production_commit(repo: &Path, global: &Path) -> std::process::Output {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(repo)
            .args(["commit", "-q", "--allow-empty", "-m", "c"]);
        with_global(&mut command, global).output().unwrap()
    }

    /// A global config that names a default branch, found through `$HOME`, which
    /// `fixture_git` must not read.
    #[test]
    fn a_fixture_command_ignores_the_developers_global_config() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join(".gitconfig"),
            "[init]\n\tdefaultBranch = from-the-developer\n",
        )
        .unwrap();
        let repo = tmp.path().join("repo");
        run(fixture_git()
            .env("HOME", tmp.path())
            .env_remove("XDG_CONFIG_HOME")
            .args(["init", "-q"])
            .arg(&repo));

        let head =
            run(fixture_git()
                .arg("-C")
                .arg(&repo)
                .args(["symbolic-ref", "--short", "HEAD"]));
        assert_ne!(
            String::from_utf8_lossy(&head.stdout).trim(),
            "from-the-developer"
        );
    }

    #[test]
    fn the_template_directory_exists_and_holds_the_config() {
        let config = Path::new(FIXTURE_TEMPLATE_DIR).join("config");
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(text.contains("gpgsign = false"), "{text}");
        assert!(text.contains("[maintenance]\n\tauto = false"), "{text}");
    }

    #[test]
    fn a_fixture_repository_never_signs_even_when_the_global_config_does() {
        let tmp = tempfile::tempdir().unwrap();
        let global = signing_global(tmp.path());

        let repo = tmp.path().join("repo");
        run(with_global(
            fixture_git().args(["init", "-q", "-b", "main"]).arg(&repo),
            &global,
        ));
        let bare = tmp.path().join("bare.git");
        run(with_global(
            fixture_git()
                .args(["init", "-q", "--bare", "-b", "main"])
                .arg(&bare),
            &global,
        ));
        let clone = tmp.path().join("clone");
        run(with_global(
            fixture_git().arg("clone").arg("-q").arg(&bare).arg(&clone),
            &global,
        ));

        for created in [&repo, &bare, &clone] {
            assert_eq!(resolved(created, &global, "commit.gpgsign"), "false");
            assert_eq!(resolved(created, &global, "tag.gpgsign"), "false");
        }
        for work_tree in [&repo, &clone] {
            let out = production_commit(work_tree, &global);
            assert!(
                out.status.success(),
                "a commit in a fixture repository tried to sign: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    /// The control that proves the simulation bites: the same global config
    /// makes a repository created WITHOUT the fixture template sign, and its
    /// commit fails on the missing signer.
    #[test]
    fn a_repository_made_without_the_template_signs_under_the_same_global() {
        let tmp = tempfile::tempdir().unwrap();
        let global = signing_global(tmp.path());
        let repo = tmp.path().join("repo");
        let mut init = Command::new("git");
        init.env_remove("GIT_TEMPLATE_DIR")
            .args(["init", "-q", "-b", "main"])
            .arg(&repo);
        run(with_global(&mut init, &global));

        assert_eq!(resolved(&repo, &global, "commit.gpgsign"), "true");
        assert!(
            !production_commit(&repo, &global).status.success(),
            "the control commit should have tried to sign and failed"
        );
    }
}
