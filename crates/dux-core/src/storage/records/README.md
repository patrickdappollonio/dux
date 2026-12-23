# The worktree and agent records

dux keeps a row for every worktree it made, was pointed at or removed, and for every agent
it created, in two tables of `sessions.sqlite3`: `worktree_records` and `agent_records`.
A row outlives its worktree and its agent. This page says what the rows hold, how a
worktree's row moves between states, which rules the code keeps, and how to ask the
database the questions an owner asks. `records.rs` beside this folder is the only
production file that names the two tables or the view `worktree_records_now`.
`crates/dux-core/tests/records_guard.rs` holds that, and holds that each function in its
`RECORD_READERS` list (`unsettled_worktree_records`, `dux_made_worktrees`,
`worktree_record_to_remove`) is called from the one production file the list names. The
guard reads source text and skips test code; the other public readers in `records.rs`, such
as `agent_worktree_now`, are not on the list.

## `worktree_records`

One row per worktree dux knows of. A path can have many rows over time (a worktree made,
removed, then made again at the same path); at most one of them is `present` or
`removing`.

| Column | Holds |
|---|---|
| `id` | The row's number. `agent_records.worktree_id` points here. |
| `origin` | Who made the worktree: `created` (dux ran `git worktree add`), `imported` (the person made it and an agent was started in it), `unknown` (dux cannot tell). |
| `recorded_how` | How the row came to be written; see below. |
| `project_id`, `project_name`, `project_path` | The project, as it was when the row was written. |
| `path` | The worktree's folder as dux spelled it. |
| `path_in_root` | Its place under dux's `worktrees/` folder, which every spelling of that path shares; empty outside that folder. |
| `branch_first`, `branch_last` | The branch it was made on, and the last branch dux saw checked out there while the row was live. |
| `branch_origin` | How that first branch came to be: `created` (dux created it), `attached` (it existed already and dux checked it out) or `adopted` (the worktree was adopted with its branch); empty when dux does not know. |
| `made_at`, `first_known_at` | When git made it (empty when dux did not see that), and when the row was written. |
| `state`, `state_changed_at`, `state_reason` | What the row says of the worktree now, when that last changed, and why. |
| `folder_left_behind` | 1 while a removal left the folder on disk. |
| `checked_at` | When dux last looked at the folder for this row. |
| `recreated_count` | How many times dux recreated the working copy. |
| `removals` | How many removals dux started; a removal's settle names the number it started with, so a late settle cannot close a later removal. |
| `dev`, `ino`, `birth_ns` | The identity of the folder dux made: device, inode and creation time. A folder at the same path with another identity is not the one dux made. |
| `repo_dev`, `repo_ino`, `repo_birth_ns` | The identity of the repository git listed the worktree in. |

`recorded_how` is one of:

| Value | Written |
|---|---|
| `at_create` | When dux claimed the path for a worktree it was about to make, or when an agent of a managed worktree was recorded at its create. |
| `at_import` | When an agent was started in the person's worktree. |
| `at_adopt` | When an agent was adopted into a worktree dux had no row for. |
| `at_removal` | When dux removed a worktree it had no row for (`origin` is `unknown`). |
| `found_at_claim` | When git listed a worktree at the path of a create that cannot show it made it (`origin` is `unknown`). |
| `found_at_start` | At a start, from an agent with no row that an older dux created. |
| `update_from_agent`, `update_from_adopting_agent`, `update_from_pending_removal`, `update_from_leftover` | At the first open of the database by a dux that keeps records, from a live agent, an adopting agent, a removal that had not finished, or a folder a removal left behind. |

### States

| `state` | Meaning |
|---|---|
| `creating` | dux claimed the path and is about to run `git worktree add`. |
| `not_made` | `git worktree add` failed, another create made a worktree at that path, or a removal at that path found only this claim. |
| `present` | On disk as of dux's last look. |
| `removing` | dux is removing it, or a removal left its folder behind. |
| `removed` | dux removed it, or its removal left only a folder that git no longer counts as a worktree (`folder_left_behind` is 1). |
| `gone` | It is no longer a worktree of its repository and dux did not remove it. |

A row moves this way:

- `creating` becomes `present` when git made the worktree. It becomes `not_made` when git
  did not make it, when another create made a worktree at that path (`path_reused`), or
  when a removal at that path finds no `present` or `removing` row there (no
  `state_reason`).
