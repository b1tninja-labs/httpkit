//! A sans-I/O HTTP/1.1 client connection: one request at a time over a transport the caller owns.
//!
//! [`ClientConnection`] writes one request, reads the one response to it and says whether the
//! connection may carry another. It never opens a socket: the caller moves the bytes
//! ([`ClientConnection::poll_transmit`], [`ClientConnection::feed`],
//! [`ClientConnection::finish`]), so TLS is whatever the caller wraps around them. [`exchange`] is
//! the same loop over a blocking `Read + Write` stream. The first consumer is DNS over HTTPS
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
//! * a final coding of `chunked` is decoded by [`ChunkedDecoder`] and the trailers are dropped
//!   (section 7.1.2 paragraph 3 allows it). Any other final coding is read to the close of the
//!   connection (item 4). **Codings other than the final `chunked` are not undone**: the body still
//!   has them applied, and the `transfer-encoding` field in the response says which;
//! * `Content-Length`, repeated or as a list, is accepted only when every value is the same
//!   decimal number (item 5);
//! * otherwise the body ends when the server closes, and is complete only when the caller says so
//!   with [`ClientConnection::finish`] (item 8).
//!
//! A response cut short is an error, never a short body (RFC 9112 section 8 paragraph 2). Over TLS,
//! a close-delimited response is complete only after a valid closure alert (section 9.8
//! paragraph 6): call `finish` only then, and drop the connection on an incomplete close.
//!
//! # Strictness
//!
//! Lines end in CRLF only; a bare LF or bare CR is refused (RFC 9112 section 2.2 paragraphs 3 and 4
//! allow it). Whitespace before the colon is refused. Field values may hold obs-text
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
//! been taken by `poll_transmit`, or after the response has ended (section 6.3 paragraph 8: never
//! a second response). After such an error the connection is unusable, but a response that had
//! already ended can still be taken with [`ClientConnection::poll_response`].

use core::fmt;
use std::io::{self, Read, Write};

use crate::chunked::{ChunkedDecoder, ChunkedError, ChunkedLimits, Progress};
use crate::request::{parse_authority, parse_content_length};

/// Limits on what a server may send. Exceeding one is an error, never a truncation; a value equal
/// to the limit is accepted.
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
    /// Bounds on chunked framing. Its `max_body` is not used: [`ClientLimits::max_body`] is.
    pub chunked: ChunkedLimits,
}

impl Default for ClientLimits {
    fn default() -> Self {
        Self {
            max_head: 16 * 1024,
            max_fields: 64,
            max_body: 65536,
            max_interim: 8,
            chunked: ChunkedLimits::default(),
        }
    }
}

/// One request to send.
///
/// The client writes `Host` (first, RFC 9110 section 7.2 paragraph 4) and, when there is content
/// or the method is `POST`, `PUT` or `PATCH`, `Content-Length` (section 8.6 paragraph 5).
#[derive(Debug, Clone, Copy)]
pub struct RequestSpec<'a> {
    /// The method, a token, case-sensitive (RFC 9112 section 3.1). `CONNECT` is refused: there is
    /// no tunnel.
    pub method: &'a str,
    /// The request target: origin-form, starting with `/` (RFC 9112 section 3.2.1), already
    /// percent-encoded; or `*` with `OPTIONS` (section 3.2.4). There is no absolute-form, which is
    /// for proxies (section 3.2.2 paragraph 1).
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

