//! How a request reaches a dux. Both transports carry the same HTTP requests
//! to the same routes: [`UnixTransport`] over the control socket of the dux on
//! this machine, [`HttpTransport`] over a remote's web listeners.
//!
//! The Unix transport is a small HTTP/1.1 client written here: one request
//! per connection (`Connection: close`), a body by `Content-Length`, by
//! chunks, or up to the close. ureq reaches a Unix socket only through its
//! semver-exempt transport API.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Write};
use std::ops::ControlFlow;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::remotes::PlainHttp;

/// The longest any reply may take: room for a waiting operation read's
/// [`super::wait::READ_WAIT`] and a slow network.
pub(crate) const REPLY_TIMEOUT: Duration = Duration::from_secs(60);

/// How long reaching a remote may take before it counts as not answering.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the discovery probe waits for the control socket to accept.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// The largest reply body read. A workspace document is far smaller.
const BODY_LIMIT: u64 = 64 * 1024 * 1024;

/// The most header (or trailer) lines a reply may carry, and their bytes
/// together.
const MAX_HEAD_LINES: usize = 100;
const MAX_HEAD_BYTES: usize = 64 * 1024;

/// The `User-Agent` both transports send, the device label dux shows for a
/// command-line client.
pub const USER_AGENT: &str = "dux CLI";

/// An HTTP method the API is called with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// `GET`.
    Get,
    /// `POST`.
    Post,
    /// `PUT`.
    Put,
    /// `PATCH`.
    Patch,
    /// `DELETE`.
    Delete,
}

impl Method {
    /// The method's name as HTTP spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
        }
    }
}

/// One request: a path with its query, a JSON body when there is one, and
/// the CLI sign-in token for a remote that asks for one.
#[derive(Clone, Debug)]
pub struct Request {
    /// The HTTP method.
    pub method: Method,
    /// The API path, with its query.
    pub path: String,
    /// The JSON body, when there is one.
    pub body: Option<Vec<u8>>,
    /// The CLI sign-in token, for a remote that asks for one.
    pub bearer: Option<String>,
    /// The longest the whole exchange may take; at most [`REPLY_TIMEOUT`].
    pub timeout: Option<Duration>,
}

impl Request {
    /// A `GET` of `path` with no body, token or timeout of its own.
    pub fn get(path: impl Into<String>) -> Self {
        Self {
            method: Method::Get,
            path: path.into(),
            body: None,
            bearer: None,
            timeout: None,
        }
    }
}

/// A reply: its status, its headers and its whole body.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Response {
    /// The HTTP status code.
    pub status: u16,
    /// Each header as it arrived, its name in lower case.
    pub headers: Vec<(String, String)>,
    /// The whole body.
    pub body: Vec<u8>,
}

impl Response {
    /// The value of the first header called `name`, which is lower case.
    pub fn header(&self, name: &str) -> Option<&str> {
        first_header(&self.headers, name)
    }
}

/// A streamed reply's status and headers, handed over before its body.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplyHead {
    /// The HTTP status code.
    pub status: u16,
    /// Each header as it arrived, its name in lower case.
    pub headers: Vec<(String, String)>,
}

impl ReplyHead {
    /// The value of the first header called `name`, which is lower case.
    pub fn header(&self, name: &str) -> Option<&str> {
        first_header(&self.headers, name)
    }

    /// The whole reply, once its `body` has been read.
    pub fn with_body(self, body: Vec<u8>) -> Response {
        Response {
            status: self.status,
            headers: self.headers,
            body,
        }
    }
}

fn first_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(field, _)| field == name)
        .map(|(_, value)| value.as_str())
}

/// Why a request got no reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportError {
    /// Nothing could be reached at the address.
    Unreachable(String),
    /// Reached, but the connection ended before the whole request was sent,
    /// so the dux cannot have acted on it.
    Dropped(String),
    /// The request was sent, or may have been, and the connection ended
    /// before a whole reply arrived: the dux may have acted on it.
    DroppedAfterSend(String),
    /// Not sent, for the reason given.
    Refused(String),
    /// Not sent: the control socket's other end is another user's process.
    NotOwner(String),
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TransportError::Unreachable(why)
            | TransportError::Dropped(why)
            | TransportError::DroppedAfterSend(why)
            | TransportError::Refused(why)
            | TransportError::NotOwner(why) => f.write_str(why),
        }
    }
}

/// The one interface the client reaches a dux through.
pub trait Transport {
    /// Sends `request` and waits for the whole reply.
    ///
    /// # Errors
    ///
    /// Fails when nothing can be reached at the address, the connection ends
    /// before a whole reply arrives, the request is refused before it is sent,
    /// or the control socket's other end belongs to another user.
    fn send(&self, request: &Request) -> Result<Response, TransportError>;

    /// Send `request` and hand its reply's body to `on_body` as it arrives, with
    /// the reply's status and headers, until the reply ends or `on_body` breaks.
    ///
    /// `on_body` first gets an empty piece as soon as the status and headers
    /// are known. Once connected nothing has a deadline: a quiet stream is not
    /// a dead one.
    ///
    /// # Errors
    ///
    /// [`TransportError::DroppedAfterSend`] when the reply ends before its framing says it is
    /// whole.
    fn stream(
        &self,
        request: &Request,
        on_body: &mut dyn FnMut(&ReplyHead, &[u8]) -> ControlFlow<()>,
    ) -> Result<(), TransportError>;
}

#[cfg(test)]
thread_local! {
    /// The user a test makes the control socket's other end out not to be.
    pub(crate) static OWNER_OVERRIDE: std::cell::Cell<Option<u32>> =
        const { std::cell::Cell::new(None) };
}

/// HTTP/1.1 over the control socket of the dux on this machine.
#[derive(Clone, Debug)]
pub(crate) struct UnixTransport {
    path: PathBuf,
}

impl UnixTransport {
    pub(crate) fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Whether something accepts a connection at the socket now, asked for
    /// at most [`PROBE_TIMEOUT`].
    pub(crate) fn answers(&self) -> bool {
        connect_unix(&self.path, PROBE_TIMEOUT).is_ok()
    }
}

/// The user the control socket's other end must be: this one.
fn expected_owner() -> u32 {
    #[cfg(test)]
    if let Some(uid) = OWNER_OVERRIDE.with(std::cell::Cell::get) {
        return uid;
    }
    crate::control_socket::current_uid()
}

