//! A git worktree the person added by hand inside dux's own worktrees folder,
//! in the project's folder where dux puts its worktrees: dux has no record of
//! making it, so it lists it as one it cannot tell who made, and no agent, delete,
//! worktree-manager removal, project delete or restart changes it.

use std::collections::BTreeMap;
use std::time::Duration;

use reqwest::Method;
use serde_json::Value;

use dux_journeys::dux::{Exec, Stop};
use dux_journeys::{Client, Dux, DuxOptions, eventually, journey};

/// The project's repository, seeded by the image.
const REPO: &str = "/repos/demo-api";

/// The worktree the person adds by hand in dux's folder for the project.
const BY_HAND: &str = "/data/dux/worktrees/demo-api/by-hand";

/// The branch the person made the worktree on.
const BRANCH: &str = "by-hand";

/// The commit the person made on that branch.
const OWN_COMMIT: &str = "Work of my own";

/// The program the agent runs: the stand-in provider the image has.
const FAKE_AGENT: &str = "fake";

/// Where dux makes the worktree of agent `kingfisher`, which the person later deletes by
/// hand and puts a worktree of their own in place of.
const DUXS_PLACE: &str = "/data/dux/worktrees/demo-api/kingfisher";

/// The branch of the person's own worktree at [`DUXS_PLACE`].
const THEIRS_THERE: &str = "mine-at-kingfisher";

/// The sentence the listing gives a worktree in dux's folder that dux has no
/// record of making.
const NO_RECORD: &str = "dux cannot tell who made it: it is in dux's own worktree folder, and dux has no record of \
     making it.";

/// The sentence the listing gives a worktree at a path where dux made one that is gone.
const MADE_HERE_ONCE: &str = "dux made a worktree here once, and cannot tell who made this one.";

/// Why dux cannot tell who made the worktree at a path: no record of it, or a record of the
/// one dux made there once, with the sentence each is listed with.
#[derive(Clone, Copy)]
enum Doubt {
    NoRecord,
    MadeHereOnce,
}

impl Doubt {
    fn wire(self) -> &'static str {
        match self {
            Self::NoRecord => "in_dux_folder",
            Self::MadeHereOnce => "made_here_once",
        }
    }

    fn said(self) -> &'static str {
        match self {
            Self::NoRecord => NO_RECORD,
            Self::MadeHereOnce => MADE_HERE_ONCE,
        }
    }
}

/// Where dux makes the worktree of agent `egret`, which the person replaces with their own
/// while the agent is still there.
const EGRET_PLACE: &str = "/data/dux/worktrees/demo-api/egret";

/// The branch of the person's own worktree at [`EGRET_PLACE`].
const THEIRS_AT_EGRET: &str = "mine-at-egret";

/// What the person has of the worktree, by name.
type Held = BTreeMap<String, String>;

/// What the person has of the worktree, read as a shell script: the folder with
/// its inode, birth and change time, each file with its mode, inode, change time
/// and content, the status, the staged and unstaged work, the reflog, git's
/// registration of the worktree, and every branch with its tip. A folder that is
/// gone reads as such.
const HELD: &str = r#"
if cd @BY_HAND@ 2>/dev/null; then
  echo "folder stat=$(stat -c 'type %F mode %a inode %i born %w changed %z' .)"
  echo "gitlink=$(cat .git)"
  echo "branch=$(git symbolic-ref --quiet --short HEAD)"
  echo "commit=$(git rev-parse HEAD) $(git log -1 --format=%s)"
  echo "status=$(git --no-optional-locks status --porcelain=v1 --untracked-files=all | tr '\n' ';')"
  echo "staged work=$(git --no-optional-locks -c color.diff=false diff --cached | sha256sum)"
  echo "unstaged work=$(git --no-optional-locks -c color.diff=false diff | sha256sum)"
  echo "reflog=$(git reflog show --format='%H %gs' HEAD | tr '\n' ';')"
  echo "files=$(find . -path ./.git -prune -o -type f -print | LC_ALL=C sort | xargs sha256sum | tr '\n' ';')"
  echo "file stats=$(find . -path ./.git -prune -o -print | LC_ALL=C sort | xargs -d '\n' stat -c '%n %F mode %a inode %i size %s changed %z' | tr '\n' ';')"
else
  echo 'folder=gone'
