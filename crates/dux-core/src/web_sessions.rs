//! The web login's sessions as stored: tokens live in a browser cookie and,
//! on this side, only as SHA-256 digests, so a restart keeps open tabs and a
//! copy of `sessions.sqlite3` yields no usable cookie. A session dies with a
//! password change; idle timeouts are applied by the reader, not stored.

use std::path::Path;

use anyhow::{Context, Result};
use base64::Engine as _;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

/// Bytes of randomness in a session token: 256 bits.
pub(crate) const TOKEN_BYTES: usize = 32;

/// The SHA-256 digest a session is stored and looked up by.
pub type TokenDigest = [u8; 32];

/// A freshly minted session token; the server keeps only its digest.
pub struct NewToken {
    /// The token as the cookie carries it; given to the browser once and never kept.
    pub cookie_value: String,
    /// The digest the server stores and looks the session up by.
    pub digest: TokenDigest,
}

impl std::fmt::Debug for NewToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NewToken(<redacted>)")
    }
}

/// Mint a token from the operating system's random generator.
///
/// # Errors
///
/// Fails when the system's random generator cannot be read.
pub fn new_token() -> Result<NewToken> {
    let mut raw = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut raw)
        .map_err(|e| anyhow::anyhow!("could not read the system's random generator: {e}"))?;
    let cookie_value = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
    let digest = digest_raw(&raw);
    raw.fill(0);
    Ok(NewToken {
        cookie_value,
        digest,
    })
}

/// The digest of a token as a browser sent it back, or `None` when the value is
/// not one dux could have minted (wrong length, not URL-safe base64).
pub fn digest_of(cookie_value: &str) -> Option<TokenDigest> {
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cookie_value.as_bytes())
        .ok()?;
    if raw.len() != TOKEN_BYTES {
        return None;
    }
    Some(digest_raw(&raw))
}

fn digest_raw(raw: &[u8]) -> TokenDigest {
    Sha256::digest(raw).into()
}

/// The credential generation of a password hash: its SHA-256's first 16 bytes,
/// in hex, empty for no password. Any other hash string is another generation.
pub fn credential_generation(password_hash: &str) -> String {
    if password_hash.is_empty() {
        return String::new();
    }
    let digest = Sha256::digest(password_hash.as_bytes());
    crate::text::hex_lower(&digest[..16])
}

/// Who holds a session, which decides the idle setting it obeys:
/// `session_idle_seconds` for a browser, `cli_token_idle_days` for the command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionKind {
    /// A browser's login session.
    Browser,
    /// A command-line sign-in token.
    Cli,
}

impl SessionKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Cli => "cli",
        }
    }

    /// An unknown word reads as a browser session, the shorter lived of the two.
    fn from_stored(text: &str) -> Self {
        match text {
            "cli" => Self::Cli,
            _ => Self::Browser,
        }
    }
}

/// One stored session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredSession {
    /// The digest the session is looked up by.
    pub digest: TokenDigest,
    /// The credential generation it was issued under; it is good only while that one is current.
    pub generation: String,
    /// When it was last used, in milliseconds since the Unix epoch.
    pub last_seen_ms: i64,
    /// Whether it records a browser login or a command-line sign-in.
    pub kind: SessionKind,
}

/// The `web_sessions` table in `sessions.sqlite3`, on a connection of its own so
/// WAL and a busy timeout let it write alongside the engine's connection.
#[derive(Debug)]
pub struct WebSessionStore {
    conn: Connection,
    /// Test builds only: this connection among the session databases open in test
    /// folders. Declared after `conn`, so the connection has closed when it drops.
    #[cfg(any(test, feature = "test-support"))]
    _open_in_test: Option<crate::test_scratch::OpenSessionDb>,
}