/// The user id of the process at the other end of `stream`.
#[cfg(target_os = "linux")]
fn peer_uid(stream: &UnixStream) -> std::io::Result<u32> {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = libc::socklen_t::try_from(std::mem::size_of::<libc::ucred>())
        .expect("ucred's size fits in a socklen_t");
    // SAFETY: `cred` and `len` are valid for writes of the sizes passed, and
    // the descriptor is open for as long as `stream` is borrowed.
    let read = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            std::ptr::addr_of_mut!(cred).cast::<libc::c_void>(),
            std::ptr::addr_of_mut!(len),
        )
    };
    if read == 0 {
        Ok(cred.uid)
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// The user id of the process at the other end of `stream`.
#[cfg(target_os = "macos")]
fn peer_uid(stream: &UnixStream) -> std::io::Result<u32> {
    use std::os::fd::AsRawFd;
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    // SAFETY: `uid` and `gid` are valid for writes, and the descriptor is
    // open for as long as `stream` is borrowed.
    let read = unsafe {
        libc::getpeereid(
            stream.as_raw_fd(),
            std::ptr::addr_of_mut!(uid),
            std::ptr::addr_of_mut!(gid),
        )
    };
    if read == 0 {
        Ok(uid)
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Refuse a control socket whose other end is not this user, before anything is
/// sent: whoever answers there would read the request and could answer anything.
fn check_owner(stream: &UnixStream, path: &Path) -> Result<(), TransportError> {
    let own = expected_owner();
    match peer_uid(stream) {
        Ok(peer) if peer == own => Ok(()),
        Ok(peer) => Err(TransportError::NotOwner(format!(
            "the control socket at {} belongs to another user (user id {peer}; yours is {own}), \
             so nothing was sent to it",
            path.display()
        ))),
        Err(error) => Err(TransportError::NotOwner(format!(
            "could not tell which user serves the control socket at {}, so nothing was sent to \
             it: {error}",
            path.display()
        ))),
    }
}

/// Connect to the socket at `path` within `timeout`. A socket whose queue is
/// full refuses at once rather than leaving the caller waiting.
fn connect_unix(path: &Path, timeout: Duration) -> std::io::Result<UnixStream> {
    let socket = socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None)?;
    socket.connect_timeout(&socket2::SockAddr::unix(path)?, timeout)?;
    socket.set_nonblocking(false)?;
    Ok(UnixStream::from(std::os::fd::OwnedFd::from(socket)))
}

/// The stream of one exchange, which gives up once its deadline passes,
/// however slowly the bytes before it arrived.
struct Deadline {
    stream: UnixStream,
    until: Instant,
}

impl Deadline {
    fn left(&self) -> std::io::Result<Duration> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the reply took longer than the client waits",
            ));
        }
        Ok(left)
    }
}

impl Read for Deadline {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.left()?;
        unless_shut_down(self.stream.set_read_timeout(Some(left)))?;
        self.stream.read(buf)
    }
}

impl Write for Deadline {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let left = self.left()?;
        unless_shut_down(self.stream.set_write_timeout(Some(left)))?;
        self.stream.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

/// macOS refuses to set a timeout (`EINVAL`) once the peer has shut the connection down; that
/// is no failure, since the read or write after it cannot wait anyway.
fn unless_shut_down(set: std::io::Result<()>) -> std::io::Result<()> {
    match set {
        Err(error) if error.raw_os_error() == Some(libc::EINVAL) => Ok(()),
        other => other,
    }
}

/// How long `request` may take as a whole.
fn time_allowed(request: &Request) -> Duration {
    request.timeout.unwrap_or(REPLY_TIMEOUT).min(REPLY_TIMEOUT)
}

impl Transport for UnixTransport {
    fn send(&self, request: &Request) -> Result<Response, TransportError> {
        let allowed = time_allowed(request);
        let until = Instant::now() + allowed;
        let stream = connect_unix(&self.path, allowed).map_err(|error| {
            TransportError::Unreachable(format!("{}: {error}", self.path.display()))
        })?;
        check_owner(&stream, &self.path)?;
        let dropped = |error: std::io::Error| TransportError::Dropped(error.to_string());
        let mut stream = Deadline { stream, until };
        stream.write_all(&request_bytes(request)).map_err(dropped)?;
        stream.flush().map_err(dropped)?;
        read_response(BufReader::new(stream)).map_err(after_send)
    }

