//! Fixtures shared by the integration tests beside it.

/// The hash of the test password, for a config that needs a real one.
pub(crate) fn hash() -> String {
    dux_core::auth::hash_password(&dux_core::auth::Password::new(
        "correct horse battery staple veranda".into(),
    ))
    .expect("hash the test password")
}
