//! A server connection for any method, with streamed request content and a response the program
//! writes. No socket, no clock, no file: bytes and decisions in, events and bytes out.
//!
//! [`crate::Session`] serves files; [`Connection`] is for everything else. Both use the same head
//! parser, framing rules, chunked decoder and response writer.
//!
//! Drive it like this:
//!
//! 1. [`Connection::feed`] the bytes received. It returns how many it took; offer the rest again
//!    after taking events and output.
//! 2. Call [`Connection::poll_event`] until it returns `None`: one [`Event::Head`], any number of
//!    [`Event::Body`], then [`Event::End`], or [`Event::Failed`].
//! 3. Answer with [`Connection::respond`], or with [`Connection::start_response`],
//!    [`Connection::write_body`] and [`Connection::finish`].
//! 4. Write what [`Connection::poll_transmit`] hands out. A further request is read by
//!    `poll_event` once the response has been taken, so go back to 2.
//! 5. Report end of stream with [`Connection::peer_closed`], and close as
//!    [`Connection::close_stage`] says. To limit time, call [`Connection::on_time`] after each of
//!    the steps above and wait no longer than [`Connection::next_deadline`] says.
//!
//! Content is handed over as it arrives and never collected. A program that stops calling
//! `poll_event` stops `feed` from taking bytes once [`ConnLimits::input_window`] is full (the body
//! [`crate::Timeouts`] keep running meanwhile).
//!
//! `Expect: 100-continue` (RFC 9110 section 10.1.1): the `100 Continue` is queued by the first
//! `poll_event` after the head, which is the program asking for the content. A program that
//! answers on `Event::Head` instead sends only its final status.
//!
//! A response started before [`Event::End`] of a request with content ends the reading of that
//! request: the rest of its content is discarded and the connection closes after the response
//! (RFC 9112 section 9.3 paragraph 7 requires reading it all or closing). Read to `End` first to
//! keep the connection. There is no reading and writing of content at once.
//!
//! `CONNECT` is refused with `501` and the authority form of the target with `400`. The asterisk
//! form is taken for `OPTIONS` alone (RFC 9112 section 3.2.4) and delivered with the path `*`,
//! which asks about the server as a whole (RFC 9110 section 9.3.7) and names no resource; with any
//! other method it is `400`. An absolute-form `OPTIONS` target with an empty path and no query
//! (`OPTIONS http://host`) is that same request (RFC 9112 section 3.2.4 paragraph 5) and is
//! delivered as `*` too, because an empty path is not equivalent to `/` for `OPTIONS` (RFC 9110
//! section 4.2.3 paragraph 4); for every other method the empty path is `/`. The path is delivered
//! raw: see [`crate::sanitize_path`], which refuses `*`.
//!
//! # TLS
//!
//! The connection feeds and drains plaintext only (RFC 9112 section 9.7 paragraph 2: once the TLS
//! handshake is done it is a normal connection for HTTP). Put a TLS engine between the socket and
//! the connection and say so with [`Transport::Secure`]; it is reported with every request.
//!
//! ```
//! use httpkit::conn::{ConnConfig, Connection, Event, Response, Transport};
//!
//! /// Stands in for a TLS engine: it takes records and gives plaintext, and the reverse.
//! struct Engine;
//! impl Engine {
//!     fn open(&mut self, wire: &[u8]) -> Vec<u8> {
//!         wire.iter().map(|b| b ^ 0x55).collect()
//!     }
//!     fn seal(&mut self, plain: &[u8]) -> Vec<u8> {
//!         plain.iter().map(|b| b ^ 0x55).collect()
//!     }
//! }
//!
//! let mut tls = Engine;
//! let mut conn = Connection::new(ConnConfig::default(), Transport::Secure);
//! // What the client's engine put on the socket.
//! let from_socket = tls.seal(b"POST /enroll HTTP/1.1\r\nHost: h\r\nContent-Length: 3\r\n\r\ncsr");
//! let mut to_socket = Vec::new();
//!
//! let opened = tls.open(&from_socket);
//! let mut plain = &opened[..];
//! let mut content = Vec::new();
//! let mut secure = false;
//! let mut buf = [0u8; 512];
//! loop {
//!     let taken = conn.feed(plain);
//!     plain = &plain[taken..];
//!     let mut events = 0;
//!     while let Some(event) = conn.poll_event() {
//!         events += 1;
//!         match event {
//!             Event::Head(head) => secure = head.transport == Transport::Secure,
//!             Event::Body(piece) => content.extend_from_slice(piece),
//!             Event::End(_) => {
//!                 let status = if secure { 201 } else { 403 };
//!                 conn.respond(Response::new(status).body(b"certificate".to_vec())).unwrap();
//!             }
//!             _ => break,
//!         }
//!     }
//!     let n = conn.poll_transmit(&mut buf);
//!     to_socket.extend(tls.seal(&buf[..n]));
//!     if plain.is_empty() && events == 0 && n == 0 {
//!         break;
//!     }
//! }
//! assert_eq!(content, b"csr");
//! assert!(tls.open(&to_socket).starts_with(b"HTTP/1.1 201 Created\r\n"));
//! ```

use core::fmt;
use core::time::Duration;

