//! Running git in a fixture repository.

use std::path::Path;

/// Run git with `args` in `dir` and panic with its stderr unless it succeeds.
pub(crate) fn git(dir: &Path, args: &[&str]) {
    let out = dux_core::test_git::fixture_git()
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
