//! An agent in a git worktree the person made with `git worktree add`, outside
//! dux's folders: started there through the command line, carried across a
//! restart, deleted, and its project removed with its worktrees, while the
//! worktree, its files, its registration with git and its branch stay theirs.
//! What the person has is read down to what a remake, a move or a copy would
//! change, and the agent's program is read to run in that folder.

use std::collections::BTreeMap;
use std::time::Duration;

use reqwest::Method;
use serde_json::{Value, json};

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

/// The folder git keeps for the person's worktree inside the repository: its
/// registration, which a remake or a move would make anew.
const REGISTRATION: &str = "/repos/demo-api/.git/worktrees/demo-api-mine";

/// The folders a copy of the person's worktree would most likely be made in:
/// next to dux's own worktrees, beside the repository, in the person's home and
/// in the scratch folder. Not the whole disk.
const COPY_PLACES: &str = "/data /repos /root /tmp";

/// A file only the person's commit has, which a copy of the worktree anywhere
/// in [`COPY_PLACES`] would carry.
const OWN_FILE: &str = "MINE.md";

/// The program the agent runs: the stand-in provider the image has.
const FAKE_AGENT: &str = "/usr/local/bin/fake-agent";

/// The argument the provider resumes with. A provider dux has no tracking for
/// returns at startup only with one.
const RESUME_ARG: &str = "continue-here";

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

/// What the person has of the worktree, read as a shell script from the disk
/// dux works on: the folder with its mode, inode, birth and change time, and
/// each file with its mode, inode, change time and content; the status, the
/// staged and unstaged work, the index and the reflog; git's registration of the
/// worktree with its inode and birth time; every branch with its tip; the
/// stash; the folders dux made; and any other copy of the person's file. A folder that is gone reads as such, and what git holds of it is still
/// read. The inode and the times differ after a remake, a move or a copy, and
/// the mode after a tightening, which the content and the status do not show.
const HELD: &str = r#"
if cd @MINE@ 2>/dev/null; then
  echo "folder=$(pwd -P)"
  echo "folder stat=$(stat -c 'type %F mode %a owner %U:%G inode %i born %w changed %z' .)"
  echo "gitlink=$(cat .git)"
  echo "branch=$(git symbolic-ref --quiet --short HEAD)"
  echo "commit=$(git rev-parse HEAD) $(git log -1 --format=%s)"
  echo "status=$(git --no-optional-locks status --porcelain=v1 --untracked-files=all | tr '\n' ';')"
  echo "staged work=$(git --no-optional-locks -c color.diff=false diff --cached | sha256sum)"
  echo "unstaged work=$(git --no-optional-locks -c color.diff=false diff | sha256sum)"
  echo "index=$(git ls-files -s | tr '\n' ';')"
  echo "reflog=$(git reflog show --format='%H %gs' HEAD | tr '\n' ';')"
  echo "files=$(find . -path ./.git -prune -o -type f -print | LC_ALL=C sort | xargs sha256sum | tr '\n' ';')"
  echo "file stats=$(find . -path ./.git -prune -o -print | LC_ALL=C sort | xargs -d '\n' stat -c '%n %F mode %a owner %U:%G inode %i size %s changed %z' | tr '\n' ';')"
else
  echo 'folder=gone'
fi
echo "registered=$(git -C @REPO@ worktree list --porcelain | tr '\n' ';')"
echo "registration=$(stat -c '%n %F mode %a inode %i born %w' @REGISTRATION@ 2>&1 | tr '\n' ';')"
# Git's own index file is left out: any read that refreshes its cache of file times
# rewrites it under a new inode, which dux's reads of an agent's changes can cause.
# Its content is held by the index line above.
echo "registration files=$(cd @REGISTRATION@ 2>/dev/null && find . -type f ! -name '*.lock' ! -path ./index | LC_ALL=C sort | xargs -d '\n' stat -c '%n mode %a inode %i born %w' 2>&1 | tr '\n' ';')"
echo "registration link=$(cat @REGISTRATION@/gitdir 2>&1)"
echo "branches=$(git -C @REPO@ for-each-ref --format='%(refname) %(objectname)' refs/heads | tr '\n' ';')"
echo "stash=$(git -C @REPO@ stash list | tr '\n' ';')"
echo "dux worktrees=$(ls -A @DUX_WORKTREES@ 2>/dev/null | tr '\n' ';')"
echo "copies=$(find @COPY_PLACES@ -xdev -name @OWN_FILE@ -not -path '@MINE@/*' 2>/dev/null | LC_ALL=C sort | tr '\n' ';')"
"#;