    fn stream(
        &self,
        request: &Request,
        on_body: &mut dyn FnMut(&ReplyHead, &[u8]) -> ControlFlow<()>,
    ) -> Result<(), TransportError> {
        let stream = connect_unix(&self.path, CONNECT_TIMEOUT).map_err(|error| {
            TransportError::Unreachable(format!("{}: {error}", self.path.display()))
        })?;
        check_owner(&stream, &self.path)?;
        let dropped = |error: std::io::Error| TransportError::Dropped(error.to_string());
        let mut stream = Deadline {
            stream,
            until: Instant::now() + NO_DEADLINE,
        };
        stream.write_all(&request_bytes(request)).map_err(dropped)?;
        stream.flush().map_err(dropped)?;
        read_streamed(BufReader::new(stream), on_body).map_err(after_send)
    }
}

/// A reply that ended short once its request was written whole: the dux may have acted on it.
fn after_send(error: TransportError) -> TransportError {
    match error {
        TransportError::Dropped(why) => TransportError::DroppedAfterSend(why),
        other => other,
    }
}

fn read_streamed(
    mut reader: impl BufRead,
    on_body: &mut dyn FnMut(&ReplyHead, &[u8]) -> ControlFlow<()>,
) -> Result<(), TransportError> {
    let Head {
        status,
        framing,
        headers,
    } = read_head(&mut reader)?;
    let head = ReplyHead { status, headers };
    let mut piece = |bytes: &[u8]| on_body(&head, bytes);
    if piece(&[]).is_break() {
        return Ok(());
    }
    match framing {
        Framing::Chunked => each_chunk_piece(&mut reader, &mut piece),
        Framing::Length(length) => {
            let mut left = length;
            let mut buffer = [0u8; STREAM_PIECE];
            while left > 0 {
                let want =
                    usize::try_from(left).map_or(STREAM_PIECE, |left| left.min(STREAM_PIECE));
                let read = reader
                    .read(&mut buffer[..want])
                    .map_err(|e| TransportError::Dropped(e.to_string()))?;
                if read == 0 {
                    return Err(TransportError::Dropped(
                        "the connection closed inside the reply's body".to_string(),
                    ));
                }
                left -= crate::numeric::usize_to_u64(read);
                if piece(&buffer[..read]).is_break() {
                    return Ok(());
                }
            }
            Ok(())
        }
        Framing::UntilClose => {
            let mut buffer = [0u8; STREAM_PIECE];
            loop {
                let read = reader
                    .read(&mut buffer)
                    .map_err(|e| TransportError::Dropped(e.to_string()))?;
                if read == 0 || piece(&buffer[..read]).is_break() {
                    return Ok(());
                }
            }
        }
    }
}

/// How long a stream's body may take as a whole: longer than any run of dux.
const NO_DEADLINE: Duration = Duration::from_hours(8760);

/// The most a streamed body hands over at once.
const STREAM_PIECE: usize = 8 * 1024;

/// `request` as HTTP/1.1 bytes, closing the connection after the reply.
fn request_bytes(request: &Request) -> Vec<u8> {
    let mut head = format!(
        "{} {} HTTP/1.1\r\nHost: dux\r\nUser-Agent: {USER_AGENT}\r\nAccept: application/json\r\nConnection: close\r\n",
        request.method.as_str(),
        request.path
    );
    if let Some(token) = &request.bearer {
        let _ = write!(head, "Authorization: Bearer {token}\r\n");
    }
    let body = request.body.as_deref().unwrap_or_default();
    if request.body.is_some() {
        head.push_str("Content-Type: application/json\r\n");
    }
    let _ = write!(head, "Content-Length: {}\r\n\r\n", body.len());
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

/// How a reply's body is delimited.
enum Framing {
    Length(u64),
    Chunked,
    UntilClose,
}

/// A reply's status line and headers.
struct Head {
    status: u16,
    framing: Framing,
    headers: Vec<(String, String)>,
}

/// Read a reply's status line and headers: its status, how its body is
/// delimited, and its headers. Anything short of that is [`TransportError::Dropped`].
fn read_head(reader: &mut impl BufRead) -> Result<Head, TransportError> {
    let dropped = |why: &str| TransportError::Dropped(why.to_string());
    let status_line =
        read_line(reader)?.ok_or_else(|| dropped("the connection closed before a reply"))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .filter(|_| status_line.starts_with("HTTP/1."))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| dropped("the reply did not start with an HTTP status line"))?;
    let mut framing = Framing::UntilClose;
    let mut headers = Vec::new();
    let mut head = HeadBudget::default();
    loop {
        let line = read_line(reader)?
            .ok_or_else(|| dropped("the connection closed inside the reply's headers"))?;
        if line.is_empty() {
            break;
        }
        head.take(&line)?;
        let Some((name, value)) = line.split_once(':') else {
            return Err(dropped("the reply carried a malformed header"));
        };
        let (name, value) = (name.trim(), value.trim());
        if name.eq_ignore_ascii_case("transfer-encoding") && value.eq_ignore_ascii_case("chunked") {
            framing = Framing::Chunked;
        } else if name.eq_ignore_ascii_case("content-length")
            && !matches!(framing, Framing::Chunked)
        {
            let length = value
                .parse::<u64>()
                .map_err(|_| dropped("the reply's Content-Length is not a number"))?;
            framing = Framing::Length(length);
        }
        headers.push((name.to_ascii_lowercase(), value.to_string()));
    }
    Ok(Head {
        status,
        framing,
        headers,
    })
}

/// Read one HTTP/1.1 reply from `reader`. Anything short of a whole reply is
/// [`TransportError::Dropped`].
fn read_response(mut reader: impl BufRead) -> Result<Response, TransportError> {
    let dropped = |why: &str| TransportError::Dropped(why.to_string());
    let Head {
        status,
        framing,
        headers,
    } = read_head(&mut reader)?;
    let body = match framing {
        Framing::Length(length) => {
            if length > BODY_LIMIT {
                return Err(dropped("the reply was larger than the client reads"));
            }
            let mut body = Vec::with_capacity(crate::numeric::u64_to_usize(length));
            (&mut reader)
                .take(length)
                .read_to_end(&mut body)
                .map_err(|e| TransportError::Dropped(e.to_string()))?;
            if crate::numeric::usize_to_u64(body.len()) != length {
                return Err(dropped("the connection closed inside the reply's body"));
            }
            body
        }
        Framing::Chunked => read_chunks(&mut reader)?,
        Framing::UntilClose => {
            let mut body = Vec::new();
            (&mut reader)
                .take(BODY_LIMIT + 1)
                .read_to_end(&mut body)
                .map_err(|e| TransportError::Dropped(e.to_string()))?;
            if crate::numeric::usize_to_u64(body.len()) > BODY_LIMIT {
                return Err(dropped("the reply was larger than the client reads"));
            }
            body
        }
    };
    Ok(Response {
        status,
        headers,
        body,
    })
}

/// What is left of the header (or trailer) lines and bytes a reply may use.
#[derive(Default)]
struct HeadBudget {
    lines: usize,
    bytes: usize,
}

impl HeadBudget {
    fn take(&mut self, line: &str) -> Result<(), TransportError> {
        self.lines += 1;
        self.bytes += line.len();
        if self.lines > MAX_HEAD_LINES || self.bytes > MAX_HEAD_BYTES {
            return Err(TransportError::Dropped(
                "the reply carried more header lines than the client reads".to_string(),
            ));
        }
        Ok(())
    }
}

fn read_chunks(reader: &mut impl BufRead) -> Result<Vec<u8>, TransportError> {
    let mut body = Vec::new();
    let mut too_large = false;
    each_chunk_piece(reader, &mut |piece| {
        if crate::numeric::usize_to_u64(body.len())
            .saturating_add(crate::numeric::usize_to_u64(piece.len()))
            > BODY_LIMIT
        {
            too_large = true;
            return ControlFlow::Break(());
        }
        body.extend_from_slice(piece);
        ControlFlow::Continue(())
    })?;
    if too_large {
        return Err(TransportError::Dropped(
            "the reply was larger than the client reads".to_string(),
        ));
    }
    Ok(body)
}

/// Read a chunked body, handing it over in pieces of at most [`STREAM_PIECE`], until the
/// last chunk or until `on_piece` breaks.
fn each_chunk_piece(
    reader: &mut impl BufRead,
    on_piece: &mut dyn FnMut(&[u8]) -> ControlFlow<()>,
) -> Result<(), TransportError> {
    let dropped = |why: &str| TransportError::Dropped(why.to_string());
    loop {
        let size_line = read_line(reader)?
            .ok_or_else(|| dropped("the connection closed inside a chunked reply"))?;
        let size_text = size_line.split(';').next().unwrap_or_default().trim();
        let size = u64::from_str_radix(size_text, 16)
            .map_err(|_| dropped("the reply carried a malformed chunk size"))?;
        if size == 0 {
            let mut trailers = HeadBudget::default();
            while let Some(line) = read_line(reader)? {
                if line.is_empty() {
                    break;
                }
                trailers.take(&line)?;
            }
            return Ok(());
        }
        let mut left = size;
        let mut buffer = [0u8; STREAM_PIECE];
        while left > 0 {
            let want = usize::try_from(left).map_or(STREAM_PIECE, |left| left.min(STREAM_PIECE));
            let read = reader
                .read(&mut buffer[..want])
                .map_err(|e| TransportError::Dropped(e.to_string()))?;
            if read == 0 {
                return Err(dropped("the connection closed inside a chunk"));
            }
            left -= crate::numeric::usize_to_u64(read);
            if on_piece(&buffer[..read]).is_break() {
                return Ok(());
            }
        }
        match read_line(reader)? {
            Some(line) if line.is_empty() => {}
            _ => return Err(dropped("a chunk did not end where its size said")),
        }
    }
}

/// One line without its `\r\n`, or `None` at the end of the stream.
fn read_line(reader: &mut impl BufRead) -> Result<Option<String>, TransportError> {
    let mut line = Vec::new();
    let read = reader
        .take(64 * 1024)
        .read_until(b'\n', &mut line)
        .map_err(|e| TransportError::Dropped(e.to_string()))?;
    if read == 0 {
        return Ok(None);
    }
    if !line.ends_with(b"\n") {
        return Err(TransportError::Dropped(
            "the connection closed inside a line of the reply".to_string(),
        ));
    }
    line.pop();
    if line.ends_with(b"\r") {
        line.pop();
    }
    Ok(Some(String::from_utf8_lossy(&line).into_owned()))
}

/// HTTP or HTTPS to a remote dux's web listeners, through ureq.
pub(crate) struct HttpTransport {
    base: String,
    url: Option<url::Url>,
    plain_http: PlainHttp,
    agent: ureq::Agent,
}

impl HttpTransport {
    /// `base` is the remote's URL, to which request paths are appended; `plain_http` says
    /// whether the remote was added with `--insecure`.
    pub(crate) fn new(base: &str, plain_http: PlainHttp) -> Self {
        let url = url::Url::parse(base).ok();
        let mut builder = ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_global(Some(REPLY_TIMEOUT))
            .http_status_as_error(false)
            .user_agent(USER_AGENT);
        if !url
            .as_ref()
            .is_some_and(|url| uses_environment_proxy(url, plain_http))
        {
            builder = builder.proxy(None);
        }
        Self {
            base: base.trim_end_matches('/').to_string(),
            url,
            plain_http,
            agent: builder.build().into(),
        }
    }

