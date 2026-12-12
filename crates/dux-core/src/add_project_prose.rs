//! Shared add-project prose: the branch warning, pinned against
//! `lib/addProjectWarning.ts` via `tests/fixtures/prose_cross_language.json`,
//! and the folder refusals the server sends to both surfaces; embedded `\n`
//! wraps TUI dialog rows.

use std::path::Path;

use crate::prose::Prose;

/// The headline of the warning: the branch the repository is on, and either
/// the remote's default branch (`Some`) or that dux could not identify one.
pub fn branch_warning_prose(current_branch: &str, default_branch: Option<&str>) -> Prose {
    let lead = Prose::new()
        .text("This repository is on branch ")
        .name(current_branch);
    match default_branch {
        Some(default_branch) => lead
            .text(", but the\nremote default branch is ")
            .name(default_branch)
            .text("."),
        None => lead.text(",\nwhich doesn't appear to be the main branch."),
    }
}

/// The note naming the branch new worktrees will start from.
pub fn worktree_base_note_prose(branch: &str) -> Prose {
    Prose::new()
        .text("New worktrees will branch from ")
        .quoted(branch)
        .text(".")
}

/// Secondary note shown when the default branch cannot be identified confidently.
pub fn heuristic_branch_note_prose() -> Prose {
    Prose::new().text(
        "Dux can't confidently identify this repo's default\nbranch, so it won't change \
         branches for you.",
    )
}

/// The refusal for a folder git found no repository at: `<folder> is not a git
/// repository.`
pub fn not_a_git_repository_prose(folder: &Path) -> Prose {
    Prose::new()
        .name(folder.display().to_string())
        .text(" is not a git repository.")
}

/// The refusal for a folder that sits inside another repository:
/// `<folder> is inside the git repository at <root>. Add <root> instead.`
pub fn inside_git_repository_prose(folder: &Path, root: &Path) -> Prose {
    Prose::new()
        .name(folder.display().to_string())
        .text(" is inside the git repository at ")
        .name(root.display().to_string())
        .text(". Add ")
        .name(root.display().to_string())
        .text(" instead.")
}

/// The refusal for a folder inside git's own directory: `<folder> is inside
/// git's internal directory. Add the repository itself instead.`
pub fn inside_git_directory_prose(folder: &Path) -> Prose {
    Prose::new()
        .name(folder.display().to_string())
        .text(" is inside git's internal directory. Add the repository itself instead.")
}

/// The refusal for a folder that is already a project: `<folder> is already
/// registered as a project.`
pub fn already_registered_prose(folder: &Path) -> Prose {
    Prose::new()
        .name(folder.display().to_string())
        .text(" is already registered as a project.")
}

/// The refusal for a typed path that is no folder: `<folder> is not an
/// existing folder.`
pub fn not_an_existing_folder_prose(folder: &str) -> Prose {
    Prose::new()
        .name(folder)
        .text(" is not an existing folder.")
}

/// The refusal to initialize a folder that is already a repository:
/// `<folder> is already a git repository. Use Add project instead.`
pub fn already_a_git_repository_prose(folder: &Path) -> Prose {
    Prose::new()
        .name(folder.display().to_string())
        .text(" is already a git repository. Use Add project instead.")
}

/// The refusal to initialize a folder git could not classify: `couldn't
/// determine whether <folder> is already a git repository, so refusing to
/// initialize one there.`
pub fn undetermined_repository_prose(folder: &Path) -> Prose {
    Prose::new()
        .text("couldn't determine whether ")
        .name(folder.display().to_string())
        .text(" is already a git repository, so refusing to initialize one there.")
}

/// The refusal for initializing a folder inside another repository: `<folder>
/// is inside the git repository at <root>; refusing to initialize a repository
/// there.`
pub fn inside_git_repository_refusing_init_prose(folder: &Path, root: &Path) -> Prose {
    Prose::new()
        .name(folder.display().to_string())
        .text(" is inside the git repository at ")
        .name(root.display().to_string())
        .text("; refusing to initialize a repository there.")
}

/// The refusal for initializing a folder inside git's own directory:
/// `<folder> is inside git's internal directory; refusing to initialize a
/// repository there.`
pub fn inside_git_directory_refusing_init_prose(folder: &Path) -> Prose {
    Prose::new()
        .name(folder.display().to_string())
        .text(" is inside git's internal directory; refusing to initialize a repository there.")
}

/// The refusal to initialize a folder git could not classify, worded for the
/// init: `couldn't determine whether <folder> is already a git repository;
/// refusing to initialize one there.`
pub fn undetermined_repository_refusing_init_prose(folder: &Path) -> Prose {
    Prose::new()
        .text("couldn't determine whether ")
        .name(folder.display().to_string())
        .text(" is already a git repository; refusing to initialize one there.")
}

/// The refusal for a path that is gone: `<folder> does not exist. Check the
/// path and try again.`
pub fn folder_gone_prose(folder: &Path) -> Prose {
    Prose::new()
        .name(folder.display().to_string())
        .text(" does not exist. Check the path and try again.")
}

/// The refusal for a path that is a file: `<folder> is not a folder. Add the
/// folder the repository is in.`
pub fn not_a_folder_prose(folder: &Path) -> Prose {
    Prose::new()
        .name(folder.display().to_string())
        .text(" is not a folder. Add the folder the repository is in.")
}

/// The refusal for a repository with no commits to make a worktree from:
/// `<folder> has no commits yet, so it can't back a worktree. Create an
/// initial commit first (the app offers to do this for you when adding the
/// project).`
pub fn no_commits_prose(folder: &Path) -> Prose {
    Prose::new().name(folder.display().to_string()).text(
        " has no commits yet, so it can't back a worktree. Create an initial commit \
             first (the app offers to do this for you when adding the project).",
    )
}

/// The refusal to check out a default branch that does not exist yet:
/// `<folder> has no commits yet, so there's no default branch to check out.
/// Create an initial commit first.`
pub fn no_commits_for_default_branch_prose(folder: &Path) -> Prose {
    Prose::new().name(folder.display().to_string()).text(
        " has no commits yet, so there's no default branch to check out. Create an \
             initial commit first.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_known_warning_names_both_branches_and_breaks_where_the_dialog_does() {
        assert_eq!(
            branch_warning_prose("feature/x", Some("main")).plain(),
            "This repository is on branch feature/x, but the\nremote default branch is main."
        );
    }

    #[test]
    fn the_heuristic_warning_names_only_the_current_branch() {
        assert_eq!(
            branch_warning_prose("dev", None).plain(),
            "This repository is on branch dev,\nwhich doesn't appear to be the main branch."
        );
    }

    #[test]
    fn the_worktree_note_quotes_the_branch_in_its_plain_spelling() {
        assert_eq!(
            worktree_base_note_prose("main").plain(),
            "New worktrees will branch from \"main\"."
        );
    }
}
