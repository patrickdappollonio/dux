//! Pure search matching for the flat agent/terminal list: the core-owned rule
//! the TUI's pane filter and the web's sidebar and hub search both apply, so a
//! query filters identically on either surface.
//!
//! Mirrors the web's `crates/dux-web/web/src/lib/agentSearch.ts` exactly, and the
//! tests below share vectors with it. A query matches case-insensitively as a
//! substring against a small set of fields per row kind; an empty or whitespace
//! query matches everything. An agent is also found by its pull requests and
//! repositories: see [`match_agent`]. When that is how a row matched, [`match_line`]
//! says so in the words its extra line shows.

use crate::prose::Prose;

/// Normalize a raw query: trimmed and lowercased. An empty result means "match
/// everything".
pub fn normalize_query(query: &str) -> String {
    query.trim().to_lowercase()
}

fn haystack_has(query: &str, fields: &[Option<&str>]) -> bool {
    if query.is_empty() {
        return true;
    }
    fields
        .iter()
        .any(|field| field.unwrap_or("").to_lowercase().contains(query))
}

/// Match an agent row against a raw query. Fields: the display name, the
/// branch, and the LOCATION.
///
/// `branch_name` is `None` for a standalone agent, and `location` is whatever
/// the row's second line shows: the project name for a managed agent, the folder
/// label for a standalone one. The field that appears on the row is the field
/// that should match, so typing part of a path finds a standalone agent.
///
/// Provider names are deliberately NOT searched: "claude" and "codex" are far
/// too generic, so a provider-only hit would surface almost every agent.
pub fn matches_session(
    title: Option<&str>,
    branch_name: Option<&str>,
    location: Option<&str>,
    query: &str,
) -> bool {
    let q = normalize_query(query);
    if q.is_empty() {
        return true;
    }
    haystack_has(&q, &[title, branch_name, location])
}

/// A repository as the search compares it: a GitHub host and `owner/repo`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchRepository<'a> {
    /// The host, such as `github.com`.
    pub host: &'a str,
    /// The repository as `owner/repo`.
    pub owner_repo: &'a str,
}

/// One of an agent's pull requests, shown or hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchPullRequest<'a> {
    /// The repository it lives in.
    pub repository: SearchRepository<'a>,
    /// Its number.
    pub number: u64,
    /// The agent keeps it out of sight.
    pub hidden: bool,
    /// It lives in the agent's own repository, so a sentence names it by its
    /// number alone.
    pub in_own_repository: bool,
}

impl SearchPullRequest<'_> {
    /// How a sentence names it: `#418` in the agent's own repository,
    /// `acme/infra#77` from any other.
    fn name(&self) -> String {
        if self.in_own_repository {
            format!("#{}", self.number)
        } else {
            format!("{}#{}", self.repository.owner_repo, self.number)
        }
    }
}

/// Everything an agent row is searched by.
#[derive(Clone, Copy, Debug, Default)]
pub struct AgentSearchFields<'a> {
    /// The display name.
    pub title: Option<&'a str>,
    /// The branch; `None` for a standalone agent.
    pub branch_name: Option<&'a str>,
    /// What the row's second line shows, as for [`matches_session`].
    pub location: Option<&'a str>,
    /// The agent's own repository, once dux has read it.
    pub own_repo: Option<SearchRepository<'a>>,
    /// Every pull request the agent has, in its order, hidden ones included.
    pub pull_requests: &'a [SearchPullRequest<'a>],
}

/// Why an agent matched a search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchReason<'a> {
    /// Its name, branch or location, or the query is empty.
    Fields,
    /// Its pull requests, by number or address: the first that matched, a
    /// shown one before a hidden one, and how many more matched.
    PullRequest {
        /// The one the line names.
        first: SearchPullRequest<'a>,
        /// How many others matched too.
        more: usize,
    },
    /// Its own repository.
    OwnRepository(SearchRepository<'a>),
    /// Only a pull request from this repository.
    PullRequestRepository(SearchRepository<'a>),
}

impl MatchReason<'_> {
    /// Where the list ranks an agent that matched this way.
    pub fn rank(self) -> AgentMatch {
        match self {
            Self::Fields | Self::PullRequest { .. } | Self::OwnRepository(_) => AgentMatch::Direct,
            Self::PullRequestRepository(_) => AgentMatch::OnlyByPullRequestRepository,
        }
    }
}

/// The extra line an agent row shows when the search found it through a pull
/// request or a repository, which the row does not otherwise show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchLine {
    /// What matched, in words.
    pub prose: Prose,
    /// The characters of [`Prose::plain`] the search lights up: start
    /// inclusive, end exclusive, counted in chars.
    pub highlight: (usize, usize),
}