use crate::body::{Expectation, Framing, expectation_of, framing_of};
use crate::chunked::{ChunkedDecoder, ChunkedError, ChunkedLimits, Progress, TrailerField};
use crate::chunked_out::{self, encode_chunk, encode_last_chunk, framing_for_unknown_length};
use crate::date::format_http_date;
use crate::lifecycle::{CloseReason, CloseStage, Deadline, DeadlineKind, Timeouts, deadline};
use crate::request::{
    Authority, Delimited, Limits, ParseError, Version, delimit_head, parse_parts,
};
use crate::response::{ResponseError, StatusLine, encode_status_head};
use crate::{octets, redact};

/// The first octet of a TLS record of content type `handshake(22)` (RFC 9846 section 5.1).
const TLS_HANDSHAKE: u8 = 22;

/// How the bytes reached the program, as the program says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Transport {
    /// Straight from the socket. A TLS `ClientHello` closes the connection unanswered, and an
    /// absolute-form target must say `http`.
    Plain,
    /// Through TLS that the program runs. An absolute-form target must say `https`.
    Secure,
}

/// The sizes a [`Connection`] holds to. Start from the default and change fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConnLimits {
    /// The request head.
    pub head: Limits,
    /// Request content: [`ChunkedLimits::max_body`] bounds it under either framing (`413`), the
    /// other fields bound chunked framing.
    pub content: ChunkedLimits,
    /// Most input held while content arrives (default 64 KiB; 0 is taken as 1). Bytes that came
    /// with the head are held up to the head's bound, `max_head + 1`.
    pub input_window: usize,
    /// Most output held for [`Connection::write_body`] (default 64 KiB; 0 is taken as 1). Chunk
    /// framing may go a few octets past it. [`Connection::respond`] is not held to it.
    pub output_window: usize,
}

impl Default for ConnLimits {
    fn default() -> Self {
        Self {
            head: Limits::default(),
            content: ChunkedLimits::default(),
            input_window: 64 * 1024,
            output_window: 64 * 1024,
        }
    }
}

/// How a [`Connection`] is set up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConnConfig {
    /// Sizes.
    pub limits: ConnLimits,
    /// Times; they act only through [`Connection::on_time`], except [`Timeouts::drain_bytes`].
    pub timeouts: Timeouts,
}

/// How the content of a request is delimited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequestContent {
    /// There is none.
    Empty,
    /// This many octets.
    Length(u64),
    /// The chunked coding; the length is not known.
    Chunked,
}

/// A request head.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RequestHead {
    /// The method token as received; methods are case-sensitive.
    pub method: String,
    /// The version.
    pub version: Version,
    /// The raw path, still percent-encoded, starting with `/`; or `*`, for the
    /// server-wide `OPTIONS` only: `OPTIONS *`, and `OPTIONS http://host` with an empty path and no
    /// query. `OPTIONS http://host?q` keeps the `/` that origin-form needs.
    pub path: String,
    /// The raw query.
    pub query: Option<String>,
    /// From an absolute-form target, else from `Host`.
    pub authority: Option<Authority>,
    /// Field lines, names lowercased, values trimmed, in order.
    pub headers: Vec<(String, String)>,
    /// Whether the client lets the connection stay open.
    pub persistent: bool,
    /// What content follows.
    pub content: RequestContent,
    /// The client waits for `100 Continue` before it sends the content.
    pub expects_continue: bool,
    /// What the program said at creation.
    pub transport: Transport,
}

/// Credential fields and the query are redacted.
impl fmt::Debug for RequestHead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            method,
            version,
            path,
            query,
            authority,
            headers,
            persistent,
            content,
            expects_continue,
            transport,
        } = self;
        f.debug_struct("RequestHead")
            .field("method", method)
            .field("version", version)
            .field("path", path)
            .field("query", &query.as_ref().map(|_| redact::Hidden))
            .field("authority", authority)
            .field("headers", &redact::Fields(headers, &[]))
            .field("persistent", persistent)
            .field("content", content)
            .field("expects_continue", expects_continue)
            .field("transport", transport)
            .finish()
    }
}

impl RequestHead {
    /// The first value of the field called `name` (lowercase).
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// How many field lines are called `name` (lowercase).
    #[must_use]
    pub fn header_count(&self, name: &str) -> usize {
        self.headers.iter().filter(|(n, _)| n == name).count()
    }
}

/// Why there is no (whole) request. The connection has queued the answer itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Failure {
    /// The head was refused.
    Head(ParseError),
    /// The framing fields were refused, with this status.
    Framing(u16),
    /// The declared length is over [`ChunkedLimits::max_body`] (`413`).
    TooLarge,
    /// An expectation other than `100-continue` (`417`).
    Expectation,
    /// The chunked content was faulty (`400`) or over a limit (`413`).
    Chunked(ChunkedError),
    /// The peer closed before the request was complete (`400`).
    Incomplete,
    /// A [`Timeouts`] limit passed: `408`, or no answer for [`CloseReason::WriteStalled`].
    TimedOut(CloseReason),
}

impl Failure {
    /// The status the connection answered with, if it answered.
    #[must_use]
    pub fn status(self) -> Option<u16> {
        Some(match self {
            Self::Head(e) => e.status(),
            Self::Framing(code) => code,
            Self::TooLarge => 413,
            Self::Expectation => 417,
            Self::Chunked(e) if e.is_limit() => 413,
            Self::Chunked(_) | Self::Incomplete => 400,
            Self::TimedOut(CloseReason::WriteStalled) => return None,
            Self::TimedOut(_) => 408,
        })
    }
}

