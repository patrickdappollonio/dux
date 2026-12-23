//! An agent in a git worktree the person made with `git worktree add`, outside
//! dux's folders: started there through the command line, carried across a
//! restart, deleted, and its project removed with its worktrees, while the
//! worktree, its files, its registration with git and its branch stay theirs.

use std::collections::BTreeMap;
use std::time::Duration;

use reqwest::Method;
use serde_json::Value;

use dux_journeys::dux::{Exec, Stop};
use dux_journeys::{Client, Dux, DuxOptions, eventually, journey};

/// The project's repository, seeded by the image.
const REPO: &str = "/repos/demo-api";

/// The person's own worktree, outside every folder dux keeps.
const MINE: &str = "/root/elsewhere/demo-api-mine";

/// The branch the person made the worktree on.
const BRANCH: &str = "mine";

/// The commit the person made on that branch.
const OWN_COMMIT: &str = "My own commit";

/// Where dux would put a worktree of its own for the project.
const DUX_WORKTREES: &str = "/data/dux/worktrees";

/// What the person has of the worktree, by name: what they would point at.
type Held = BTreeMap<String, String>;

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

/// The worktree, its files and contents, its status, its registration with git
/// and every branch with its tip, read from the disk dux works on. A folder
/// that is gone reads as such, and what git holds of it is still read.
async fn held(dux: &Dux) -> Held {
    let read = dux
        .exec(&format!(
            "if cd {MINE} 2>/dev/null; then\n\
               echo \"folder=$(pwd -P)\"\n\
               echo \"gitlink=$(cat .git)\"\n\
               echo \"branch=$(git symbolic-ref --quiet --short HEAD)\"\n\
               echo \"commit=$(git rev-parse HEAD) $(git log -1 --format=%s)\"\n\
               echo \"status=$(git --no-optional-locks status --porcelain=v1 --untracked-files=all | tr '\\n' ';')\"\n\
               echo \"files=$(find . -path ./.git -prune -o -type f -print | LC_ALL=C sort | xargs sha256sum | tr '\\n' ';')\"\n\
             else\n\
               echo 'folder=gone'\n\
             fi\n\
             echo \"registered=$(git -C {REPO} worktree list --porcelain | tr '\\n' ';')\"\n\
             echo \"branches=$(git -C {REPO} for-each-ref --format='%(refname) %(objectname)' refs/heads | tr '\\n' ';')\"\n\
             echo \"dux worktrees=$(ls -A {DUX_WORKTREES} 2>/dev/null | tr '\\n' ';')\"\n"
        ))
        .await
        .stdout;
    read.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(what, value)| (what.to_string(), value.to_string()))
        .collect()
}

/// Fail naming everything of the person's worktree that is not as it was.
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
        "after {how}, the person's worktree is not as they left it:\n  {}",
        changed.join("\n  ")
    );
}

/// The agent `id` in `dux agents ls --format json`.
async fn listed_agent(dux: &Dux, id: &str) -> Option<Value> {
    let run = cli_ok(dux, "agents ls --format json").await;
    let agents: Value = serde_json::from_str(&run.stdout)
        .unwrap_or_else(|err| panic!("agents ls --format json is JSON: {err}: {}", run.stdout));
    agents
        .as_array()?
        .iter()
        .find(|a| a["id"].as_str() == Some(id))
        .cloned()
}

/// The agent `id` as the browser's list reads it.
async fn session(client: &Client, id: &str) -> Option<Value> {
    let response = client.get("/api/v1/sessions").await;
    assert_eq!(
        response.status,
        200,
        "listing agents: {}",
        response.describe()
    );
    response
        .json()
        .as_array()?
        .iter()
        .find(|s| s["id"].as_str() == Some(id))
        .cloned()
}

