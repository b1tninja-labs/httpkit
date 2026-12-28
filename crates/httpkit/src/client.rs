//! A sans-I/O HTTP/1.1 client connection: one request at a time over a transport the caller owns.
//!
//! [`ClientConnection`] writes one request, reads the one response to it and says whether the
//! connection may carry another. It never opens a socket: the caller moves the bytes
//! ([`ClientConnection::poll_transmit`], [`ClientConnection::feed`],
//! [`ClientConnection::finish`], [`ClientConnection::abort`]), so TLS is whatever the caller wraps
//! around them. [`exchange`] and [`exchange_with`] are the same loop over a blocking
//! `Read + Write` stream. The first consumer is DNS over HTTPS
//! (RFC 8484 section 4.1), where the stream is a TLS one (section 5 paragraph 1).
//!
//! ```
//! use httpkit::client::{ClientConnection, ClientLimits, RequestSpec};
//!
//! let mut connection = ClientConnection::new(ClientLimits::default());
//! connection
//!     .send_request(&RequestSpec {
//!         method: "GET",
//!         target: "/a",
//!         host: "example.org",
//!         headers: &[],
//!         body: b"",
//!     })
//!     .unwrap();
//! let mut out = [0; 512];
//! let n = connection.poll_transmit(&mut out);
//! assert_eq!(&out[..n], b"GET /a HTTP/1.1\r\nHost: example.org\r\n\r\n");
//! connection.feed(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi").unwrap();
//! let response = connection.poll_response().unwrap();
//! assert_eq!((response.status, &response.body[..]), (200, &b"hi"[..]));
//! assert!(connection.is_reusable());
//! ```
//!
//! # What is read
//!
//! The body length follows RFC 9112 section 6.3 paragraph 2, in its order:
//!
//! * a response to `HEAD`, and any `1xx`, `204` or `304`, has no content (item 1). Interim `1xx`
//!   responses are read and dropped, at most [`ClientLimits::max_interim`] of them (RFC 9110
//!   section 15.2 paragraph 3); `101` is an error, since this client never asks to switch;
//! * `Transfer-Encoding` together with `Content-Length` is an error (item 3), as is
//!   `Transfer-Encoding` on an HTTP/1.0 response (section 6.1 paragraph 16);
//! * the one transfer coding accepted is `chunked`, decoded by [`ChunkedDecoder`] with the
//!   trailers dropped (section 7.1.2 paragraph 3 allows it). Any other coding, before `chunked` or
//!   instead of it, is [`ClientError::UnsupportedTransferCoding`]: this client sends no `TE`, so
//!   `chunked` is the only coding a server may use (section 7.4 paragraph 6), and it can undo no
//!   other, so the body would not be the content (section 6 paragraph 1);
//! * `Content-Length`, repeated or as a list, is accepted only when every value is the same
//!   decimal number (item 5);
//! * otherwise the body ends when the server closes, and is complete only when the caller says so
//!   with [`ClientConnection::finish`] (item 8).
//!
//! A response cut short is an error, never a short body (RFC 9112 section 8 paragraph 2). Over TLS,
//! a close-delimited response is complete only after a valid closure alert (section 9.8
//! paragraph 6): call `finish` only then. After a reset, an incomplete close or a time-out, call
//! [`ClientConnection::abort`] instead, which never completes a body;
//! [`ClientConnection::response_started`] says whether any of a response had arrived.
//!
//! # TLS wrappers and a truncated close
//!
//! A TLS stream given to [`exchange`] must end in one of two ways. A valid closure alert
//! (`close_notify`) is end of file, `Ok(0)`. A peer that closed the socket without one, a
//! truncated close (RFC 9112 section 9.8 paragraph 3 calls it an incomplete close), must be an
//! `Err`, such as [`std::io::ErrorKind::UnexpectedEof`], and never `Ok(0)`: `exchange` takes
//! `Ok(0)` for the end of a response that has neither `Content-Length` nor chunked coding, and
//! such a response is complete only if a valid closure alert has been received (section 9.8
//! paragraph 6). A wrapper that turns a truncated close into end of file lets an attacker cut a
//! body short and have it taken for the whole. A fatal alert is an `Err` too.
//!
//! ```
//! use std::io::{self, Cursor, Read, Write};
//!
//! use httpkit::client::{self, ClientConnection, ClientLimits, ExchangeError, RequestSpec};
//!
//! /// Stands in for a TLS client over a socket: `plain` is what the engine has decrypted,
//! /// `notified` is whether the peer's closure alert came after it.
//! struct Tls {
//!     plain: Cursor<Vec<u8>>,
//!     notified: bool,
//!     sent: Vec<u8>,
//! }
//!
//! impl Read for Tls {
//!     fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
//!         let n = self.plain.read(buf)?;
//!         if n == 0 && !self.notified {
//!             // The socket ended without `close_notify`: not end of file.
//!             return Err(io::ErrorKind::UnexpectedEof.into());
//!         }
//!         Ok(n)
//!     }
//! }
//!
//! impl Write for Tls {
//!     fn write(&mut self, data: &[u8]) -> io::Result<usize> {
//!         self.sent.extend_from_slice(data);
//!         Ok(data.len())
//!     }
//!     fn flush(&mut self) -> io::Result<()> {
//!         Ok(())
//!     }
//! }
//!
//! let request = RequestSpec {
//!     method: "GET",
//!     target: "/",
//!     host: "example.org",
//!     headers: &[],
//!     body: b"",
//! };
//! // No `Content-Length`: the body runs to the end of the stream.
//! let response = b"HTTP/1.1 200 OK\r\n\r\nhello";
//!
//! let mut stream = Tls { plain: Cursor::new(response.to_vec()), notified: true, sent: Vec::new() };
//! let mut connection = ClientConnection::new(ClientLimits::default());
//! let done = client::exchange(&mut connection, &mut stream, &request).unwrap();
//! assert_eq!(&done.body[..], b"hello");
//!
//! // The same bytes with the socket cut instead: an error, and no body.
//! let mut stream = Tls { plain: Cursor::new(response.to_vec()), notified: false, sent: Vec::new() };
//! let mut connection = ClientConnection::new(ClientLimits::default());
//! match client::exchange(&mut connection, &mut stream, &request) {
//!     Err(ExchangeError::Io(e)) => assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof),
//!     other => panic!("{other:?}"),
//! }
//! ```
//!
//! Without `exchange`, the same rule is the caller's: call [`ClientConnection::finish`] only
//! after a valid closure alert, and [`ClientConnection::abort`] after a truncated close.
//!
//! # Time limits
//!
//! Nothing here reads a clock. A server that sends an octet at a time satisfies every per-read
//! time-out, so a limit on the whole exchange is the caller's: with the sans-I/O calls, check the
//! time between reads and [`ClientConnection::abort`] when it is up; [`exchange_with`] does the
//! same for a blocking stream.
//!
//! [`Deadline`] does that for any blocking `Read + Write`, as a wrapper.
//!
//! # Large bodies
//!
//! [`exchange`] keeps the content in [`Response::body`], up to [`ClientLimits::max_body`].
//! [`exchange_to`] writes it to a sink as it is decoded, under a cap given with the call.
//!
//! # Strictness
//!
//! Lines end in CRLF only; a bare LF or bare CR is refused (RFC 9112 section 2.2 paragraphs 3 and 4
//! allow it). The parts of a status line are separated by one SP, with one tolerance: a line that
//! ends straight after the status code is read as one with an empty reason phrase. A server must
//! send that last SP (section 4 paragraph 9), but without it the code and the end of the line are
//! still unambiguous and no framing depends on it (paragraph 3 allows lenient parsing and warns of
//! the risk when readers of the same octets differ). Whitespace before the colon is refused. Field values may hold obs-text
//! (RFC 9110 section 5.5 paragraph 4 says to treat it as opaque), returned as the characters
//! `U+0080` to `U+00FF`.
//!
//! An obsolete line fold in a response field value is replaced by one SP before the value is
//! looked at (RFC 9112 section 5.2 paragraph 6), so the framing rules above apply to the unfolded
//! value: a folded `Content-Length` or `Transfer-Encoding` that is not valid once unfolded is
//! refused like any other. Since another reader of the same octets may not unfold, **a response
//! with a fold anywhere in a head, interim ones included, ends the connection's reuse**. A fold
//! adds no field line for [`ClientLimits::max_fields`]; its octets count towards
//! [`ClientLimits::max_head`]. A line beginning with SP or HTAB directly after the status line
//! continues nothing and is refused (section 2.2 paragraph 8). Folded trailer fields of a chunked
//! response are still refused.
//!
//! # Responses and requests are matched by order
//!
//! HTTP/1.1 has no request identifier (RFC 9112 section 9.2 paragraph 1), so anything that arrives
//! when no response is due is refused (paragraph 3): before a request, before the request head has
//! been taken for sending, or after the response has ended (section 6.3 paragraph 8: never a second
//! response). The connection is then unusable.
//!
//! An error never costs a response that had already ended. While one waits to be taken,
//! [`ClientConnection::feed`] and [`ClientConnection::finish`] succeed, so that `feed(data)?` cannot
//! skip [`ClientConnection::poll_response`]; the error is kept, [`ClientConnection::failure`] shows
//! it, `is_reusable` is false at once, and the first `feed` or `finish` after the response has been
//! taken returns it.