/// What [`Connection::poll_event`] has to say.
#[non_exhaustive]
pub enum Event<'a> {
    /// A request begins.
    Head(Box<RequestHead>),
    /// The next piece of its content, never empty.
    Body(&'a [u8]),
    /// The content is complete; the trailer fields of chunked content.
    End(Vec<TrailerField>),
    /// The request was refused or cut short. No [`Event::End`] follows for it.
    Failed(Failure),
}

/// A piece of content is only counted.
impl fmt::Debug for Event<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Head(head) => f.debug_tuple("Head").field(head).finish(),
            Self::Body(piece) => f
                .debug_tuple("Body")
                .field(&redact::Octets(piece.len()))
                .finish(),
            Self::End(trailers) => f.debug_tuple("End").field(trailers).finish(),
            Self::Failed(failure) => f.debug_tuple("Failed").field(failure).finish(),
        }
    }
}

/// A final response. The connection adds `Content-Length` or `Transfer-Encoding`, `Connection`
/// and `Date`, and chooses the reason phrase.
#[derive(Clone, PartialEq, Eq)]
pub struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    content: Vec<u8>,
    close: bool,
}

/// Credential fields are redacted and the content is only counted.
impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            status,
            headers,
            content,
            close,
        } = self;
        f.debug_struct("Response")
            .field("status", status)
            .field("headers", &redact::Fields(headers, &[]))
            .field("content", &redact::Octets(content.len()))
            .field("close", close)
            .finish()
    }
}

impl Response {
    /// A response with this status, 200 to 599.
    #[must_use]
    pub fn new(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            content: Vec::new(),
            close: false,
        }
    }

    /// Adds a field. The name may hold letters, digits and `-`. A `405` needs `Allow` (RFC 9110
    /// section 15.5.6), which is the program's to add.
    #[must_use]
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// The whole content, for [`Connection::respond`]. It is not sent for `HEAD`, `204`, `205`
    /// or `304`; for `HEAD` give what `GET` would send, as its length is announced.
    #[must_use]
    pub fn body(mut self, content: Vec<u8>) -> Self {
        self.content = content;
        self
    }

    /// Closes the connection after this response.
    #[must_use]
    pub fn close(mut self) -> Self {
        self.close = true;
        self
    }
}

/// Why a response call was refused. Nothing was written unless the variant says so.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SendError {
    /// No request is waiting for a response.
    NoRequest,
    /// `write_body` or `finish` without a response started and unfinished.
    NotStarted,
    /// Not a final status: 200 to 599.
    Status(u16),
    /// A field the connection writes itself.
    ReservedField(String),
    /// A field that would corrupt the head.
    Field(ResponseError),
    /// [`Connection::start_response`] was given content; use [`Connection::write_body`].
    ContentGiven,
    /// More content than the announced length.
    TooMuchContent,
    /// Less content than the announced length. The response is over and the connection closes,
    /// so the peer sees it as incomplete.
    TooLittleContent,
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "response refused: {self:?}")
    }
}

impl std::error::Error for SendError {}

/// The reason phrases RFC 9110 section 15 recommends (431: RFC 6585 section 5); empty otherwise,
/// which RFC 9112 section 4 allows.
fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        407 => "Proxy Authentication Required",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        417 => "Expectation Failed",
        421 => "Misdirected Request",
        422 => "Unprocessable Content",
        426 => "Upgrade Required",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        _ => "",
    }
}

fn status_line(code: u16) -> StatusLine {
    StatusLine {
        code,
        reason: reason(code),
    }
}

/// Where the reading of requests stands.
enum Reading {
    /// Waiting for a head.
    Head,
    /// This many octets of content to come, more than zero.
    Length(u64),
    Chunked(Box<ChunkedDecoder>),
    /// The content is complete and `End` not yet delivered.
    Ending(Vec<TrailerField>),
    /// `End` delivered; the response is outstanding.
    Ended,
    /// Nothing more is read.
    Stopped,
}

/// How the content of the response being written goes out.
#[derive(Clone, Copy)]
enum Writing {
    /// Octets still owed to `Content-Length`.
    Length(u64),
    Chunked,
    /// Delimited by the close of the connection.
    Close,
    /// This response has no content, whatever is written.
    Discard,
}

#[derive(Clone, Copy)]
enum Answer {
    Awaited,
    Writing(Writing),
    Sent,
}

/// The request being served.
#[derive(Clone, Copy)]
struct Exchange {
    version: Version,
    persistent: bool,
    head_method: bool,
    answer: Answer,
}

/// An [`Event`] before it borrows the piece.
enum Step {
    Head(Box<RequestHead>),
    Body,
    End(Vec<TrailerField>),
    Failed(Failure),
}