/// What both the command line and the browser say of the agent: that it runs in
/// the person's own worktree, at that path, on that branch, with its tabs.
async fn shown_as_in_the_persons_worktree(dux: &Dux, client: &Client, id: &str) -> String {
    let listed = listed_agent(dux, id)
        .await
        .unwrap_or_else(|| panic!("the agent {id} is listed"));
    assert_eq!(listed["workspace"], "external worktree", "{listed}");
    assert_eq!(listed["worktree_path"], MINE, "{listed}");
    assert_eq!(listed["branch"], BRANCH, "{listed}");
    let shown = cli_ok(dux, &format!("agents show {id}")).await.stdout;
    assert!(
        shown.contains("You made this worktree, so dux never deletes it or its branch."),
        "agents show says the worktree is the person's: {shown}"
    );
    let session = session(client, id)
        .await
        .unwrap_or_else(|| panic!("the browser lists the agent {id}"));
    let workspace = &session["workspace"];
    assert_eq!(workspace["kind"], "external", "{session}");
    assert_eq!(workspace["worktree_path"], MINE, "{session}");
    assert_eq!(workspace["branch_name"], BRANCH, "{session}");
    let tabs: Vec<&str> = session["tabs"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|t| t["id"].as_str())
        .collect();
    assert!(!tabs.is_empty(), "the agent has a tab: {session}");
    format!(
        "{} {} on {}",
        listed["name"],
        tabs.join(","),
        listed["provider"]
    )
}

/// The person's worktree on its own branch, with a commit of its own and a
/// file they have not committed; what it holds, checked against what was made.
async fn the_persons_worktree(dux: &Dux) -> Held {
    dux.exec_ok(&format!(
        "set -e\n\
         git -C {REPO} worktree add -q -b {BRANCH} {MINE}\n\
         cd {MINE}\n\
         printf 'mine\\n' > MINE.md && git add MINE.md && git commit -qm '{OWN_COMMIT}'\n\
         printf 'not committed\\n' > draft.txt\n"
    ))
    .await;
    let made = held(dux).await;
    let expect = |what: &str, check: &dyn Fn(&str) -> bool| {
        let value = made.get(what).map_or("", String::as_str);
        assert!(
            check(value),
            "the worktree was not made as asked: {what}={value}"
        );
    };
    expect("folder", &|v| v == MINE);
    expect("branch", &|v| v == BRANCH);
    expect("commit", &|v| v.ends_with(OWN_COMMIT));
    expect("status", &|v| v == "?? draft.txt;");
    expect("registered", &|v| v.contains(&format!("worktree {MINE};")));
    expect("branches", &|v| {
        v.contains(&format!("refs/heads/{BRANCH} "))
    });
    expect("dux worktrees", &str::is_empty);
    made
}

/// Ask for the agent to be deleted with its worktree and branch, from the
/// command line and through the browser's delete route: both refuse, and the
/// agent and the worktree stay.
async fn a_delete_of_the_worktree_and_branch_is_refused(
    dux: &Dux,
    client: &Client,
    id: &str,
    made: &Held,
) {
    let asked = cli(
        dux,
        &format!("agents rm {id} --delete-worktree --delete-branch --yes"),
    )
    .await;
    assert_eq!(asked.code, 2, "{}", asked.output());
    assert!(
        asked.stderr.contains("a worktree you made on branch mine")
            && asked.stderr.contains("never deletes it or its branch"),
        "the command line says why: {}",
        asked.output()
    );
    assert!(listed_agent(dux, id).await.is_some(), "the agent stays");
    assert_untouched(
        made,
        &held(dux).await,
        "agents rm with its worktree and branch",
    );

    let route = format!("/api/v1/sessions/{id}?delete_worktree=true&delete_branch=true");
    let answered = client.send(Method::DELETE, &route, None).await;
    assert!(
        !(200..300).contains(&answered.status) && answered.body.contains("worktree you made"),
        "the browser's delete with the worktree and branch is refused: {}",
        answered.describe()
    );
    assert!(session(client, id).await.is_some(), "the agent stays");
    assert_untouched(made, &held(dux).await, "a delete route asking for both");
}