use core::fmt;
use core::ops::ControlFlow;
use std::io::{self, Read, Write};

use crate::chunked::{ChunkedDecoder, ChunkedError, ChunkedLimits, Progress};
use crate::request::{Version, parse_authority, parse_content_length};
use crate::{message, octets, redact};

mod deadline;
mod stream;

pub use deadline::Deadline;
pub use stream::{StreamError, Streamed, exchange_to};

/// Limits on what a server may send. Exceeding one is an error, never a truncation; a value equal
/// to the limit is accepted.
///
/// The five after `max_interim` bound chunked framing and mean what the fields of the same names in
/// [`ChunkedLimits`] mean, with the same defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientLimits {
    /// Largest response head in octets: status line, field lines and the final empty line. Each
    /// interim response is a head of its own.
    pub max_head: usize,
    /// Most field lines in one head.
    pub max_fields: usize,
    /// Largest body in octets, however it is framed. For chunked framing this is the decoded size.
    pub max_body: usize,
    /// Most `1xx` responses before the final one.
    pub max_interim: usize,
    /// Longest chunk-size line (digits and extensions), excluding the CRLF.
    pub max_size_line: usize,
    /// Most chunk extension octets in the whole body.
    pub max_chunk_ext_total: usize,
    /// Most octets in the trailer section.
    pub max_trailer_total: usize,
    /// Most trailer field lines.
    pub max_trailer_fields: usize,
    /// Most octets in a chunked body that are not chunk data.
    pub max_chunk_overhead: usize,
}

impl Default for ClientLimits {
    fn default() -> Self {
        let chunked = ChunkedLimits::default();
        Self {
            max_head: 16 * 1024,
            max_fields: 64,
            max_body: 65536,
            max_interim: 8,
            max_size_line: chunked.max_size_line,
            max_chunk_ext_total: chunked.max_chunk_ext_total,
            max_trailer_total: chunked.max_trailer_total,
            max_trailer_fields: chunked.max_trailer_fields,
            max_chunk_overhead: chunked.max_chunk_overhead,
        }
    }
}

/// One request to send.
///
/// The client writes `Host` (first, RFC 9110 section 7.2 paragraph 4) and, when there is content
/// or the method is `POST`, `PUT` or `PATCH`, `Content-Length` (section 8.6 paragraph 5).
#[derive(Clone, Copy)]
pub struct RequestSpec<'a> {
    /// The method, a token, case-sensitive (RFC 9112 section 3.1). `CONNECT` is refused: there is
    /// no tunnel.
    pub method: &'a str,
    /// The request target, already percent-encoded: origin-form, `absolute-path [ "?" query ]`
    /// (RFC 9112 section 3.2.1), so a `/` followed by the `pchar`s, `/` and `?` of RFC 3986 sections
    /// 3.3 and 3.4; or `*` with `OPTIONS` (section 3.2.4). There is no absolute-form, which is for
    /// proxies (section 3.2.2 paragraph 1).
    pub target: &'a str,
    /// The `Host` value: `uri-host [ ":" port ]`, never empty, without userinfo or
    /// percent-encoding.
    pub host: &'a str,
    /// Further fields, written in order. `Host`, `Content-Length`, `Transfer-Encoding`, `TE`,
    /// `Upgrade` and any `Connection` other than `close` are refused.
    pub headers: &'a [(&'a str, &'a str)],
    /// The content, possibly empty.
    pub body: &'a [u8],
}