    /// Run `request` against `base` and answer once the reply has begun. `whole` bounds the
    /// whole exchange; with `None` only connecting is bounded.
    fn open(
        &self,
        request: &Request,
        base: &str,
        host: Option<&str>,
        whole: Option<Duration>,
    ) -> Result<ureq::http::Response<ureq::Body>, TransportError> {
        let mut builder = ureq::http::Request::builder()
            .method(request.method.as_str())
            .uri(format!("{base}{}", request.path))
            .header("Accept", "application/json");
        if let Some(host) = host {
            builder = builder.header("Host", host);
        }
        if let Some(token) = &request.bearer {
            builder = builder.header("Authorization", format!("Bearer {token}"));
        }
        if request.body.is_some() {
            builder = builder.header("Content-Type", "application/json");
        }
        let http_request = builder
            .body(request.body.clone().unwrap_or_default())
            .map_err(|error| TransportError::Unreachable(error.to_string()))?;
        // Resolving and connecting each get at most a third of the whole, so running out of
        // time before anything is sent is always a resolve or connect timeout, never the global one.
        let reaching = whole.map_or(CONNECT_TIMEOUT, |whole| CONNECT_TIMEOUT.min(whole / 3));
        let configured = self
            .agent
            .configure_request(http_request)
            .timeout_resolve(Some(reaching))
            .timeout_connect(Some(reaching))
            .timeout_global(whole);
        let http_request = configured.build();
        self.agent.run(http_request).map_err(|error| {
            if sent_nothing(&error) {
                TransportError::Unreachable(error.to_string())
            } else {
                TransportError::DroppedAfterSend(error.to_string())
            }
        })
    }

    /// One attempt at `request`: its whole reply.
    fn attempt(
        &self,
        request: &Request,
        base: &str,
        host: Option<&str>,
    ) -> Result<Response, TransportError> {
        let mut response = self.open(request, base, host, Some(time_allowed(request)))?;
        let head = reply_head(&response);
        let body = response
            .body_mut()
            .with_config()
            .limit(BODY_LIMIT)
            .read_to_vec()
            .map_err(|error| TransportError::DroppedAfterSend(error.to_string()))?;
        Ok(head.with_body(body))
    }

    /// One attempt at `request`, its body handed to `on_body` as it arrives.
    fn attempt_stream(
        &self,
        request: &Request,
        base: &str,
        host: Option<&str>,
        on_body: &mut dyn FnMut(&ReplyHead, &[u8]) -> ControlFlow<()>,
    ) -> Result<(), TransportError> {
        let mut response = self.open(request, base, host, None)?;
        let head = reply_head(&response);
        if on_body(&head, &[]).is_break() {
            return Ok(());
        }
        let mut reader = response.body_mut().as_reader();
        let mut buffer = [0u8; STREAM_PIECE];
        loop {
            let read = reader
                .read(&mut buffer)
                .map_err(|error| TransportError::DroppedAfterSend(error.to_string()))?;
            if read == 0 || on_body(&head, &buffer[..read]).is_break() {
                return Ok(());
            }
        }
    }

