//! Target selection (`--local`, `--remote`, `DUX_REMOTE`, saved default, local)
//! and connection handshake over the local control socket or remote HTTP, with no fallback.

use std::fmt::Write as _;
use std::path::Path;

use serde::de::DeserializeOwned;

use super::remotes::{Remote, Remotes};
use super::transport::{
    HttpTransport, Method, ReplyHead, Request, Response, Transport, TransportError, UnixTransport,
};
use super::{API_VERSION, CliError, Exit};
use crate::lockfile::LockFileContents;
use crate::prose::Prose;
use crate::reload_signal::LockHolder;

/// The variable that names a remote for every command, unless `--local` or
/// `--remote` says otherwise.
pub const REMOTE_VARIABLE: &str = "DUX_REMOTE";

/// The dux a command talks to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// This machine's dux, over the control socket.
    Local,
    /// A saved remote, over HTTP.
    Remote {
        /// The remote's saved name.
        name: String,
        /// The saved remote.
        remote: Remote,
    },
}

/// Whether `--local` was given, which talks to this machine's dux whatever
/// else names a remote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalFlag {
    /// No `--local`: a remote may be named.
    Absent,
    /// `--local`: this machine's dux.
    Given,
}

/// The remote named by `flag`, `env` ([`REMOTE_VARIABLE`], empty naming nothing) or the
/// saved default, in that order; `None` with `--local` or when nothing names one.
pub fn selected_remote(
    flag: Option<&str>,
    local: LocalFlag,
    env: Option<&str>,
    default: Option<&str>,
) -> Option<String> {
    if local == LocalFlag::Given {
        return None;
    }
    flag.or(env.filter(|name| !name.is_empty()))
        .or(default)
        .map(str::to_string)
}

/// The target a command talks to. A remote name nothing is saved under
/// stops the command.
///
/// # Errors
///
/// Fails when the name the flag, the environment or the saved default gives is not a saved remote.
pub fn choose_target(
    flag: Option<&str>,
    local: LocalFlag,
    env: Option<&str>,
    remotes: &Remotes,
) -> Result<Target, CliError> {
    match selected_remote(flag, local, env, remotes.default.as_deref()) {
        None => Ok(Target::Local),
        Some(name) => {
            let remote = remotes.get(&name)?.clone();
            Ok(Target::Remote { name, remote })
        }
    }
}

#[derive(Debug)]
enum TargetLabel {
    /// This machine's own dux: lowercase mid-sentence, capitalized when opening a sentence.
    Local,
    /// A named remote: kept in the user's own casing everywhere.
    Remote(String),
}

impl TargetLabel {
    fn in_prompt(&self) -> &str {
        match self {
            Self::Local => "this machine's dux",
            Self::Remote(label) => label,
        }
    }

    fn as_subject(&self) -> &str {
        match self {
            Self::Local => "This machine's dux",
            Self::Remote(label) => label,
        }
    }

    /// A [`CliError`] whose sentence opens with [`Self::as_subject`] and ends
    /// with a full stop.
    fn error(&self, exit: Exit, predicate: impl std::fmt::Display) -> CliError {
        let mut message = format!("{} {predicate}", self.as_subject());
        let trimmed_len = message.trim_end().len();
        message.truncate(trimmed_len);
        if !message.ends_with(['.', '!', '?']) {
            message.push('.');
        }
        CliError::new(exit, message)
    }

    /// The reasonless answer's `sentence`, with the next step this machine's
    /// dux gives; a remote's sentence is left as it is.
    fn reasonless(&self, exit: Exit, sentence: String, next_step: &str) -> CliError {
        match self {
            Self::Local => CliError::new(exit, format!("{sentence} {next_step}")),
            Self::Remote(_) => CliError::new(exit, sentence),
        }
    }
}

/// A [`CliError`] about this machine's dux: the sentence opens with it and
/// ends with a full stop.
pub fn local_error(exit: Exit, predicate: impl std::fmt::Display) -> CliError {
    TargetLabel::Local.error(exit, predicate)
}

/// A dux that answered, ready for requests.
pub struct Client {
    transport: Box<dyn Transport>,
    token: Option<String>,
    target: TargetLabel,
    remote: Option<String>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// The same client, wording its replies as a dux on another machine: the
    /// wording is all that differs, so a test drives one stand-in for both.
    #[cfg(test)]
    pub(crate) fn wording_as_remote(mut self) -> Self {
        self.remote = Some("work".to_string());
        self
    }
}

/// Reach `target` and check that it speaks this client's API. `lock_path`
/// is this machine's `dux.lock`, read only for the local target.
///
/// # Errors
///
/// Fails when the target cannot be reached, needs a sign-in it does not have, or does not speak
/// this client's API.
pub fn connect(target: &Target, lock_path: &Path) -> Result<Client, CliError> {
    let client = match target {
        Target::Local => local_client(find_local(lock_path)?),
        Target::Remote { name, remote } => {
            let client = Client {
                transport: Box::new(HttpTransport::new(&remote.url, remote.plain_http())),
                token: remote.token.clone(),
                target: TargetLabel::Remote(format!("{name} ({})", remote.url)),
                remote: Some(name.clone()),
            };
            let status = client.check_sign_in(remote)?;
            client.check_api()?;
            if remote.instance.is_none()
                && let Some(instance) = status.instance
                && let Some(root) = lock_path.parent()
            {
                // Best-effort backfill of `instance` into `remotes.toml` beside `dux.lock`.
                let _ = Remotes::update(root, |saved| {
                    if let Some(entry) = saved.remotes.get_mut(name)
                        && entry.url == remote.url
                        && entry.instance.is_none()
                    {
                        entry.instance = Some(instance);
                    }
                    Ok(())
                });
            }
            return Ok(client);
        }
    };
    client.check_api()?;
    Ok(client)
}

#[derive(serde::Deserialize)]
pub(crate) struct AuthStatus {
    pub(crate) password_set: bool,
    pub(crate) required_here: bool,
    // Deserialized to verify the full `/api/v1/auth/status` shape, not read.
    #[serde(rename = "signed_in")]
    _signed_in: bool,
    /// The remote's instance id; absent from a dux too old to have one.
    #[serde(default)]
    pub(crate) instance: Option<String>,
}

/// Parses `/api/v1/auth/status`, distinguishing non-dux responses (without
/// echoing HTML/text bodies) from dux refusals and restart gateway pages.
pub(crate) fn read_auth_status(target: &str, reply: &Response) -> Result<AuthStatus, CliError> {
    let not_dux = || {
        CliError::new(
            Exit::Failed,
            append_said(
                format!(
                    "{target} answers, but not as dux (HTTP status {}).",
                    reply.status
                ),
                reply,
            ),
        )
    };
    if reply.status != 200 {
        if let Some(answered) = super::stated::Answered::read(reply) {
            return Err(refusal_for_reason(target, None, reply, &answered));
        }
        if matches!(reply.status, 502..=504) {
            return Err(CliError::new(
                Exit::NotRunning,
                reasonless_unavailable(target, reply),
            ));
        }
        // No dux route answers these without x-dux-reason.
        if matches!(reply.status, 401 | 404 | 405) {
            return Err(not_dux());
        }
        // HTML error pages indicate a proxy/gateway during restart.
        if String::from_utf8_lossy(&reply.body)
            .trim_start()
            .starts_with('<')
        {
            return Err(CliError::new(
                Exit::NotRunning,
                reasonless_unavailable(target, reply),
            ));
        }
        return Err(CliError::new(
            Exit::Failed,
            reasonless_sentence(target, reply),
        ));
    }
    serde_json::from_slice(&reply.body).map_err(|_| not_dux())
}

/// The dux on this machine, ready for requests; `None` when the lock is free. A dux that
/// holds the lock but does not answer is an error, never worked around.
///
/// # Errors
///
/// Fails when a dux holds the lock but does not answer, or does not speak this client's API.
pub fn connect_local_if_running(lock_path: &Path) -> Result<Option<Client>, CliError> {
    let Some(transport) = find_running_local(lock_path)? else {
        return Ok(None);
    };
    let client = local_client(transport);
    client.check_api()?;
    Ok(Some(client))
}

fn local_client(transport: UnixTransport) -> Client {
    Client {
        transport: Box::new(transport),
        token: None,
        target: TargetLabel::Local,
        remote: None,
    }
}

fn find_local(lock_path: &Path) -> Result<UnixTransport, CliError> {
    find_running_local(lock_path)?.ok_or_else(|| {
        local_error(
            Exit::NotRunning,
            Prose::new()
                .text("isn't running. Start it with ")
                .name("dux")
                .text(" or ")
                .name("dux server")
                .text(", then try again")
                .plain(),
        )
    })
}

// Deadline for a starting dux to write its control socket path after taking the lock.
const STARTING_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

const STARTING_POLL: std::time::Duration = std::time::Duration::from_millis(50);

fn find_running_local(lock_path: &Path) -> Result<Option<UnixTransport>, CliError> {
    let read =
        || std::fs::read_to_string(lock_path).map_or_default(|text| LockFileContents::parse(&text));
    let says_nothing = |lock: &LockFileContents| {
        lock.control_socket.is_none()
            && lock.control_socket_unavailable.is_none()
            && !lock.config_edit
    };
    let mut lock = read();
    if says_nothing(&lock)
        && matches!(
            crate::reload_signal::lock_holder(lock_path),
            LockHolder::Held(_)
        )
    {
        let until = std::time::Instant::now() + STARTING_WAIT;
        while says_nothing(&lock) && std::time::Instant::now() < until {
            std::thread::sleep(STARTING_POLL);
            lock = read();
        }
    }
    if let Some(socket) = lock.control_socket.clone() {
        let transport = UnixTransport::new(socket);
        if transport.answers() {
            return Ok(Some(transport));
        }
    }
    let not_running = |predicate: String| local_error(Exit::NotRunning, predicate);
    match crate::reload_signal::lock_holder(lock_path) {
        LockHolder::Free => Ok(None),
        LockHolder::Held(pid) => {
            let lock = read();
            if lock.config_edit {
                return Err(local_error(
                    Exit::Refused,
                    Prose::new()
                        .text(format!(
                            "is stopped, and another dux command (PID {pid}) is editing "
                        ))
                        .name("config.toml")
                        .text(". Try again when it finishes")
                        .plain(),
                ));
            }
            match (lock.control_socket_unavailable, lock.control_socket) {
                (Some(reason), _) => Err(not_running(format!(
                    "(PID {pid}) is running without a control socket: {}. Fix that and restart \
                     it, then try again",
                    reason.trim_end_matches('.')
                ))),
                (None, None) => Err(not_running(format!(
                    "(PID {pid}) is still starting and has not opened its control socket yet. \
                     Try again in a moment"
                ))),
                (None, Some(_)) => Err(not_running(format!(
                    "(PID {pid}) is running but does not answer on its control socket. Restart \
                     it, then try again"
                ))),
            }
        }
        LockHolder::Unknown(reason) => Err(not_running(format!(
            "may be running, but that could not be checked: {}. Check that this user can read \
             that file, then try again",
            reason.trim_end_matches('.')
        ))),
    }
}