/// Credential fields, the query and any userinfo are redacted and the content is only counted.
/// Names given to [`RedirectPolicy::sensitive_header`](crate::redirect::RedirectPolicy::sensitive_header)
/// are not known here, so their values are shown, also in the spec of a
/// [`Redirect`](crate::redirect::Redirect).
impl fmt::Debug for RequestSpec<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            method,
            target,
            host,
            headers,
            body,
        } = self;
        f.debug_struct("RequestSpec")
            .field("method", method)
            .field("target", &redact::uri(target))
            .field("host", &redact::host(host))
            .field("headers", &redact::Fields(headers, &[]))
            .field("body", &redact::Octets(body.len()))
            .finish()
    }
}

impl RequestSpec<'_> {
    /// Checks everything [`ClientConnection::send_request`] would check of this request, without a
    /// connection and without sending.
    ///
    /// # Errors
    ///
    /// The refusal `send_request` would give: one of [`ClientError::InvalidMethod`] to
    /// [`ClientError::ReservedHeader`].
    pub fn validate(&self) -> Result<(), ClientError> {
        check_request(self).map(|_close| ())
    }
}

/// A final response.
#[derive(Clone, PartialEq, Eq)]
pub struct Response {
    /// The version on the status line. A higher `HTTP/1.x` minor version is read, and reported, as
    /// `HTTP/1.1` (RFC 9110 section 2.5).
    pub version: Version,
    /// The status code, as received. RFC 9110 section 15 paragraph 6 says to treat one outside
    /// 100 to 599 like a `5xx`.
    pub status: u16,
    /// Field lines in order, names lowercased, obsolete line folds replaced by SP, values then
    /// trimmed of SP and HTAB.
    pub headers: Vec<(String, String)>,
    /// The content. Chunked framing is removed; content codings are not.
    pub body: Vec<u8>,
}

/// Credential fields are redacted and the content is only counted.
impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            version,
            status,
            headers,
            body,
        } = self;
        f.debug_struct("Response")
            .field("version", version)
            .field("status", status)
            .field("headers", &redact::Fields(headers, &[]))
            .field("body", &redact::Octets(body.len()))
            .finish()
    }
}

impl Response {
    /// The first value of the field called `name`, compared without regard to case.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Why a request was not sent, or why a response was refused.
///
/// The first eight variants are refusals by [`ClientConnection::send_request`]: nothing was
/// written and the connection is as it was. All the others end the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ClientError {
    /// The method is not a token, or is `CONNECT`.
    InvalidMethod,
    /// The target is neither origin-form nor a permitted `*`: it holds a character that must be
    /// percent-encoded, a `#`, or a `%` not followed by two hex digits.
    InvalidTarget,
    /// The host is not `uri-host [ ":" port ]`.
    InvalidHost,
    /// A field name is not a token.
    InvalidHeaderName,
    /// A field value holds CR, LF, NUL, another control or a non-ASCII octet.
    InvalidHeaderValue,
    /// A field the client writes itself, or one that would change the framing.
    ReservedHeader,
    /// The previous response has not been received and taken yet: there is no pipelining.
    RequestOutstanding,
    /// The connection cannot carry another request.
    NotReusable,

    /// Octets arrived when no response was due (RFC 9112 section 9.2 paragraph 3).
    UnsolicitedData,
    /// A line ended without CRLF.
    BareCrOrLf,
    /// The status line is not `HTTP/d.d SP ddd [ SP [reason] ]` (RFC 9112 section 4).
    BadStatusLine,
    /// An HTTP major version other than 1.
    UnsupportedVersion,
    /// A field line with no colon, a name that is not a token or a control in its value, or one
    /// beginning with SP or HTAB with no field line before it.
    BadFieldLine,
    /// A head longer than [`ClientLimits::max_head`].
    HeadTooLarge,
    /// More than [`ClientLimits::max_fields`] field lines.
    TooManyFields,
    /// More than [`ClientLimits::max_interim`] interim responses.
    TooManyInterim,
    /// A `101` response.
    SwitchingProtocols,
    /// A `Content-Length` that is not a number, or differing values.
    BadContentLength,
    /// `Transfer-Encoding` with `Content-Length`, or on an HTTP/1.0 response.
    ConflictingFraming,
    /// A `Transfer-Encoding` with no coding, a coding name that is not a token, a quoted string,
    /// or `chunked` twice or with a parameter.
    BadTransferEncoding,
    /// A transfer coding other than `chunked` (RFC 9112 section 7.4 paragraph 6).
    UnsupportedTransferCoding,
    /// A body longer than [`ClientLimits::max_body`].
    BodyTooLarge,
    /// Faulty chunked framing, or a framing limit.
    Chunked(ChunkedError),
    /// The server closed before any octet of a response, which it may do to an idle connection
    /// just as a request is sent (RFC 9112 section 9.5 paragraph 3).
    NoResponse,
    /// The server closed inside a response.
    Truncated,
    /// The caller gave the connection up with [`ClientConnection::abort`] while no response was
    /// due.
    Aborted,
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::InvalidMethod => "invalid request method",
            Self::InvalidTarget => "invalid request target",
            Self::InvalidHost => "invalid host",
            Self::InvalidHeaderName => "invalid request field name",
            Self::InvalidHeaderValue => "invalid request field value",
            Self::ReservedHeader => "request field is reserved to the client",
            Self::RequestOutstanding => "a request is already outstanding",
            Self::NotReusable => "the connection cannot carry another request",
            Self::UnsolicitedData => "data received when no response was due",
            Self::BareCrOrLf => "bare CR or LF in the response",
            Self::BadStatusLine => "malformed status line",
            Self::UnsupportedVersion => "unsupported HTTP version",
            Self::BadFieldLine => "malformed response field line",
            Self::HeadTooLarge => "response head exceeds the limit",
            Self::TooManyFields => "too many response fields",
            Self::TooManyInterim => "too many interim responses",
            Self::SwitchingProtocols => "unrequested protocol switch",
            Self::BadContentLength => "invalid Content-Length",
            Self::ConflictingFraming => "conflicting response framing",
            Self::BadTransferEncoding => "invalid Transfer-Encoding",
            Self::UnsupportedTransferCoding => "unsupported transfer coding",
            Self::BodyTooLarge => "response body exceeds the limit",
            Self::Chunked(e) => return write!(f, "chunked response refused: {e}"),
            Self::NoResponse => "connection closed before a response",
            Self::Truncated => "response ended early",
            Self::Aborted => "connection aborted by the caller",
        };
        f.write_str(text)
    }
}