    /// Run `attempt` against the remote as written, or at each address its name must resolve
    /// to, moving to the next address only when one is unreachable.
    fn through_destinations<T>(
        &self,
        mut attempt: impl FnMut(&str, Option<&str>) -> Result<T, TransportError>,
    ) -> Result<T, TransportError> {
        let Some(url) = &self.url else {
            return attempt(&self.base, None);
        };
        let resolve = |host: &str, port: u16| {
            std::net::ToSocketAddrs::to_socket_addrs(&(host, port)).map(Iterator::collect)
        };
        let Some(addrs) = destinations(url, self.plain_http, &local_addresses(), resolve)? else {
            return attempt(&self.base, None);
        };
        let host = match url.port() {
            Some(port) => format!("{}:{port}", url.host_str().unwrap_or_default()),
            None => url.host_str().unwrap_or_default().to_string(),
        };
        let mut last = TransportError::Unreachable(format!("{host} has no address to reach"));
        for addr in addrs {
            match attempt(&format!("http://{addr}"), Some(&host)) {
                Err(TransportError::Unreachable(why)) => last = TransportError::Unreachable(why),
                other => return other,
            }
        }
        Err(last)
    }
}

/// `response`'s status and the headers whose values are text.
fn reply_head(response: &ureq::http::Response<ureq::Body>) -> ReplyHead {
    ReplyHead {
        status: response.status().as_u16(),
        headers: response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                Some((name.as_str().to_string(), value.to_str().ok()?.to_string()))
            })
            .collect(),
    }
}

/// Whether ureq failed before any of the request could have been sent (not built, name not
/// resolved, or connection not made); any other failure may follow the dux reading it.
fn sent_nothing(error: &ureq::Error) -> bool {
    use std::io::ErrorKind;
    match error {
        ureq::Error::Http(_)
        | ureq::Error::BadUri(_)
        | ureq::Error::InvalidProxyUrl
        | ureq::Error::HostNotFound
        | ureq::Error::ConnectionFailed
        | ureq::Error::Tls(_)
        | ureq::Error::Pem(_)
        | ureq::Error::Rustls(_)
        | ureq::Error::Timeout(ureq::Timeout::Resolve | ureq::Timeout::Connect) => true,
        ureq::Error::Io(io) => matches!(
            io.kind(),
            ErrorKind::ConnectionRefused
                | ErrorKind::HostUnreachable
                | ErrorKind::NetworkUnreachable
                | ErrorKind::NetworkDown
                | ErrorKind::AddrNotAvailable
                | ErrorKind::AddrInUse
                | ErrorKind::PermissionDenied
        ),
        _ => false,
    }
}

/// Whether a request to `url` may go through an environment proxy. Plain HTTP without
/// `--insecure` never may: it is allowed only because it stays on this machine or the tailnet.
pub(crate) fn uses_environment_proxy(url: &url::Url, plain_http: PlainHttp) -> bool {
    let loopback = match url.host() {
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    !loopback && (url.scheme() == "https" || plain_http == PlainHttp::Anywhere)
}

/// This machine's own interface addresses. A read that fails leaves this empty,
/// so a plain-HTTP request to a CGNAT address counts as off the tailnet.
pub(crate) fn local_addresses() -> Vec<std::net::IpAddr> {
    crate::tailscale::interfaces()
        .unwrap_or_default()
        .into_iter()
        .map(|(_, address)| address)
        .collect()
}

/// Whether plain HTTP may go to `ip` as a Tailscale address, given this machine's own addresses
/// `local`. 100.64.0.0/10 counts only while this machine holds an address in it: ordinary
/// carrier-grade NAT uses that range too, unencrypted.
pub(crate) fn tailnet_address(ip: std::net::IpAddr, local: &[std::net::IpAddr]) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(ip) => crate::tailscale::is_tailscale_cgnat(ip)
            && local.iter().any(
                |own| matches!(own, IpAddr::V4(own) if crate::tailscale::is_tailscale_cgnat(*own)),
            ),
        IpAddr::V6(ip) => crate::tailscale::is_tailscale_ipv6(ip),
    }
}

/// Where a plain-HTTP request to `url` must connect, or `None` to reach it as written. A
/// Tailscale name must resolve to Tailscale addresses only, as [`tailnet_address`] judges them.
pub(crate) fn destinations(
    url: &url::Url,
    plain_http: PlainHttp,
    local: &[std::net::IpAddr],
    resolve: impl Fn(&str, u16) -> std::io::Result<Vec<std::net::SocketAddr>>,
) -> Result<Option<Vec<std::net::SocketAddr>>, TransportError> {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
    if url.scheme() != "http" || plain_http == PlainHttp::Anywhere {
        return Ok(None);
    }
    let port = url.port_or_known_default().unwrap_or(80);
    let name = match url.host() {
        Some(url::Host::Domain(name)) => name,
        Some(url::Host::Ipv4(ip))
            if crate::tailscale::is_tailscale_cgnat(ip)
                && !tailnet_address(IpAddr::V4(ip), local) =>
        {
            return Err(TransportError::Refused(no_tailnet_here(ip)));
        }
        _ => return Ok(None),
    };
    let name = name.to_ascii_lowercase();
    if name == "localhost" {
        return Ok(Some(vec![
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port),
        ]));
    }
    if !name.ends_with(".ts.net") {
        return Ok(None);
    }
    let addrs = resolve(&name, port).map_err(|error| {
        TransportError::Unreachable(format!("could not look up {name}: {error}"))
    })?;
    if addrs.is_empty() {
        return Err(TransportError::Unreachable(format!(
            "{name} did not resolve to any address"
        )));
    }
    if let Some(IpAddr::V4(ip)) = addrs
        .iter()
        .map(SocketAddr::ip)
        .find(|ip| matches!(ip, IpAddr::V4(v4) if crate::tailscale::is_tailscale_cgnat(*v4)))
        && !tailnet_address(IpAddr::V4(ip), local)
    {
        return Err(TransportError::Refused(no_tailnet_here(ip)));
    }
    if let Some(outside) = addrs.iter().find(|addr| !tailnet_address(addr.ip(), local)) {
        return Err(TransportError::Refused(format!(
            "{name} resolved to {}, which is not a Tailscale address, so dux will not send to \
             it over plain HTTP. Use https://, or remove the remote and add it again with \
             --insecure if you trust every network between you and it",
            outside.ip()
        )));
    }
    Ok(Some(addrs))
}