/// Situation: a `dux server` with a project on the demo repository, and a git
/// worktree the person made with `git worktree add` outside dux's folders, on a
/// branch of their own with a commit of its own and a file not committed.
///
/// Task: the person runs an agent in that worktree and relies on dux never
/// making, copying, moving or removing it, across a restart, a delete of the
/// agent and the removal of the project.
///
/// Action: `dux agents add --from-worktree` on it; quit dux with Ctrl-C and
/// start it again; ask `dux agents rm` and the browser's delete route to remove
/// the agent with its worktree and branch; delete the agent alone; add an agent
/// on the worktree again and remove the project with `--delete-worktrees`.
///
/// Result: the agent runs in the worktree as it is, and after the restart is
/// still there, in that worktree, listed by the command line and the browser as
/// one in the person's own worktree. Both deletes that ask for the worktree and
/// branch are refused and keep the agent; the plain delete removes it. The
/// project's removal leaves no project and no agent. At every step the
/// worktree's folder, files, status, commit, registration with git and branch
/// are exactly as the person left them, and dux makes no worktree of its own.
#[tokio::test(flavor = "multi_thread")]
async fn external_worktree_stays_the_persons_across_a_restart_and_every_delete() {
    journey("external-worktree", Duration::from_secs(300), async {
        let dux = Dux::start(DuxOptions::exposed().with_restart_loop()).await;
        let client = dux.client().await;
        cli_ok(&dux, "config set defaults.provider fake").await;
        cli_ok(&dux, &format!("projects add {REPO} --yes")).await;

        let made = the_persons_worktree(&dux).await;

        let created = cli_ok(
            &dux,
            &format!("agents add --project demo-api --from-worktree {MINE} --name otter --yes"),
        )
        .await;
        let otter = last_line(&created);
        let before_restart = shown_as_in_the_persons_worktree(&dux, &client, &otter).await;
        assert_untouched(&made, &held(&dux).await, "the agent was started in it");

        dux.restart_process_by(Stop::Interrupt).await;
        let after_restart = eventually(
            "the new dux to list the agent",
            Duration::from_secs(30),
            || async { session(&client, &otter).await },
        )
        .await;
        assert_eq!(
            shown_as_in_the_persons_worktree(&dux, &client, &otter).await,
            before_restart,
            "the agent comes back as it was: {after_restart}"
        );
        assert_untouched(&made, &held(&dux).await, "a Ctrl-C and a new start");

        a_delete_of_the_worktree_and_branch_is_refused(&dux, &client, &otter, &made).await;
        let deleted = cli_ok(&dux, &format!("agents rm {otter} --yes")).await;
        assert!(
            deleted.stdout.contains(&format!("worktree: {MINE} kept"))
                && deleted.stdout.contains(&format!("branch: {BRANCH} kept")),
            "the delete says the worktree and its branch were kept: {}",
            deleted.output()
        );
        assert!(
            listed_agent(&dux, &otter).await.is_none(),
            "{}",
            deleted.output()
        );
        assert!(session(&client, &otter).await.is_none());
        assert_untouched(&made, &held(&dux).await, "the agent's delete");

        let again = cli_ok(
            &dux,
            &format!("agents add --project demo-api --from-worktree {MINE} --name heron --yes"),
        )
        .await;
        shown_as_in_the_persons_worktree(&dux, &client, &last_line(&again)).await;
        let removed = cli_ok(&dux, "projects rm demo-api --delete-worktrees --yes").await;
        assert!(
            removed
                .stdout
                .contains("The worktree you made at ~/elsewhere/demo-api-mine stays as it is."),
            "the removal says the person's worktree stays: {}",
            removed.output()
        );
        assert_eq!(
            cli_ok(&dux, "projects ls -q").await.stdout,
            "",
            "{}",
            removed.output()
        );
        assert_eq!(
            cli_ok(&dux, "agents ls -q").await.stdout,
            "",
            "{}",
            removed.output()
        );
        assert_untouched(
            &made,
            &held(&dux).await,
            "the project's removal with its worktrees",
        );
    })
    .await;
}