impl core::error::Error for ClientError {}

/// Where the reading of a response has got to.
#[derive(Debug)]
enum Phase {
    /// No response is due.
    Idle,
    /// Reading a status line and field section.
    Head,
    /// This many octets of content are left, more than zero.
    Length(u64),
    Chunked(Box<ChunkedDecoder>),
    UntilClose,
}

/// One client connection. See the [module documentation](self).
pub struct ClientConnection {
    limits: ClientLimits,
    /// The request being written.
    out: Vec<u8>,
    out_pos: usize,
    /// How much of `out` is the request head.
    out_head: usize,
    head_request: bool,
    phase: Phase,
    /// Octets of the response head read so far.
    head: Vec<u8>,
    interim: usize,
    /// Some octet of a response to the last request has arrived.
    started: bool,
    /// The response whose content is being read.
    current: Option<Response>,
    /// A complete response that has not been taken.
    ready: Option<Response>,
    /// No further request may be sent.
    closing: bool,
    failed: Option<ClientError>,
    /// Takes the place of `limits.max_body` while [`exchange_to`] runs.
    body_cap: Option<u64>,
    /// Content of the current response already handed to a sink and no longer held.
    streamed: u64,
}

/// The buffered octets of the request and of the response head are only counted.
impl fmt::Debug for ClientConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            limits,
            out,
            out_pos,
            out_head,
            head_request,
            phase,
            head,
            interim,
            started,
            current,
            ready,
            closing,
            failed,
            body_cap,
            streamed,
        } = self;
        f.debug_struct("ClientConnection")
            .field("limits", limits)
            .field("out", &redact::Octets(out.len()))
            .field("out_pos", out_pos)
            .field("out_head", out_head)
            .field("head_request", head_request)
            .field("phase", phase)
            .field("head", &redact::Octets(head.len()))
            .field("interim", interim)
            .field("started", started)
            .field("current", current)
            .field("ready", ready)
            .field("closing", closing)
            .field("failed", failed)
            .field("body_cap", body_cap)
            .field("streamed", streamed)
            .finish()
    }
}

impl ClientConnection {
    /// A connection on which nothing has been sent.
    #[must_use]
    pub const fn new(limits: ClientLimits) -> Self {
        Self {
            limits,
            out: Vec::new(),
            out_pos: 0,
            out_head: 0,
            head_request: false,
            phase: Phase::Idle,
            head: Vec::new(),
            interim: 0,
            started: false,
            current: None,
            ready: None,
            closing: false,
            failed: None,
            body_cap: None,
            streamed: 0,
        }
    }

    /// The most content a response may have.
    fn cap(&self) -> u64 {
        self.body_cap
            .unwrap_or_else(|| u64::try_from(self.limits.max_body).unwrap_or(u64::MAX))
    }

    /// Queues one request for [`ClientConnection::poll_transmit`].
    ///
    /// Everything is checked before anything is queued, so no part of a refused request is ever
    /// sent. Field values and the target cannot add lines to the message (RFC 9112 section 11.1).
    ///
    /// # Errors
    ///
    /// [`ClientError::RequestOutstanding`] until the previous response has been taken,
    /// [`ClientError::NotReusable`] once the connection is finished with, or the refusal of the
    /// part of `spec` that is not allowed. None of them changes the connection.
    pub fn send_request(&mut self, spec: &RequestSpec<'_>) -> Result<(), ClientError> {
        if !matches!(self.phase, Phase::Idle) || self.ready.is_some() {
            return Err(ClientError::RequestOutstanding);
        }
        if self.closing {
            return Err(ClientError::NotReusable);
        }
        let close = check_request(spec)?;
        let mut out = Vec::new();
        for part in [spec.method, " ", spec.target, " HTTP/1.1\r\nHost: "] {
            out.extend_from_slice(part.as_bytes());
        }
        out.extend_from_slice(spec.host.as_bytes());
        out.extend_from_slice(b"\r\n");
        for (name, value) in spec.headers {
            for part in [name, ": ", value, "\r\n"] {
                out.extend_from_slice(part.as_bytes());
            }
        }
        if !spec.body.is_empty() || matches!(spec.method, "POST" | "PUT" | "PATCH") {
            let line = format!("Content-Length: {}\r\n", spec.body.len());
            out.extend_from_slice(line.as_bytes());
        }
        out.extend_from_slice(b"\r\n");
        self.out_head = out.len();
        out.extend_from_slice(spec.body);
        self.out = out;
        self.out_pos = 0;
        self.head_request = spec.method == "HEAD";
        self.closing = close;
        self.interim = 0;
        self.started = false;
        self.streamed = 0;
        self.head.clear();
        self.phase = Phase::Head;
        Ok(())
    }

    /// The request octets still to be sent, empty when there are none. To write them without a copy
    /// (one TLS record for head and content, say), write from this slice and report what was
    /// accepted to [`ClientConnection::advance_transmit`].
    #[must_use]
    pub fn pending_transmit(&self) -> &[u8] {
        octets::after(&self.out, self.out_pos)
    }

    /// Counts the first `n` octets of [`ClientConnection::pending_transmit`] as sent. An `n` past
    /// the end counts all of them.
    pub fn advance_transmit(&mut self, n: usize) {
        let n = n.min(self.out.len().saturating_sub(self.out_pos));
        self.out_pos = self.out_pos.saturating_add(n);
    }

    /// Copies request octets still to be written into `buf` and returns how many: zero when there
    /// are none or `buf` is empty. Octets returned here count as sent.
    pub fn poll_transmit(&mut self, buf: &mut [u8]) -> usize {
        let n = octets::copy(buf, self.pending_transmit());
        self.advance_transmit(n);
        n
    }

    /// Takes octets received from the server. However they are cut into calls, the response and
    /// [`ClientConnection::failure`] come out the same. On success all of `data` was taken and its
    /// length is returned.
    ///
    /// If the response ends while request content is still unsent, the rest is discarded and the
    /// connection is not reused (RFC 9112 section 9.5 paragraph 5).
    ///
    /// # Errors
    ///
    /// Why the response was refused. The connection is then unusable and every later call returns
    /// the same error.
    ///
    /// Never while a complete response waits to be taken: what is wrong with the octets after it is
    /// kept for later (see [`ClientConnection::failure`]) and this returns `Ok`.
    pub fn feed(&mut self, data: &[u8]) -> Result<usize, ClientError> {
        let mut rest = data;
        while self.failed.is_none() && !rest.is_empty() {
            match self.step(rest) {
                Ok(n) => rest = octets::after(rest, n),
                Err(e) => {
                    self.fail(e);
                }
            }
        }
        self.surfaced().map(|()| data.len())
    }