/// One server connection. `P` is whatever the program wants to keep with it, such as who the TLS
/// peer proved to be; httpkit never looks at it.
///
/// # Keeping a TLS peer identity
///
/// Store an identity in `P` only after the handshake has finished on a connection that is
/// [`Transport::Secure`], and only from what the TLS engine verified (the client certificate it
/// accepted), never from request fields: [`RequestHead::headers`] holds whatever the client sent,
/// so a field such as `X-Client-Cert` is as forgeable as any other. `P` is given at
/// [`Connection::with_peer`] and has no setter, so build the connection after the handshake, and
/// give a plaintext connection a `P` that says there is no identity (an `Option`, not a default
/// that looks like one).
///
/// ```
/// use httpkit::conn::{ConnConfig, Connection, Event, Transport};
///
/// /// What the program keeps: `None` unless TLS verified a peer.
/// #[derive(Debug, PartialEq)]
/// struct Peer(Option<String>);
///
/// /// What the program's TLS engine says after its handshake: the verified subject, if any.
/// fn handshake_subject() -> Option<String> {
///     Some("CN=enroller".to_owned())
/// }
///
/// // Secure, and the handshake is done: the identity comes from the engine.
/// let peer = Peer(handshake_subject());
/// let mut secure = Connection::with_peer(ConnConfig::default(), Transport::Secure, peer);
/// // Plaintext: there is no identity, whatever the request says.
/// let mut plain = Connection::with_peer(ConnConfig::default(), Transport::Plain, Peer(None));
///
/// let request = b"GET / HTTP/1.1\r\nHost: h\r\nX-Client-Cert: CN=admin\r\n\r\n";
/// for conn in [&mut secure, &mut plain] {
///     conn.feed(request);
///     let mut claimed = None;
///     while let Some(event) = conn.poll_event() {
///         if let Event::Head(head) = event {
///             // A request field is data from the client, not an identity.
///             claimed = head.header("x-client-cert").map(str::to_owned);
///         }
///     }
///     assert_eq!(claimed.as_deref(), Some("CN=admin"));
/// }
/// assert_eq!(secure.peer(), &Peer(Some("CN=enroller".to_owned())));
/// assert_eq!(plain.peer(), &Peer(None));
/// ```
// Each flag records an independent fact about the two directions of the stream.
#[allow(clippy::struct_excessive_bools)]
pub struct Connection<P = ()> {
    cfg: ConnConfig,
    transport: Transport,
    peer: P,
    inbuf: Vec<u8>,
    /// The piece of content last handed out.
    piece: Vec<u8>,
    skipped_blank: bool,
    reading: Reading,
    exchange: Option<Exchange>,
    continue_owed: bool,
    out: Vec<u8>,
    out_pos: usize,
    failure: Option<Failure>,
    close_after: bool,
    closed: bool,
    received: bool,
    eof: bool,
    done: bool,
    reason: Option<CloseReason>,
    now: Option<u64>,
    waiting: Option<DeadlineKind>,
    since: Option<Duration>,
    body_received: u64,
    drained: u64,
}

impl Connection<()> {
    /// A new connection.
    #[must_use]
    pub fn new(cfg: ConnConfig, transport: Transport) -> Self {
        Self::with_peer(cfg, transport, ())
    }
}

impl<P> Connection<P> {
    /// A new connection that keeps `peer` for the program.
    #[must_use]
    pub fn with_peer(cfg: ConnConfig, transport: Transport, peer: P) -> Self {
        Self {
            cfg,
            transport,
            peer,
            inbuf: Vec::new(),
            piece: Vec::new(),
            skipped_blank: false,
            reading: Reading::Head,
            exchange: None,
            continue_owed: false,
            out: Vec::new(),
            out_pos: 0,
            failure: None,
            close_after: false,
            closed: false,
            received: false,
            eof: false,
            done: false,
            reason: None,
            now: None,
            waiting: Some(DeadlineKind::Idle),
            since: None,
            body_received: 0,
            drained: 0,
        }
    }

    /// What was given to [`Connection::with_peer`].
    #[must_use]
    pub fn peer(&self) -> &P {
        &self.peer
    }

    /// What was given at creation.
    #[must_use]
    pub fn transport(&self) -> Transport {
        self.transport
    }

    /// The time, in seconds since the Unix epoch, to put in `Date` (RFC 9110 section 6.6.1); none
    /// is sent without it.
    pub fn set_time(&mut self, unix_secs: Option<u64>) {
        self.now = unix_secs;
    }

    fn pending(&self) -> usize {
        self.out.len().saturating_sub(self.out_pos)
    }

    /// Whether bytes are waiting for [`Connection::poll_transmit`].
    #[must_use]
    pub fn has_output(&self) -> bool {
        !self.closed && self.pending() > 0
    }

    fn writing(&self) -> bool {
        matches!(
            self.exchange,
            Some(Exchange {
                answer: Answer::Writing(_),
                ..
            })
        )
    }

    /// No request has begun and nothing is left to report.
    fn quiet(&self) -> bool {
        matches!(self.reading, Reading::Head) && self.inbuf.is_empty() && self.failure.is_none()
    }

    /// Whether the connection is to be closed now.
    #[must_use]
    pub fn should_close(&self) -> bool {
        self.closed
            || (self.pending() == 0
                && !self.writing()
                && (self.close_after || (self.eof && self.quiet())))
    }

    /// What to do with the transport now.
    #[must_use]
    pub fn close_stage(&self) -> CloseStage {
        if self.done {
            CloseStage::Close
        } else if self.should_close() {
            CloseStage::HalfClose
        } else if self.close_after {
            CloseStage::Flush
        } else {
            CloseStage::Open
        }
    }