fi
echo "registered=$(git -C @REPO@ worktree list --porcelain | grep -A2 -x 'worktree @BY_HAND@' | tr '\n' ';')"
echo "branches=$(git -C @REPO@ for-each-ref --format='%(refname) %(objectname)' refs/heads/@BRANCH@ | tr '\n' ';')"
"#;

/// [`HELD`], read now.
async fn held(dux: &Dux) -> Held {
    held_at(dux, BY_HAND, BRANCH).await
}

/// [`HELD`] of the worktree at `path` on `branch`, read now.
async fn held_at(dux: &Dux, path: &str, branch: &str) -> Held {
    let script = HELD
        .replace("@BY_HAND@", path)
        .replace("@REPO@", REPO)
        .replace("@BRANCH@", branch);
    dux.exec(&script)
        .await
        .stdout
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(what, value)| (what.to_string(), value.to_string()))
        .collect()
}

/// Fail naming everything of the worktree that is not as the person left it.
fn assert_untouched(before: &Held, after: &Held, how: &str) {
    let changed: Vec<String> = before
        .iter()
        .filter(|(what, was)| after.get(*what) != Some(was))
        .map(|(what, was)| {
            format!(
                "{what}: was {was}, is now {}",
                after.get(what).map_or("gone", String::as_str)
            )
        })
        .collect();
    assert!(
        changed.is_empty(),
        "after {how}, the worktree is not as the person left it:\n  {}",
        changed.join("\n  ")
    );
}

/// `dux <args>` inside the container, against its running dux.
async fn cli(dux: &Dux, args: &str) -> Exec {
    dux.exec(&format!("dux {args}")).await
}

/// [`cli`], panicking with what it printed unless it exited 0.
async fn cli_ok(dux: &Dux, args: &str) -> Exec {
    let run = cli(dux, args).await;
    assert_eq!(run.code, 0, "dux {args}:\n{}", run.output());
    run
}

/// The last line a command printed: the id a create prints after its sentence.
fn last_line(run: &Exec) -> String {
    run.stdout.lines().last().unwrap_or_default().to_string()
}

/// The worktree, added by hand in dux's folder for the project on a branch of
/// its own, with a commit of its own, a changed file, a staged new file and a
/// file git does not know; what it holds, checked against what was made.
async fn the_persons_worktree(dux: &Dux) -> Held {
    dux.exec_ok(&format!(
        "set -e\n\
         mkdir -p $(dirname {BY_HAND})\n\
         git -C {REPO} worktree add -q -b {BRANCH} {BY_HAND}\n\
         cd {BY_HAND}\n\
         printf 'mine\\n' > MINE.md && git add MINE.md && git commit -qm '{OWN_COMMIT}'\n\
         printf 'changed, not staged\\n' >> MINE.md\n\
         printf 'new, staged\\n' > staged-new.txt && git add staged-new.txt\n\
         printf 'not committed\\n' > draft.txt\n"
    ))
    .await;
    let made = held(dux).await;
    for (what, expected) in [
        ("branch", BRANCH),
        ("gitlink", "gitdir: /repos/demo-api/.git/worktrees/by-hand"),
    ] {
        assert_eq!(
            made.get(what).map(String::as_str),
            Some(expected),
            "the worktree was not made as asked: {made:?}"
        );
    }
    assert!(
        made.get("commit")
            .is_some_and(|commit| commit.ends_with(OWN_COMMIT))
            && made.get("status").is_some_and(|status| {
                [" M MINE.md;", "A  staged-new.txt;", "?? draft.txt;"]
                    .iter()
                    .all(|entry| status.contains(entry))
            })
            && made
                .get("registered")
                .is_some_and(|registered| registered.contains(BY_HAND)),
        "the worktree was not made as asked: {made:?}"
    );
    made
}

/// Fail unless the command line and the browser's route list the worktree as
/// one dux cannot tell who made, because it is in dux's folder with no record,
/// and offer no agent start in it.
async fn listed_as_of_unknown_maker(dux: &Dux, client: &Client, project: &str, when: &str) {
    listed_as_of_unknown_maker_at(dux, client, project, (BY_HAND, Doubt::NoRecord), when).await;
}