    /// Reports that the server closed the connection in an orderly way (over TLS: after its
    /// closure alert). This completes a close-delimited response, so after anything else call
    /// [`ClientConnection::abort`] instead.
    ///
    /// # Errors
    ///
    /// [`ClientError::NoResponse`] or [`ClientError::Truncated`] when a response was due and is not
    /// complete, or the error the connection already failed with. As for
    /// [`ClientConnection::feed`], never while a complete response waits to be taken.
    pub fn finish(&mut self) -> Result<(), ClientError> {
        if self.failed.is_none() {
            match self.phase {
                Phase::Idle => {}
                Phase::UntilClose => self.complete(),
                Phase::Head | Phase::Length(_) | Phase::Chunked(_) => {
                    self.fail(self.cut_short());
                }
            }
            self.closing = true;
        }
        self.surfaced()
    }

    /// Gives the connection up without completing anything: after a reset, an incomplete TLS close,
    /// a time-out, or when the caller will not wait. A close-delimited body read so far is dropped,
    /// never returned. A response that had already ended can still be taken.
    ///
    /// Returns why the connection is now unusable: the error it had already failed with; otherwise,
    /// when a response was due, [`ClientError::NoResponse`] if no octet of one had arrived and
    /// [`ClientError::Truncated`] if some had; otherwise [`ClientError::Aborted`].
    pub fn abort(&mut self) -> ClientError {
        if let Some(e) = self.failed {
            return e;
        }
        let error = if matches!(self.phase, Phase::Idle) {
            ClientError::Aborted
        } else {
            self.cut_short()
        };
        self.fail(error)
    }

    /// Whether any octet of a response to the last request has arrived, interim responses included.
    /// It stays so after the response has ended or failed, until the next request is accepted.
    /// Octets refused as [`ClientError::UnsolicitedData`] are no response and do not count.
    ///
    /// When it is false after a failure, the server has said nothing about the request. Whether to
    /// send it again is still the caller's decision: the server may have acted on it.
    #[must_use]
    pub const fn response_started(&self) -> bool {
        self.started
    }

    /// The error that made the connection unusable, if one did. It may be set while a complete
    /// response still waits to be taken.
    #[must_use]
    pub const fn failure(&self) -> Option<ClientError> {
        self.failed
    }

    /// The failure, unless a complete response is waiting: that is to be taken first.
    fn surfaced(&self) -> Result<(), ClientError> {
        match self.failed {
            Some(e) if self.ready.is_none() => Err(e),
            _ => Ok(()),
        }
    }

    /// Which error an end inside a due response is.
    const fn cut_short(&self) -> ClientError {
        if self.started {
            ClientError::Truncated
        } else {
            ClientError::NoResponse
        }
    }

    /// Takes the response, once it is complete.
    pub fn poll_response(&mut self) -> Option<Response> {
        self.ready.take()
    }

    /// Whether another request may be sent on this connection, after the outstanding one if there
    /// is one. False once either side said `close`, for an HTTP/1.0 response without `keep-alive`
    /// (RFC 9112 section 9.3 paragraph 3), for a response with an obsolete line fold in a head, for
    /// a close-delimited body, after `finish` or `abort`, and after any error other than a refusal
    /// by `send_request`.
    #[must_use]
    pub const fn is_reusable(&self) -> bool {
        !self.closing
    }

    /// Ends the connection, dropping what was queued and half read.
    fn abandon(&mut self) {
        self.closing = true;
        self.phase = Phase::Idle;
        self.current = None;
        self.head.clear();
        self.out.clear();
        self.out_pos = 0;
        self.out_head = 0;
    }

    fn fail(&mut self, error: ClientError) -> ClientError {
        self.abandon();
        self.failed = Some(error);
        error
    }

    /// The response in `current` has ended.
    fn complete(&mut self) {
        if self.out_pos < self.out.len() {
            self.closing = true;
        }
        self.out.clear();
        self.out_pos = 0;
        self.out_head = 0;
        self.phase = Phase::Idle;
        self.ready = self.current.take();
    }

    /// Reads from the start of `data`, which is not empty, and returns how much was used.
    fn step(&mut self, data: &[u8]) -> Result<usize, ClientError> {
        let room = self.cap().saturating_sub(self.streamed);
        // Nothing can answer a request whose head has not left (RFC 9112 section 9.2).
        if matches!(self.phase, Phase::Idle) || self.out_pos < self.out_head {
            return Err(ClientError::UnsolicitedData);
        }
        self.started = true;
        let (used, done) = match &mut self.phase {
            Phase::Idle => return Err(ClientError::UnsolicitedData),
            // `data` is not empty.
            Phase::Head => {
                return data
                    .first()
                    .map_or(Ok(0), |&b| self.head_octet(b).map(|()| 1));
            }
            Phase::Length(left) => {
                let take = data.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
                if let Some(r) = &mut self.current {
                    r.body.extend_from_slice(octets::upto(data, take));
                }
                *left = left.saturating_sub(u64::try_from(take).unwrap_or(u64::MAX));
                (take, *left == 0)
            }
            Phase::Chunked(decoder) => {
                let current = &mut self.current;
                let (used, progress) = decoder
                    .feed_with(data, |chunk| {
                        if let Some(r) = current {
                            r.body.extend_from_slice(chunk);
                        }
                    })
                    .map_err(|e| match e {
                        ChunkedError::BodyTooLarge => ClientError::BodyTooLarge,
                        other => ClientError::Chunked(other),
                    })?;
                (used, progress == Progress::Done)
            }
            Phase::UntilClose => {
                if let Some(r) = &mut self.current {
                    let held = u64::try_from(r.body.len()).unwrap_or(u64::MAX);
                    let new = u64::try_from(data.len()).unwrap_or(u64::MAX);
                    if new > room.saturating_sub(held) {
                        return Err(ClientError::BodyTooLarge);
                    }
                    r.body.extend_from_slice(data);
                }
                (data.len(), false)
            }
        };
        if done {
            self.complete();
        }
        Ok(used)
    }