    /// Why the connection ended of its own accord.
    #[must_use]
    pub fn close_reason(&self) -> Option<CloseReason> {
        self.reason
    }

    /// Reports end of stream. Call it once every byte read before it has been fed, then go on
    /// taking events: requests already received are still delivered and can be answered, and one
    /// cut short ends in [`Failure::Incomplete`].
    pub fn peer_closed(&mut self) {
        self.eof = true;
        self.settle();
    }

    /// Feeds received bytes; returns how many were taken. After the connection has been marked for
    /// closing they are discarded (and counted as taken).
    pub fn feed(&mut self, data: &[u8]) -> usize {
        if self.closed || self.close_after {
            if self.close_stage() == CloseStage::HalfClose {
                self.drained = self.drained.saturating_add(data.len() as u64);
                if self.drained > self.cfg.timeouts.drain_bytes {
                    self.done = true;
                }
            }
            return data.len();
        }
        if !self.received && !data.is_empty() {
            self.received = true;
            // RFC 9112 section 9.7 paragraph 2: a TLS client speaks first, with a ClientHello.
            if self.transport == Transport::Plain && data.first() == Some(&TLS_HANDSHAKE) {
                self.reason = Some(CloseReason::TlsOnPlainPort);
                self.abort();
                return data.len();
            }
        }
        let limits = &self.cfg.limits;
        let cap = match self.reading {
            Reading::Length(_) | Reading::Chunked(_) => limits.input_window.max(1),
            _ => limits.head.max_head.saturating_add(1),
        };
        let take = cap.saturating_sub(self.inbuf.len()).min(data.len());
        self.inbuf.extend_from_slice(octets::upto(data, take));
        self.sync();
        take
    }