/// [`listed_as_of_unknown_maker`], of the worktree at `path`, which dux cannot tell who made
/// for `doubt`.
async fn listed_as_of_unknown_maker_at(
    dux: &Dux,
    client: &Client,
    project: &str,
    (path, doubt): (&str, Doubt),
    when: &str,
) {
    let run = cli_ok(dux, "projects worktrees ls demo-api --format json").await;
    let rows: Value = serde_json::from_str(&run.stdout)
        .unwrap_or_else(|err| panic!("{when}, the listing is JSON: {err}: {}", run.stdout));
    let row = rows
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["worktree_path"] == path))
        .unwrap_or_else(|| panic!("{when}, the command line lists the worktree: {rows}"));
    assert_eq!(row["made_by"], "unknown", "{when}: {row}");
    assert_eq!(row["maker_doubt"], doubt.wire(), "{when}: {row}");
    assert_eq!(row["agent_can_start"], false, "{when}: {row}");
    let table = cli_ok(dux, "projects worktrees ls demo-api").await.stdout;
    assert!(
        table.contains(doubt.said()),
        "{when}, the command line's table says why dux cannot tell: {table}"
    );

    let listed = client
        .get(&format!("/api/v1/projects/{project}/worktrees"))
        .await;
    assert_eq!(listed.status, 200, "{when}: {}", listed.describe());
    let body = listed.json();
    let entry = body["entries"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["worktree_path"] == path))
        .unwrap_or_else(|| panic!("{when}, the browser's manager lists the worktree: {body}"));
    assert_eq!(entry["maker"], "unknown", "{when}: {entry}");
    assert_eq!(entry["maker_doubt"], doubt.wire(), "{when}: {entry}");
    assert_eq!(entry["adoptable"], false, "{when}: {entry}");
}

/// Ask for an agent in the worktree from the command line: dux refuses, saying it
/// cannot tell who made it. Then start a standalone agent in the worktree's
/// folder, a folder the person chose, and delete it, asking for its folder too
/// and then plainly.
async fn an_agent_started_in_it_and_deleted(dux: &Dux, client: &Client, made: &Held) {
    let refused = cli(
        dux,
        &format!("agents add --project demo-api --from-worktree {BY_HAND} --name heron --yes"),
    )
    .await;
    assert!(
        refused.code != 0
            && refused
                .output()
                .contains("dux cannot tell whether it made it"),
        "an agent of the project in the worktree is refused: {}",
        refused.output()
    );
    assert_untouched(made, &held(dux).await, "the refused agent of the project");

    let created = cli_ok(
        dux,
        &format!("agents add --standalone {BY_HAND} --name otter --provider {FAKE_AGENT} --yes"),
    )
    .await;
    let otter = last_line(&created);
    eventually(
        "the standalone agent's tab to run",
        Duration::from_secs(60),
        || async {
            let sessions = client.get("/api/v1/sessions").await.json();
            let session = sessions
                .as_array()?
                .iter()
                .find(|s| s["id"].as_str() == Some(otter.as_str()))?
                .clone();
            session["tabs"]
                .as_array()?
                .iter()
                .all(|t| t["has_live_process"].as_bool() == Some(true))
                .then_some(())
        },
    )
    .await;
    assert_untouched(made, &held(dux).await, "a standalone agent started in it");

    let asked = cli(dux, &format!("agents rm {otter} --delete-folder --yes")).await;
    assert_ne!(
        asked.code,
        0,
        "a delete of a folder the person chose is refused: {}",
        asked.output()
    );
    assert_untouched(made, &held(dux).await, "a delete asking for its folder");
    cli_ok(dux, &format!("agents rm {otter} --yes")).await;
    assert_untouched(made, &held(dux).await, "the standalone agent's delete");
}

/// The worktree manager never removes it as one of dux's own: the command line
/// refuses to delete its branch, and the route refuses a removal that does not
/// say the person was told dux cannot tell who made it, with its branch kept or
/// deleted.
async fn the_worktree_manager_removes_nothing(
    dux: &Dux,
    client: &Client,
    project: &str,
    made: &Held,
    when: &str,
) {
    the_worktree_manager_removes_nothing_at(dux, client, project, (BY_HAND, BRANCH), made, when)
        .await;
}