- A failed create that takes its worktree back moves the row of that worktree, whether
  `creating`, `present` or `removing`: to `removed` (`create_rollback`) when the folder is
  missing or a removal left it behind, and to `present` when the worktree is still there.
  When the take-back found nothing at the path and removed nothing, the row becomes
  `present` (`not_removed`) while git still registers a worktree there or could not be
  asked, and `gone` (`seen_missing`) otherwise.
- `present` becomes `removing` when dux starts a removal or a removal leaves the folder
  behind (`left_behind`), and `gone` when a look finds the folder missing
  (`seen_missing`), finds another folder there (`replaced`) or finds git no longer lists it
  (`no_longer_a_worktree`), or when dux makes another worktree at its path (`path_reused`).
- `removing` is settled when its removal ends, only while `removals` still holds the number
  that removal started with. It becomes `removed` when the folder is gone, and also when
  the folder is still on disk but the removal left it behind (`folder_left_behind` is 1);
  `present` (`not_removed`) when the worktree is still there; and `gone` (`replaced`) when
  another folder is at its path. A removal that found nothing at the path and removed
  nothing makes it `present` (`not_removed`) while git still registers a worktree there or
  could not be asked, and `gone` (`seen_missing`) otherwise. It also becomes `gone`
  (`path_reused`) when dux makes another worktree at its path.
- `gone` becomes `present` again in two cases only: dux recreates the working copy of a row
  gone as `seen_missing`, or the folder dux made is back at the path of a row gone as
  `replaced` (`returned`).
- A factory reset that stops part-way marks every `creating`, `present` and `removing` row
  at or inside a folder it removed `removed`, for `factory_reset`.
- A row written at the first open by a dux that keeps records, for a folder a removal left
  behind (`update_from_leftover`), is born `removed` with `folder_left_behind` 1.

`state_reason` says why the state last changed:

| `state_reason` | Set when |
|---|---|
| `agent_delete` | Its agent was deleted with it. |
| `project_delete` | Its project was deleted with its worktrees. |
| `worktree_manager` | The worktree manager removed it. |
| `create_rollback` | A create that failed took it back. |
| `factory_reset` | A factory reset that stopped part-way had removed it. |
| `seen_missing` | A look found nothing at its path and git no longer lists it. |
| `no_longer_a_worktree` | Git no longer lists it while its folder is still there. |
| `replaced` | A look found a folder with another identity at its path. |
| `returned` | The folder dux made is back at its path and git lists it again. |
| `recreated` | dux recreated its working copy. |
| `path_reused` | dux made another worktree at its path. |
| `not_removed` | A removal ended with the worktree still there. |
| `left_behind` | A removal left its folder behind. |

