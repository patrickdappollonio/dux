//! The "Use Existing Branch" dialog's prose, shared by both surfaces and pinned
//! against `components/ConfirmUseExistingBranchDialog.tsx` in
//! `tests/fixtures/prose_cross_language.json`.

use crate::git::BranchLocation;
use crate::prose::Prose;

/// What attaching to a branch that already exists does: the branch's name, where
/// it was found, and that the agent adopts its history instead of starting one.
pub fn attach_body_prose(branch: &str, location: BranchLocation) -> Prose {
    let where_it_is = match location {
        BranchLocation::Local => "locally",
        BranchLocation::Remote => "on the remote (origin)",
    };
    Prose::new()
        .text("A branch named ")
        .name(branch)
        .text(" already exists ")
        .text(where_it_is)
        .text(
            ". Creating this agent will attach to that branch and adopt its history, not start a \
             fresh branch. Continue, or cancel and pick a different name.",
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_remote_body_says_where_the_branch_is_and_what_attaching_does() {
        assert_eq!(
            attach_body_prose("fix-auth", BranchLocation::Remote).plain(),
            "A branch named fix-auth already exists on the remote (origin). Creating this agent \
             will attach to that branch and adopt its history, not start a fresh branch. Continue, \
             or cancel and pick a different name."
        );
    }

    #[test]
    fn the_local_body_says_the_branch_is_local() {
        assert_eq!(
            attach_body_prose("fix-auth", BranchLocation::Local).plain(),
            "A branch named fix-auth already exists locally. Creating this agent will attach to \
             that branch and adopt its history, not start a fresh branch. Continue, or cancel and \
             pick a different name."
        );
    }
}