/// [`the_worktree_manager_removes_nothing`], of the worktree at `path` whose folder's name
/// is `branch`'s, held by [`held_at`].
async fn the_worktree_manager_removes_nothing_at(
    dux: &Dux,
    client: &Client,
    project: &str,
    (path, branch): (&str, &str),
    made: &Held,
    when: &str,
) {
    let folder = path.rsplit('/').next().unwrap_or(path);
    for worktree in [path, folder] {
        let asked = cli(
            dux,
            &format!("projects worktrees rm demo-api {worktree} --delete-branch --yes"),
        )
        .await;
        assert!(
            asked.code == 2 && asked.stderr.contains("so it does not delete its branch"),
            "{when}, projects worktrees rm {worktree} --delete-branch is refused: {}",
            asked.output()
        );
        assert_untouched(
            made,
            &held_at(dux, path, branch).await,
            &format!("{when}, projects worktrees rm {worktree} --delete-branch"),
        );
    }
    let refused = format!(
        "Nothing was removed: dux cannot tell whether you or dux made {path}, so it may hold \
         your work. Refresh the worktree list, which says so, and remove it there if you no \
         longer want it."
    );
    for tail in ["&delete_branch=false", "&delete_branch=true"] {
        let route = format!("/api/v1/projects/{project}/worktrees?path={path}{tail}");
        let answered = client.send(Method::DELETE, &route, None).await;
        let body = answered.json();
        assert!(
            answered.status == 409
                && body["error"] == "in-the-way"
                && body["message"].as_str() == Some(refused.as_str()),
            "{when}, the worktree manager's route {tail} is refused saying dux cannot tell who \
             made it: {}",
            answered.describe()
        );
        assert_untouched(
            made,
            &held_at(dux, path, branch).await,
            &format!("{when}, the worktree manager's route {tail}"),
        );
    }
}

/// The row the browser's route lists for the worktree at `path`, when it lists one.
async fn route_row(client: &Client, project: &str, path: &str) -> Option<Value> {
    client
        .get(&format!("/api/v1/projects/{project}/worktrees"))
        .await
        .json()["entries"]
        .as_array()?
        .iter()
        .find(|row| row["worktree_path"] == path)
        .cloned()
}