    /// The next thing that has happened, or `None` until more is fed, output is taken or a
    /// response is given.
    pub fn poll_event(&mut self) -> Option<Event<'_>> {
        let step = self.step();
        self.settle();
        Some(match step? {
            Step::Head(head) => Event::Head(head),
            Step::Body => Event::Body(&self.piece),
            Step::End(trailers) => Event::End(trailers),
            Step::Failed(failure) => Event::Failed(failure),
        })
    }

    fn step(&mut self) -> Option<Step> {
        if let Some(failure) = self.failure.take() {
            return Some(Step::Failed(failure));
        }
        // A request without content still ends, even if it has been answered and the answer
        // closes.
        if matches!(self.reading, Reading::Ending(_)) {
            return Some(self.end());
        }
        if self.closed || self.close_after {
            return None;
        }
        match self.reading {
            Reading::Head => self.read_head(),
            Reading::Length(_) | Reading::Chunked(_) => self.read_content(),
            Reading::Ending(_) | Reading::Ended | Reading::Stopped => None,
        }
    }

    fn end(&mut self) -> Step {
        let trailers = match core::mem::replace(&mut self.reading, Reading::Ended) {
            Reading::Ending(t) => t,
            _ => Vec::new(),
        };
        if matches!(
            self.exchange,
            Some(Exchange {
                answer: Answer::Sent,
                ..
            })
        ) {
            self.next_request();
        }
        Step::End(trailers)
    }

    fn next_request(&mut self) {
        self.exchange = None;
        if matches!(self.reading, Reading::Ended) {
            self.reading = Reading::Head;
        }
    }

    fn read_head(&mut self) -> Option<Step> {
        // Responses go out in order (RFC 9112 section 9.3.2): nothing further is read until the
        // last one has been taken.
        if self.pending() > 0 {
            return None;
        }
        let delimited = delimit_head(
            &mut self.inbuf,
            &mut self.skipped_blank,
            &self.cfg.limits.head,
        );
        // The answer to HEAD carries no content, errors included (RFC 9110 section 9.3.2).
        let head_only = self.inbuf.starts_with(b"HEAD ");
        let end = match delimited {
            Delimited::Head(end) => end,
            Delimited::Refused(e) => {
                return Some(self.refuse(e.status(), head_only, Failure::Head(e)));
            }
            Delimited::NeedMore => {
                if self.eof && !self.inbuf.is_empty() {
                    self.reason = Some(CloseReason::IncompleteRequest);
                    return Some(self.refuse(400, head_only, Failure::Incomplete));
                }
                return None;
            }
        };
        let scheme = match self.transport {
            Transport::Plain => "http://",
            Transport::Secure => "https://",
        };
        // CONNECT asks for a tunnel, and a 2xx to it would be taken for one (RFC 9112 section 6.3
        // item 2); there is none here.
        let head = octets::upto(&self.inbuf, end);
        let parsed = parse_parts(head, &self.cfg.limits.head, scheme, |m| {
            if m == "CONNECT" {
                Err(ParseError::MethodNotImplemented)
            } else {
                Ok(m.to_owned())
            }
        });
        octets::consume(&mut self.inbuf, end);
        self.skipped_blank = false;
        let parts = match parsed {
            Ok(p) => p,
            Err(e) => return Some(self.refuse(e.status(), head_only, Failure::Head(e))),
        };
        let framing = match framing_of(parts.version, &parts.headers) {
            Ok(f) => f,
            Err(code) => return Some(self.refuse(code, head_only, Failure::Framing(code))),
        };
        let expect = expectation_of(parts.version, &parts.headers);
        if expect == Expectation::Unknown {
            // The connection survives only if there is no content left unread.
            if framing == Framing::Empty && parts.persistent {
                self.queue_text(417, false, head_only);
                return Some(Step::Failed(Failure::Expectation));
            }
            return Some(self.refuse(417, head_only, Failure::Expectation));
        }
        let content = match framing {
            Framing::Empty => {
                self.reading = Reading::Ending(Vec::new());
                RequestContent::Empty
            }
            Framing::Length(n) if n > self.cfg.limits.content.max_body => {
                return Some(self.refuse(413, head_only, Failure::TooLarge));
            }
            Framing::Length(n) => {
                self.reading = Reading::Length(n);
                RequestContent::Length(n)
            }
            Framing::Chunked => {
                let decoder = ChunkedDecoder::new(self.cfg.limits.content);
                self.reading = Reading::Chunked(Box::new(decoder));
                RequestContent::Chunked
            }
        };
        let expects_continue = expect == Expectation::Continue && framing != Framing::Empty;
        self.continue_owed = expects_continue;
        self.body_received = 0;
        self.exchange = Some(Exchange {
            version: parts.version,
            persistent: parts.persistent,
            head_method: parts.method == "HEAD",
            answer: Answer::Awaited,
        });
        Some(Step::Head(Box::new(RequestHead {
            method: parts.method,
            version: parts.version,
            path: parts.path,
            query: parts.query,
            authority: parts.authority,
            headers: parts.headers,
            persistent: parts.persistent,
            content,
            expects_continue,
            transport: self.transport,
        })))
    }

    fn read_content(&mut self) -> Option<Step> {
        if core::mem::take(&mut self.continue_owed) {
            let head = encode_status_head(StatusLine::CONTINUE, &[]).unwrap_or_default();
            self.out.extend_from_slice(&head);
        }
        self.piece.clear();
        let mut complete = None;
        match &mut self.reading {
            Reading::Length(left) => {
                let n = usize::try_from(*left)
                    .unwrap_or(usize::MAX)
                    .min(self.inbuf.len());
                self.piece.extend_from_slice(octets::upto(&self.inbuf, n));
                octets::consume(&mut self.inbuf, n);
                *left = left.saturating_sub(n as u64);
                self.body_received = self.body_received.saturating_add(n as u64);
                if *left == 0 {
                    complete = Some(Vec::new());
                }
            }
            Reading::Chunked(decoder) => {
                let piece = &mut self.piece;
                match decoder.feed_with(&self.inbuf, |data| piece.extend_from_slice(data)) {
                    Ok((n, progress)) => {
                        octets::consume(&mut self.inbuf, n);
                        self.body_received = self.body_received.saturating_add(n as u64);
                        if progress == Progress::Done {
                            complete = Some(decoder.take_trailers());
                        }
                    }
                    // Data ahead of the fault is handed out first, so that what the program sees
                    // does not depend on where the input was cut. The decoder stays failed.
                    Err(e) if self.piece.is_empty() => {
                        let failure = Failure::Chunked(e);
                        let code = failure.status().unwrap_or(400);
                        let head_only = self.exchange.is_some_and(|x| x.head_method);
                        return Some(self.refuse(code, head_only, failure));
                    }
                    Err(_) => {}
                }
            }
            _ => {}
        }
        if let Some(trailers) = complete {
            self.reading = Reading::Ending(trailers);
        }
        if !self.piece.is_empty() {
            return Some(Step::Body);
        }
        if matches!(self.reading, Reading::Ending(_)) {
            return Some(self.end());
        }
        // Everything received has been looked at and the content is not complete (RFC 9112
        // section 8).
        if self.eof {
            self.reason = Some(CloseReason::IncompleteRequest);
            let head_only = self.exchange.is_some_and(|x| x.head_method);
            return Some(self.refuse(400, head_only, Failure::Incomplete));
        }
        None
    }

    /// Queues an error response that ends the connection.
    fn refuse(&mut self, code: u16, head_only: bool, failure: Failure) -> Step {
        self.queue_text(code, true, head_only);
        self.stop_reading();
        self.exchange = None;
        Step::Failed(failure)
    }

    fn stop_reading(&mut self) {
        self.reading = Reading::Stopped;
        self.inbuf.clear();
        self.continue_owed = false;
    }

    fn date(&self) -> Option<String> {
        let date = format_http_date(self.now?).ok()?;
        String::from_utf8(date.to_vec()).ok()
    }

    /// The fixed answer of the connection's own, the bytes a `Session` writes.
    fn queue_text(&mut self, code: u16, close: bool, head_only: bool) {
        let status = status_line(code);
        let text = format!("{} {}\n", status.code, status.reason);
        let length = text.len().to_string();
        let date = self.date();
        let mut headers = vec![
            ("Content-Type", "text/plain; charset=us-ascii"),
            ("Content-Length", length.as_str()),
        ];
        if close {
            headers.push(("Connection", "close"));
            self.close_after = true;
        }
        if let Some(d) = &date {
            headers.push(("Date", d));
        }
        let head = encode_status_head(status, &headers).unwrap_or_default();
        self.out.extend_from_slice(&head);
        if !head_only {
            self.out.extend_from_slice(text.as_bytes());
        }
    }

    /// Writes a whole response.
    ///
    /// # Errors
    ///
    /// [`SendError`]; after anything but `NoRequest` the request can still be answered.
    pub fn respond(&mut self, mut response: Response) -> Result<(), SendError> {
        let content = core::mem::take(&mut response.content);
        self.start(&response, Some(content.len() as u64))?;
        if let Some(Exchange {
            answer: Answer::Writing(Writing::Length(_)),
            ..
        }) = self.exchange
        {
            self.out.extend_from_slice(&content);
        }
        self.sent();
        Ok(())
    }

    /// Writes the head of a response whose content follows through
    /// [`Connection::write_body`]. With `length` it is sent with `Content-Length`; without, chunked
    /// to HTTP/1.1 and delimited by closing to HTTP/1.0 (RFC 9112 sections 6.1 and 6.3).
    ///
    /// # Errors
    ///
    /// [`SendError`]; nothing has been written.
    // By value, as `respond` takes it.
    #[allow(clippy::needless_pass_by_value)]
    pub fn start_response(
        &mut self,
        response: Response,
        length: Option<u64>,
    ) -> Result<(), SendError> {
        if !response.content.is_empty() {
            return Err(SendError::ContentGiven);
        }
        self.start(&response, length)?;
        self.sync();
        Ok(())
    }

    fn start(&mut self, response: &Response, length: Option<u64>) -> Result<(), SendError> {
        let exchange = match self.exchange {
            Some(
                x @ Exchange {
                    answer: Answer::Awaited,
                    ..
                },
            ) if !self.closed => x,
            _ => return Err(SendError::NoRequest),
        };
        let code = response.status;
        if !(200..=599).contains(&code) {
            return Err(SendError::Status(code));
        }
        let reserved = ["content-length", "transfer-encoding", "connection", "date"];
        if let Some((name, _)) = response
            .headers
            .iter()
            .find(|(n, _)| reserved.iter().any(|r| n.eq_ignore_ascii_case(r)))
        {
            return Err(SendError::ReservedField(name.clone()));
        }
        // Framing fields by status and method: RFC 9110 sections 8.6 and 15.3.6.
        let (writing, announced, chunked) = match (code, length) {
            (204 | 304, _) => (Writing::Discard, None, false),
            (205, _) => (Writing::Discard, Some(0), false),
            (_, n) if exchange.head_method => (Writing::Discard, n, false),
            (_, Some(n)) => (Writing::Length(n), Some(n), false),
            (_, None) => match framing_for_unknown_length(exchange.version) {
                chunked_out::Framing::Chunked => (Writing::Chunked, None, true),
                chunked_out::Framing::CloseDelimited => (Writing::Close, None, false),
            },
        };
        let early = matches!(self.reading, Reading::Length(_) | Reading::Chunked(_));
        let close =
            response.close || !exchange.persistent || early || matches!(writing, Writing::Close);
        let announced = announced.map(|n| n.to_string());
        let date = self.date();
        let mut headers: Vec<(&str, &str)> = response
            .headers
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .collect();
        if let Some(n) = &announced {
            headers.push(("Content-Length", n));
        }
        if chunked {
            headers.push(("Transfer-Encoding", "chunked"));
        }
        if close {
            headers.push(("Connection", "close"));
        } else if exchange.version == Version::Http10 {
            headers.push(("Connection", "keep-alive"));
        }
        if let Some(d) = &date {
            headers.push(("Date", d));
        }
        let head = encode_status_head(status_line(code), &headers).map_err(SendError::Field)?;
        if early {
            self.stop_reading();
        }
        self.close_after |= close;
        self.out.extend_from_slice(&head);
        self.exchange = Some(Exchange {
            answer: Answer::Writing(writing),
            ..exchange
        });
        Ok(())
    }

    /// Adds content to the response; returns how many octets were taken, which is 0 while
    /// [`ConnLimits::output_window`] is full. Where the response has no content (`HEAD`, `204`,
    /// `205`, `304`) everything is taken and dropped.
    ///
    /// # Errors
    ///
    /// [`SendError::NotStarted`] or [`SendError::TooMuchContent`]; nothing was taken.
    pub fn write_body(&mut self, data: &[u8]) -> Result<usize, SendError> {
        let pending = self.pending();
        let Some(Exchange {
            answer: Answer::Writing(writing),
            ..
        }) = &mut self.exchange
        else {
            return Err(SendError::NotStarted);
        };
        if let Writing::Discard = writing {
            return Ok(data.len());
        }
        if let Writing::Length(left) = writing {
            if data.len() as u64 > *left {
                return Err(SendError::TooMuchContent);
            }
        }
        let room = self.cfg.limits.output_window.max(1);
        let n = room.saturating_sub(pending).min(data.len());
        if n > 0 {
            // What has been handed out makes way for what comes.
            octets::consume(&mut self.out, self.out_pos);
            self.out_pos = 0;
        }
        match writing {
            Writing::Chunked => {
                encode_chunk(octets::upto(data, n), &mut self.out);
            }
            Writing::Length(left) => {
                *left = left.saturating_sub(n as u64);
                self.out.extend_from_slice(octets::upto(data, n));
            }
            Writing::Close | Writing::Discard => {
                self.out.extend_from_slice(octets::upto(data, n));
            }
        }
        self.sync();
        Ok(n)
    }

    /// Ends the response.
    ///
    /// # Errors
    ///
    /// [`SendError::NotStarted`], or [`SendError::TooLittleContent`], which ends the response and
    /// the connection.
    pub fn finish(&mut self) -> Result<(), SendError> {
        let Some(Exchange {
            answer: Answer::Writing(writing),
            ..
        }) = self.exchange
        else {
            return Err(SendError::NotStarted);
        };
        let mut result = Ok(());
        match writing {
            Writing::Chunked => {
                encode_last_chunk(&mut self.out);
            }
            Writing::Length(left) if left > 0 => {
                self.close_after = true;
                result = Err(SendError::TooLittleContent);
            }
            _ => {}
        }
        self.sent();
        result
    }

    fn sent(&mut self) {
        if let Some(x) = &mut self.exchange {
            x.answer = Answer::Sent;
        }
        // With `End` still to be delivered the request is not over yet.
        if matches!(self.reading, Reading::Ended | Reading::Stopped) {
            self.next_request();
        }
        if self.close_after && self.pending() == 0 {
            self.closed = true;
        }
        self.settle();
    }

    /// Copies pending output into `buf` and returns the number of octets written.
    pub fn poll_transmit(&mut self, buf: &mut [u8]) -> usize {
        if self.closed {
            return 0;
        }
        let n = octets::copy(buf, octets::after(&self.out, self.out_pos));
        self.out_pos = self.out_pos.saturating_add(n);
        if self.pending() == 0 {
            self.out.clear();
            self.out_pos = 0;
            if self.close_after && !self.writing() {
                self.closed = true;
            }
        }
        if n > 0 {
            self.since = None;
        }
        self.settle();
        n
    }

    fn waiting_for(&self) -> Option<DeadlineKind> {
        Some(match self.close_stage() {
            CloseStage::Close => return None,
            CloseStage::HalfClose => DeadlineKind::Drain,
            _ if self.pending() > 0 => DeadlineKind::WriteStall,
            _ => match self.reading {
                // All of it is here; it is the program that has yet to take it.
                Reading::Length(left) if left <= self.inbuf.len() as u64 => return None,
                Reading::Length(_) | Reading::Chunked(_) => DeadlineKind::Body,
                Reading::Head if !self.inbuf.is_empty() => DeadlineKind::Head,
                Reading::Head => DeadlineKind::Idle,
                Reading::Ending(_) | Reading::Ended | Reading::Stopped => return None,
            },
        })
    }

    /// Restarts the count when what is being waited for has changed.
    fn sync(&mut self) {
        let waiting = self.waiting_for();
        if waiting != self.waiting {
            self.waiting = waiting;
            self.since = None;
        }
    }

    fn settle(&mut self) {
        if self.eof && self.should_close() {
            self.done = true;
        }
        self.sync();
    }

    /// The nearest limit in time, as of the last [`Connection::on_time`]; `None` when there is
    /// none, the program is the one awaited, or the connection has moved on since.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Deadline> {
        let kind = self.waiting_for()?;
        let bytes = match kind {
            DeadlineKind::Head => self.inbuf.len() as u64,
            DeadlineKind::Body => self.body_received.saturating_add(self.inbuf.len() as u64),
            _ => 0,
        };
        deadline(&self.cfg.timeouts, kind, self.since?, bytes)
    }

    /// Tells the connection the time, on a clock of the caller's choosing that never goes back,
    /// and acts on a deadline that has passed. Take the events before and after: a timed-out
    /// request ends in [`Failure::TimedOut`].
    pub fn on_time(&mut self, now: Duration) {
        self.since.get_or_insert(now);
        let Some(due) = self.next_deadline() else {
            return;
        };
        if now < due.at {
            return;
        }
        match due.kind {
            DeadlineKind::Idle => {
                self.reason = Some(CloseReason::IdleTimeout);
                self.closed = true;
            }
            DeadlineKind::Head => {
                let head_only = self.inbuf.starts_with(b"HEAD ");
                self.time_out(CloseReason::HeadTimeout, head_only);
            }
            DeadlineKind::Body => {
                let head_only = self.exchange.is_some_and(|x| x.head_method);
                self.time_out(CloseReason::BodyTimeout, head_only);
            }
            DeadlineKind::WriteStall => {
                let unfinished = matches!(
                    self.reading,
                    Reading::Length(_) | Reading::Chunked(_) | Reading::Ending(_)
                );
                self.reason = Some(CloseReason::WriteStalled);
                self.abort();
                if unfinished {
                    self.failure = Some(Failure::TimedOut(CloseReason::WriteStalled));
                }
            }
            DeadlineKind::Drain => self.done = true,
        }
        self.sync();
        self.since.get_or_insert(now);
    }

    fn time_out(&mut self, reason: CloseReason, head_only: bool) {
        self.reason = Some(reason);
        let failure = Failure::TimedOut(reason);
        self.refuse(408, head_only, failure);
        self.failure = Some(failure);
    }

    /// Ends the connection now: nothing more is sent or read.
    fn abort(&mut self) {
        self.closed = true;
        self.done = true;
        self.stop_reading();
        self.exchange = None;
        self.out.clear();
        self.out_pos = 0;
    }
}