/// The refusal for plain HTTP to `ip`, in Tailscale's IPv4 range, from a machine with no
/// address in that range.
fn no_tailnet_here(ip: std::net::Ipv4Addr) -> String {
    format!(
        "{ip} is in Tailscale's address range, but this machine has no address in that range, so \
         it is not on the tailnet and dux will not send to it over plain HTTP: the same range is \
         used by ordinary carrier networks. Use https://, or remove the remote and add it again \
         with --insecure if you trust every network between you and it"
    )
}

impl Transport for HttpTransport {
    fn send(&self, request: &Request) -> Result<Response, TransportError> {
        self.through_destinations(|base, host| self.attempt(request, base, host))
    }

    fn stream(
        &self,
        request: &Request,
        on_body: &mut dyn FnMut(&ReplyHead, &[u8]) -> ControlFlow<()>,
    ) -> Result<(), TransportError> {
        self.through_destinations(|base, host| self.attempt_stream(request, base, host, on_body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::test_server::{FakeDux, Reply, Seen, private_dir};

    #[test]
    fn a_request_reaches_the_socket_with_its_body_and_token() {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let fake = FakeDux::unix(&socket, |_| Reply::json(201, r#"{"id":"a1"}"#));
        let reply = UnixTransport::new(&socket)
            .send(&Request {
                method: Method::Post,
                path: "/api/v1/projects?operation=1".to_string(),
                body: Some(br#"{"path":"/src"}"#.to_vec()),
                bearer: Some("t0k".to_string()),
                timeout: None,
            })
            .expect("a reply");
        assert_eq!(reply.status, 201);
        assert_eq!(reply.body, br#"{"id":"a1"}"#);
        let seen = fake.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].method, "POST");
        assert_eq!(seen[0].path, "/api/v1/projects?operation=1");
        assert_eq!(seen[0].body, r#"{"path":"/src"}"#);
        assert_eq!(seen[0].header("authorization"), Some("Bearer t0k"));
        assert_eq!(seen[0].header("user-agent"), Some("dux CLI"));
    }

    /// The replies [`a_reply_is_read_whole_and_only_within_the_client_limits`]
    /// reads, by path: framings to read whole, and ones past the client's
    /// limits.
    fn reply_at_the_limits(seen: &Seen) -> Reply {
        match seen.path.as_str() {
            "/chunked" => Reply::Raw(
                "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n5\r\nhello\r\n7;x=1\r\n, world\r\n0\r\n\r\n"
                    .to_string(),
            ),
            "/overflowing-chunk" => Reply::Raw(
                "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n1\r\nx\r\nffffffffffffffff\r\nabc"
                    .to_string(),
            ),
            "/oversized-chunk" => Reply::Raw(
                "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n4000001\r\nabc".to_string(),
            ),
            "/many-headers" => Reply::Raw(format!(
                "HTTP/1.1 200 OK\r\n{}content-length: 0\r\n\r\n",
                "x-filler: 1\r\n".repeat(500)
            )),
            "/endless" => Reply::Slow(
                std::iter::once("HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n".to_string())
                    .chain(std::iter::repeat_n("6\r\nline\r\n\r\n".to_string(), 20))
                    .collect(),
                Duration::from_millis(700),
            ),
            "/no-body" => Reply::Raw(
                "HTTP/1.1 401 Unauthorized\r\nx-dux-reason: auth-required\r\ncontent-length: 0\r\n\r\n"
                    .to_string(),
            ),
            "/cut-short" => Reply::Raw(
                "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n5\r\nhello\r\n".to_string(),
            ),
            "/trickle" => Reply::Slow(
                std::iter::once("HTTP/1.1 200 OK\r\n".to_string())
                    .chain(std::iter::repeat_n("x-slow: 1\r\n".to_string(), 40))
                    .collect(),
                Duration::from_millis(100),
            ),
            _ => Reply::Raw("HTTP/1.1 404 Not Found\r\n\r\nunknown session".to_string()),
        }
    }

    #[test]
    fn a_reply_is_read_whole_and_only_within_the_client_limits() {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let _fake = FakeDux::unix(&socket, reply_at_the_limits);
        let transport = UnixTransport::new(&socket);
        let chunked = transport.send(&Request::get("/chunked")).unwrap();
        assert_eq!(
            (chunked.status, chunked.body.as_slice()),
            (200, &b"hello, world"[..])
        );
        let to_close = transport.send(&Request::get("/other")).unwrap();
        assert_eq!(
            (to_close.status, to_close.body.as_slice()),
            (404, &b"unknown session"[..])
        );
        for path in ["/overflowing-chunk", "/oversized-chunk", "/many-headers"] {
            assert!(
                matches!(
                    transport.send(&Request::get(path)),
                    Err(TransportError::DroppedAfterSend(_))
                ),
                "{path}"
            );
        }
        // A body is handed over as it arrives and ends with the reply, whatever
        // its framing, with the status it came with.
        let mut got = Vec::new();
        let ended = transport.stream(&Request::get("/chunked"), &mut |head, piece| {
            got.push((head.status, piece.to_vec()));
            std::ops::ControlFlow::Continue(())
        });
        assert_eq!(ended, Ok(()));
        assert!(got.iter().all(|(status, _)| *status == 200), "{got:?}");
        let joined: Vec<u8> = got.into_iter().flat_map(|(_, piece)| piece).collect();
        assert_eq!(joined, b"hello, world");
        let mut refused = Vec::new();
        let ended = transport.stream(&Request::get("/other"), &mut |head, piece| {
            refused.push((head.status, piece.to_vec()));
            std::ops::ControlFlow::Continue(())
        });
        assert_eq!(ended, Ok(()));
        assert_eq!(
            refused.last(),
            Some(&(404, b"unknown session".to_vec())),
            "the body, with the status it came with"
        );
        // The status and headers reach the caller even when the body has
        // nothing in it: a reply with no body is told apart from no reply.
        let mut heads = Vec::new();
        let ended = transport.stream(&Request::get("/no-body"), &mut |head, piece| {
            assert_eq!(piece, b"");
            heads.push((head.status, head.header("x-dux-reason").map(str::to_string)));
            std::ops::ControlFlow::Continue(())
        });
        assert_eq!(
            (ended, heads),
            (Ok(()), vec![(401, Some("auth-required".to_string()))])
        );
        assert!(
            matches!(
                transport.stream(&Request::get("/cut-short"), &mut |_, _| {
                    std::ops::ControlFlow::Continue(())
                }),
                Err(TransportError::DroppedAfterSend(_))
            ),
            "a stream that ends without its last chunk was cut off"
        );

        // A stream that never ends is read as it comes: its first line arrives
        // after the request's own time (300 ms) has passed, which a stream is
        // not held to, and it stops when the caller says so, long before the
        // server would have finished (fourteen seconds of lines).
        let started = std::time::Instant::now();
        let mut first = None;
        let stopped = transport.stream(
            &Request {
                timeout: Some(Duration::from_millis(300)),
                ..Request::get("/endless")
            },
            &mut |_, piece| {
                if piece.is_empty() {
                    return std::ops::ControlFlow::Continue(());
                }
                first = Some((started.elapsed(), piece.to_vec()));
                std::ops::ControlFlow::Break(())
            },
        );
        assert_eq!(stopped, Ok(()));
        let (at, piece) = first.expect("a piece arrived");
        assert_eq!(piece, b"line\r\n");
        assert!(at > Duration::from_millis(500), "{at:?}");
        assert!(at < Duration::from_secs(3), "{at:?}");

        let started = std::time::Instant::now();
        let trickled = transport.send(&Request {
            timeout: Some(Duration::from_secs(1)),
            ..Request::get("/trickle")
        });
        assert!(
            matches!(trickled, Err(TransportError::DroppedAfterSend(_))),
            "{trickled:?}"
        );
        assert!(
            started.elapsed() < Duration::from_millis(2500),
            "one deadline for the whole reply, not one per read: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn the_probe_gives_up_at_once_on_a_socket_that_never_accepts() {
        let dir = private_dir();
        let path = dir.path().join("dux.sock");
        let listener =
            socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None).unwrap();
        listener
            .bind(&socket2::SockAddr::unix(&path).unwrap())
            .unwrap();
        listener.listen(0).unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        let probe = path.clone();
        std::thread::spawn(move || {
            let transport = UnixTransport::new(probe);
            let mut held = Vec::new();
            // Connections pile up until the queue is full: one on Linux, more
            // on macOS, which sizes even a zero backlog's queue itself.
            for _ in 0..1024 {
                match std::os::unix::net::UnixStream::connect(transport.path()) {
                    Ok(stream) => held.push(stream),
                    // macOS refuses a connect to a full queue at once instead
                    // of waiting, so the queue is full here.
                    Err(_) => break,
                }
                if !transport.answers() {
                    let _ = done.send(false);
                    return;
                }
            }
            let _ = done.send(transport.answers());
        });
        let answered = finished
            .recv_timeout(Duration::from_secs(5))
            .expect("the probe never hangs on a full socket");
        assert!(!answered, "a socket that accepts nobody does not answer");
        drop(listener);
    }

    #[test]
    fn only_https_and_insecure_remotes_may_go_through_an_environment_proxy() {
        let safe = PlainHttp::SafeNetworksOnly;
        for (url, plain_http, proxied) in [
            ("https://dux.example.com", safe, true),
            ("http://192.168.1.20:3890", PlainHttp::Anywhere, true),
            ("http://100.101.2.3:3890", safe, false),
            ("http://box.tail1234.ts.net:3890", safe, false),
            ("http://localhost:3890", safe, false),
            ("http://127.0.0.1:3890", safe, false),
            ("https://127.0.0.1:3890", safe, false),
        ] {
            let url = url::Url::parse(url).unwrap();
            assert_eq!(uses_environment_proxy(&url, plain_http), proxied, "{url}");
        }
    }

    #[test]
    fn localhost_is_loopback_and_a_tailnet_name_must_resolve_to_the_tailnet() {
        let never = |_: &str, _: u16| -> std::io::Result<Vec<std::net::SocketAddr>> {
            panic!("this destination is not looked up")
        };
        let resolves_to = |addrs: &'static [&'static str]| {
            move |_: &str, port: u16| -> std::io::Result<Vec<std::net::SocketAddr>> {
                Ok(addrs
                    .iter()
                    .map(|ip| std::net::SocketAddr::new(ip.parse().unwrap(), port))
                    .collect())
            }
        };
        let url = |text: &str| url::Url::parse(text).unwrap();
        let tailnet: &[std::net::IpAddr] = &["100.100.1.1".parse().unwrap()];

        assert_eq!(
            destinations(
                &url("http://localhost:3890"),
                PlainHttp::SafeNetworksOnly,
                tailnet,
                never
            )
            .unwrap(),
            Some(vec![
                "127.0.0.1:3890".parse().unwrap(),
                "[::1]:3890".parse().unwrap()
            ])
        );
        assert_eq!(
            destinations(
                &url("http://box.tail1234.ts.net:3890"),
                PlainHttp::SafeNetworksOnly,
                tailnet,
                resolves_to(&["100.101.2.3", "fd7a:115c:a1e0::5"])
            )
            .unwrap(),
            Some(vec![
                "100.101.2.3:3890".parse().unwrap(),
                "[fd7a:115c:a1e0::5]:3890".parse().unwrap()
            ])
        );
        let refused = destinations(
            &url("http://box.tail1234.ts.net:3890"),
            PlainHttp::SafeNetworksOnly,
            tailnet,
            resolves_to(&["100.101.2.3", "203.0.113.9"]),
        )
        .unwrap_err();
        let TransportError::Refused(why) = refused else {
            panic!("{refused:?}")
        };
        assert!(why.contains("--insecure"), "{why}");
        assert!(why.contains("203.0.113.9"), "{why}");
        assert_eq!(
            destinations(
                &url("http://box.tail1234.ts.net:3890"),
                PlainHttp::Anywhere,
                tailnet,
                never
            )
            .unwrap(),
            None,
            "a remote added with --insecure is reached as written"
        );
        assert_eq!(
            destinations(
                &url("https://dux.example.com"),
                PlainHttp::SafeNetworksOnly,
                tailnet,
                never
            )
            .unwrap(),
            None
        );
        assert_eq!(
            destinations(
                &url("http://100.101.2.3:3890"),
                PlainHttp::SafeNetworksOnly,
                tailnet,
                never
            )
            .unwrap(),
            None
        );
    }

    /// Plain HTTP to 100.64.0.0/10, written as an address or reached through a
    /// Tailscale name, goes out only while this machine holds an address in
    /// that range itself.
    #[test]
    fn a_tailscale_ipv4_address_is_refused_from_a_machine_off_the_tailnet() {
        let off: &[std::net::IpAddr] = &["192.168.1.5".parse().unwrap(), "::1".parse().unwrap()];
        let on: &[std::net::IpAddr] = &["100.100.1.1".parse().unwrap()];
        let resolves = |_: &str, port: u16| -> std::io::Result<Vec<std::net::SocketAddr>> {
            Ok(vec![std::net::SocketAddr::new(
                "100.101.2.3".parse().unwrap(),
                port,
            )])
        };
        for text in ["http://100.101.2.3:3890", "http://box.tail1234.ts.net:3890"] {
            let url = url::Url::parse(text).unwrap();
            let refused =
                destinations(&url, PlainHttp::SafeNetworksOnly, off, resolves).unwrap_err();
            let TransportError::Refused(why) = refused else {
                panic!("{text}: {refused:?}")
            };
            assert!(
                why.contains("https://") && why.contains("--insecure"),
                "{why}"
            );
            assert!(destinations(&url, PlainHttp::SafeNetworksOnly, on, resolves).is_ok());
            assert_eq!(
                destinations(&url, PlainHttp::Anywhere, off, resolves).unwrap(),
                None
            );
        }
    }

    #[test]
    fn a_connection_that_closes_after_the_request_is_dropped_after_send_and_a_missing_socket_unreachable()
     {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let _fake = FakeDux::unix(&socket, |_| Reply::Close);
        let transport = UnixTransport::new(&socket);
        assert!(matches!(
            transport.send(&Request::get("/api/v1/build")),
            Err(TransportError::DroppedAfterSend(_))
        ));
        let missing = UnixTransport::new(dir.path().join("absent.sock"));
        assert!(!missing.answers());
        assert!(matches!(
            missing.send(&Request::get("/api/v1/build")),
            Err(TransportError::Unreachable(_))
        ));
    }

    #[test]
    fn an_http_request_that_never_left_is_unreachable_and_one_that_did_is_dropped_after_send() {
        let post = |timeout| Request {
            method: Method::Post,
            body: Some(b"{}".to_vec()),
            timeout: Some(timeout),
            ..Request::get("/api/v1/sessions/a1/kill")
        };
        // Nothing listens on this port: the connect is refused.
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed = free.local_addr().unwrap();
        drop(free);
        let refused = HttpTransport::new(&format!("http://{closed}"), PlainHttp::Anywhere)
            .send(&post(Duration::from_secs(2)));
        assert!(
            matches!(refused, Err(TransportError::Unreachable(_))),
            "{refused:?}"
        );
        // A documentation address no network routes: the connect never completes, or is
        // refused by the network at once.
        let blackholed = HttpTransport::new("http://192.0.2.1:9", PlainHttp::Anywhere)
            .send(&post(Duration::from_millis(600)));
        assert!(
            matches!(blackholed, Err(TransportError::Unreachable(_))),
            "{blackholed:?}"
        );
        // Accepted and read whole, then never answered.
        let (_fake, addr) = FakeDux::tcp(|_| Reply::Hang(Duration::from_secs(5)));
        let silent = HttpTransport::new(&format!("http://{addr}"), PlainHttp::Anywhere)
            .send(&post(Duration::from_millis(600)));
        assert!(
            matches!(silent, Err(TransportError::DroppedAfterSend(_))),
            "{silent:?}"
        );
    }

    #[test]
    fn the_http_transport_carries_the_same_request() {
        const NO_BODY: &str =
            "HTTP/1.1 401 Unauthorized\r\nX-Dux-Reason: auth-required\r\ncontent-length: 0\r\n\r\n";
        let (fake, addr) = FakeDux::tcp(|seen| match seen.path.as_str() {
            "/endless" => Reply::Slow(
                std::iter::once(
                    "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n".to_string(),
                )
                .chain(std::iter::repeat_n("6\r\nline\r\n\r\n".to_string(), 20))
                .collect(),
                Duration::from_millis(700),
            ),
            "/no-body" => Reply::Raw(NO_BODY.to_string()),
            _ => Reply::json(200, r#"{"ok":true}"#),
        });
        let reply = HttpTransport::new(&format!("http://{addr}/"), PlainHttp::SafeNetworksOnly)
            .send(&Request {
                method: Method::Delete,
                path: "/api/v1/sessions/a1?operation=1".to_string(),
                body: None,
                bearer: Some("t0k".to_string()),
                timeout: None,
            })
            .unwrap();
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body, br#"{"ok":true}"#);
        let seen = fake.seen();
        assert_eq!(seen[0].method, "DELETE");
        assert_eq!(seen[0].path, "/api/v1/sessions/a1?operation=1");
        assert_eq!(seen[0].header("authorization"), Some("Bearer t0k"));

        let by_name = format!("http://localhost:{}", addr.port());
        let reply = HttpTransport::new(&by_name, PlainHttp::SafeNetworksOnly)
            .send(&Request::get("/api/v1/build"))
            .expect("localhost reaches this machine's loopback");
        assert_eq!(reply.status, 200);
        assert_eq!(
            fake.seen()[1].header("host"),
            Some(format!("localhost:{}", addr.port()).as_str()),
            "the request still names the host it was given"
        );

        let mut heads = Vec::new();
        let ended = HttpTransport::new(&format!("http://{addr}"), PlainHttp::SafeNetworksOnly)
            .stream(&Request::get("/no-body"), &mut |head, _| {
                heads.push((head.status, head.header("x-dux-reason").map(str::to_string)));
                std::ops::ControlFlow::Continue(())
            });
        assert_eq!(
            (ended, heads),
            (Ok(()), vec![(401, Some("auth-required".to_string()))])
        );

        // Its body is handed over as it arrives too, past the request's own time.
        let started = std::time::Instant::now();
        let mut first = None;
        let stopped = HttpTransport::new(&format!("http://{addr}"), PlainHttp::SafeNetworksOnly)
            .stream(
                &Request {
                    timeout: Some(Duration::from_millis(300)),
                    ..Request::get("/endless")
                },
                &mut |head, piece| {
                    if piece.is_empty() {
                        return std::ops::ControlFlow::Continue(());
                    }
                    first = Some((head.status, started.elapsed(), piece.to_vec()));
                    std::ops::ControlFlow::Break(())
                },
            );
        assert_eq!(stopped, Ok(()));
        let (status, at, piece) = first.expect("a piece arrived");
        assert_eq!((status, piece.as_slice()), (200, &b"line\r\n"[..]));
        assert!(at > Duration::from_millis(500), "{at:?}");
        assert!(at < Duration::from_secs(3), "{at:?}");
    }
}