    /// One octet of a status line or field section.
    fn head_octet(&mut self, b: u8) -> Result<(), ClientError> {
        let after_cr = self.head.last() == Some(&b'\r');
        if after_cr != (b == b'\n') {
            return Err(ClientError::BareCrOrLf);
        }
        if self.head.len() >= self.limits.max_head {
            return Err(ClientError::HeadTooLarge);
        }
        self.head.push(b);
        if self.head.ends_with(b"\r\n\r\n") {
            let head = parse_response_head(&self.head, self.limits.max_fields)?;
            self.head.clear();
            self.on_head(head)?;
        }
        Ok(())
    }

    /// Decides what follows a complete head (RFC 9112 section 6.3 paragraph 2).
    fn on_head(&mut self, head: Head) -> Result<(), ClientError> {
        let status = head.response.status;
        if status == 101 {
            return Err(ClientError::SwitchingProtocols);
        }
        let mut close = false;
        let mut keep_alive = false;
        for option in members(&head.response.headers, "connection") {
            close |= option.eq_ignore_ascii_case("close");
            keep_alive |= option.eq_ignore_ascii_case("keep-alive");
        }
        // A reader that does not unfold could frame this response differently.
        self.closing |= close || head.folded;
        if (100..200).contains(&status) {
            if self.interim >= self.limits.max_interim {
                return Err(ClientError::TooManyInterim);
            }
            self.interim = self.interim.saturating_add(1);
            return Ok(());
        }
        // Section 9.3 paragraph 3.
        self.closing |= head.response.version == Version::Http10 && !keep_alive;

        let framing = if self.head_request || status == 204 || status == 304 {
            Phase::Idle
        } else {
            body_phase(&head, &self.limits, self.cap())?
        };
        self.current = Some(head.response);
        match framing {
            Phase::Idle => self.complete(),
            Phase::UntilClose => {
                self.closing = true;
                self.phase = Phase::UntilClose;
            }
            other => self.phase = other,
        }
        Ok(())
    }
}

/// A parsed status line and field section.
struct Head {
    /// Some field value was folded over more than one line.
    folded: bool,
    response: Response,
}

/// `origin-form = absolute-path [ "?" query ]` (RFC 9112 section 3.2.1 paragraph 2), where
/// `absolute-path = 1*( "/" segment )` (RFC 9110 section 4.1 paragraph 3), `segment = *pchar` and
/// `query = *( pchar / "/" / "?" )` (RFC 3986 sections 3.3 and 3.4). The first `?` starts the query
/// and `/` and `?` may both follow it, so this is a `/` and then any of `pchar`, `/` and `?`.
fn is_origin_form(target: &str) -> bool {
    let mut octets = target.bytes();
    if octets.next() != Some(b'/') {
        return false;
    }
    while let Some(b) = octets.next() {
        let allowed = match b {
            // pct-encoded = "%" HEXDIG HEXDIG (RFC 3986 section 2.1).
            b'%' => (0..2).all(|_| octets.next().is_some_and(|h| h.is_ascii_hexdigit())),
            // unreserved, sub-delims, ":" and "@" (sections 2.2, 2.3 and 3.3), "/" and "?".
            _ => b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/?".contains(&b),
        };
        if !allowed {
            return false;
        }
    }
    true
}

/// Checks everything a caller supplies, returning whether it asks to close.
fn check_request(spec: &RequestSpec<'_>) -> Result<bool, ClientError> {
    if !message::is_token(spec.method.as_bytes()) || spec.method == "CONNECT" {
        return Err(ClientError::InvalidMethod);
    }
    // asterisk-form is only for a server-wide OPTIONS (RFC 9112 section 3.2.4).
    let asterisk = spec.target == "*" && spec.method == "OPTIONS";
    if !asterisk && !is_origin_form(spec.target) {
        return Err(ClientError::InvalidTarget);
    }
    if parse_authority(spec.host).is_err() {
        return Err(ClientError::InvalidHost);
    }
    let mut close = false;
    for (name, value) in spec.headers {
        if !message::is_token(name.as_bytes()) {
            return Err(ClientError::InvalidHeaderName);
        }
        if !value.bytes().all(message::is_field_text_ascii) {
            return Err(ClientError::InvalidHeaderValue);
        }
        let is = |other: &str| name.eq_ignore_ascii_case(other);
        if is("connection") {
            if !value
                .trim_matches([' ', '\t'])
                .eq_ignore_ascii_case("close")
            {
                return Err(ClientError::ReservedHeader);
            }
            close = true;
        } else if is("host")
            || is("content-length")
            || is("transfer-encoding")
            || is("te")
            || is("upgrade")
        {
            return Err(ClientError::ReservedHeader);
        }
    }
    Ok(close)
}

/// The octets of one line of a field value, without the SP and HTAB around them, one character per
/// octet.
fn field_text(line: &[u8]) -> String {
    let text: String = line.iter().map(|&x| char::from(x)).collect();
    text.trim_matches([' ', '\t']).to_owned()
}

/// `status-line *( field-line CRLF ) CRLF`, in which every CR and LF is already known to be part
/// of a CRLF pair.
fn parse_response_head(head: &[u8], max_fields: usize) -> Result<Head, ClientError> {
    let mut lines = octets::upto(head, head.len().saturating_sub(4))
        .split(|&b| b == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l));
    let status_line = lines.next().unwrap_or_default();
    // HTTP-version SP status-code SP [ reason-phrase ] (RFC 9112 section 4 paragraph 2), the second
    // SP optional here: see the module documentation.
    let [
        b'H',
        b'T',
        b'T',
        b'P',
        b'/',
        major @ b'0'..=b'9',
        b'.',
        minor @ b'0'..=b'9',
        b' ',
        a @ b'0'..=b'9',
        b @ b'0'..=b'9',
        c @ b'0'..=b'9',
        tail @ ..,
    ] = status_line
    else {
        return Err(ClientError::BadStatusLine);
    };
    let reason = match tail {
        [] => tail,
        [b' ', reason @ ..] => reason,
        _ => return Err(ClientError::BadStatusLine),
    };
    if !reason.iter().all(|&x| message::is_field_text(x)) {
        return Err(ClientError::BadStatusLine);
    }
    // A higher minor version is read as 1.1 (RFC 9110 section 2.5).
    if *major != b'1' {
        return Err(ClientError::UnsupportedVersion);
    }
    let status = [a, b, c].iter().fold(0u16, |n, &&d| {
        n.saturating_mul(10)
            .saturating_add(u16::from(d.wrapping_sub(b'0')))
    });

    let mut headers: Vec<(String, String)> = Vec::new();
    let mut folded = false;
    for line in lines {
        // obs-fold is OWS CRLF RWS (RFC 9112 section 5.2 paragraph 2): the CRLF and the whitespace
        // on both sides of it become one SP. With no field line before it there is nothing to
        // continue, and the message is rejected (section 2.2 paragraph 8).
        if let [b' ' | b'\t', ..] = line {
            let Some((_, value)) = headers.last_mut() else {
                return Err(ClientError::BadFieldLine);
            };
            if !line.iter().all(|&x| message::is_field_text(x)) {
                return Err(ClientError::BadFieldLine);
            }
            value.push(' ');
            value.push_str(&field_text(line));
            folded = true;
            continue;
        }
        if headers.len() >= max_fields {
            return Err(ClientError::TooManyFields);
        }
        // Whitespace before the colon (section 5.1 paragraph 2) makes the name something other
        // than a token.
        let mut parts = line.splitn(2, |&x| x == b':');
        let (Some(name), Some(value)) = (parts.next(), parts.next()) else {
            return Err(ClientError::BadFieldLine);
        };
        if !message::is_token(name) || !value.iter().all(|&x| message::is_field_text(x)) {
            return Err(ClientError::BadFieldLine);
        }
        let name = name.iter().map(|&x| char::from(x.to_ascii_lowercase()));
        headers.push((name.collect(), field_text(value)));
    }
    // A fold at either end of a value leaves an SP to be trimmed.
    for (_, value) in &mut headers {
        *value = value.trim_matches([' ', '\t']).to_owned();
    }
    let version = if *minor == b'0' {
        Version::Http10
    } else {
        Version::Http11
    };
    Ok(Head {
        folded,
        response: Response {
            version,
            status,
            headers,
            body: Vec::new(),
        },
    })
}

