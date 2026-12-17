# Adding a CLI to dux

dux runs any command in a terminal. A CLI it knows gets more: its version is checked,
each tab can keep its own conversation, and the CLI can say what it is doing. This page
says how to make dux know one.

## The smallest file

A CLI is one file in this folder and two lines in `mod.rs`. This file is the smallest
there is:

```rust
//! How dux knows Acme: by its name, and nothing else.

use crate::known_cli::KnownCli;
use crate::known_cli::interface::Cli;
#[cfg(test)]
use crate::known_cli::interface::Samples;

/// Acme.
#[derive(Debug)]
pub(super) struct Acme;

/// Acme, as one of the CLIs dux knows.
pub(crate) const CLI: KnownCli = KnownCli::new(&Acme);

impl Cli for Acme {
    fn name(&self) -> &'static str {
        "acme"
    }

    fn display_name(&self) -> &'static str {
        "Acme"
    }

    #[cfg(test)]
    fn samples(&self) -> Samples {
        Samples::version("acme 3.1", "3.1")
    }
}
```

The two lines in `mod.rs` are `pub mod acme;` and `acme::CLI,` in `KnownCli::ALL`.

`interface.rs` holds the traits. Each method's comment says what dux asks and what its
default does; a default is what dux does for a command it does not know. Read it before
you write anything else.

## Levels

Each level adds to the one before. Stop at the one your CLI needs.

| Level | You write | dux gives |
|---|---|---|
| Names only | `name`, `display_name`, `samples` | `cli = "acme"` for a wrapper, and dux asks the command for its version |
| Its facts | the constant methods of `Cli`, such as `own_variables`, `update_switch` or `shipped_provider` | the variables it gets, no updates inside dux, a provider block that ships with dux, how a dropped path is pasted |
| Conversations | `conversations`, and `Conversations` with its five required methods | each tab reopens its own conversation. With an option that takes an id, `create_args` and `reopen_args` are enough; a report is needed to follow a switch made inside the CLI |
| Status | a report that carries a status, or nothing at all (see below) | working, waiting for the person and finished, from the CLI instead of guessed from its screen |

## Status

A CLI that sends `OSC 7501` (the Program Status Protocol) gets its status in dux with no
code. When its records need another reading, answer these methods of `Cli`:
`own_record` (which record speaks for the tab), `told_status` (whether dux's own hook or
plugin comes before the records), `turn_end_settles_in` (how long an end must last) and
`notice_while_working` (what a notification during work means).

A CLI that sends neither still gets a status: dux guesses it from the screen, the bell and
`OSC 9;4`.

## Where a report comes from

A report tells dux which conversation a tab shows, and may say what it is doing. Prefer
the first source your CLI has:

1. **Its own feature:** a hook (`read_hook`), a plugin that prints a signed line, or a
   signed sequence of its own (`report_osc`, `read_report`).
2. **A file or a list it keeps:** `follow`.
3. **Its output**, such as its window title (`is_report_title`). Output can be faked by
   anything the CLI prints, so use it only to confirm or fill in.

A report is signed with the launch's secret, from `launch_variables`. dux refuses one with
another secret.

## What dux never does

- Write in a CLI's own settings. dux adds options and variables to the launch, and its
  hooks and plugins live in its own `reporters/` folder.
- Change a file in `reporters/` once it is released. Its path and text are the same for
  every version; a new text goes under a new path.
- Run a command a CLI reports. It reads an id from a report and nothing else.
- Act on a status. It shows the status; it never answers the CLI for the person.

## Samples and the conformance test

`samples` exists only in test builds and has no default, so a CLI without samples does not
build under `cargo test`. Record them from the real CLI: the first line of its
`--version`, each kind of report it sends with what dux must read from it, hook inputs dux
must ignore, and what writes its files into `reporters/`.

`tests/conformance.rs` checks every CLI in `KnownCli::ALL` against its answers and its
samples, and each fault it finds says what to change. Samples prove that dux reads what
the CLI sent once. Only a run of the real CLI proves that it still sends it.

Run it with:

```bash
cargo test -p dux-core --lib known_cli
```

## Trying it

Never run dux on your own machine against your own config. Use the preview container in
`tools/preview-env/` (its `README.md` says how to bring it up): install the CLI inside
the container, add a provider block whose `command` is the CLI, open a tab, and check that
it reopens its conversation and that its status shows. `dux.log` in the container's dux
folder says why a report was refused.

## Checklist

- [ ] The file, and the two lines in `mod.rs`.
- [ ] `samples`, recorded from the real CLI.
- [ ] A kept copy of every file it writes into `reporters/`, under
      `crates/dux-core/tests/fixtures/reporters/`, with the launcher's path written as
      `LAUNCHER`.
- [ ] `website/docs/supported-agents.md` names it, by its display name and as its
      command.
- [ ] `cargo test -p dux-core --lib known_cli` passes.
- [ ] A run in the preview container.
- [ ] Optional: its logo, as `crates/dux-web/web/src/assets/provider-marks/<name>.svg`,
      with its entry in `lib/providerMark.ts`, `components/providerMarkAssets.ts` and the
      source and licence in that folder's `NOTICE.md`.