/// dux makes the worktree of agent `kingfisher`, the agent is deleted keeping it, the person
/// deletes it by hand and prunes it, dux lists the project's worktrees, and the person adds a
/// worktree of their own at the same path; what that worktree holds.
async fn the_persons_worktree_where_duxs_was(dux: &Dux, client: &Client, project: &str) -> Held {
    let created = cli_ok(dux, "agents add --project demo-api --name kingfisher --yes").await;
    let kingfisher = last_line(&created);
    eventually(
        "dux to list the agent's worktree as its own",
        Duration::from_secs(60),
        || async {
            let row = route_row(client, project, DUXS_PLACE).await?;
            (row["maker"] == "dux").then_some(())
        },
    )
    .await;
    cli_ok(dux, &format!("agents rm {kingfisher} --yes")).await;
    eventually(
        "dux to list the kept worktree as its own with no agent",
        Duration::from_secs(60),
        || async {
            let row = route_row(client, project, DUXS_PLACE).await?;
            (row["maker"] == "dux" && row["adoptable"] == true).then_some(())
        },
    )
    .await;

    dux.exec_ok(&format!(
        "set -e
rm -rf {DUXS_PLACE}
git -C {REPO} worktree prune
"
    ))
    .await;
    // Each listing begins a look at dux's records once it has answered.
    for _ in 0..2 {
        cli_ok(dux, "projects worktrees ls demo-api").await;
        assert!(
            route_row(client, project, DUXS_PLACE).await.is_none(),
            "a worktree deleted by hand and pruned is no longer listed"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }

    dux.exec_ok(&format!(
        "set -e
         git -C {REPO} worktree add -q -b {THEIRS_THERE} {DUXS_PLACE}
         printf 'mine\n' > {DUXS_PLACE}/MINE.md
"
    ))
    .await;
    let made = held_at(dux, DUXS_PLACE, THEIRS_THERE).await;
    assert!(
        made.get("registered")
            .is_some_and(|registered| registered.contains(DUXS_PLACE))
            && made.get("branch").map(String::as_str) == Some(THEIRS_THERE),
        "the person's worktree was not made as asked: {made:?}"
    );
    made
}

/// Fail unless the person's worktree where dux's was is listed as one dux cannot tell who
/// made, after more listings, and a removal asked as dux's own leaves it as it was.
async fn the_persons_worktree_where_duxs_was_is_never_duxs(
    dux: &Dux,
    client: &Client,
    project: &str,
    theirs: &Held,
    when: &str,
) {
    for listing in 0..3 {
        listed_as_of_unknown_maker_at(
            dux,
            client,
            project,
            (DUXS_PLACE, Doubt::MadeHereOnce),
            &format!("{when}, listing {listing}"),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    the_worktree_manager_removes_nothing_at(
        dux,
        client,
        project,
        (DUXS_PLACE, THEIRS_THERE),
        theirs,
        when,
    )
    .await;
}

/// dux makes the worktree of agent `egret`; the person deletes it by hand, prunes it and adds
/// a worktree of their own at the same path, with a file of theirs; then the agent is deleted
/// with its worktree and every branch it was on. The delete says why it kept the worktree,
/// and the person's folder, files, registration and branch are as they left them.
async fn an_agent_whose_worktree_the_person_replaced_is_deleted_with_it(
    dux: &Dux,
    client: &Client,
    project: &str,
) {
    let created = cli_ok(dux, "agents add --project demo-api --name egret --yes").await;
    let egret = last_line(&created);
    eventually(
        "dux to list the agent's worktree as its own",
        Duration::from_secs(60),
        || async {
            let row = route_row(client, project, EGRET_PLACE).await?;
            (row["maker"] == "dux").then_some(())
        },
    )
    .await;
    dux.exec_ok(&format!(
        "set -e
rm -rf {EGRET_PLACE}
git -C {REPO} worktree prune
git -C {REPO} worktree add -q -b {THEIRS_AT_EGRET} {EGRET_PLACE}
printf 'mine\n' > {EGRET_PLACE}/MINE.md
"
    ))
    .await;
    let theirs = held_at(dux, EGRET_PLACE, THEIRS_AT_EGRET).await;
    assert!(
        theirs
            .get("registered")
            .is_some_and(|registered| registered.contains(EGRET_PLACE))
            && theirs.get("branch").map(String::as_str) == Some(THEIRS_AT_EGRET),
        "the person's worktree was not made as asked: {theirs:?}"
    );

    the_browser_writes_nothing_for_the_agent(dux, client, project, &egret, &theirs).await;

    let deleted = cli(
        dux,
        &format!(
            "agents rm {egret} --delete-worktree --delete-branch --delete-other-branches --yes"
        ),
    )
    .await;
    assert!(
        deleted.output().contains("cannot confirm the folder at"),
        "the delete says why it kept the worktree: {}",
        deleted.output()
    );
    eventually("the agent to be gone", Duration::from_secs(60), || async {
        let sessions = client.get("/api/v1/sessions").await.json();
        sessions
            .as_array()?
            .iter()
            .all(|s| s["id"].as_str() != Some(egret.as_str()))
            .then_some(())
    })
    .await;
    assert_untouched(
        &theirs,
        &held_at(dux, EGRET_PLACE, THEIRS_AT_EGRET).await,
        "the delete of the agent with its worktree",
    );
}

/// Once dux has looked at agent `egret`'s worktree, which the person replaced with their own
/// (`theirs`), saving a file through the browser editor's route and dropping a file for the agent
/// are refused, saying dux cannot confirm the folder is the one it made, and the person's folder
/// is as they left it.
async fn the_browser_writes_nothing_for_the_agent(
    dux: &Dux,
    client: &Client,
    project: &str,
    egret: &str,
    theirs: &Held,
) {
    eventually(
        "dux to find the person's worktree where the agent's was",
        Duration::from_secs(60),
        || async {
            route_row(client, project, EGRET_PLACE).await;
            let sessions = client.get("/api/v1/sessions").await.json();
            sessions
                .as_array()?
                .iter()
                .any(|s| {
                    s["id"].as_str() == Some(egret) && s["workspace"]["worktree_replaced"] == true
                })
                .then_some(())
        },
    )
    .await;
    let saved = client
        .post_json(
            &format!("/api/v1/sessions/{egret}/files/write"),
            &serde_json::json!({ "path": "MINE.md", "content": "dux's\n" }),
        )
        .await;
    let dropped = client
        .post_json(
            &format!("/api/v1/file-drop?pty={egret}&filename=dropped.txt"),
            &Value::String("dropped".to_string()),
        )
        .await;

    for (what, answer) in [("the editor's save", &saved), ("the drop", &dropped)] {
        assert_eq!(answer.status, 422, "{what}: {}", answer.body);
        assert!(
            answer.body.contains("cannot confirm the folder at"),
            "{what}: {}",
            answer.body
        );
    }
    assert_untouched(
        theirs,
        &held_at(dux, EGRET_PLACE, THEIRS_AT_EGRET).await,
        "a save in the editor and a dropped file for the agent",
    );
}

/// Situation: a `dux server` with a project on the demo repository, and a git
/// worktree the person added by hand with `git worktree add` inside dux's own
/// worktrees folder, in the project's folder there, on a branch of their own
/// with a commit of its own, a changed file, a staged new file and a file git
/// does not know.
///
/// Task: the person relies on dux never taking that worktree for one it made,
/// since dux has no record of making it, and so never removing it, its files or
/// its branch as its own.
///
/// Action: list the project's worktrees from the command line and the browser's
/// route; save a file through the editor's route and drop a file for an agent whose worktree
/// the person replaced with their own, then delete that agent with its worktree; ask for an agent of the project in it; start a standalone agent in its
/// folder and delete it; ask `dux projects worktrees rm` and its route to remove
/// it in the ways that would treat it as dux's; quit dux with Ctrl-C and start it
/// again; delete the project with `--delete-worktrees`; and start dux once more.
///
/// Result: both list it as one dux cannot tell who made, because it is in dux's
/// folder and dux has no record of making it, and offer no agent start in it. The save and
/// the drop are refused, and the agent delete leaves the person's worktree where the agent's
/// was; each says why.
/// The agent of the project is refused, and every removal that would treat it
/// as dux's is refused. At every step, across both restarts and the project's
/// delete, the worktree's folder (its inode and birth time), files, changed,
/// staged and untracked work, commit, reflog, registration with git and branch
/// are exactly as the person left them.
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_added_by_hand_in_duxs_folder_is_never_taken_for_duxs() {
    journey("unrecorded-worktree", Duration::from_secs(420), async {
        let dux = Dux::start(DuxOptions::exposed().with_restart_loop()).await;
        let client = dux.client().await;
        cli_ok(&dux, &format!("config set defaults.provider {FAKE_AGENT}")).await;
        cli_ok(&dux, &format!("projects add {REPO} --yes")).await;
        let project = last_line(&cli_ok(&dux, "projects ls -q").await);

        let made = the_persons_worktree(&dux).await;
        listed_as_of_unknown_maker(&dux, &client, &project, "once it was made").await;
        let theirs = the_persons_worktree_where_duxs_was(&dux, &client, &project).await;
        the_persons_worktree_where_duxs_was_is_never_duxs(
            &dux,
            &client,
            &project,
            &theirs,
            "once the person's worktree replaced dux's",
        )
        .await;

        an_agent_whose_worktree_the_person_replaced_is_deleted_with_it(&dux, &client, &project)
            .await;
        an_agent_started_in_it_and_deleted(&dux, &client, &made).await;
        the_worktree_manager_removes_nothing(&dux, &client, &project, &made, "before a restart")
            .await;

        dux.restart_process_by(Stop::Interrupt).await;
        assert_untouched(&made, &held(&dux).await, "a Ctrl-C and a new start");
        listed_as_of_unknown_maker(&dux, &client, &project, "after a restart").await;
        the_worktree_manager_removes_nothing(&dux, &client, &project, &made, "after a restart")
            .await;
        the_persons_worktree_where_duxs_was_is_never_duxs(
            &dux,
            &client,
            &project,
            &theirs,
            "after a restart",
        )
        .await;

        let removed = cli_ok(&dux, "projects rm demo-api --delete-worktrees --yes").await;
        assert_eq!(
            cli_ok(&dux, "projects ls -q").await.stdout,
            "",
            "{}",
            removed.output()
        );
        assert_untouched(
            &made,
            &held(&dux).await,
            "the project's delete with its worktrees",
        );
        assert_untouched(
            &theirs,
            &held_at(&dux, DUXS_PLACE, THEIRS_THERE).await,
            "the project's delete with its worktrees",
        );

        dux.restart_process_by(Stop::Interrupt).await;
        assert_untouched(
            &made,
            &held(&dux).await,
            "a restart after the project's delete",
        );
    })
    .await;
}