/// The comma-separated members of every field line called `name`, empty ones included.
fn members<'a>(headers: &'a [(String, String)], name: &'a str) -> impl Iterator<Item = &'a str> {
    headers
        .iter()
        .filter(move |(n, _)| n == name)
        .flat_map(|(_, v)| v.split(','))
        .map(|m| m.trim_matches([' ', '\t']))
}

/// How the content of a final response that may have content is delimited. [`Phase::Idle`] means
/// there is none.
fn body_phase(head: &Head, limits: &ClientLimits, cap: u64) -> Result<Phase, ClientError> {
    let headers = &head.response.headers;
    let lengths: Vec<&str> = headers
        .iter()
        .filter(|(n, _)| n == "content-length")
        .map(|(_, v)| v.as_str())
        .collect();
    if headers.iter().any(|(n, _)| n == "transfer-encoding") {
        if head.response.version == Version::Http10 || !lengths.is_empty() {
            return Err(ClientError::ConflictingFraming);
        }
        let mut chunked = false;
        let mut other = false;
        // A comma inside a quoted parameter splits a member here. One piece is then not a name, or a
        // coding that is not `chunked`, so the response is refused all the same.
        for coding in members(headers, "transfer-encoding").filter(|m| !m.is_empty()) {
            let (name, parameters) = match coding.split_once(';') {
                Some((name, _)) => (name.trim_end_matches([' ', '\t']), true),
                None => (coding, false),
            };
            // A name that is not a token, as `chunked` and whatever was folded onto it, names no
            // coding.
            if !message::is_token(name.as_bytes()) {
                return Err(ClientError::BadTransferEncoding);
            }
            // Names are case-insensitive (section 7 paragraph 2); chunked has no parameters
            // (section 7.1 paragraph 6) and is not applied twice (section 6.1 paragraph 4).
            if name.eq_ignore_ascii_case("chunked") {
                if parameters || chunked {
                    return Err(ClientError::BadTransferEncoding);
                }
                chunked = true;
            } else {
                other = true;
            }
        }
        // No TE was sent, so only chunked is acceptable (section 7.4 paragraph 6).
        if other {
            return Err(ClientError::UnsupportedTransferCoding);
        }
        if !chunked {
            return Err(ClientError::BadTransferEncoding);
        }
        return Ok(Phase::Chunked(Box::new(ChunkedDecoder::new(
            ChunkedLimits {
                max_body: cap,
                max_size_line: limits.max_size_line,
                max_chunk_ext_total: limits.max_chunk_ext_total,
                max_trailer_total: limits.max_trailer_total,
                max_trailer_fields: limits.max_trailer_fields,
                max_chunk_overhead: limits.max_chunk_overhead,
            },
        ))));
    }
    if lengths.is_empty() {
        return Ok(Phase::UntilClose);
    }
    // Section 6.3 item 5. A number too large for 64 bits is over any limit (RFC 9110 section 8.6
    // paragraph 10).
    let length = parse_content_length(&lengths).map_err(|_| ClientError::BadContentLength)?;
    let length = length
        .filter(|&n| n <= cap)
        .ok_or(ClientError::BodyTooLarge)?;
    Ok(if length == 0 {
        Phase::Idle
    } else {
        Phase::Length(length)
    })
}

/// Why [`exchange`] failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum ExchangeError {
    /// The request or the response was refused.
    Client(ClientError),
    /// The stream failed.
    Io(io::Error),
    /// The callback given to [`exchange_with`] said to stop.
    Cancelled,
}

impl fmt::Display for ExchangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Client(e) => write!(f, "{e}"),
            Self::Io(e) => write!(f, "transport: {e}"),
            Self::Cancelled => f.write_str("cancelled by the caller"),
        }
    }
}

impl core::error::Error for ExchangeError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Client(e) => Some(e),
            Self::Io(e) => Some(e),
            Self::Cancelled => None,
        }
    }
}

impl From<ClientError> for ExchangeError {
    fn from(e: ClientError) -> Self {
        Self::Client(e)
    }
}