/// The line an agent row adds under a search, or `None` when the row needs
/// none: it does not match, or it matched by name, branch or location.
///
/// The highlight sits on the name the line gives: the part of it the query
/// spells, or all of it when the query named it another way, as an address
/// does.
pub fn match_line(fields: &AgentSearchFields<'_>, query: &str) -> Option<MatchLine> {
    let reason = match_reason(fields, query)?;
    let (lead, named) = match reason {
        MatchReason::Fields => return None,
        MatchReason::PullRequest { first, .. } => ("Pull request ", first.name()),
        MatchReason::OwnRepository(own) => ("Works in ", own.owner_repo.to_string()),
        MatchReason::PullRequestRepository(repository) => (
            "Has a pull request from ",
            repository.owner_repo.to_string(),
        ),
    };
    let named = crate::bidi::strip_bidi_controls(&named);
    let (from, to) = match_char_range(&named, query).unwrap_or((0, named.chars().count()));
    let start = lead.chars().count();
    let mut prose = Prose::new().text(lead).name(named);
    if let MatchReason::PullRequest { first, more } = reason {
        if first.hidden {
            prose.push_text(", hidden");
        }
        if more > 0 {
            prose.push_text(format!(", and {more} more"));
        }
    }
    Some(MatchLine {
        prose,
        highlight: (start + from, start + to),
    })
}

/// How an agent matched a search. Sorting a list by it keeps the usual order
/// within each kind and puts [`Self::OnlyByPullRequestRepository`] last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentMatch {
    /// By its name, branch, location, own repository or a pull request itself.
    Direct,
    /// Only because one of its pull requests is from a matching repository.
    OnlyByPullRequestRepository,
}

/// What both surfaces say when they refuse to reorder the list because the
/// search shows some agents out of their usual order: a move made there would
/// save an order the person never saw. The browser's copy is in
/// `lib/agentSearch.ts`, and the shared fixture holds both to these words.
pub const REORDER_REFUSED_DURING_SEARCH: &str = "Nothing was reordered, because this search \
     lists some agents out of their usual order. Clear the search, then reorder the list.";

/// Sort `rows` by how they matched, keeping the usual order within each kind,
/// and say whether that moved any row.
pub fn rank_by_match<T>(rows: &mut [T], how: impl Fn(&T) -> AgentMatch) -> bool {
    let moved = rows.windows(2).any(|pair| how(&pair[0]) > how(&pair[1]));
    rows.sort_by_key(how);
    moved
}

/// Match an agent row against a raw query, or `None` when it does not match.
///
/// Beyond [`matches_session`]'s fields: `#418` matches pull request numbers
/// that start with `418` and nothing else, and plain digits match them too. A
/// pull request address (`https://host/owner/repo/pull/418…`) or `owner/repo#418`
/// matches that one pull request. A repository address (`https://host/owner/repo…`,
/// or without the scheme when the host has a dot) matches that repository
/// exactly; any other text matches as part of `owner/repo`.
pub fn match_agent(fields: &AgentSearchFields<'_>, query: &str) -> Option<AgentMatch> {
    match_reason(fields, query).map(MatchReason::rank)
}

/// Why an agent row matches a raw query, by [`match_agent`]'s rule, or `None`
/// when it does not. When several reasons hold, the first of these wins: its
/// name, branch or location, a pull request, its own repository, a pull
/// request's repository.
pub fn match_reason<'a>(fields: &AgentSearchFields<'a>, query: &str) -> Option<MatchReason<'a>> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some(MatchReason::Fields);
    }
    if let Some(digits) = trimmed.strip_prefix('#').filter(|d| is_digits(d)) {
        return pull_request_reason(fields.pull_requests, |pr| {
            pr.number.to_string().starts_with(digits)
        });
    }
    if matches_session(fields.title, fields.branch_name, fields.location, trimmed) {
        return Some(MatchReason::Fields);
    }
    let lowered = normalize_query(trimmed);
    let address = parse_address(trimmed);
    let by_pull_request = pull_request_reason(fields.pull_requests, |pr| {
        (is_digits(trimmed) && pr.number.to_string().starts_with(trimmed))
            || matches!(&address, Some(Address::PullRequest { repository, number })
                if pr.number.to_string() == *number && repository.names(pr.repository))
    });
    if by_pull_request.is_some() {
        return by_pull_request;
    }
    let repository_hit = |repository: SearchRepository<'_>| {
        lower_contains(repository.owner_repo, &lowered)
            || matches!(&address, Some(Address::Repository(wanted)) if wanted.names(repository))
    };
    if let Some(own) = fields.own_repo.filter(|own| repository_hit(*own)) {
        return Some(MatchReason::OwnRepository(own));
    }
    fields
        .pull_requests
        .iter()
        .find(|pr| repository_hit(pr.repository))
        .map(|pr| MatchReason::PullRequestRepository(pr.repository))
}