/// A final response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// The status code, as received. RFC 9110 section 15 paragraph 6 says to treat one outside
    /// 100 to 599 like a `5xx`.
    pub status: u16,
    /// Field lines in order, names lowercased, obsolete line folds replaced by SP, values then
    /// trimmed of SP and HTAB.
    pub headers: Vec<(String, String)>,
    /// The content. Chunked framing is removed; other transfer codings and every content coding
    /// are not.
    pub body: Vec<u8>,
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
    /// The target is not origin-form or a permitted `*`, or holds whitespace, a control, `#` or a
    /// non-ASCII octet.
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
    /// The status line is not `HTTP/d.d SP ddd SP [reason]` (RFC 9112 section 4).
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
    /// A body longer than [`ClientLimits::max_body`].
    BodyTooLarge,
    /// Faulty chunked framing, or a framing limit.
    Chunked(ChunkedError),
    /// The server closed before any octet of a response, which it may do to an idle connection
    /// just as a request is sent (RFC 9112 section 9.5 paragraph 3).
    NoResponse,
    /// The server closed inside a response.
    Truncated,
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
            Self::BodyTooLarge => "response body exceeds the limit",
            Self::Chunked(e) => return write!(f, "chunked response refused: {e}"),
            Self::NoResponse => "connection closed before a response",
            Self::Truncated => "response ended early",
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
    Length(usize),
    Chunked(Box<ChunkedDecoder>),
    UntilClose,
}