/// [`HELD`], read now.
async fn held(dux: &Dux) -> Held {
    let script = HELD
        .replace("@MINE@", MINE)
        .replace("@REPO@", REPO)
        .replace("@REGISTRATION@", REGISTRATION)
        .replace("@DUX_WORKTREES@", DUX_WORKTREES)
        .replace("@COPY_PLACES@", COPY_PLACES)
        .replace("@OWN_FILE@", OWN_FILE);
    let read = dux.exec(&script).await.stdout;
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

/// The person's worktree on its own branch, with a commit of its own, an
/// executable script in a folder, work they have not committed (a changed file,
/// a staged change, a new staged file, a file git does not know) and the stash
/// empty; what it holds, checked against what was made.
async fn the_persons_worktree(dux: &Dux) -> Held {
    dux.exec_ok(&format!(
        "set -e\n\
         git -C {REPO} worktree add -q -b {BRANCH} {MINE}\n\
         cd {MINE}\n\
         mkdir bin && printf '#!/bin/sh\\n' > bin/run.sh && chmod 755 bin/run.sh\n\
         printf 'mine\\n' > {OWN_FILE} && printf 'notes\\n' > NOTES.md && printf 'plan\\n' > PLAN.md\n\
         git add . && git commit -qm '{OWN_COMMIT}'\n\
         printf 'changed, not staged\\n' >> NOTES.md\n\
         printf 'changed, staged\\n' >> PLAN.md && git add PLAN.md\n\
         printf 'new, staged\\n' > staged-new.txt && git add staged-new.txt\n\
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
    expect("status", &|v| {
        [
            " M NOTES.md;",
            "M  PLAN.md;",
            "A  staged-new.txt;",
            "?? draft.txt;",
        ]
        .iter()
        .all(|entry| v.contains(entry))
    });
    expect("file stats", &|v| {
        v.contains("./bin/run.sh") && v.contains("mode 755")
    });
    expect("index", &|v| v.contains("staged-new.txt"));
    expect("registered", &|v| v.contains(&format!("worktree {MINE};")));
    expect("registration", &|v| v.contains("inode"));
    expect("registration link", &|v| v == format!("{MINE}/.git"));
    expect("branches", &|v| {
        v.contains(&format!("refs/heads/{BRANCH} "))
    });
    expect("stash", &str::is_empty);
    expect("dux worktrees", &str::is_empty);
    expect("copies", &str::is_empty);
    made
}

/// Wait until every tab of the agent `id` has a running program, and return how
/// many tabs it has.
async fn wait_for_live_tabs(client: &Client, id: &str) -> usize {
    eventually(
        "the agent's tabs to have a running program",
        Duration::from_secs(60),
        || async {
            let session = session(client, id).await?;
            let tabs = session["tabs"].as_array()?;
            let live = tabs
                .iter()
                .all(|t| t["has_live_process"].as_bool() == Some(true));
            (live && !tabs.is_empty()).then_some(tabs.len())
        },
    )
    .await
}

/// The folder each of the provider's programs that the running dux started runs
/// in, as `(pid, folder)`, read from the container's `/proc`. The provider is a
/// script, so its command line is the shell and the script's path, then the
/// resume argument when dux reopened the tab.
async fn agent_programs(dux: &Dux) -> Vec<(String, String)> {
    let pid = dux.dux_pid().await.expect("dux is running");
    let listing = dux
        .exec_ok(&format!(
            "ps -o pid=,args= --ppid {pid} | while read -r p args; do\n\
               case \"$args\" in *{FAKE_AGENT}|*{FAKE_AGENT}\\ *) echo \"$p $(readlink /proc/$p/cwd)\";; esac\n\
             done"
        ))
        .await;
    listing
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(pid, folder)| (pid.to_string(), folder.to_string()))
        .collect()
}

/// Fail unless the agent's tabs are live, one program runs for each, and every
/// one of them runs in the person's worktree.
async fn assert_runs_in_the_persons_worktree(dux: &Dux, client: &Client, id: &str, when: &str) {
    let tabs = wait_for_live_tabs(client, id).await;
    let programs = agent_programs(dux).await;
    assert_eq!(
        programs.len(),
        tabs,
        "{when}, one program of the provider runs for each of the agent's {tabs} tabs: {programs:?}"
    );
    for (pid, folder) in &programs {
        assert_eq!(
            folder, MINE,
            "{when}, the agent's program {pid} runs in {folder}, not in the person's worktree"
        );
    }
}

/// The worktree manager does not take the person's worktree for one of its own,
/// whether or not an agent runs in it: the command line lists it as the person's
/// and refuses to remove it by any name it takes, with the branch kept or asked
/// for, naming the worktree's folder, and the delete route
/// behind it says the same to a request for the path, with the branch asked for
/// and with the answer a command line gives for a worktree dux cannot tell who
/// made. The worktree is as the person left it.
async fn the_worktree_manager_does_not_remove_it(
    dux: &Dux,
    client: &Client,
    project: &str,
    made: &Held,
    when: &str,
) {
    let folder = MINE.rsplit('/').next().unwrap_or(MINE);
    for (worktree, flags) in [
        (MINE, ""),
        (folder, ""),
        (BRANCH, ""),
        (MINE, " --keep-branch"),
        (MINE, " --delete-branch"),
    ] {
        let asked = cli(
            dux,
            &format!("projects worktrees rm demo-api {worktree}{flags} --yes"),
        )
        .await;
        assert!(
            asked.code == 2
                && asked.stderr.contains(&format!(
                    "dux did not create the worktree at {MINE}: it is yours, so dux never \
                     removes it or its branch."
                )),
            "{when}, projects worktrees rm {worktree}{flags} says the worktree is the person's and refuses: {}",
            asked.output()
        );
        assert_untouched(
            made,
            &held(dux).await,
            &format!("{when}, projects worktrees rm {worktree}{flags}"),
        );
    }
    for tail in [
        "&delete_branch=false",
        "&delete_branch=true",
        "&delete_branch=false&maker_unknown=true",
    ] {
        let route = format!("/api/v1/projects/{project}/worktrees?path={MINE}{tail}");
        let answered = client.send(Method::DELETE, &route, None).await;
        assert!(
            answered.status == 404 && answered.body.contains("is not a managed worktree"),
            "{when}, the worktree manager's route {tail} says it is not one of its worktrees: {}",
            answered.describe()
        );
        assert_untouched(
            made,
            &held(dux).await,
            &format!("{when}, the worktree manager's route {tail}"),
        );
    }
}

/// Ask the browser's delete route for the branch without the worktree, in each
/// form it takes: the older query answer, with and without the worktree
/// answered no, and the delete dialog's boxes in a body for the branch the
/// worktree is on, for the same branch in the box of the others, and for the
/// worktree alone. Each is refused, the agent stays and the branch stays.
async fn a_delete_of_the_branch_alone_is_refused(
    dux: &Dux,
    client: &Client,
    id: &str,
    made: &Held,
) {
    let tip = dux
        .exec_ok(&format!("git -C {REPO} rev-parse refs/heads/{BRANCH}"))
        .await
        .trim()
        .to_string();
    let pinned = json!({ "name": BRANCH, "oid": tip });
    let current = json!({ "branches": { "current": { "delete": true, "branches": [pinned] } } });
    let others = json!({ "branches": { "others": { "delete": true, "branches": [pinned] } } });
    let forms: [(&str, &str, Option<&Value>); 6] = [
        ("delete_branch=true", "the query's branch answer", None),
        (
            "delete_branch=true&delete_worktree=false",
            "the query's branch answer and no worktree",
            None,
        ),
        ("", "the first box in a body", Some(&current)),
        (
            "delete_worktree=false",
            "the first box in a body and no worktree",
            Some(&current),
        ),
        ("", "the second box in a body", Some(&others)),
        ("delete_worktree=true", "the worktree alone", None),
    ];
    for (query, what, body) in forms {
        let route = format!("/api/v1/sessions/{id}?{query}");
        let answered = client.send(Method::DELETE, &route, body).await;
        assert!(
            answered.status == 422 && answered.body.contains("a worktree you made"),
            "the browser's delete with {what} is refused for the person's worktree: {}",
            answered.describe()
        );
        assert!(
            session(client, id).await.is_some(),
            "the agent stays after {what}"
        );
        assert_untouched(
            made,
            &held(dux).await,
            &format!("a delete route asking for {what}"),
        );
    }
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

/// Add an agent on the worktree again, remove the project with its worktrees,
/// then quit dux and start it once more: no project and no agent is left,
/// before and after that restart, and the worktree is as the person left it.
async fn the_projects_removal_and_a_last_restart(dux: &Dux, client: &Client, made: &Held) {
    let again = cli_ok(
        dux,
        &format!("agents add --project demo-api --from-worktree {MINE} --name heron --yes"),
    )
    .await;
    shown_as_in_the_persons_worktree(dux, client, &last_line(&again)).await;
    let removed = cli_ok(dux, "projects rm demo-api --delete-worktrees --yes").await;
    assert!(
        removed
            .stdout
            .contains("The worktree you made at ~/elsewhere/demo-api-mine stays as it is."),
        "the removal says the person's worktree stays: {}",
        removed.output()
    );
    assert_eq!(
        cli_ok(dux, "projects ls -q").await.stdout,
        "",
        "{}",
        removed.output()
    );
    assert_eq!(
        cli_ok(dux, "agents ls -q").await.stdout,
        "",
        "{}",
        removed.output()
    );
    assert_untouched(
        made,
        &held(dux).await,
        "the project's removal with its worktrees",
    );

    dux.restart_process_by(Stop::Interrupt).await;
    assert_eq!(cli_ok(dux, "projects ls -q").await.stdout, "");
    assert_eq!(cli_ok(dux, "agents ls -q").await.stdout, "");
    assert_untouched(
        made,
        &held(dux).await,
        "a restart after the project's removal",
    );
}

/// Situation: a `dux server` with a project on the demo repository, and a git
/// worktree the person made with `git worktree add` outside dux's folders, on a
/// branch of their own with a commit of its own, an executable script, a changed
/// file, a staged change, a new staged file and a file git does not know.
///
/// Task: the person runs an agent in that worktree and relies on dux never
/// making, copying, moving, changing or removing it, across a restart, a delete
/// of the agent, the worktree manager and the removal of the project.
///
/// Action: `dux agents add --from-worktree` on it; quit dux with Ctrl-C and
/// start it again; ask `dux agents rm` and the browser's delete route to remove
/// the agent with its worktree and branch, and the route to remove the branch
/// alone in each form it takes; ask `dux projects worktrees rm` and its route
/// to remove the worktree; delete the agent alone and ask the worktree manager
/// again; add an agent on the worktree again, remove the project with
/// `--delete-worktrees`, and quit dux and start it once more.
///
/// Result: the agent's program runs in the worktree, before and after the
/// restart, with its tab live, and the agent is listed by the command line and
/// the browser as one in the person's own worktree. Every delete that asks for
/// the worktree or the branch, and the worktree manager, are refused and keep
/// the agent; the plain delete removes it. The project's removal leaves no
/// project and no agent, and still none after another restart. At every step
/// the worktree's folder (its inode, birth time, mode and each file's), files,
/// changed, staged and untracked work, commit, reflog, registration with git
/// (its inode and birth time too) and branch are exactly as the person left
/// them, the stash is empty, no copy of the person's file is anywhere dux
/// writes, and dux makes no worktree of its own.
#[tokio::test(flavor = "multi_thread")]
async fn external_worktree_stays_the_persons_across_a_restart_and_every_delete() {
    journey("external-worktree", Duration::from_secs(420), async {
        let dux = Dux::start(
            DuxOptions::exposed()
                .with_restart_loop()
                .with_config("ui.auto_reopen_agents", "true")
                .with_hook(&format!(
                    "set -e\ndux providers edit fake --resume-arg {RESUME_ARG} --yes\n"
                )),
        )
        .await;
        let client = dux.client().await;
        cli_ok(&dux, "config set defaults.provider fake").await;
        cli_ok(&dux, &format!("projects add {REPO} --yes")).await;
        let project = last_line(&cli_ok(&dux, "projects ls -q").await);

        let made = the_persons_worktree(&dux).await;

        let created = cli_ok(
            &dux,
            &format!("agents add --project demo-api --from-worktree {MINE} --name otter --yes"),
        )
        .await;
        let otter = last_line(&created);
        let before_restart = shown_as_in_the_persons_worktree(&dux, &client, &otter).await;
        assert_runs_in_the_persons_worktree(&dux, &client, &otter, "before the restart").await;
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
        assert_runs_in_the_persons_worktree(&dux, &client, &otter, "after the restart").await;
        assert_untouched(&made, &held(&dux).await, "a Ctrl-C and a new start");

        a_delete_of_the_worktree_and_branch_is_refused(&dux, &client, &otter, &made).await;
        a_delete_of_the_branch_alone_is_refused(&dux, &client, &otter, &made).await;
        the_worktree_manager_does_not_remove_it(
            &dux,
            &client,
            &project,
            &made,
            "while the agent runs in it",
        )
        .await;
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
        the_worktree_manager_does_not_remove_it(
            &dux,
            &client,
            &project,
            &made,
            "after the agent was deleted",
        )
        .await;

        the_projects_removal_and_a_last_restart(&dux, &client, &made).await;
    })
    .await;
}