/// The reason naming the first of `pull_requests` that `hit` accepts, a shown
/// one before a hidden one, or `None` when it accepts none.
fn pull_request_reason<'a>(
    pull_requests: &[SearchPullRequest<'a>],
    hit: impl Fn(&SearchPullRequest<'a>) -> bool,
) -> Option<MatchReason<'a>> {
    let matched: Vec<&SearchPullRequest<'a>> = pull_requests.iter().filter(|pr| hit(pr)).collect();
    let first = matched.iter().min_by_key(|pr| pr.hidden)?;
    Some(MatchReason::PullRequest {
        first: **first,
        more: matched.len() - 1,
    })
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_digit())
}

fn lower_contains(field: &str, lowered_query: &str) -> bool {
    field.to_lowercase().contains(lowered_query)
}

/// A repository a query names; `host` is `None` when the text gave none.
#[derive(Debug, PartialEq, Eq)]
struct WantedRepository {
    host: Option<String>,
    owner_repo: String,
}

impl WantedRepository {
    fn names(&self, repository: SearchRepository<'_>) -> bool {
        self.owner_repo.to_lowercase() == strip_dot_git(repository.owner_repo).to_lowercase()
            && self
                .host
                .as_deref()
                .is_none_or(|host| host == repository.host.to_lowercase())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Address {
    PullRequest {
        repository: WantedRepository,
        /// The digits as typed, compared as text so no length overflows.
        number: String,
    },
    Repository(WantedRepository),
}

fn strip_dot_git(name: &str) -> &str {
    name.strip_suffix(".git").unwrap_or(name)
}

/// Read a pasted address or `owner/repo#N`; anything else is plain text.
fn parse_address(trimmed: &str) -> Option<Address> {
    if trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some((repo, number)) = trimmed.split_once('#')
        && is_digits(number)
        && let Some((owner, name)) = repo.split_once('/')
        && !owner.is_empty()
        && !name.is_empty()
        && !name.contains('/')
    {
        return Some(Address::PullRequest {
            repository: WantedRepository {
                host: None,
                owner_repo: strip_dot_git(repo).to_string(),
            },
            number: number.to_string(),
        });
    }
    let scheme = ["https://", "http://"].into_iter().find(|scheme| {
        trimmed
            .get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    });
    let rest = trimmed
        .get(scheme.map_or(0, str::len)..)
        .unwrap_or_default();
    let path = rest.split(['?', '#']).next().unwrap_or_default();
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let [host, owner, name, tail @ ..] = segments.as_slice() else {
        return None;
    };
    if scheme.is_none() && !host.contains('.') {
        return None;
    }
    let repository = WantedRepository {
        host: Some(host.to_lowercase()),
        owner_repo: format!("{owner}/{}", strip_dot_git(name)),
    };
    Some(match tail {
        ["pull", number, ..] if is_digits(number) => Address::PullRequest {
            repository,
            number: (*number).to_string(),
        },
        _ => Address::Repository(repository),
    })
}

/// The CHAR range (start inclusive, end exclusive, never bytes) of the first
/// case-insensitive occurrence of `query` in `field`, or `None` when the query
/// is empty or whitespace or does not occur. It applies the exact normalization
/// the filter applies, so what highlights is what matched.
///
/// Char indices, deliberately: user-visible labels carry multi-byte UTF-8, and
/// byte-based slicing panics inside a multi-byte char. Lowercasing can EXPAND a
/// char (ß becomes ss), so the haystack is lowered char by char while recording
/// each lowered char's SOURCE char index, and the range is mapped back through
/// that record.
pub fn match_char_range(field: &str, query: &str) -> Option<(usize, usize)> {
    let q: Vec<char> = normalize_query(query).chars().collect();
    if q.is_empty() {
        return None;
    }
    let mut lowered: Vec<char> = Vec::new();
    let mut source_index: Vec<usize> = Vec::new();
    for (index, ch) in field.chars().enumerate() {
        for lower in ch.to_lowercase() {
            lowered.push(lower);
            source_index.push(index);
        }
    }
    if q.len() > lowered.len() {
        return None;
    }
    for start in 0..=(lowered.len() - q.len()) {
        if lowered[start..start + q.len()] == q[..] {
            let from = source_index[start];
            let to = source_index[start + q.len() - 1] + 1;
            return Some((from, to));
        }
    }
    None
}

/// Match a terminal row against a raw query. Fields: the terminal's label and its
/// running foreground command, the owner label ("agent name" or "project"), and the
/// project name.
pub fn matches_terminal(
    label: &str,
    foreground_cmd: Option<&str>,
    owner_label: &str,
    project_name: &str,
    query: &str,
) -> bool {
    let q = normalize_query(query);
    haystack_has(
        &q,
        &[
            Some(label),
            foreground_cmd,
            Some(owner_label),
            Some(project_name),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_char_range_finds_a_case_insensitive_hit_in_char_indices() {
        assert_eq!(match_char_range("API-Refactor", "refactor"), Some((4, 12)));
        assert_eq!(match_char_range("feature/login", "LOGIN"), Some((8, 13)));
        assert_eq!(match_char_range("abc", "abc"), Some((0, 3)));
    }

    #[test]
    fn match_char_range_returns_none_for_no_hit_or_empty_query() {
        assert_eq!(match_char_range("api", "zzz"), None);
        assert_eq!(match_char_range("api", ""), None);
        assert_eq!(match_char_range("api", "   "), None);
    }

    #[test]
    fn match_char_range_counts_chars_not_bytes_for_multibyte_labels() {
        // "höhe-fix": the umlaut is two UTF-8 bytes but ONE char; "fix" starts
        // at char index 5, not byte index 6.
        assert_eq!(match_char_range("höhe-fix", "fix"), Some((5, 8)));
        // An emoji (single char here) before the hit shifts the range by one.
        assert_eq!(match_char_range("🦆 duck", "duck"), Some((2, 6)));
        // Matching THROUGH multi-byte chars works too.
        assert_eq!(match_char_range("日本語テスト", "語テ"), Some((2, 4)));
    }

    #[test]
    fn empty_query_matches_everything() {
        assert!(matches_session(Some("api"), Some("main"), Some("proj"), ""));
        assert!(matches_session(None, Some("main"), Some("proj"), "   "));
        assert!(matches_terminal("shell", None, "owner", "proj", ""));
    }

    #[test]
    fn matches_name_branch_and_project_case_insensitively() {
        // Title.
        assert!(matches_session(
            Some("API-Refactor"),
            Some("b"),
            Some("proj"),
            "refactor"
        ));
        // Branch (name falls back to branch, but branch is matched directly too).
        assert!(matches_session(
            None,
            Some("feature/login"),
            Some("proj"),
            "LOGIN"
        ));
        // Project name.
        assert!(matches_session(
            Some("x"),
            Some("b"),
            Some("demo-web"),
            "web"
        ));
        // Non-match.
        assert!(!matches_session(Some("x"), Some("b"), Some("proj"), "zzz"));
    }

    /// A standalone agent's row shows its FOLDER where an ordinary agent shows
    /// its project, so the folder joins the haystack: typing part of a path
    /// must find the agent, exactly as terminal searching already works.
    ///
    /// Shared vectors with the web twin in
    /// `crates/dux-web/web/src/lib/agentSearch.ts`.
    #[test]
    fn a_standalone_agents_folder_is_searchable() {
        // No branch, no project: the folder is the only location field it has.
        assert!(matches_session(
            Some("notes"),
            None,
            Some("~/work/scratch"),
            "scratch"
        ));
        assert!(matches_session(
            Some("notes"),
            None,
            Some("~/work/scratch"),
            "WORK"
        ));
        assert!(!matches_session(
            Some("notes"),
            None,
            Some("~/work/scratch"),
            "zzz"
        ));
    }

    #[test]
    fn provider_names_do_not_match() {
        // Provider names ("claude", "codex", ...) are too generic as search
        // terms, so an agent named nothing like the query must NOT surface
        // just because it runs that provider (providers are not a searched
        // field).
        assert!(!matches_session(
            Some("api"),
            Some("main"),
            Some("proj"),
            "codex"
        ));
    }

    /// A fixture repository: its host and `owner/repo`.
    type FixtureRepository = (String, String);
    /// A fixture pull request: its repository, number, hidden flag and
    /// own-repository flag.
    type FixturePullRequest = (FixtureRepository, u64, bool, bool);
    /// A fixture agent: id, title, branch, location, own repository and pull
    /// requests.
    type FixtureAgent = (
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<FixtureRepository>,
        Vec<FixturePullRequest>,
    );

    /// The agents of the shared search fixture.
    fn fixture_agents(parsed: &serde_json::Value) -> Vec<FixtureAgent> {
        let text = |value: &serde_json::Value| value.as_str().map(str::to_string);
        let repository = |value: &serde_json::Value| {
            (
                value["host"].as_str().expect("a host").to_string(),
                value["owner_repo"]
                    .as_str()
                    .expect("a repository")
                    .to_string(),
            )
        };
        parsed["agents"]
            .as_array()
            .expect("an agents array")
            .iter()
            .map(|agent| {
                let prs: Vec<_> = agent["prs"]
                    .as_array()
                    .expect("a prs array")
                    .iter()
                    .map(|pr| {
                        (
                            repository(pr),
                            pr["number"].as_u64().expect("a number"),
                            pr["hidden"].as_bool().expect("a hidden flag"),
                            pr["own_repo"].as_bool().expect("an own_repo flag"),
                        )
                    })
                    .collect();
                (
                    text(&agent["id"]).expect("an id"),
                    text(&agent["title"]),
                    text(&agent["branch"]),
                    text(&agent["location"]),
                    (!agent["own_repo"].is_null()).then(|| repository(&agent["own_repo"])),
                    prs,
                )
            })
            .collect()
    }

    /// Shared with `lib/agentSearch.test.ts`: both surfaces find the same
    /// agents for a query, list them in the same order, and give each row the
    /// same line saying what matched.
    #[test]
    fn the_shared_agent_search_fixture_holds() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/agent_search_cross_language.json");
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let parsed: serde_json::Value = serde_json::from_str(&source).expect("valid JSON");
        let agents = fixture_agents(&parsed);
        assert_eq!(
            parsed["reorder_refused"].as_str(),
            Some(REORDER_REFUSED_DURING_SEARCH)
        );
        let cases = parsed["cases"].as_array().expect("a cases array");
        assert!(!cases.is_empty(), "the fixture has lost its cases");
        let ids = |value: &serde_json::Value| -> Vec<String> {
            value
                .as_array()
                .expect("an id list")
                .iter()
                .map(|id| id.as_str().expect("an id").to_string())
                .collect()
        };
        for case in cases {
            let query = case["query"].as_str().expect("a query");
            let mut lines = serde_json::Map::new();
            let mut found: Vec<(AgentMatch, String)> = agents
                .iter()
                .filter_map(|(id, title, branch, location, own, prs)| {
                    let pull_requests: Vec<SearchPullRequest<'_>> = prs
                        .iter()
                        .map(
                            |((host, owner_repo), number, hidden, own)| SearchPullRequest {
                                repository: SearchRepository { host, owner_repo },
                                number: *number,
                                hidden: *hidden,
                                in_own_repository: *own,
                            },
                        )
                        .collect();
                    let fields = AgentSearchFields {
                        title: title.as_deref(),
                        branch_name: branch.as_deref(),
                        location: location.as_deref(),
                        own_repo: own
                            .as_ref()
                            .map(|(host, owner_repo)| SearchRepository { host, owner_repo }),
                        pull_requests: &pull_requests,
                    };
                    if let Some(line) = match_line(&fields, query) {
                        lines.insert(
                            id.clone(),
                            serde_json::json!({
                                "segments": line.prose.to_json(),
                                "highlight": [line.highlight.0, line.highlight.1],
                            }),
                        );
                    }
                    match_agent(&fields, query).map(|how| (how, id.clone()))
                })
                .collect();
            found.sort_by_key(|(how, _)| *how);
            let split = |kind: AgentMatch| -> Vec<String> {
                found
                    .iter()
                    .filter(|(how, _)| *how == kind)
                    .map(|(_, id)| id.clone())
                    .collect()
            };
            let what = case["what"].as_str().unwrap_or(query);
            assert_eq!(split(AgentMatch::Direct), ids(&case["first"]), "{what}");
            assert_eq!(
                split(AgentMatch::OnlyByPullRequestRepository),
                ids(&case["after"]),
                "{what}"
            );
            assert_eq!(
                serde_json::Value::Object(lines),
                case["lines"],
                "the lines for {what}"
            );
        }
    }

    #[test]
    fn terminal_matches_label_command_owner_project() {
        assert!(matches_terminal(
            "Terminal 2",
            Some("npm run dev"),
            "api-agent",
            "proj",
            "dev"
        ));
        assert!(matches_terminal(
            "Terminal 2",
            None,
            "api-agent",
            "proj",
            "agent"
        ));
        assert!(!matches_terminal(
            "Terminal 2",
            None,
            "api-agent",
            "proj",
            "zzz"
        ));
    }
}