impl Client {
    /// Where a confirmation prompt says the change happens: "on" and the dux
    /// this client talks to.
    pub fn on_target(&self) -> String {
        format!("on {}", self.target.in_prompt())
    }

    /// The dux this client talks to, as a sentence opens with it: capitalized
    /// for this machine's own dux, and the remote's own label for a remote.
    pub(crate) fn subject(&self) -> &str {
        self.target.as_subject()
    }

    /// Build a [`CliError`] whose sentence opens with [`Self::subject`] and
    /// ends with a full stop.
    pub(crate) fn error(&self, exit: Exit, predicate: impl std::fmt::Display) -> CliError {
        self.target.error(exit, predicate)
    }

    /// The saved remote's name, when the target is one.
    pub fn remote_name(&self) -> Option<&str> {
        self.remote.as_deref()
    }

    /// Sends `request` with this client's token; returns any HTTP status, or
    /// [`Exit::NotRunning`] / [`Exit::Unknown`] when no reply arrives.
    ///
    /// # Errors
    ///
    /// Fails when no reply arrives.
    pub fn send(&self, mut request: Request) -> Result<Response, CliError> {
        request.bearer.clone_from(&self.token);
        self.transport
            .send(&request)
            .map_err(|error| self.no_reply(request.method, &error))
    }

    /// [`Self::send`] without mapping a missing reply, for a caller that
    /// retries one.
    ///
    /// # Errors
    ///
    /// Fails when no whole reply arrives, as the transport reports it.
    pub fn try_send(&self, mut request: Request) -> Result<Response, TransportError> {
        request.bearer.clone_from(&self.token);
        self.transport.send(&request)
    }

    /// [`Transport::stream`] with this client's sign-in: `request`'s reply
    /// handed to `on_body` as it arrives, with its status and headers. A cut
    /// stream is [`Exit::NotRunning`].
    ///
    /// # Errors
    ///
    /// Fails with [`Exit::NotRunning`] when the dux cannot be reached or the stream is cut.
    pub fn stream(
        &self,
        mut request: Request,
        on_body: &mut dyn FnMut(&ReplyHead, &[u8]) -> std::ops::ControlFlow<()>,
    ) -> Result<(), CliError> {
        request.bearer.clone_from(&self.token);
        self.transport
            .stream(&request, on_body)
            .map_err(|error| self.no_reply(request.method, &error))
    }

    /// The error for a `method` request that got no reply. A change that was
    /// sent may have been made, so how it ended is unknown.
    pub(crate) fn no_reply(&self, method: Method, error: &TransportError) -> CliError {
        match error {
            TransportError::Refused(why) => CliError::new(Exit::Failed, why.clone()),
            TransportError::NotOwner(why) => self.error(
                Exit::NotRunning,
                format!(
                    "could not be asked: {why}. Check which user runs the dux serving it, then \
                     try again."
                ),
            ),
            TransportError::DroppedAfterSend(why) if method != Method::Get => self.error(
                Exit::Unknown,
                format!(
                    "stopped answering after the change was sent, so whether it was made is \
                     unknown: {why}\nCheck before running it again."
                ),
            ),
            TransportError::Unreachable(_)
            | TransportError::Dropped(_)
            | TransportError::DroppedAfterSend(_) => self.error(
                Exit::NotRunning,
                format!("does not answer: {error}. Check that it is running, then try again."),
            ),
        }
    }

    /// GET `path` and read its JSON; any status but 200 is the dux's refusal.
    ///
    /// # Errors
    ///
    /// Fails when the dux cannot be reached, answers with anything but 200, or sends a body that is
    /// not the expected JSON.
    pub fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, CliError> {
        let reply = self.send(Request::get(path))?;
        if reply.status != 200 {
            return Err(self.refusal(&reply));
        }
        self.parse(&reply)
    }

    /// `reply`'s body as `T`.
    ///
    /// # Errors
    ///
    /// Fails when the body is not the expected JSON.
    pub fn parse<T: DeserializeOwned>(&self, reply: &Response) -> Result<T, CliError> {
        serde_json::from_slice(&reply.body).map_err(|error| {
            self.error(
                Exit::Failed,
                format!(
                    "answered something this client cannot read: {error}. Check that both run the \
                     same dux version, then try again."
                ),
            )
        })
    }

    /// The error a non-success reply means: decided from `x-dux-reason` when
    /// present, else from the HTTP status alone as an answer that did not come
    /// from dux's routes.
    pub fn refusal(&self, reply: &Response) -> CliError {
        let subject = self.subject();
        if let Some(answered) = super::stated::Answered::read(reply) {
            return refusal_for_reason(subject, self.remote.as_deref(), reply, &answered);
        }
        if reply.status == 401
            && let Some(name) = &self.remote
        {
            return login_needed(name);
        }
        if let Some(sentence) = reasonless_not_found(subject, self.remote.as_deref(), reply) {
            return CliError::new(Exit::Failed, sentence);
        }
        if matches!(reply.status, 502..=504) {
            return self.target.reasonless(
                Exit::NotRunning,
                reasonless_unavailable(subject, reply),
                "Check that it is running, then try again.",
            );
        }
        self.target.reasonless(
            Exit::Failed,
            reasonless_sentence(subject, reply),
            "Check its log for why, then try again.",
        )
    }

    /// Whether `reply` carries `Reason::Changed`.
    pub(crate) fn changed_refusal(reply: &Response) -> bool {
        super::stated::Answered::read(reply)
            .is_some_and(|answered| answered.reason == crate::answer::Reason::Changed)
    }

    fn check_sign_in(&self, remote: &Remote) -> Result<AuthStatus, CliError> {
        // Deliberately bypasses `self.send` so the bearer token is not sent until
        // `/api/v1/auth/status` confirms the remote's `instance`.
        let reply = self
            .transport
            .send(&Request::get("/api/v1/auth/status"))
            .map_err(|error| self.no_reply(Method::Get, &error))?;
        let status = read_auth_status(self.subject(), &reply)?;
        if let (Some(name), Some(known)) = (&self.remote, &remote.instance) {
            let why = match &status.instance {
                Some(now) if now == known => None,
                Some(_) => Some("is now a different dux than the one this remote signed in to"),
                None => Some(
                    "does not say which dux it is, so it cannot be told apart from a different one",
                ),
            };
            if let Some(why) = why {
                return Err(self.error(
                    Exit::Failed,
                    crate::prose::Prose::new()
                        .text(format!("{why}\nRun "))
                        .quoted(format!("dux remote login {name}"))
                        .text(" to use it.")
                        .plain(),
                ));
            }
        }
        match (&self.remote, status.required_here, &self.token) {
            (Some(name), true, None) => Err(login_needed(name)),
            _ => Ok(status),
        }
    }

    fn check_api(&self) -> Result<(), CliError> {
        #[derive(serde::Deserialize)]
        struct Build {
            version: String,
            #[serde(default)]
            api: Option<u64>,
        }
        let build: Build = self.get_json("/api/v1/build")?;
        if build.api == Some(API_VERSION) {
            return Ok(());
        }
        let theirs = match build.api {
            Some(api) => format!("API version {api}"),
            None => "a different API version".to_string(),
        };
        Err(self.error(
            Exit::Failed,
            format!(
                "runs dux {}, which speaks {theirs}, and this command line is dux {}, which \
                 speaks API version {API_VERSION}; run the same dux version on both.",
                build.version,
                crate::display_version()
            ),
        ))
    }
}

fn attached_blockers(reply: &Response) -> Option<Vec<crate::attachments::Blocker>> {
    #[derive(serde::Deserialize)]
    struct Refusal {
        blockers: Vec<crate::attachments::Blocker>,
    }
    let refusal: Refusal = serde_json::from_slice(&reply.body).ok()?;
    Some(refusal.blockers)
}

/// The sentence for an agent whose branch already exists, from the
/// `existing_branch` an answer carries.
fn existing_branch(reply: &Response) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Existing {
        name: String,
        location: String,
    }
    #[derive(serde::Deserialize)]
    struct Refusal {
        existing_branch: Existing,
    }
    let Refusal { existing_branch } = serde_json::from_slice(&reply.body).ok()?;
    let name = dux_quoted(&existing_branch.name)?;
    let location = dux_quoted(&existing_branch.location)?;
    Some(format!(
        "A branch named {name} already exists ({location}); add --existing-branch to create the \
         agent on it, or pick another --name"
    ))
}

fn attached(blockers: &[crate::attachments::Blocker]) -> CliError {
    let mut message = format!("{}:\n", crate::attachments::in_the_way_lead(blockers));
    for blocker in blockers {
        let _ = writeln!(message, "  {}", blocker.describe());
    }
    let _ = write!(
        message,
        "Nothing was changed. {}, or add --dangerously-ignore-connected to go ahead anyway.",
        crate::attachments::in_the_way_advice(blockers, crate::attachments::AskedFrom::CommandLine,)
    );
    CliError::new(Exit::Refused, message)
}

fn driven(sentence: &str) -> CliError {
    CliError::new(
        Exit::Refused,
        format!(
            "{sentence}\nThe command line cannot take over. Add --dangerously-ignore-connected \
             to make the change anyway."
        ),
    )
}

fn login_needed(name: &str) -> CliError {
    CliError::new(
        Exit::PasswordNeeded,
        crate::prose::Prose::new()
            .text(format!("{name} asks for its password; run "))
            .quoted(format!("dux remote login {name}"))
            .plain(),
    )
}