impl WebSessionStore {
    /// Open the database at `path`, creating the table when it is missing.
    ///
    /// # Errors
    ///
    /// Fails when the database cannot be opened, configured or migrated.
    #[track_caller]
    pub fn open(path: &Path) -> Result<Self> {
        #[cfg(any(test, feature = "test-support"))]
        let admitted = crate::test_scratch::admit_session_db(path, std::panic::Location::caller())
            .map_err(anyhow::Error::msg)?;
        let conn =
            Connection::open(path).with_context(|| format!("failed to open {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .with_context(|| format!("failed to set a busy timeout on {}", path.display()))?;
        conn.execute_batch("PRAGMA journal_mode=WAL;")
            .with_context(|| format!("failed to turn on WAL for {}", path.display()))?;
        crate::file_modes::restrict_to_owner_best_effort(path, "session database");
        let store = Self {
            conn,
            #[cfg(any(test, feature = "test-support"))]
            _open_in_test: Some(admitted),
        };
        store.migrate().with_context(|| {
            format!(
                "failed to create the web sessions table in {}",
                path.display()
            )
        })?;
        Ok(store)
    }

    /// An in-memory store, for tests.
    ///
    /// # Errors
    ///
    /// Fails when the table cannot be created.
    pub fn in_memory() -> Result<Self> {
        let store = Self {
            conn: Connection::open_in_memory()?,
            #[cfg(any(test, feature = "test-support"))]
            _open_in_test: None,
        };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        self.conn.execute_batch(
            "create table if not exists web_sessions (
                digest blob primary key,
                generation text not null,
                last_seen_ms integer not null
            );",
        )?;
        let has_kind = self
            .conn
            .prepare("select 1 from pragma_table_info('web_sessions') where name = 'kind'")?
            .exists([])?;
        if !has_kind {
            self.conn.execute_batch(
                "alter table web_sessions add column kind text not null default 'browser';",
            )?;
        }
        Ok(())
    }

    /// Every stored session.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn load(&self) -> Result<Vec<StoredSession>> {
        let mut statement = self
            .conn
            .prepare("select digest, generation, last_seen_ms, kind from web_sessions")?;
        let rows = statement.query_map([], |row| {
            let digest: Vec<u8> = row.get(0)?;
            Ok((
                digest,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (digest, generation, last_seen_ms, kind) = row?;
            // A row whose key is not a digest was not written by dux; skip it.
            let Ok(digest) = TokenDigest::try_from(digest.as_slice()) else {
                continue;
            };
            out.push(StoredSession {
                digest,
                generation,
                last_seen_ms,
                kind: SessionKind::from_stored(&kind),
            });
        }
        Ok(out)
    }

    /// Insert a session, or move an existing one's last use and generation.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub fn upsert(&self, session: &StoredSession) -> Result<()> {
        self.conn.execute(
            "insert into web_sessions (digest, generation, last_seen_ms, kind)
             values (?1, ?2, ?3, ?4)
             on conflict(digest) do update set
                generation = excluded.generation,
                last_seen_ms = max(web_sessions.last_seen_ms, excluded.last_seen_ms)",
            params![
                session.digest.as_slice(),
                session.generation,
                session.last_seen_ms,
                session.kind.as_str()
            ],
        )?;
        Ok(())
    }

    /// Move the last use of every listed session that still exists, in one
    /// transaction. A session deleted meanwhile is not brought back.
    ///
    /// # Errors
    ///
    /// Fails when the transaction fails; nothing moves then.
    pub fn touch(&mut self, sessions: &[(TokenDigest, i64)]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut statement = tx.prepare(
                "update web_sessions set last_seen_ms = max(last_seen_ms, ?2) where digest = ?1",
            )?;
            for (digest, last_seen_ms) in sessions {
                statement.execute(params![digest.as_slice(), last_seen_ms])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Delete one session.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub fn delete(&self, digest: &TokenDigest) -> Result<()> {
        self.conn.execute(
            "delete from web_sessions where digest = ?1",
            params![digest.as_slice()],
        )?;
        Ok(())
    }

    /// Delete every session not issued under `generation`.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub fn delete_other_generations(&self, generation: &str) -> Result<usize> {
        Ok(self.conn.execute(
            "delete from web_sessions where generation <> ?1",
            params![generation],
        )?)
    }

    /// Delete every browser session last used before `browser_cutoff_ms` and
    /// every command-line one last used before `cli_cutoff_ms`.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub fn delete_idle_since(&self, browser_cutoff_ms: i64, cli_cutoff_ms: i64) -> Result<usize> {
        Ok(self.conn.execute(
            "delete from web_sessions
             where (kind = 'cli' and last_seen_ms < ?2)
                or (kind <> 'cli' and last_seen_ms < ?1)",
            params![browser_cutoff_ms, cli_cutoff_ms],
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(byte: u8, generation: &str, last_seen_ms: i64) -> StoredSession {
        StoredSession {
            digest: [byte; 32],
            generation: generation.to_string(),
            last_seen_ms,
            kind: SessionKind::Browser,
        }
    }

    fn cli_session(byte: u8, generation: &str, last_seen_ms: i64) -> StoredSession {
        StoredSession {
            kind: SessionKind::Cli,
            ..session(byte, generation, last_seen_ms)
        }
    }

    #[test]
    fn a_token_is_256_random_bits_and_its_digest_is_what_the_browser_value_hashes_to() {
        let a = new_token().expect("token");
        let b = new_token().expect("token");
        assert_ne!(a.cookie_value, b.cookie_value);
        assert_eq!(a.cookie_value.len(), 43, "32 bytes of unpadded base64");
        assert_eq!(digest_of(&a.cookie_value), Some(a.digest));
        assert_ne!(a.digest, b.digest);
        assert!(!format!("{a:?}").contains(&a.cookie_value));
    }

    #[test]
    fn a_value_dux_could_not_have_minted_has_no_digest() {
        for bad in ["", "short", "!!!!", &"A".repeat(44), &"A".repeat(1000)] {
            assert_eq!(digest_of(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_generation_follows_the_hash_string() {
        assert_eq!(credential_generation(""), "");
        let one = credential_generation("$argon2id$v=19$m=19456,t=2,p=1$a$b");
        let two = credential_generation("$argon2id$v=19$m=19456,t=2,p=1$a$c");
        assert_eq!(one.len(), 32);
        assert_ne!(one, two);
        assert_eq!(
            one,
            credential_generation("$argon2id$v=19$m=19456,t=2,p=1$a$b")
        );
    }

    #[test]
    fn sessions_round_trip_and_a_touch_never_moves_one_backwards() {
        let mut store = WebSessionStore::in_memory().unwrap();
        store.upsert(&session(1, "g1", 1_000)).unwrap();
        store.upsert(&cli_session(2, "g1", 2_000)).unwrap();
        store
            .touch(&[([1; 32], 5_000), ([2; 32], 1_500), ([9; 32], 9_000)])
            .unwrap();
        let mut loaded = store.load().unwrap();
        loaded.sort_by_key(|s| s.digest);
        assert_eq!(
            loaded,
            vec![session(1, "g1", 5_000), cli_session(2, "g1", 2_000)]
        );
    }

    #[test]
    fn deleting_by_digest_generation_and_idleness() {
        let store = WebSessionStore::in_memory().unwrap();
        store.upsert(&session(1, "old", 1_000)).unwrap();
        store.upsert(&session(2, "new", 1_000)).unwrap();
        store.upsert(&session(3, "new", 9_000)).unwrap();
        store.upsert(&session(4, "new", 9_000)).unwrap();
        store.upsert(&cli_session(5, "new", 3_000)).unwrap();
        store.upsert(&cli_session(6, "new", 1_000)).unwrap();
        assert_eq!(store.delete_other_generations("new").unwrap(), 1);
        assert_eq!(store.delete_idle_since(5_000, 2_000).unwrap(), 2);
        store.delete(&[4; 32]).unwrap();
        let mut left = store.load().unwrap();
        left.sort_by_key(|s| s.digest);
        assert_eq!(
            left,
            vec![session(3, "new", 9_000), cli_session(5, "new", 3_000)]
        );
    }

    #[test]
    fn the_table_lives_beside_the_engines_and_survives_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.sqlite3");
        // The engine's own store opens the same file.
        let _engine = crate::storage::SessionStore::open(&path).unwrap();
        WebSessionStore::open(&path)
            .unwrap()
            .upsert(&session(7, "g", 42))
            .unwrap();
        assert_eq!(
            WebSessionStore::open(&path).unwrap().load().unwrap(),
            vec![session(7, "g", 42)]
        );
    }

    #[test]
    fn sessions_stored_before_the_kind_column_load_as_browser_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.sqlite3");
        {
            let old = Connection::open(&path).unwrap();
            old.execute_batch(
                "create table web_sessions (
                    digest blob primary key,
                    generation text not null,
                    last_seen_ms integer not null
                );",
            )
            .unwrap();
            old.execute(
                "insert into web_sessions (digest, generation, last_seen_ms) values (?1, 'g', 42)",
                params![[5u8; 32].as_slice()],
            )
            .unwrap();
        }
        let store = WebSessionStore::open(&path).unwrap();
        assert_eq!(store.load().unwrap(), vec![session(5, "g", 42)]);
        // Opening again does not add the column twice.
        drop(store);
        assert_eq!(
            WebSessionStore::open(&path).unwrap().load().unwrap(),
            vec![session(5, "g", 42)]
        );
    }

    /// The sign-in store's connection is one of the session databases a scratch folder
    /// knows: the folder stays until it closes, and no store opens there meanwhile.
    #[test]
    fn a_scratch_folder_waits_for_the_sign_in_store_and_refuses_a_new_one() {
        let guard = crate::test_scratch::ScratchDir::new();
        let folder = guard.path().to_path_buf();
        let db = folder.join("sessions.sqlite3");
        let store = WebSessionStore::open(&db).unwrap();

        drop(guard);
        assert!(folder.exists(), "the folder went while the store was open");
        let refused = WebSessionStore::open(&db).err().map(|err| err.to_string());
        assert!(
            refused
                .as_deref()
                .is_some_and(|err| err.contains("is being removed")),
            "{refused:?}"
        );

        drop(store);
        assert!(!folder.exists(), "the folder outlived the store");
    }
}
