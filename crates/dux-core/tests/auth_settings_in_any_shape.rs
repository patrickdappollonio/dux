//! Auth settings written where dux does not read them must stop the start rather
//! than let dux serve reading the mistake as less protection.
use dux_core::auth::{Password, hash_password};
use dux_core::config::{config_from_text_as_loaded, start_problems_of};

fn hash() -> String {
    hash_password(&Password::new(
        "correct horse battery staple veranda".into(),
    ))
    .expect("hash the test password")
}

fn assert_refused(text: &str) {
    let loaded = config_from_text_as_loaded(text);
    assert!(
        loaded.is_err() && !start_problems_of(text).is_empty(),
        "dux starts with this file, reading require = {:?}, blocked_addresses = {:?}:\n{text}",
        loaded.as_ref().map(|c| c.server.auth.require).ok(),
        loaded
            .as_ref()
            .map(|c| c.server.auth.blocked_addresses.clone())
            .ok(),
    );
}

/// An auth table under `[server.auths]` is refused whether written as a table
/// or as an array of tables.
#[test]
fn an_array_of_auth_like_tables_under_server_is_refused() {
    let table = format!(
        "[server.auth]\npassword_hash = \"{}\"\n\n[server.auths]\nrequire = \"everywhere\"\n",
        hash()
    );
    assert!(
        !start_problems_of(&table).is_empty(),
        "precondition: the table form is refused"
    );
    assert_refused(&format!(
        "[server.auth]\npassword_hash = \"{}\"\n\n[[server.auths]]\nrequire = \"everywhere\"\n",
        hash()
    ));
}

/// A `[Server.auth]` table is refused, whether it holds a password hash or
/// `require` beside the real password.
#[test]
fn an_auth_table_under_a_differently_cased_server_is_refused() {
    assert_refused(&format!(
        "[server.auth]\npassword_hash = \"{}\"\n\n[Server.auth]\nrequire = \"everywhere\"\n",
        hash()
    ));
}

/// `blocked_addresses` under `[SERVER.auth]` is refused like any auth setting
/// dux does not read there.
#[test]
fn blocked_addresses_under_a_differently_cased_server_is_refused() {
    assert_refused("[SERVER.auth]\nblocked_addresses = [\"203.0.113.7\"]\n");
}

/// `"auth.password_hash"` and `"auth.require"` written as one key under
/// `[server]` are both refused.
#[test]
fn a_dotted_auth_setting_written_as_one_key_under_server_is_refused() {
    let hashed = format!("[server]\n\"auth.password_hash\" = \"{}\"\n", hash());
    assert!(
        !start_problems_of(&hashed).is_empty(),
        "precondition: the hash form is refused"
    );
    assert_refused(&format!(
        "[server]\n\"auth.require\" = \"everywhere\"\n\n[server.auth]\npassword_hash = \"{}\"\n",
        hash()
    ));
}

/// The whole header quoted as one name, `["server.auth"]`, is refused whether
/// it holds a password hash or `blocked_addresses`.
#[test]
fn a_quoted_server_auth_header_holding_blocked_addresses_is_refused() {
    let hashed = format!("[\"server.auth\"]\npassword_hash = \"{}\"\n", hash());
    assert!(
        !start_problems_of(&hashed).is_empty(),
        "precondition: the hash form is refused"
    );
    assert_refused("[\"server.auth\"]\nblocked_addresses = [\"203.0.113.7\"]\n");
}