/// The error a reply whose reason is `answered.reason` means.
pub(crate) fn refusal_for_reason(
    target: &str,
    remote: Option<&str>,
    reply: &Response,
    answered: &super::stated::Answered,
) -> CliError {
    use crate::answer::Reason;
    let sentence = || match remote {
        Some(_) => reply_sentence(reply),
        None => local_reply_sentence(reply),
    };
    let exit = match answered.reason {
        Reason::AuthRequired => {
            return match remote {
                Some(name) => login_needed(name),
                None => CliError::new(Exit::Failed, sentence()),
            };
        }
        Reason::Attached => {
            return match attached_blockers(reply) {
                Some(blockers) => attached(&blockers),
                None => CliError::new(Exit::Refused, sentence()),
            };
        }
        Reason::ExistingBranch => {
            return match existing_branch(reply) {
                Some(message) => CliError::new(Exit::Refused, message),
                None => CliError::new(Exit::Refused, sentence()),
            };
        }
        Reason::Driven => return driven(&sentence()),
        Reason::RateLimited => {
            return rate_limited_error(remote.unwrap_or(target), reply);
        }
        Reason::NotSent if answered.done.is_empty() => Exit::NotRunning,
        Reason::NoAnswer => Exit::Unknown,
        Reason::InTheWay | Reason::CreateInFlight | Reason::Changed | Reason::AtCapacity => {
            Exit::Refused
        }
        Reason::Invalid
        | Reason::WrongPassword
        | Reason::Blocked
        | Reason::Forbidden
        | Reason::Unknown
        | Reason::TooLarge
        | Reason::Refused
        | Reason::Unmappable
        | Reason::Failed
        | Reason::HalfSaved
        | Reason::NotSent
        | Reason::Unavailable
        | Reason::AuthConfigInvalid => Exit::Failed,
    };
    let message = answered.sentence(target).unwrap_or_else(sentence);
    CliError::new(exit, message)
}

pub(crate) fn rate_limited_error(who: &str, reply: &Response) -> CliError {
    let said = serde_json::from_slice::<serde_json::Value>(&reply.body)
        .ok()
        .and_then(|json| {
            json.get("message")?
                .as_str()
                .filter(|s| !s.is_empty())
                .and_then(dux_quoted)
        });
    let message = said.unwrap_or_else(|| {
        let wait = match reply
            .header("retry-after")
            .and_then(|seconds| seconds.trim().parse::<u64>().ok())
        {
            Some(1) => "1 second".to_string(),
            Some(seconds) => format!("{seconds} seconds"),
            None => "a moment".to_string(),
        };
        format!("{who} has had too many sign-in attempts; wait {wait}, then try again.")
    });
    CliError::new(Exit::Refused, message)
}

fn coded_sentence(code: &str, json: &serde_json::Value) -> Option<String> {
    match code {
        "blocked" => Some(
            "dux refuses requests from this address. Remove it from [server.auth] \
             blocked_addresses in config.toml and reload."
                .to_string(),
        ),
        "auth_config_invalid" => {
            let detail = json
                .get("detail")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().trim_end_matches('.').trim_end())
                .filter(|s| !s.is_empty())
                .and_then(dux_quoted);
            Some(match detail {
                Some(detail) => format!(
                    "Sign-in is misconfigured on the server: {detail}. Fix [server.auth] in \
                     config.toml and reload."
                ),
                None => "Sign-in is misconfigured on the server. Fix [server.auth] in \
                         config.toml and reload."
                    .to_string(),
            })
        }
        "auth_required" => Some("A valid sign-in is required.".to_string()),
        "wrong_password" => Some("That password is not right.".to_string()),
        "no_password" => {
            Some("No password is set on this dux, so there is nothing to sign in to.".to_string())
        }
        _ => None,
    }
}

/// Upper bound in characters for quoting a body that came from no dux (one with
/// no `x-dux-reason`), which is quoted whole or replaced by the HTTP status.
const MAX_QUOTED_BODY_CHARS: usize = 200;

/// Upper bound in characters for quoting a sentence from another dux's reply: one
/// longer than this is cut at the bound and ends with an ellipsis.
const MAX_QUOTED_SENTENCE_CHARS: usize = 1_000;

/// `text` as a body that came from no dux is quoted: bidi controls stripped,
/// and `None` for anything longer than `limit` characters or holding a control
/// character.
fn quotable(text: &str, limit: usize) -> Option<String> {
    let trimmed = crate::bidi::strip_bidi_controls(text.trim());
    (trimmed.chars().count() <= limit && !trimmed.chars().any(char::is_control)).then_some(trimmed)
}

/// `text` as a sentence from another dux is quoted: bidi controls removed, any
/// run of line breaks folded into a single space, cut at the dux limit and ending
/// with an ellipsis when it was longer, and `None` for anything holding another
/// control character.
pub(crate) fn dux_quoted(text: &str) -> Option<String> {
    let stripped = crate::bidi::strip_bidi_controls(text.trim());
    let mut folded = String::with_capacity(stripped.len());
    let mut in_breaks = false;
    for ch in stripped.chars() {
        // U+2028 and U+2029 are line breaks to a terminal but not controls.
        if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
            if !in_breaks {
                folded.push(' ');
                in_breaks = true;
            }
        } else {
            folded.push(ch);
            in_breaks = false;
        }
    }
    if folded.chars().any(char::is_control) {
        return None;
    }
    let longer = folded.chars().count() > MAX_QUOTED_SENTENCE_CHARS;
    let mut cut: String = folded.chars().take(MAX_QUOTED_SENTENCE_CHARS).collect();
    if longer {
        cut.push('…');
    }
    (!cut.is_empty()).then_some(cut)
}

/// A reply's body as text, `None` for HTML and for raw JSON other than an
/// object with a `message`; an empty body is empty text.
fn plain_body(reply: &Response) -> Option<String> {
    if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&reply.body) {
        return json
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::to_string);
    }
    let text = String::from_utf8_lossy(&reply.body).trim().to_string();
    if text.starts_with('<') || text.starts_with('{') || text.starts_with('[') {
        return None;
    }
    Some(text)
}

/// A short single-line plain sentence from a non-dux reply, when the other side
/// sent one rather than HTML, raw JSON, or a multi-line dump.
fn short_plain_quote(reply: &Response) -> Option<String> {
    quotable(&plain_body(reply)?, MAX_QUOTED_BODY_CHARS).filter(|trimmed| !trimmed.is_empty())
}

/// A plain sentence from another dux's reply, quoted by the dux limits rather
/// than the short one a body that came from no dux gets.
fn dux_plain_quote(reply: &Response) -> Option<String> {
    dux_quoted(&plain_body(reply)?)
}

pub(crate) fn append_said(sentence: String, reply: &Response) -> String {
    match short_plain_quote(reply) {
        // quote-ok: the quoted words are what the remote answered, not a name.
        Some(said) => format!("{sentence} It said: \"{}\".", said.trim_end_matches('.')),
        None => sentence,
    }
}

pub(crate) fn reasonless_unavailable(subject: &str, reply: &Response) -> String {
    append_said(
        format!("{subject} does not answer: HTTP status {}.", reply.status),
        reply,
    )
}

pub(crate) fn reasonless_not_found(
    subject: &str,
    remote: Option<&str>,
    reply: &Response,
) -> Option<String> {
    if reply.status != 404 {
        return None;
    }
    if remote.is_some() {
        let opening = append_said(
            format!(
                "{subject} answered with HTTP status 404 and no dux reason; the address may not \
                 be a dux, or it may be an older one."
            ),
            reply,
        );
        Some(format!(
            "{opening} Check the remote's URL or update that dux, then try again."
        ))
    } else {
        let opening = append_said(
            format!(
                "{subject} answered with HTTP status 404 and no dux reason; it may be an older \
                 dux."
            ),
            reply,
        );
        Some(format!("{opening} Update and restart dux, then try again."))
    }
}

/// The sentence a reasonless non-2xx reply carries: always names `subject` and
/// the HTTP status, quoting a short plain message from the other side after dux's.
pub(crate) fn reasonless_sentence(subject: &str, reply: &Response) -> String {
    append_said(
        format!("{subject} answered with HTTP status {}.", reply.status),
        reply,
    )
}

/// Who wrote a reply's body: another dux, quoted on its own terms by
/// [`dux_quoted`], or this machine's own, whose whole sentence is kept.
#[derive(Clone, Copy)]
enum Quoting {
    /// Another dux: one plain line up to the dux limit, or the HTTP status.
    Foreign,
    /// This machine's own dux: its sentence is kept whole.
    Own,
}

/// The sentence a refusal from another dux carries: a JSON `message`, a known
/// auth `error` code, the raw `error` token, plain text, or the status alone.
pub(crate) fn reply_sentence(reply: &Response) -> String {
    reply_sentence_with(reply, Quoting::Foreign)
}

/// The sentence for this machine's own dux: dux wrote the body, so a long or
/// multi-line sentence is kept whole rather than read as a foreign quote.
pub(super) fn local_reply_sentence(reply: &Response) -> String {
    reply_sentence_with(reply, Quoting::Own)
}