/// One client connection. See the [module documentation](self).
#[derive(Debug)]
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
    /// The response whose content is being read.
    current: Option<Response>,
    /// A complete response that has not been taken.
    ready: Option<Response>,
    /// No further request may be sent.
    closing: bool,
    failed: Option<ClientError>,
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
            current: None,
            ready: None,
            closing: false,
            failed: None,
        }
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
        self.head.clear();
        self.phase = Phase::Head;
        Ok(())
    }

    /// Copies request octets still to be written into `buf` and returns how many: zero when there
    /// are none or `buf` is empty. Octets returned here count as sent.
    pub fn poll_transmit(&mut self, buf: &mut [u8]) -> usize {
        let rest = &self.out[self.out_pos..];
        let n = rest.len().min(buf.len());
        buf[..n].copy_from_slice(&rest[..n]);
        self.out_pos += n;
        n
    }

    /// Takes octets received from the server. However they are cut into calls, the outcome is the
    /// same. On success all of `data` was taken and its length is returned.
    ///
    /// If the response ends while request content is still unsent, the rest is discarded and the
    /// connection is not reused (RFC 9112 section 9.5 paragraph 5).
    ///
    /// # Errors
    ///
    /// Why the response was refused. The connection is then unusable and every later call returns
    /// the same error. A response that ended before the offending octet is still returned by
    /// [`ClientConnection::poll_response`].
    pub fn feed(&mut self, data: &[u8]) -> Result<usize, ClientError> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        let mut rest = data;
        while !rest.is_empty() {
            match self.step(rest) {
                Ok(n) => rest = &rest[n..],
                Err(e) => return Err(self.fail(e)),
            }
        }
        Ok(data.len())
    }

    /// Reports that the server closed the connection in an orderly way (over TLS: after its
    /// closure alert). This completes a close-delimited response.
    ///
    /// # Errors
    ///
    /// [`ClientError::NoResponse`] or [`ClientError::Truncated`] when a response was due and is not
    /// complete, or the error the connection already failed with.
    pub fn finish(&mut self) -> Result<(), ClientError> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        match self.phase {
            Phase::Idle => {}
            Phase::UntilClose => self.complete(),
            Phase::Head if self.head.is_empty() && self.interim == 0 => {
                return Err(self.fail(ClientError::NoResponse));
            }
            Phase::Head | Phase::Length(_) | Phase::Chunked(_) => {
                return Err(self.fail(ClientError::Truncated));
            }
        }
        self.closing = true;
        Ok(())
    }

    /// Takes the response, once it is complete.
    pub fn poll_response(&mut self) -> Option<Response> {
        self.ready.take()
    }

    /// Whether another request may be sent on this connection, after the outstanding one if there
    /// is one. False once either side said `close`, for an HTTP/1.0 response without `keep-alive`
    /// (RFC 9112 section 9.3 paragraph 3), for a response with an obsolete line fold in a head, for
    /// a close-delimited body, after `finish`, and after any error other than a refusal by
    /// `send_request`.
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
        // Nothing can answer a request whose head has not left (RFC 9112 section 9.2).
        if matches!(self.phase, Phase::Idle) || self.out_pos < self.out_head {
            return Err(ClientError::UnsolicitedData);
        }
        let (used, done) = match &mut self.phase {
            Phase::Idle => return Err(ClientError::UnsolicitedData),
            Phase::Head => return self.head_octet(data[0]).map(|()| 1),
            Phase::Length(left) => {
                let take = data.len().min(*left);
                if let Some(r) = &mut self.current {
                    r.body.extend_from_slice(&data[..take]);
                }
                *left -= take;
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
                    if data.len() > self.limits.max_body - r.body.len() {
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
            self.interim += 1;
            return Ok(());
        }
        // Section 9.3 paragraph 3.
        self.closing |= head.http10 && !keep_alive;

        let framing = if self.head_request || status == 204 || status == 304 {
            Phase::Idle
        } else {
            body_phase(&head, &self.limits)?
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
    http10: bool,
    /// Some field value was folded over more than one line.
    folded: bool,
    response: Response,
}

/// `tchar` of RFC 9110 section 5.6.2 paragraph 2.
fn is_token(s: &[u8]) -> bool {
    !s.is_empty()
        && s.iter()
            .all(|&b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// HTAB, SP, VCHAR or obs-text.
fn is_text(b: u8) -> bool {
    b == b'\t' || (b >= b' ' && b != 0x7F)
}

/// Checks everything a caller supplies, returning whether it asks to close.
fn check_request(spec: &RequestSpec<'_>) -> Result<bool, ClientError> {
    if !is_token(spec.method.as_bytes()) || spec.method == "CONNECT" {
        return Err(ClientError::InvalidMethod);
    }
    let asterisk = spec.target == "*" && spec.method == "OPTIONS";
    let origin = spec.target.starts_with('/')
        && spec
            .target
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'#');
    if !asterisk && !origin {
        return Err(ClientError::InvalidTarget);
    }
    if parse_authority(spec.host).is_err() {
        return Err(ClientError::InvalidHost);
    }
    let mut close = false;
    for (name, value) in spec.headers {
        if !is_token(name.as_bytes()) {
            return Err(ClientError::InvalidHeaderName);
        }
        if !value.bytes().all(|b| b.is_ascii() && is_text(b)) {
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
    let mut lines = head[..head.len() - 4]
        .split(|&b| b == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l));
    let status_line = lines.next().unwrap_or_default();
    // HTTP-version SP status-code SP [ reason-phrase ] (RFC 9112 section 4 paragraph 2).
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
        b' ',
        reason @ ..,
    ] = status_line
    else {
        return Err(ClientError::BadStatusLine);
    };
    if !reason.iter().all(|&x| is_text(x)) {
        return Err(ClientError::BadStatusLine);
    }
    // A higher minor version is read as 1.1 (RFC 9110 section 2.5).
    if *major != b'1' {
        return Err(ClientError::UnsupportedVersion);
    }
    let status = [a, b, c]
        .iter()
        .fold(0, |n, &&d| n * 10 + u16::from(d - b'0'));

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
            if !line.iter().all(|&x| is_text(x)) {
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
        let colon = line.iter().position(|&x| x == b':');
        let Some((name, value)) = colon.map(|i| (&line[..i], &line[i + 1..])) else {
            return Err(ClientError::BadFieldLine);
        };
        if !is_token(name) || !value.iter().all(|&x| is_text(x)) {
            return Err(ClientError::BadFieldLine);
        }
        let name = name.iter().map(|&x| char::from(x.to_ascii_lowercase()));
        headers.push((name.collect(), field_text(value)));
    }
    // A fold at either end of a value leaves an SP to be trimmed.
    for (_, value) in &mut headers {
        *value = value.trim_matches([' ', '\t']).to_owned();
    }
    Ok(Head {
        http10: *minor == b'0',
        folded,
        response: Response {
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
fn body_phase(head: &Head, limits: &ClientLimits) -> Result<Phase, ClientError> {
    let headers = &head.response.headers;
    let lengths: Vec<&str> = headers
        .iter()
        .filter(|(n, _)| n == "content-length")
        .map(|(_, v)| v.as_str())
        .collect();
    if headers.iter().any(|(n, _)| n == "transfer-encoding") {
        if head.http10 || !lengths.is_empty() {
            return Err(ClientError::ConflictingFraming);
        }
        // A quoted parameter could hide a comma from the split below; no coding this client
        // reads takes one.
        if headers
            .iter()
            .any(|(n, v)| n == "transfer-encoding" && v.contains('"'))
        {
            return Err(ClientError::BadTransferEncoding);
        }
        let mut chunked = 0;
        let mut last_is_chunked = None;
        for coding in members(headers, "transfer-encoding").filter(|m| !m.is_empty()) {
            let (name, parameters) = match coding.split_once(';') {
                Some((name, _)) => (name.trim_end_matches([' ', '\t']), true),
                None => (coding, false),
            };
            // A name that is not a token, as `chunked` and whatever was folded onto it, names no
            // coding.
            if !is_token(name.as_bytes()) {
                return Err(ClientError::BadTransferEncoding);
            }
            // Names are case-insensitive (section 7 paragraph 2); chunked has no parameters
            // (section 7.1 paragraph 6) and is not applied twice (section 6.1 paragraph 4).
            let is_chunked = name.eq_ignore_ascii_case("chunked");
            if is_chunked {
                chunked += 1;
                if parameters || chunked > 1 {
                    return Err(ClientError::BadTransferEncoding);
                }
            }
            last_is_chunked = Some(is_chunked);
        }
        return match last_is_chunked {
            None => Err(ClientError::BadTransferEncoding),
            Some(false) => Ok(Phase::UntilClose),
            Some(true) => {
                let chunked = ChunkedLimits {
                    max_body: u64::try_from(limits.max_body).unwrap_or(u64::MAX),
                    ..limits.chunked
                };
                Ok(Phase::Chunked(Box::new(ChunkedDecoder::new(chunked))))
            }
        };
    }
    if lengths.is_empty() {
        return Ok(Phase::UntilClose);
    }
    // Section 6.3 item 5. A number too large for 64 bits is over any limit (RFC 9110 section 8.6
    // paragraph 10).
    let length = parse_content_length(&lengths).map_err(|_| ClientError::BadContentLength)?;
    let length = length
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n <= limits.max_body)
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
}

impl fmt::Display for ExchangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Client(e) => write!(f, "{e}"),
            Self::Io(e) => write!(f, "transport: {e}"),
        }
    }
}

impl core::error::Error for ExchangeError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Client(e) => Some(e),
            Self::Io(e) => Some(e),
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
/// an error, not as zero (RFC 9112 section 9.8 paragraph 6). `Interrupted` is retried; every other
/// error, `WouldBlock` and timeouts included, ends the connection. Timeouts are the stream's.
///
/// Check [`ClientConnection::is_reusable`] before using the stream again.
///
/// Two things need the sans-I/O calls instead. A server that answers before it has read the request
/// content and then stops reading is not heard: the write fails or times out first (RFC 9112
/// section 9.5 paragraph 5 asks a client to watch while it sends). And octets that reach the stream
/// while the connection is idle are not looked for before the next request is written, so a second
/// response sent late would be taken for the next one, which section 9.2 paragraph 3 forbids: with
/// a server that may do that, check the stream for waiting data before reusing it.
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
    connection.send_request(spec)?;
    let result = drive(connection, stream);
    if matches!(result, Err(ExchangeError::Io(_))) {
        connection.abandon();
    }
    result
}

fn drive<S: Read + Write + ?Sized>(
    connection: &mut ClientConnection,
    stream: &mut S,
) -> Result<Response, ExchangeError> {
    let mut buf = [0; 4096];
    loop {
        let n = connection.poll_transmit(&mut buf);
        if n == 0 {
            break;
        }
        stream.write_all(&buf[..n])?;
    }
    stream.flush()?;
    loop {
        let (fed, closed) = match stream.read(&mut buf) {
            Ok(0) => (connection.finish(), true),
            Ok(n) => (connection.feed(&buf[..n]).map(|_| ()), false),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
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