impl From<io::Error> for ExchangeError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Sends one request over a blocking stream and reads its response.
///
/// The whole request is written and flushed before anything is read. A read of zero octets is an
/// orderly close ([`ClientConnection::finish`]), so a TLS stream must report an incomplete close as
/// an error, not as zero (RFC 9112 section 9.8 paragraph 6). `Interrupted` is retried. Every other
/// error, `WouldBlock` and time-outs included, ends the connection as
/// [`ClientConnection::abort`] does, so [`ClientConnection::response_started`] says whether any of a
/// response had arrived.
///
/// **This call has no deadline.** The stream's time-outs bound one read or write, not their number:
/// a server that sends an octet just inside each keeps it going until a size limit is reached. Use
/// [`exchange_with`], or drive the connection with the sans-I/O calls, which give a caller full
/// control of time.
///
/// If writing fails after the request head has left, the response is still read, since a server may
/// refuse a request and close before it has the content (RFC 9112 section 9.5 paragraph 5). A
/// complete response is then returned, on a connection that is not reused; without one the result is
/// the error from writing. So a stream with a write time-out needs a read time-out as well.
///
/// Check [`ClientConnection::is_reusable`] before using the stream again.
///
/// Two things need the sans-I/O calls. A server that answers before it has read the request content,
/// stops reading and keeps the connection open is heard only once a write fails, and never if the
/// stream has no write time-out: section 9.5 paragraph 5 asks a client to watch while it sends. And
/// octets that reach the stream while the connection is idle are not looked for before the next
/// request is written (a `Read` cannot say what is waiting without blocking), so a second response
/// sent late would be taken for the next one, which section 9.2 paragraph 3 forbids: with a server
/// that may do that, check the stream for waiting data before reusing it.
///
/// # Errors
///
/// [`ExchangeError::Client`] for a refused request or response, [`ExchangeError::Io`] for the
/// stream's own failure.
pub fn exchange<S: Read + Write + ?Sized>(
    connection: &mut ClientConnection,
    stream: &mut S,
    spec: &RequestSpec<'_>,
) -> Result<Response, ExchangeError> {
    exchange_with(connection, stream, spec, || ControlFlow::Continue(()))
}

/// [`exchange`] that the caller can stop: `check` is called before every write, flush and read, and
/// [`ControlFlow::Break`] ends the exchange with [`ExchangeError::Cancelled`] and aborts the
/// connection. A deadline is a `check` that looks at the clock. It is not called during a call into
/// the stream, so the stream still needs time-outs of its own to bound each one; a deadline is then
/// overrun by at most one of them.
///
/// ```
/// use core::ops::ControlFlow;
/// use std::io::Cursor;
///
/// use httpkit::client::{self, ClientConnection, ClientLimits, ExchangeError, RequestSpec};
///
/// let mut connection = ClientConnection::new(ClientLimits::default());
/// let request = RequestSpec {
///     method: "GET",
///     target: "/",
///     host: "example.org",
///     headers: &[],
///     body: b"",
/// };
/// // A real caller compares `std::time::Instant::now()` with its deadline here.
/// let mut calls_left = 0;
/// let mut stream = Cursor::new(Vec::new());
/// let result = client::exchange_with(&mut connection, &mut stream, &request, || {
///     if calls_left == 0 {
///         return ControlFlow::Break(());
///     }
///     calls_left -= 1;
///     ControlFlow::Continue(())
/// });
/// assert!(matches!(result, Err(ExchangeError::Cancelled)));
/// assert!(!connection.is_reusable() && !connection.response_started());
/// ```
///
/// # Errors
///
/// Those of [`exchange`], and [`ExchangeError::Cancelled`].
pub fn exchange_with<S: Read + Write + ?Sized>(
    connection: &mut ClientConnection,
    stream: &mut S,
    spec: &RequestSpec<'_>,
    check: impl FnMut() -> ControlFlow<()>,
) -> Result<Response, ExchangeError> {
    run(connection, stream, spec, check, |_| {
        ControlFlow::Continue(())
    })
}

/// The loop behind [`exchange_with`] and [`exchange_to`]. `fed` is called after every `feed` and
/// `finish`, before the response is taken; `Break` cancels, as `check` does.
fn run<S: Read + Write + ?Sized>(
    connection: &mut ClientConnection,
    stream: &mut S,
    spec: &RequestSpec<'_>,
    mut check: impl FnMut() -> ControlFlow<()>,
    mut fed: impl FnMut(&mut ClientConnection) -> ControlFlow<()>,
) -> Result<Response, ExchangeError> {
    connection.send_request(spec)?;
    let result = match send(connection, stream, &mut check) {
        Ok(()) => receive(connection, stream, &mut check, &mut fed),
        // The server may have answered and closed: listen, if it can have (section 9.2).
        Err(ExchangeError::Io(error)) if connection.out_pos >= connection.out_head => {
            match receive(connection, stream, &mut check, &mut fed) {
                Ok(response) => {
                    connection.closing = true;
                    Ok(response)
                }
                Err(ExchangeError::Cancelled) => Err(ExchangeError::Cancelled),
                Err(_) => Err(ExchangeError::Io(error)),
            }
        }
        Err(e) => Err(e),
    };
    if matches!(result, Err(ExchangeError::Io(_) | ExchangeError::Cancelled)) {
        connection.abort();
    }
    result
}

fn proceed(check: &mut impl FnMut() -> ControlFlow<()>) -> Result<(), ExchangeError> {
    match check() {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(()) => Err(ExchangeError::Cancelled),
    }
}

/// Writes and flushes the queued request.
fn send<S: Write + ?Sized>(
    connection: &mut ClientConnection,
    stream: &mut S,
    check: &mut impl FnMut() -> ControlFlow<()>,
) -> Result<(), ExchangeError> {
    while !connection.pending_transmit().is_empty() {
        proceed(check)?;
        // In pieces, so that `check` is heard while a large request goes out.
        let rest = connection.pending_transmit();
        match stream.write(octets::upto(rest, 4096)) {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero).into()),
            Ok(n) => connection.advance_transmit(n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    proceed(check)?;
    stream.flush()?;
    Ok(())
}

/// Reads until the response is complete or refused.
fn receive<S: Read + ?Sized>(
    connection: &mut ClientConnection,
    stream: &mut S,
    check: &mut impl FnMut() -> ControlFlow<()>,
    after_feed: &mut impl FnMut(&mut ClientConnection) -> ControlFlow<()>,
) -> Result<Response, ExchangeError> {
    let mut buf = [0; 4096];
    loop {
        proceed(check)?;
        let (fed, closed) = match stream.read(&mut buf) {
            Ok(0) => (connection.finish(), true),
            // A `Read` that claims more than the buffer holds is broken.
            Ok(n) => {
                let data = buf
                    .get(..n)
                    .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
                (connection.feed(data).map(|_| ()), false)
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        proceed(&mut || after_feed(connection))?;
        // A complete response wins over an error caused by what came after it.
        if let Some(response) = connection.poll_response() {
            return Ok(response);
        }
        fed?;
        // Nothing more can arrive, so there is never a second read after the end.
        if closed {
            return Err(ClientError::NoResponse.into());
        }
    }
}