fn reply_sentence_with(reply: &Response, quoting: Quoting) -> String {
    let status = || format!("dux answered with HTTP status {}", reply.status);
    if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&reply.body) {
        let message = json.get("message").and_then(|v| v.as_str());
        match quoting {
            Quoting::Foreign => {
                if let Some(message) = message.filter(|s| !s.is_empty()) {
                    // A sentence dux wrote but the command line will not print
                    // falls back to the status, never to its error token.
                    return dux_quoted(message).unwrap_or_else(status);
                }
            }
            Quoting::Own => {
                if let Some(message) = message.filter(|s| !s.is_empty()) {
                    return message.to_string();
                }
            }
        }
        if let Some(code) = json.get("error").and_then(|v| v.as_str()) {
            if let Some(sentence) = coded_sentence(code, &json) {
                return sentence;
            }
            return match quoting {
                Quoting::Foreign => dux_quoted(code).unwrap_or_else(status),
                Quoting::Own => code.to_string(),
            };
        }
    }
    match quoting {
        Quoting::Foreign => dux_plain_quote(reply).unwrap_or_else(status),
        Quoting::Own => {
            let text = String::from_utf8_lossy(&reply.body).trim().to_string();
            if text.is_empty() { status() } else { text }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::test_server::{FakeDux, Reply, private_dir};

    const BUILD: &str = r#"{"version":"v1.2.3","process":"p","api":1}"#;

    fn local_dux(dir: &Path) -> (FakeDux, crate::lockfile::SingleInstanceLock) {
        let socket = dir.join("dux.sock");
        let fake = FakeDux::unix(&socket, |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            _ => Reply::json(404, "{}"),
        });
        let lock = crate::lockfile::SingleInstanceLock::acquire(&dir.join("dux.lock")).unwrap();
        let text = std::fs::read_to_string(dir.join("dux.lock")).unwrap();
        std::fs::write(
            dir.join("dux.lock"),
            format!("{text}control-socket={}\n", socket.display()),
        )
        .unwrap();
        (fake, lock)
    }

    #[test]
    fn the_target_is_local_then_remote_then_variable_then_default() {
        assert_eq!(
            selected_remote(Some("a"), LocalFlag::Absent, Some("b"), Some("c")).as_deref(),
            Some("a")
        );
        assert_eq!(
            selected_remote(None, LocalFlag::Absent, Some("b"), Some("c")).as_deref(),
            Some("b")
        );
        assert_eq!(
            selected_remote(None, LocalFlag::Absent, Some(""), Some("c")).as_deref(),
            Some("c")
        );
        assert_eq!(selected_remote(None, LocalFlag::Absent, None, None), None);
        assert_eq!(
            selected_remote(None, LocalFlag::Given, Some("b"), Some("c")),
            None
        );

        let unknown = choose_target(
            Some("nowhere"),
            LocalFlag::Absent,
            None,
            &Remotes::default(),
        )
        .unwrap_err();
        assert_eq!(unknown.exit, Exit::Usage);
        assert!(unknown.message.contains("nowhere"));
    }

    #[test]
    fn with_the_lock_free_dux_is_not_running_and_the_database_is_never_created() {
        let dir = private_dir();
        let error = connect(&Target::Local, &dir.path().join("dux.lock")).unwrap_err();
        assert_eq!(error.exit, Exit::NotRunning);
        assert_eq!(
            error.message,
            "This machine's dux isn't running. Start it with dux or dux server, then try again."
        );
        // A lock file left by a dux that exited, naming a socket nobody serves.
        std::fs::write(
            dir.path().join("dux.lock"),
            format!(
                "999999\ncontrol-socket={}\n",
                dir.path().join("gone.sock").display()
            ),
        )
        .unwrap();
        let error = connect(&Target::Local, &dir.path().join("dux.lock")).unwrap_err();
        assert_eq!(error.exit, Exit::NotRunning);
        assert!(
            error
                .message
                .starts_with("This machine's dux isn't running"),
            "{}",
            error.message
        );
        assert!(!dir.path().join("sessions.sqlite3").exists());
    }

    #[test]
    fn a_lock_that_cannot_be_checked_says_what_to_do() {
        use std::os::unix::fs::PermissionsExt;
        let dir = private_dir();
        let lock_path = dir.path().join("dux.lock");
        std::fs::write(&lock_path, "1\n").unwrap();
        std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&lock_path).is_ok() {
            // Running as a user every file opens for.
            return;
        }
        let error = connect(&Target::Local, &lock_path).unwrap_err();
        assert_eq!(error.exit, Exit::NotRunning);
        assert!(
            error.message.starts_with(&format!(
                "This machine's dux may be running, but that could not be checked: could not \
                 open {}: ",
                lock_path.display()
            )),
            "{}",
            error.message
        );
        assert!(
            error
                .message
                .ends_with(". Check that this user can read that file, then try again."),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_lock_held_by_a_config_edit_says_so_at_once() {
        let dir = private_dir();
        let lock_path = dir.path().join("dux.lock");
        let mut lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        lock.mark_config_edit();
        let pid = std::process::id();
        let asked = std::time::Instant::now();
        let error = connect(&Target::Local, &lock_path).unwrap_err();
        assert!(
            asked.elapsed() < std::time::Duration::from_secs(1),
            "{:?}",
            asked.elapsed()
        );
        assert_eq!(error.exit, Exit::Refused);
        assert_eq!(
            error.message,
            format!(
                "This machine's dux is stopped, and another dux command (PID {pid}) is editing \
                 config.toml. Try again when it finishes."
            )
        );
    }

    #[test]
    fn a_held_lock_with_no_socket_says_why() {
        let dir = private_dir();
        let lock_path = dir.path().join("dux.lock");
        let mut lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        let pid = std::process::id();

        // Held, with no word about a socket yet: dux is still starting. The
        // client waits a little for the line, then says so.
        let asked = std::time::Instant::now();
        let error = connect(&Target::Local, &lock_path).unwrap_err();
        assert_eq!(error.exit, Exit::NotRunning);
        assert_eq!(
            error.message,
            format!(
                "This machine's dux (PID {pid}) is still starting and has not opened its control \
                 socket yet. Try again in a moment."
            )
        );
        let waited = asked.elapsed();
        assert!(
            waited >= std::time::Duration::from_millis(1900)
                && waited < std::time::Duration::from_secs(4),
            "{waited:?}"
        );

        // The line arriving within that wait is used.
        let socket = dir.path().join("dux.sock");
        let _fake = FakeDux::unix(&socket, |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            _ => Reply::json(404, "{}"),
        });
        let writer = {
            let lock_path = lock_path.clone();
            let socket = socket.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(500));
                std::fs::write(
                    &lock_path,
                    format!("{pid}\ncontrol-socket={}\n", socket.display()),
                )
                .unwrap();
            })
        };
        assert!(connect(&Target::Local, &lock_path).is_ok());
        writer.join().unwrap();
        std::fs::write(&lock_path, format!("{pid}\n")).unwrap();

        let too_long = dir.path().join("x".repeat(120)).join("dux.sock");
        let _ = lock.open_control_socket(&too_long);
        let error = connect(&Target::Local, &lock_path).unwrap_err();
        assert_eq!(error.exit, Exit::NotRunning);
        assert!(
            error.message.starts_with(&format!(
                "This machine's dux (PID {pid}) is running without a control socket: "
            )),
            "{}",
            error.message
        );
        assert!(
            error
                .message
                .ends_with(". Fix that and restart it, then try again."),
            "{}",
            error.message
        );
        assert!(
            error.message.len()
                > "This machine's dux (PID 1) is running without a control socket: . Fix that \
                   and restart it, then try again."
                    .len()
                    + 3
        );
    }

    #[test]
    fn an_unreachable_remote_never_falls_back_to_the_local_dux() {
        let dir = private_dir();
        let (local, _lock) = local_dux(dir.path());
        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let mut remotes = Remotes::default();
        remotes
            .add(
                "far",
                &format!("http://{closed}"),
                crate::client::remotes::PlainHttp::SafeNetworksOnly,
            )
            .unwrap();
        remotes.set_default(Some("far")).unwrap();
        let lock_path = dir.path().join("dux.lock");

        let by_default = choose_target(None, LocalFlag::Absent, None, &remotes).unwrap();
        let error = connect(&by_default, &lock_path).unwrap_err();
        assert_eq!(error.exit, Exit::NotRunning);
        assert!(error.message.contains("far"), "{}", error.message);
        let error = connect(
            &choose_target(Some("far"), LocalFlag::Absent, None, &remotes).unwrap(),
            &lock_path,
        )
        .unwrap_err();
        assert_eq!(error.exit, Exit::NotRunning);
        assert!(
            local.seen().is_empty(),
            "the local socket was never contacted"
        );

        let client = connect(
            &choose_target(None, LocalFlag::Given, None, &remotes).unwrap(),
            &lock_path,
        )
        .expect("--local reaches the local dux whatever the default says");
        assert_eq!(client.on_target(), "on this machine's dux");
        assert_eq!(local.seen().len(), 1);
    }

    #[test]
    fn a_remote_that_asks_for_a_password_needs_a_sign_in_and_one_that_does_not_needs_none() {
        let serve = |required: bool| {
            FakeDux::tcp(move |seen| match seen.path.as_str() {
                "/api/v1/auth/status" => Reply::json(
                    200,
                    &format!(
                        r#"{{"password_set":true,"required_here":{required},"signed_in":false}}"#
                    ),
                ),
                "/api/v1/build" if required && seen.header("authorization").is_none() => {
                    Reply::json(401, r#"{"error":"auth_required"}"#)
                }
                "/api/v1/build" => Reply::json(200, BUILD),
                _ => Reply::json(404, "{}"),
            })
        };
        let lock = Path::new("/nonexistent/dux.lock");
        let remote = |addr: std::net::SocketAddr, token: Option<&str>| Target::Remote {
            name: "work".into(),
            remote: Remote {
                url: format!("http://{addr}"),
                insecure: false,
                token: token.map(str::to_string),
                instance: None,
            },
        };

        let (_open, open_addr) = serve(false);
        connect(&remote(open_addr, None), lock).expect("no password asked, no sign-in needed");

        let (guarded, guarded_addr) = serve(true);
        let error = connect(&remote(guarded_addr, None), lock).unwrap_err();
        assert_eq!(error.exit, Exit::PasswordNeeded);
        assert_eq!(
            error.message,
            "work asks for its password; run \"dux remote login work\""
        );
        assert_eq!(guarded.seen().len(), 1, "it stops before any other request");

        connect(&remote(guarded_addr, Some("t0k")), lock).expect("a held token is sent");
        assert_eq!(
            guarded.seen().last().unwrap().header("authorization"),
            Some("Bearer t0k")
        );
    }

    #[test]
    fn a_dux_that_does_not_say_which_it_is_is_not_taken_for_the_pinned_one() {
        let (unnamed, addr) = FakeDux::tcp(|seen| match seen.path.as_str() {
            "/api/v1/auth/status" => Reply::json(
                200,
                r#"{"password_set":true,"required_here":true,"signed_in":false}"#,
            ),
            "/api/v1/build" => Reply::json(200, BUILD),
            _ => Reply::json(404, "{}"),
        });
        let dir = private_dir();
        let target = Target::Remote {
            name: "work".into(),
            remote: Remote {
                url: format!("http://{addr}"),
                insecure: false,
                token: Some("t0k".into()),
                instance: Some("a".into()),
            },
        };
        let error = connect(&target, &dir.path().join("dux.lock")).unwrap_err();
        assert_eq!(
            error.message,
            format!(
                "work (http://{addr}) does not say which dux it is, so it cannot be told apart \
                 from a different one\nRun \"dux remote login work\" to use it."
            )
        );
        assert!(
            unnamed
                .seen()
                .iter()
                .all(|seen| seen.header("authorization").is_none())
        );
    }

    #[test]
    fn a_different_dux_or_something_that_is_not_dux_is_named_and_an_old_remote_adopts_its_dux() {
        let serve = |status: u16, content_type: &'static str, body: String| {
            FakeDux::tcp(move |seen| match seen.path.as_str() {
                "/api/v1/auth/status" => Reply::Raw(format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: {content_type}\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )),
                "/api/v1/build" => Reply::json(200, BUILD),
                _ => Reply::json(404, "{}"),
            })
        };
        let dux_status = |instance: &str| {
            format!(
                r#"{{"password_set":true,"required_here":true,"signed_in":false,"instance":"{instance}"}}"#
            )
        };
        let dir = private_dir();
        let lock = dir.path().join("dux.lock");
        let remote = |addr: std::net::SocketAddr, instance: Option<&str>| Target::Remote {
            name: "work".into(),
            remote: Remote {
                url: format!("http://{addr}"),
                insecure: false,
                token: Some("t0k".into()),
                instance: instance.map(str::to_string),
            },
        };

        // Another dux, with a password, where the signed-in one was: said
        // before the password is asked about.
        let (other, other_addr) = serve(200, "application/json", dux_status("b"));
        let error = connect(&remote(other_addr, Some("a")), &lock).unwrap_err();
        assert_eq!(
            error.message,
            format!(
                "work (http://{other_addr}) is now a different dux than the one this remote \
                 signed in to\nRun \"dux remote login work\" to use it."
            )
        );

        // Something that is not dux: its page is never printed, and a short
        // plain sentence is quoted after dux's own sentence.
        for (status, content_type, body, want_quote) in [
            (200, "text/html", "<html><body>hello</body></html>", None),
            (200, "application/json", "{}", None),
            (
                404,
                "text/html",
                "<html><body>Not Found</body></html>",
                None,
            ),
            (
                401,
                "text/plain",
                "Unauthorized",
                Some(" It said: \"Unauthorized\"."),
            ),
        ] {
            let (_foreign, addr) = serve(status, content_type, body.to_string());
            let error = connect(&remote(addr, Some("a")), &lock).unwrap_err();
            let want = format!(
                "work (http://{addr}) answers, but not as dux (HTTP status {status}).{}",
                want_quote.unwrap_or("")
            );
            assert_eq!(error.message, want, "{status} {body}");
        }

        // A gateway's page while dux restarts behind it is a dux that does not
        // answer yet, not a stranger.
        let (_gateway, gateway_addr) = serve(
            502,
            "text/html",
            "<html><body>Bad Gateway</body></html>".to_string(),
        );
        let error = connect(&remote(gateway_addr, Some("a")), &lock).unwrap_err();
        assert_eq!(error.exit, Exit::NotRunning);
        assert_eq!(
            error.message,
            format!("work (http://{gateway_addr}) does not answer: HTTP status 502.")
        );

        // The saved sign-in is not shown to a different dux: only once the
        // status says it is the same one does the token go out.
        let before = other.seen().len();
        let _ = connect(&remote(other_addr, Some("a")), &lock);
        assert!(
            other.seen()[before..]
                .iter()
                .all(|seen| seen.header("authorization").is_none())
        );

        // An old remote, saved before dux had an id, adopts the one it reaches.
        let (same, same_addr) = serve(200, "application/json", dux_status("a"));
        let url = format!("http://{same_addr}");
        Remotes::update(dir.path(), |saved| {
            saved.add(
                "work",
                &url,
                crate::client::remotes::PlainHttp::SafeNetworksOnly,
            )?;
            Ok(())
        })
        .unwrap();
        connect(&remote(same_addr, None), &lock).expect("the same dux answers");
        let saved = Remotes::load(dir.path()).unwrap();
        assert_eq!(saved.get("work").unwrap().instance.as_deref(), Some("a"));
        let seen = same.seen();
        let status = seen
            .iter()
            .find(|s| s.path == "/api/v1/auth/status")
            .unwrap();
        assert_eq!(status.header("authorization"), None);
        let build = seen.iter().find(|s| s.path == "/api/v1/build").unwrap();
        assert_eq!(build.header("authorization"), Some("Bearer t0k"));
    }

    #[test]
    fn a_dux_speaking_another_api_or_run_by_another_user_is_refused() {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let fake = FakeDux::unix(&socket, |_| {
            Reply::json(200, r#"{"version":"v9.0.0","process":"p","api":2}"#)
        });
        let _lock =
            crate::lockfile::SingleInstanceLock::acquire(&dir.path().join("dux.lock")).unwrap();
        std::fs::write(
            dir.path().join("dux.lock"),
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let error = connect(&Target::Local, &dir.path().join("dux.lock")).unwrap_err();
        assert_eq!(error.exit, Exit::Failed);
        assert!(error.message.contains("v9.0.0"), "{}", error.message);
        assert!(error.message.contains("API version 2"), "{}", error.message);
        assert!(
            error.message.contains(crate::display_version()),
            "{}",
            error.message
        );

        // A socket whose other end is not this user is sent nothing at all.
        let before = fake.seen().len();
        let other = crate::control_socket::current_uid() + 1;
        super::super::transport::OWNER_OVERRIDE.with(|owner| owner.set(Some(other)));
        let error = connect(&Target::Local, &dir.path().join("dux.lock")).unwrap_err();
        super::super::transport::OWNER_OVERRIDE.with(|owner| owner.set(None));
        assert_eq!(error.exit, Exit::NotRunning);
        assert!(
            error
                .message
                .starts_with("This machine's dux could not be asked: the control socket at ")
                && error.message.contains("belongs to another user")
                && error.message.ends_with(
                    ", so nothing was sent to it. Check which user runs the dux serving it, then \
                     try again."
                ),
            "{}",
            error.message
        );
        assert_eq!(fake.seen().len(), before, "nothing was sent");
    }

    fn client_of(remote: Option<&str>) -> Client {
        Client {
            transport: Box::new(UnixTransport::new("/nonexistent/dux.sock")),
            token: None,
            target: TargetLabel::Remote("work (http://box:3890)".to_string()),
            remote: remote.map(str::to_string),
        }
    }

    fn answered(status: u16, headers: &[(&str, &str)], body: &str) -> Response {
        Response {
            status,
            headers: headers
                .iter()
                .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
                .collect(),
            body: body.as_bytes().to_vec(),
        }
    }

    fn envelope(reason: &str, message: &str) -> String {
        serde_json::json!({ "error": reason, "message": message }).to_string()
    }

    /// A sentence the command line prints from another dux's reply is one plain
    /// line, kept whole up to the dux's own longer limit, cut at that limit and
    /// ending with an ellipsis, with each line break folded to a space; a
    /// control character falls back to the HTTP status, and bidi controls are
    /// stripped. A body that came from no dux keeps the short limit.
    #[test]
    fn a_replys_sentence_is_one_plain_line_and_never_carries_controls() {
        let said = |body: &str| reply_sentence(&answered(418, &[], body));
        let message = |text: &str| serde_json::json!({ "message": text }).to_string();
        // A sentence from dux is kept whole up to its longer limit, and a
        // longer one is cut at the limit and ends with an ellipsis.
        assert_eq!(
            said(&message(&"a".repeat(MAX_QUOTED_BODY_CHARS + 1))),
            "a".repeat(MAX_QUOTED_BODY_CHARS + 1)
        );
        assert_eq!(
            said(&"b".repeat(MAX_QUOTED_SENTENCE_CHARS + 1)),
            format!("{}…", "b".repeat(MAX_QUOTED_SENTENCE_CHARS))
        );
        let cut = said(&message(&"c".repeat(MAX_QUOTED_SENTENCE_CHARS + 1)));
        assert_eq!(cut, format!("{}…", "c".repeat(MAX_QUOTED_SENTENCE_CHARS)));
        assert_eq!(cut.chars().count(), MAX_QUOTED_SENTENCE_CHARS + 1);
        // A line break inside the sentence folds to a single space, and a run of
        // them to the same one space; the line and paragraph separators are
        // line breaks too.
        assert_eq!(said(&message("one\ntwo")), "one two");
        assert_eq!(said(&message("a\r\nb")), "a b");
        assert_eq!(said(&message("a\n\nb")), "a b");
        assert_eq!(said(&message("a\r\n\r\nb")), "a b");
        assert_eq!(said(&message("a\u{2028}b")), "a b");
        assert_eq!(said(&message("a\u{2029}\u{2028}b")), "a b");
        assert_eq!(said("one\ntwo"), "one two");
        // A control character falls back to the HTTP status, and a message dux
        // wrote that cannot be printed falls back to it rather than its error
        // token.
        assert_eq!(
            said(&message("a\u{1b}[31mb")),
            "dux answered with HTTP status 418"
        );
        assert_eq!(said("a\u{1b}[31mb"), "dux answered with HTTP status 418");
        assert_eq!(
            said(&serde_json::json!({ "message": "a\u{1b}b", "error": "unknown" }).to_string()),
            "dux answered with HTTP status 418"
        );
        assert_eq!(said(&message("Said.")), "Said.");
        assert_eq!(said("Said."), "Said.");
        assert_eq!(said(""), "dux answered with HTTP status 418");
        assert_eq!(said("a\u{202e}b"), "ab");
        assert_eq!(said(r#"{"message":"a\u202eb"}"#), "ab");

        // A body that came from no dux keeps the short limit: over it, the
        // sentence is the status alone rather than a quote.
        let no_dux = "b".repeat(MAX_QUOTED_BODY_CHARS + 1);
        assert!(short_plain_quote(&answered(418, &[], &no_dux)).is_none());
        assert_eq!(
            append_said(
                "dux answered with HTTP status 418.".to_string(),
                &answered(418, &[], &no_dux)
            ),
            "dux answered with HTTP status 418."
        );
    }

    /// Every other piece of text the command line takes from another dux's reply
    /// is quoted the same way: the raw `error` token, an auth-config problem's
    /// `detail`, a rate-limit reply's `message`, and an existing-branch
    /// answer's name and location.
    #[test]
    fn a_refusals_other_texts_are_quoted_like_its_sentence() {
        let long = "e".repeat(MAX_QUOTED_SENTENCE_CHARS + 1);
        let cut = format!("{}…", "e".repeat(MAX_QUOTED_SENTENCE_CHARS));
        let status = "dux answered with HTTP status 418";

        let token = reply_sentence(&answered(
            418,
            &[],
            &serde_json::json!({ "error": long }).to_string(),
        ));
        assert_eq!(token, cut);
        assert_eq!(
            reply_sentence(&answered(
                418,
                &[],
                &serde_json::json!({ "error": "a\u{1b}b" }).to_string()
            )),
            status
        );
        assert_eq!(
            reply_sentence(&answered(
                418,
                &[],
                &serde_json::json!({ "error": "one\ntwo" }).to_string()
            )),
            "one two"
        );

        let coded = |json: &serde_json::Value| coded_sentence("auth_config_invalid", json);
        let detail = coded(&serde_json::json!({ "detail": long }));
        assert_eq!(
            detail,
            Some(format!(
                "Sign-in is misconfigured on the server: {cut}. Fix [server.auth] in config.toml \
                 and reload."
            ))
        );
        assert_eq!(
            coded(&serde_json::json!({ "detail": "a\u{1b}b" })),
            Some(
                "Sign-in is misconfigured on the server. Fix [server.auth] in config.toml and \
                 reload."
                    .to_string()
            )
        );
        assert_eq!(
            coded(&serde_json::json!({ "detail": "one\ntwo" })),
            Some(
                "Sign-in is misconfigured on the server: one two. Fix [server.auth] in \
                 config.toml and reload."
                    .to_string()
            )
        );

        let limited = rate_limited_error(
            "work",
            &answered(
                429,
                &[],
                &serde_json::json!({ "message": long }).to_string(),
            ),
        );
        assert_eq!(limited.message, cut);
        let limited = rate_limited_error(
            "work",
            &answered(
                429,
                &[],
                &serde_json::json!({ "message": "a\u{1b}b" }).to_string(),
            ),
        );
        assert_eq!(
            limited.message,
            "work has had too many sign-in attempts; wait a moment, then try again."
        );

        let exists = existing_branch(&answered(
            409,
            &[],
            &serde_json::json!({
                "existing_branch": { "name": long, "location": "on origin" }
            })
            .to_string(),
        ))
        .expect("a long branch name is still a sentence");
        assert_eq!(
            exists,
            format!(
                "A branch named {cut} already exists (on origin); add --existing-branch to create \
                 the agent on it, or pick another --name"
            )
        );
        assert!(
            existing_branch(&answered(
                409,
                &[],
                &serde_json::json!({
                    "existing_branch": { "name": "a\u{1b}b", "location": "on origin" }
                })
                .to_string(),
            ))
            .is_none(),
            "a branch name the command line will not print gives no sentence"
        );
    }

    /// Each reason, sent alone with its status and a sentence, exits as the
    /// shared fixture says the command line does.
    #[test]
    fn every_reason_exits_as_the_fixture_says() {
        #[derive(serde::Deserialize)]
        struct Fixture {
            reasons: Vec<Row>,
        }
        #[derive(serde::Deserialize)]
        struct Row {
            token: String,
            status: u16,
            exit: i32,
        }
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/answer_reasons.json");
        let fixture: Fixture =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(fixture.reasons.len(), crate::answer::Reason::ALL.len());
        let client = client_of(Some("work"));
        for row in fixture.reasons {
            let error = client.refusal(&answered(
                row.status,
                &[(crate::answer::REASON_HEADER, &row.token)],
                &envelope(&row.token, "Said."),
            ));
            assert_eq!(
                error.exit.code(),
                row.exit,
                "{}: {}",
                row.token,
                error.message
            );
        }
    }

    /// Every non-field `x-dux-done` part declared in the shared fixture
    /// (including `folder-partly`) is recognised by `DonePart` and read by the
    /// command line as a partly applied change.
    #[test]
    fn every_done_part_in_the_fixture_is_read_by_the_command_line() {
        use crate::answer::{DonePart, REASON_HEADER};
        use crate::client::stated::{Answered, DONE_HEADER};

        #[derive(serde::Deserialize)]
        struct Fixture {
            done_parts: Vec<String>,
        }
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/answer_reasons.json");
        let fixture: Fixture =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(fixture.done_parts.len(), DonePart::ALL.len());
        assert!(
            fixture
                .done_parts
                .iter()
                .any(|token| token == DonePart::FolderPartly.token()),
            "folder-partly must be declared in answer_reasons.json"
        );
        let client = client_of(Some("work"));
        for token in &fixture.done_parts {
            let part = DonePart::parse(token)
                .unwrap_or_else(|| panic!("{token} must be a declared DonePart"));
            let reply = answered(
                503,
                &[(REASON_HEADER, "not-sent"), (DONE_HEADER, token.as_str())],
                &envelope("not-sent", "Stopped mid-way."),
            );
            let parsed = Answered::read(&reply).expect("parse answered reply");
            assert_eq!(parsed.done, vec![token.clone()]);
            assert_eq!(parsed.done_parts().collect::<Vec<_>>(), vec![part]);
            let error = client.refusal(&reply);
            assert_eq!(
                error.exit,
                Exit::Failed,
                "not-sent with x-dux-done={token} must exit Failed (partly done), not NotRunning"
            );
        }
    }

    #[test]
    fn an_unknown_done_word_does_not_conclude_nothing_was_changed() {
        use crate::answer::REASON_HEADER;
        use crate::client::stated::{Answered, DONE_HEADER};

        let reply = answered(
            503,
            &[
                (REASON_HEADER, "not-sent"),
                (DONE_HEADER, "undeclared-part"),
            ],
            &envelope("not-sent", "Stopped."),
        );
        let parsed = Answered::read(&reply).expect("parse answered reply");
        assert_eq!(
            parsed.done,
            vec!["undeclared-part".to_string()],
            "unknown x-dux-done word must be preserved so the CLI knows something changed"
        );
        assert!(
            parsed.done_parts().next().is_none(),
            "unknown word is not a known DonePart"
        );
        let error = client_of(Some("work")).refusal(&reply);
        assert_eq!(
            error.exit,
            Exit::Failed,
            "not-sent with an unknown x-dux-done word must not exit NotRunning: {}",
            error.message
        );
        assert!(
            !error.message.contains("nothing was changed"),
            "{}",
            error.message
        );
        assert!(
            error
                .message
                .contains("Already changed before that: another part."),
            "{}",
            error.message
        );
    }

    /// The remote a client names, the reply's status, headers and body, and the
    /// exit code and sentence its refusal has.
    type RefusalCase<'a> = (
        Option<&'a str>,
        u16,
        Vec<(&'a str, &'a str)>,
        String,
        Exit,
        String,
    );

    /// The exit code and sentence of every reason, of this dux's answers
    /// without one, and of an older dux's answers without one.
    #[test]
    fn a_refusal_is_read_by_its_reason_and_an_older_answer_as_before() {
        use crate::answer::REASON_HEADER as REASON;
        use crate::client::stated::{DONE_HEADER, FIELD_HEADER, NOT_TRIED_HEADER};
        let blocker = serde_json::json!({
            "surface": "browser",
            "device": null,
            "address": null,
            "verified": false,
            "driving": true,
            "target": { "kind": "tab", "id": "t1" },
        });
        let attached_body = |error: &str| {
            serde_json::json!({ "error": error, "message": "In use.", "blockers": [blocker] })
                .to_string()
        };
        let blockers: Vec<crate::attachments::Blocker> =
            vec![serde_json::from_value(blocker.clone()).unwrap()];
        let attached_message = attached(&blockers).message;
        let take_over = "\nThe command line cannot take over. Add --dangerously-ignore-connected \
                         to make the change anyway.";
        let not_sent = "Work (http://box:3890) could not hand the request to its engine, so the \
                        provider was not changed.\nRestart it, then try again.";
        let no_answer = "Work (http://box:3890) stopped answering before it said whether the \
                         provider was changed, so it may or may not have been.\nCheck what is \
                         set now before running the command again.";
        let remote = Some("work");
        let login = "work asks for its password; run \"dux remote login work\"";
        #[rustfmt::skip]
        let cases: Vec<RefusalCase<'_>> = vec![
            // Reasons.
            (remote, 400, vec![(REASON, "invalid")], envelope("invalid", "Bad sort."), Exit::Failed, "Bad sort.".into()),
            (remote, 401, vec![(REASON, "auth-required")], envelope("auth_required", "Sign in."), Exit::PasswordNeeded, login.into()),
            (None, 401, vec![(REASON, "auth-required")], envelope("auth_required", "Sign in."), Exit::Failed, "Sign in.".into()),
            (remote, 401, vec![(REASON, "wrong-password")], envelope("wrong_password", "Wrong."), Exit::Failed, "Wrong.".into()),
            (remote, 403, vec![(REASON, "blocked")], envelope("banned", "Banned."), Exit::Failed, "Banned.".into()),
            (remote, 403, vec![(REASON, "forbidden")], envelope("forbidden", "Not here."), Exit::Failed, "Not here.".into()),
            (remote, 404, vec![(REASON, "unknown"), ("x-dux-subject", "tab")], envelope("unknown", "No tab."), Exit::Failed, "No tab.".into()),
            (remote, 409, vec![(REASON, "in-the-way"), (DONE_HEADER, "title")], envelope("in-the-way", "Only part of this request was applied. dux changed the name and that stays changed; it did not change the provider. What stopped it: Busy."), Exit::Refused, "Only part of this request was applied. dux changed the name and that stays changed; it did not change the provider. What stopped it: Busy.".into()),
            (remote, 409, vec![(REASON, "create-in-flight")], envelope("create-in-flight", "Creating."), Exit::Refused, "Creating.".into()),
            (remote, 409, vec![(REASON, "changed"), ("x-dux-subject", "list")], envelope("changed", "Moved."), Exit::Refused, "Moved.".into()),
            (remote, 409, vec![(REASON, "attached")], attached_body("attached"), Exit::Refused, attached_message.clone()),
            (remote, 409, vec![(REASON, "attached")], envelope("attached", "In use."), Exit::Refused, "In use.".into()),
            (
                remote, 409, vec![(REASON, "existing-branch")],
                serde_json::json!({ "error": "existing-branch", "message": "Exists.", "existing_branch": { "name": "feat", "location": "on origin" } }).to_string(),
                Exit::Refused,
                "A branch named feat already exists (on origin); add --existing-branch to create the agent on it, or pick another --name".into(),
            ),
            (remote, 409, vec![(REASON, "existing-branch")], envelope("existing-branch", "Exists."), Exit::Refused, "Exists.".into()),
            (remote, 413, vec![(REASON, "too-large")], envelope("too-large", "Too big."), Exit::Failed, "Too big.".into()),
            (remote, 422, vec![(REASON, "refused")], envelope("refused", "No."), Exit::Failed, "No.".into()),
            (remote, 422, vec![(REASON, "refused"), (DONE_HEADER, "provider"), (NOT_TRIED_HEADER, "startup_command")], envelope("refused", "No. Already saved before that: the default provider. Not attempted: the startup command."), Exit::Failed, "No. Already saved before that: the default provider. Not attempted: the startup command.".into()),
            (remote, 422, vec![(REASON, "refused"), (DONE_HEADER, "title"), (FIELD_HEADER, "auto_reopen"), (NOT_TRIED_HEADER, "provider")], envelope("refused", "Only part of this request was applied. dux changed the name and that stays changed; it did not change whether it reopens when dux starts or the provider. What stopped it: No."), Exit::Failed, "Only part of this request was applied. dux changed the name and that stays changed; it did not change whether it reopens when dux starts or the provider. What stopped it: No.".into()),
            (remote, 422, vec![(REASON, "unmappable")], envelope("unmappable", "No ✓."), Exit::Failed, "No ✓.".into()),
            (remote, 423, vec![(REASON, "driven")], "Driven from a phone.".into(), Exit::Refused, format!("Driven from a phone.{take_over}")),
            (remote, 423, vec![(REASON, "driven"), (DONE_HEADER, "title"), (FIELD_HEADER, "provider")], "Only part of this request was applied. dux changed the name and that stays changed; it did not change the provider. What stopped it: Driven from a phone.".into(), Exit::Refused, format!("Only part of this request was applied. dux changed the name and that stays changed; it did not change the provider. What stopped it: Driven from a phone.{take_over}")),
            (remote, 429, vec![(REASON, "rate-limited"), ("retry-after", "4")], envelope("rate_limited", "Wait 4 seconds."), Exit::Refused, "Wait 4 seconds.".into()),
            (remote, 500, vec![(REASON, "failed")], envelope("failed", "Disk full."), Exit::Failed, "Disk full.".into()),
            (remote, 500, vec![(REASON, "half-saved")], envelope("half-saved", "Half."), Exit::Failed, "Half.".into()),
            (remote, 500, vec![(REASON, "half-saved"), (DONE_HEADER, "hide")], envelope("half-saved", "Held until dux restarts."), Exit::Failed, "Held until dux restarts.".into()),
            (remote, 500, vec![(REASON, "half-saved"), (FIELD_HEADER, "startup_command"), (DONE_HEADER, "provider")], envelope("half-saved", "Half. Already saved before that: the default provider."), Exit::Failed, "Half. Already saved before that: the default provider.".into()),
            (remote, 503, vec![(REASON, "not-sent"), (FIELD_HEADER, "provider")], envelope("not-sent", "Gone."), Exit::NotRunning, not_sent.into()),
            (
                remote, 503, vec![(REASON, "not-sent"), (FIELD_HEADER, "provider"), (DONE_HEADER, "title")], envelope("not-sent", "Gone."), Exit::Failed,
                "Work (http://box:3890) could not hand the request to its engine, so the provider was not changed. Already changed before that: the name.\nRestart it, then try again.".into(),
            ),
            (remote, 503, vec![(REASON, "no-answer"), (FIELD_HEADER, "provider")], envelope("no-answer", "Gone."), Exit::Unknown, no_answer.into()),
            (remote, 503, vec![(REASON, "at-capacity")], envelope("at-capacity", "Full."), Exit::Refused, "Full.".into()),
            (remote, 503, vec![(REASON, "unavailable")], envelope("unavailable", "Git is slow."), Exit::Failed, "Git is slow.".into()),
            (remote, 503, vec![(REASON, "auth-config-invalid")], envelope("auth_config_invalid", "Broken."), Exit::Failed, "Broken.".into()),
            // Reasonless answers are read from status alone, not dux body shapes.
            (remote, 401, vec![], r#"{"error":"auth_required"}"#.into(), Exit::PasswordNeeded, login.into()),
            (None, 401, vec![], r#"{"error":"auth_required"}"#.into(), Exit::Failed, "work (http://box:3890) answered with HTTP status 401.".into()),
            (remote, 409, vec![], attached_body("attached"), Exit::Failed, "work (http://box:3890) answered with HTTP status 409. It said: \"In use\".".into()),
            (remote, 423, vec![], "Driven from a phone.".into(), Exit::Failed, "work (http://box:3890) answered with HTTP status 423. It said: \"Driven from a phone\".".into()),
            (remote, 409, vec![(REASON, "later")], "Held.".into(), Exit::Failed, "work (http://box:3890) answered with HTTP status 409. It said: \"Held\".".into()),
            (remote, 409, vec![], r#"{"error":"changed","message":"Moved."}"#.into(), Exit::Failed, "work (http://box:3890) answered with HTTP status 409. It said: \"Moved\".".into()),
            (remote, 503, vec![], "the engine is unavailable; retry shortly".into(), Exit::NotRunning, "work (http://box:3890) does not answer: HTTP status 503. It said: \"the engine is unavailable; retry shortly\".".into()),
            (remote, 400, vec![], "cannot close the only tab".into(), Exit::Failed, "work (http://box:3890) answered with HTTP status 400. It said: \"cannot close the only tab\".".into()),
            (remote, 404, vec![], "unknown session".into(), Exit::Failed, "work (http://box:3890) answered with HTTP status 404 and no dux reason; the address may not be a dux, or it may be an older one. It said: \"unknown session\". Check the remote's URL or update that dux, then try again.".into()),
            (remote, 500, vec![], String::new(), Exit::Failed, "work (http://box:3890) answered with HTTP status 500.".into()),
        ];
        for (remote, status, headers, body, exit, message) in cases {
            let error = client_of(remote).refusal(&answered(status, &headers, &body));
            assert_eq!(
                (error.exit, error.message.as_str()),
                (exit, message.as_str()),
                "{status} {headers:?} {body}"
            );
        }
    }

    #[test]
    fn gate_and_sign_in_refusals_are_read_by_reason_and_json_code() {
        use crate::answer::REASON_HEADER as REASON;
        let remote = Some("work");
        #[rustfmt::skip]
        let cases: Vec<RefusalCase<'_>> = vec![
            (remote, 403, vec![(REASON, "blocked")], r#"{"error":"blocked"}"#.into(), Exit::Failed, "dux refuses requests from this address. Remove it from [server.auth] blocked_addresses in config.toml and reload.".into()),
            (remote, 403, vec![], r#"{"error":"blocked"}"#.into(), Exit::Failed, "work (http://box:3890) answered with HTTP status 403.".into()),
            (remote, 503, vec![(REASON, "auth-config-invalid")], r#"{"error":"auth_config_invalid","detail":"bad hash"}"#.into(), Exit::Failed, "Sign-in is misconfigured on the server: bad hash. Fix [server.auth] in config.toml and reload.".into()),
            (remote, 503, vec![(REASON, "auth-config-invalid")], r#"{"error":"auth_config_invalid","detail":"bad hash."}"#.into(), Exit::Failed, "Sign-in is misconfigured on the server: bad hash. Fix [server.auth] in config.toml and reload.".into()),
            (remote, 503, vec![(REASON, "auth-config-invalid")], r#"{"error":"auth_config_invalid","detail":"."}"#.into(), Exit::Failed, "Sign-in is misconfigured on the server. Fix [server.auth] in config.toml and reload.".into()),
            (remote, 503, vec![(REASON, "auth-config-invalid")], r#"{"error":"auth_config_invalid"}"#.into(), Exit::Failed, "Sign-in is misconfigured on the server. Fix [server.auth] in config.toml and reload.".into()),
            (remote, 503, vec![], r#"{"error":"auth_config_invalid","detail":"bad hash"}"#.into(), Exit::NotRunning, "work (http://box:3890) does not answer: HTTP status 503.".into()),
            (remote, 401, vec![(REASON, "wrong-password")], r#"{"error":"wrong_password","message":"That password is not right."}"#.into(), Exit::Failed, "That password is not right.".into()),
            (remote, 422, vec![(REASON, "refused")], r#"{"error":"no_password","message":"No password is set on this dux, so there is nothing to sign in to."}"#.into(), Exit::Failed, "No password is set on this dux, so there is nothing to sign in to.".into()),
            (remote, 429, vec![(REASON, "rate-limited")], r#"{"error":"rate_limited","message":"Too many sign-in attempts."}"#.into(), Exit::Refused, "Too many sign-in attempts.".into()),
            (remote, 429, vec![], r#"{"error":"rate_limited","message":"Too many sign-in attempts."}"#.into(), Exit::Failed, "work (http://box:3890) answered with HTTP status 429. It said: \"Too many sign-in attempts\".".into()),
            (remote, 502, vec![], "Bad Gateway".into(), Exit::NotRunning, "work (http://box:3890) does not answer: HTTP status 502. It said: \"Bad Gateway\".".into()),
            (remote, 503, vec![], "Service Unavailable".into(), Exit::NotRunning, "work (http://box:3890) does not answer: HTTP status 503. It said: \"Service Unavailable\".".into()),
            (remote, 504, vec![], "Gateway Timeout".into(), Exit::NotRunning, "work (http://box:3890) does not answer: HTTP status 504. It said: \"Gateway Timeout\".".into()),
            (remote, 404, vec![(REASON, "unknown"), (crate::answer::SUBJECT_HEADER, "route")], r#"{"error":"unknown","message":"That address is not one dux answers."}"#.into(), Exit::Failed, "That address is not one dux answers.".into()),
            (remote, 404, vec![], r#"{"error":"not_found"}"#.into(), Exit::Failed, "work (http://box:3890) answered with HTTP status 404 and no dux reason; the address may not be a dux, or it may be an older one. Check the remote's URL or update that dux, then try again.".into()),
            (remote, 404, vec![], "not_found".into(), Exit::Failed, "work (http://box:3890) answered with HTTP status 404 and no dux reason; the address may not be a dux, or it may be an older one. It said: \"not_found\". Check the remote's URL or update that dux, then try again.".into()),
            (remote, 404, vec![], String::new(), Exit::Failed, "work (http://box:3890) answered with HTTP status 404 and no dux reason; the address may not be a dux, or it may be an older one. Check the remote's URL or update that dux, then try again.".into()),
            (remote, 404, vec![], "<html><body>Not Found</body></html>".into(), Exit::Failed, "work (http://box:3890) answered with HTTP status 404 and no dux reason; the address may not be a dux, or it may be an older one. Check the remote's URL or update that dux, then try again.".into()),
            (remote, 404, vec![], r#"{"error":"not_found","message":"No such endpoint."}"#.into(), Exit::Failed, "work (http://box:3890) answered with HTTP status 404 and no dux reason; the address may not be a dux, or it may be an older one. It said: \"No such endpoint\". Check the remote's URL or update that dux, then try again.".into()),
        ];
        for (remote, status, headers, body, exit, message) in cases {
            let error = client_of(remote).refusal(&answered(status, &headers, &body));
            assert_eq!(
                (error.exit, error.message.as_str()),
                (exit, message.as_str()),
                "{status} {headers:?} {body}"
            );
        }
    }

    #[test]
    fn a_refusal_without_reason_header_ignores_other_headers() {
        let reply = answered(503, &[("x-dux-other", "no-answer")], "Gone.");
        let error = client_of(Some("work")).refusal(&reply);
        assert_eq!(error.exit, Exit::NotRunning, "{}", error.message);
    }

    #[test]
    fn a_reasonless_answer_is_read_from_its_status_alone() {
        let client = client_of(Some("work"));
        let attached_reply = answered(
            409,
            &[],
            r#"{"error":"attached","message":"In use.","blockers":[{"surface":"browser","device":null,"address":null,"verified":false,"driving":true,"target":{"kind":"tab","id":"t1"}}]}"#,
        );
        let err = client.refusal(&attached_reply);
        assert_eq!(err.exit, Exit::Failed, "reasonless 409 attached: {err}");

        let changed_reply = answered(409, &[], r#"{"error":"changed","message":"Moved."}"#);
        assert!(!Client::changed_refusal(&changed_reply));
        assert_eq!(client.refusal(&changed_reply).exit, Exit::Failed);

        let driven_reply = answered(423, &[], "Driven from a phone.");
        let err = client.refusal(&driven_reply);
        assert_eq!(err.exit, Exit::Failed, "reasonless 423: {err}");
        assert!(!err.message.contains("take over"), "{}", err.message);

        let limited_reply = answered(429, &[], r#"{"error":"rate_limited","message":"Slow."}"#);
        assert_eq!(client.refusal(&limited_reply).exit, Exit::Failed);

        let blocked_reply = answered(403, &[], r#"{"error":"blocked"}"#);
        let err = client.refusal(&blocked_reply);
        assert_eq!(err.exit, Exit::Failed);
        assert!(
            !err.message.contains("blocked_addresses"),
            "reasonless 403 must not decode dux auth codes: {}",
            err.message
        );

        let broken_reply = answered(
            503,
            &[],
            r#"{"error":"auth_config_invalid","detail":"bad hash"}"#,
        );
        let err = client.refusal(&broken_reply);
        assert_eq!(err.exit, Exit::NotRunning, "reasonless 503: {err}");
    }

    #[test]
    fn a_refusal_carries_the_dux_sentence_and_its_exit_code() {
        let reply = |status, body: &str| Response {
            status,
            body: body.as_bytes().to_vec(),
            ..Response::default()
        };
        assert_eq!(
            reply_sentence(&reply(
                409,
                r#"{"error":"changed","message":"The macro list changed."}"#
            )),
            "The macro list changed."
        );
        assert_eq!(
            reply_sentence(&reply(404, r#"{"error":"unknown_operation"}"#)),
            "unknown_operation"
        );
        assert_eq!(
            reply_sentence(&reply(400, "cannot close the only tab\n")),
            "cannot close the only tab"
        );
        assert_eq!(
            reply_sentence(&reply(500, "")),
            "dux answered with HTTP status 500"
        );
    }

    fn assert_non_dux_sentence(
        err: &CliError,
        exit: Exit,
        target: &str,
        status: u16,
        quoted: Option<&str>,
    ) {
        assert_eq!(err.exit, exit, "{}", err.message);
        assert!(err.message.contains(target), "{}", err.message);
        assert!(
            err.message.contains(&format!("HTTP status {status}")),
            "{}",
            err.message
        );
        assert!(err.message.ends_with('.'), "{}", err.message);
        if let Some(q) = quoted {
            assert!(err.message.contains(q), "expected {q} in: {}", err.message);
        } else {
            assert!(!err.message.contains("It said:"), "{}", err.message);
        }
    }

    #[test]
    fn non_dux_answers_are_full_sentences_naming_target_and_status() {
        let remote_client = client_of(Some("work"));

        for (body, quoted) in [
            ("Not Found", Some("\"Not Found\".")),
            ("not_found", Some("\"not_found\".")),
            (
                r#"{"error":"not_found","message":"No such endpoint."}"#,
                Some("\"No such endpoint\"."),
            ),
            ("<html><body>Not Found</body></html>", None),
            ("", None),
        ] {
            let err = remote_client.refusal(&answered(404, &[], body));
            assert_non_dux_sentence(&err, Exit::Failed, "work (http://box:3890)", 404, quoted);
            assert!(
                err.message.contains("the address may not be a dux"),
                "{}",
                err.message
            );
        }

        for (status, body, want_exit, want_quote) in [
            (200, "<html>hello</html>", Exit::Failed, None),
            (200, "{}", Exit::Failed, None),
            (404, "<html>Not Found</html>", Exit::Failed, None),
            (
                401,
                "Unauthorized",
                Exit::Failed,
                Some("It said: \"Unauthorized\"."),
            ),
            (502, "<html>Bad Gateway</html>", Exit::NotRunning, None),
            (
                503,
                "proxy restarting",
                Exit::NotRunning,
                Some("It said: \"proxy restarting\"."),
            ),
        ] {
            let err = read_auth_status("work (http://box:3890)", &answered(status, &[], body))
                .err()
                .expect("non-dux auth status must fail");
            assert_non_dux_sentence(
                &err,
                want_exit,
                "work (http://box:3890)",
                status,
                want_quote,
            );
        }

        for status in [502, 503, 504] {
            let plain = remote_client.refusal(&answered(status, &[], "Bad Gateway"));
            assert_non_dux_sentence(
                &plain,
                Exit::NotRunning,
                "work (http://box:3890)",
                status,
                Some("It said: \"Bad Gateway\"."),
            );
            let multi = remote_client.refusal(&answered(status, &[], "line 1\nline 2"));
            assert_non_dux_sentence(
                &multi,
                Exit::NotRunning,
                "work (http://box:3890)",
                status,
                None,
            );
        }
    }

    #[test]
    fn local_reasonless_answers_say_what_to_do_next() {
        let local_client = Client {
            transport: Box::new(UnixTransport::new("/nonexistent/dux.sock")),
            token: None,
            target: TargetLabel::Local,
            remote: None,
        };
        let local_404 = local_client.refusal(&answered(404, &[], "Not Found"));
        assert_eq!(local_404.exit, Exit::Failed, "{}", local_404.message);
        assert_eq!(
            local_404.message,
            "This machine's dux answered with HTTP status 404 and no dux reason; it may be an \
             older dux. It said: \"Not Found\". Update and restart dux, then try again."
        );
        for (status, exit, message) in [
            (
                500,
                Exit::Failed,
                "This machine's dux answered with HTTP status 500. Check its log for why, then \
                 try again.",
            ),
            (
                502,
                Exit::NotRunning,
                "This machine's dux does not answer: HTTP status 502. Check that it is running, \
                 then try again.",
            ),
            (
                503,
                Exit::NotRunning,
                "This machine's dux does not answer: HTTP status 503. Check that it is running, \
                 then try again.",
            ),
            (
                504,
                Exit::NotRunning,
                "This machine's dux does not answer: HTTP status 504. Check that it is running, \
                 then try again.",
            ),
        ] {
            let error = local_client.refusal(&answered(status, &[], ""));
            assert_eq!((error.exit, error.message.as_str()), (exit, message));
        }
        let said = local_client.refusal(&answered(500, &[], "busy"));
        assert_eq!(
            said.message,
            "This machine's dux answered with HTTP status 500. It said: \"busy\". Check its log \
             for why, then try again."
        );
    }

    #[test]
    fn local_dux_sentences_capitalize_end_with_period_and_say_what_to_do_next() {
        let dir = tempfile::tempdir().unwrap();
        let mut idx = 0usize;
        let mut local_reply = |status: u16, headers: Vec<(&'static str, String)>, body: String| {
            idx += 1;
            let path = dir.path().join(format!("s{idx}.sock"));
            let fake = FakeDux::unix(&path, move |_| Reply::with_headers(status, &headers, &body));
            (
                fake,
                Client {
                    transport: Box::new(UnixTransport::new(path)),
                    token: None,
                    target: TargetLabel::Local,
                    remote: None,
                },
            )
        };
        let assert_local_sentence = |label: &str, err: &CliError, next_step: &str| {
            assert!(
                err.message.starts_with("This machine's dux ")
                    && err.message.ends_with('.')
                    && err.message.contains(next_step),
                "{label}: expected capitalized local dux sentence ending in '.' with {next_step:?}: {}",
                err.message
            );
        };

        let (_f1, c1) = local_reply(200, vec![], r#"{"version":"0.1.0","api":99}"#.into());
        assert_local_sentence(
            "check_api",
            &c1.check_api().unwrap_err(),
            "run the same dux version",
        );

        let unknown_op_headers = || {
            vec![
                (crate::answer::REASON_HEADER, "unknown".into()),
                (crate::answer::SUBJECT_HEADER, "operation".into()),
            ]
        };
        let (_f2, c2) = local_reply(
            404,
            unknown_op_headers(),
            r#"{"message":"Unknown operation."}"#.into(),
        );
        assert_local_sentence(
            "operation unknown",
            &c2.operation("op-1").unwrap_err(),
            "Check ",
        );

        let (_f3, c3) = local_reply(
            404,
            unknown_op_headers(),
            r#"{"message":"Unknown operation."}"#.into(),
        );
        let record = crate::client::wait::OperationRecord {
            id: "op-2".into(),
            kind: "test".into(),
            state: crate::client::wait::RecordState::Running,
            message: String::new(),
            created: Vec::new(),
            removed: Vec::new(),
            parts: Vec::new(),
            reason: None,
        };
        assert_local_sentence(
            "wait unknown",
            &c3.wait(record, std::time::Duration::from_secs(5))
                .unwrap_err(),
            "Check ",
        );

        let (_f4, c4) = local_reply(200, vec![], String::new());
        let ended_err = crate::client::server_inspect::follow_or_file(&c4, None, 10, &mut |_| {
            std::ops::ControlFlow::Continue(())
        })
        .unwrap_err();
        assert_local_sentence("log_follow ended", &ended_err, "run the command again");

        let (_f5, c5) = local_reply(200, vec![], "a".repeat(1024 * 1024 + 8));
        let oversized_err =
            crate::client::server_inspect::follow_or_file(&c5, None, 10, &mut |_| {
                std::ops::ControlFlow::Continue(())
            })
            .unwrap_err();
        assert_local_sentence("log_follow oversized", &oversized_err, "log file");

        let (_f6, c6) = local_reply(202, vec![], "{}".into());
        let missing_op = crate::client::workspace::wait_for_the_write(
            &c6,
            &answered(202, &[], "{}"),
            std::time::Duration::from_secs(1),
        )
        .unwrap_err();
        assert_local_sentence("wait_for_the_write", &missing_op, "Check ");

        let remote_404 = client_of(Some("work")).refusal(&answered(404, &[], "Not Found"));
        assert!(
            remote_404.message.contains("Check ") && remote_404.message.ends_with('.'),
            "remote 404 with no reason must say what to do next: {}",
            remote_404.message
        );
    }
}