The view `worktree_records_now` adds a column `now` that reads a row for a person:
`removed_by_dux`, `gone_from_disk`, `creating`, `not_made`, `removing`, `agent_works_in_it`
(a live agent's record points at it) or `kept_no_agent`.

## `agent_records`

One row per agent dux created. A row is live while `deleted_at` is empty; at most one live
row per `agent_id`. An id dux used again gets a new row, and the old live one is closed
with `deleted_how = 'not_recorded'`.

| Column | Holds |
|---|---|
| `seq` | The row's number. |
| `agent_id` | The agent's id. |
| `recorded_how` | `at_create`, or, for an agent an older dux created, `update_from_agent` and `found_at_start` (still listed when found), `update_from_pending_removal` and `update_from_pending_folder_removal` (deleted while its removal had not finished). |
| `names` | Every name the agent had, oldest first, as a JSON array. |
| `project_id`, `project_name`, `project_path` | Its project; empty for a standalone agent. |
| `provider_first`, `provider_last`, `providers_started` | The provider it was created with, the one it had when deleted, and every one it started. |
| `workspace_kind` | `managed`, `external` or `folder`. |
| `worktree_id` | The `worktree_records` row of its worktree. |
| `directory` | Its folder. |
| `folder_origin`, `folder_fate` | For a standalone agent: whether the person chose the folder or dux created it, and what became of one dux created (`removing`, `removed`, `missing`, `partly_removed`, `kept`, `unknown`). |
| `created_at`, `deleted_at`, `deleted_how` | When it was created and deleted, and how: `agent_delete`, `project_removed`, or `not_recorded` (its row went without its record being closed). |
| `branches`, `branch_renamed_to` | Its branch history and the name its branch was renamed to, as JSON, copied when it was deleted. |
| `pull_requests`, `pull_request_prefs` | The pull requests attached to it and its pull-request list settings, as JSON, copied when it was deleted. |
| `tabs` | Its tabs with their conversation ids, as JSON, copied when it was deleted. |

## Rules the code keeps

- No code deletes a row. A trigger on each table aborts every `delete` with
  `dux keeps every worktree record` or `dux keeps every agent record`.
- Only a factory reset clears them: `dux config reset --all` deletes the database file.
  `dux config reset` keeps the database and the rows.
- A create writes its `creating` row (`claim_worktree_record`) in a transaction of its
  own before git makes the worktree, and a create whose row cannot be written is refused.
- Every other failed record write is logged and dux goes on with what it was doing. Some
  of these writes run in a savepoint inside a larger transaction (`keep_going`), which
  undoes the record write alone and logs it to `dux.log`; the rest run in a transaction of
  their own or as one statement, and their caller logs the failure to `dux.log`.
  `dux config reset --all` prints its failure to record what it removed as a warning
  instead. When a failure inside `keep_going` ends the transaction around it, `keep_going`
  returns the error and the larger write fails with it.
- Each open of the database rebuilds what is missing (`repair`), in a transaction of its
  own whose failure is logged while the open goes on: it closes the row of an agent whose
  row went, and records each listed agent, unfinished removal and left-over folder that has
  none.
- Whether dux made a worktree is read from `worktree_records` (`dux_made_worktrees`). In
  dux's `worktrees/` folder a worktree with no `created` row is one dux cannot tell who made,
  except one inside an agent's worktree under a folder whose name starts with a dot, which
  is the person's. A worktree kept by a dux older than the records has no row.
- Nothing that lists, counts, restores, reopens or names agents reads `agent_records`.
  Deleted agents are there only for questions asked of the database.

## Questions an owner asks

Run these with `sqlite3` on a copy of `sessions.sqlite3`. Each was run against a database
built from the schema in `records.rs`; the outputs below are from that database.

Has dux ever created the agent with this id? Each row is one life of that id.

```sql
select seq, agent_id, names, created_at, deleted_at, deleted_how
from agent_records where agent_id = 'a-heron' order by seq;
```

```
seq  agent_id    names         created_at            deleted_at       deleted_how
---  --------  ---------  --------------------  --------------------  ------------
  2  a-heron   ["heron"]  2026-12-02T10:00:00Z  2026-12-05T10:00:00Z  agent_delete
```

Has dux ever created an agent that had this name at any time?

```sql
select a.seq, a.agent_id, a.names, a.created_at, a.deleted_at
from agent_records a
where exists (select 1 from json_each(a.names) n where n.value = 'otter-fix')
order by a.seq;
```

```
seq  agent_id          names               created_at       deleted_at
---  --------  ---------------------  --------------------  ----------
  1  a-otter   ["otter","otter-fix"]  2026-12-01T10:00:00Z
```

How many agents ever, deleted, and live? This counts rows, so an id used twice counts
twice; `count(distinct agent_id)` counts ids.

```sql
select count(*) as ever, count(deleted_at) as deleted,
       count(*) - count(deleted_at) as live
from agent_records;
```

```
ever  deleted  live
----  -------  ----
   6        3     3
```

Worktrees by who made them:

```sql
select origin, count(*) as worktrees from worktree_records group by origin order by origin;
```

```
 origin   worktrees
--------  ---------
created           5
imported          1
unknown           1
```

Worktrees by state and why:

```sql
select state, state_reason, count(*) as worktrees
from worktree_records group by state, state_reason order by state, state_reason;
```

```
 state      state_reason    worktrees
--------  ----------------  ---------
gone      replaced                  1
not_made                            1
present                             3
removed   agent_delete              1
removed   worktree_manager          1
```

Worktrees by who made them and what is true of them now:

```sql
select origin, now, count(*) as worktrees
from worktree_records_now group by origin, now order by origin, now;
```

```
 origin          now         worktrees
--------  -----------------  ---------
created   agent_works_in_it          1
created   gone_from_disk             1
created   kept_no_agent              1
created   not_made                   1
created   removed_by_dux             1
imported  agent_works_in_it          1
unknown   removed_by_dux             1
```

Deleted agents, with their last name and their worktree:

```sql
select a.agent_id, a.names ->> '$[#-1]' as last_name, w.origin, w.path, w.state
from agent_records a left join worktree_records w on w.id = a.worktree_id
where a.deleted_at is not null order by a.seq;
```

```
agent_id  last_name  origin                      path                      state
--------  ---------  -------  ------------------------------------------  -------
a-heron   heron      created  /home/u/.config/dux/worktrees/widget/heron  removed
a-kept    kept       created  /home/u/.config/dux/worktrees/widget/kept   present
a-solo    scratch
```

The `->>` operator in that last query needs SQLite 3.38 or later.
