//! The per-connection state machine. It owns no socket and no clock.
//!
//! Drive it like this:
//!
//! 1. `let n = session.feed(&bytes)`; if `n < bytes.len()` the input buffer is full, so drain
//!    output first and feed the rest later.
//! 2. `while session.has_output() { let n = session.poll_transmit(&mut buf)?; write(&buf[..n]); }`
//! 3. If [`Session::should_close`] is true, close the connection once the output is written.
//!    [`Session::close_stage`] says how, in stages; report the peer's end of stream with
//!    [`Session::peer_closed`].
//! 4. To limit time, call [`Session::on_time`] after each of the steps above, then wait no longer
//!    than [`Session::next_deadline`] says and call `on_time` again.
//!
//! Request content is refused unless [`Session::set_body_policy`] says otherwise. Under
//! [`BodyPolicy::Drain`] it is read and thrown away through the same [`Session::feed`]; while a
//! body is arriving there is no output (beyond a `100 Continue`), so keep feeding.
//!
//! Requests on one connection are answered strictly in order (RFC 9112 section 9.3.2); a second
//! request is not parsed until the first response has been fully handed out. Time limits are the
//! caller's to drive: a session that is never told the time waits for ever for a client that does
//! not finish a head, or the content it announced.

use core::time::Duration;
use std::io;

use crate::body::{BodyPolicy, Expectation, Framing, expectation, framing};
use crate::chunked::{ChunkedDecoder, ChunkedError, ChunkedLimits, Progress};
use crate::chunked_out::{self, encode_chunk, encode_last_chunk, framing_for_unknown_length};
use crate::cond::{CondOutcome, EntityTag, Validators, evaluate_preconditions};
use crate::date::format_http_date;
use crate::lifecycle::{CloseReason, CloseStage, Deadline, DeadlineKind, Timeouts, rate_deadline};
use crate::provider::FileProvider;
use crate::range::{RangeOutcome, evaluate_range};
use crate::request::{
    Limits, Method, ParseError, Request, Version, overlong_request_line, parse_head, parse_unframed,
};
use crate::response::{Status, StatusLine, encode_status_head};
use crate::sandbox::{SafePath, sanitize_path};

/// The first octet of a TLS record of content type `handshake(22)` (RFC 9846 section 5.1), which is
/// no `tchar` and so can begin no request (RFC 9931 section 6.1).
const TLS_HANDSHAKE: u8 = 22;

/// RFC 9110 section 15.5.9.
const REQUEST_TIMEOUT: StatusLine = StatusLine {
    code: 408,
    reason: "Request Timeout",
};

/// What `Allow` lists, on a `405` and on the answer to `OPTIONS`.
const ALLOW: &str = "GET, HEAD, OPTIONS";

/// The most content one chunk of a response carries.
const CHUNK: usize = 8 * 1024;

/// The head of an `OPTIONS` request rewritten as the `GET` it is otherwise judged as, or `None`
/// for any other method. [`Method`] is a public exhaustive enum, so it cannot say `OPTIONS`.
/// Only the method and an asterisk-form target (RFC 9112 section 3.2.4) change.
fn options_as_get(head: &[u8]) -> Option<Vec<u8>> {
    let rest = head.strip_prefix(b"OPTIONS ")?;
    let mut out = b"GET ".to_vec();
    match rest.strip_prefix(b"* ") {
        Some(after) => {
            out.extend_from_slice(b"/ ");
            out.extend_from_slice(after);
        }
        None => out.extend_from_slice(rest),
    }
    Some(out)
}

/// Chooses the `Content-Type` for a file. A plain function so [`Config`] stays `Copy`.
pub type ContentTypeFn = fn(&SafePath) -> &'static str;

/// The default [`ContentTypeFn`]: everything is `application/octet-stream`, the one value that is
/// always valid and carries no claim about the file.
#[must_use]
pub fn octet_stream(_: &SafePath) -> &'static str {
    "application/octet-stream"
}

/// Session configuration.
#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// Parser limits.
    pub limits: Limits,
    /// How to label files (default: [`octet_stream`]).
    pub content_types: ContentTypeFn,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            content_types: octet_stream,
        }
    }
}

struct Body {
    path: SafePath,
    offset: u64,
    end: End,
}

/// How the content of a response ends.
enum End {
    /// After this many more octets, as `Content-Length` promised.
    After(u64),
    /// With the last chunk; content is read into this buffer and framed from it.
    Chunked(Box<[u8]>),
    /// With the close of the connection.
    Close,
}

/// A request whose content is still arriving; it is answered when the last octet has.
struct Incoming {
    req: Request,
    content: Content,
}

enum Content {
    /// This many octets still to come.
    Length(u64),
    Chunked(Box<ChunkedDecoder>),
}

/// One HTTP connection.
// Each flag records an independent fact about the two directions of the stream.
#[allow(clippy::struct_excessive_bools)]
pub struct Session<P> {
    provider: P,
    cfg: Config,
    inbuf: Vec<u8>,
    skipped_blank: bool,
    head: Vec<u8>,
    head_pos: usize,
    body: Option<Body>,
    body_policy: BodyPolicy,
    incoming: Option<Incoming>,
    /// Whether the request in hand is an `OPTIONS` (see [`options_as_get`]).
    options: bool,
    close_after: bool,
    closed: bool,
    now: Option<u64>,
    timeouts: Timeouts,
    body_window: Option<usize>,
    /// Whether any byte has arrived.
    received: bool,
    /// The peer has closed its side.
    eof: bool,
    /// Nothing is left to do but close the transport.
    done: bool,
    reason: Option<CloseReason>,
    /// What was being waited for at the last look, and since when (`None` until told the time).
    waiting: Option<DeadlineKind>,
    since: Option<Duration>,
    body_received: u64,
    drained: u64,
}

impl<P: FileProvider> Session<P> {
    /// A new connection serving files from `provider`.
    #[must_use]
    pub fn new(provider: P, cfg: Config) -> Self {
        Self {
            provider,
            cfg,
            inbuf: Vec::new(),
            skipped_blank: false,
            head: Vec::new(),
            head_pos: 0,
            body: None,
            body_policy: BodyPolicy::Refuse,
            incoming: None,
            options: false,
            close_after: false,
            closed: false,
            now: None,
            timeouts: Timeouts::default(),
            body_window: None,
            received: false,
            eof: false,
            done: false,
            reason: None,
            waiting: Some(DeadlineKind::Idle),
            since: None,
            body_received: 0,
            drained: 0,
        }
    }

    /// Sets the time, as seconds since the Unix epoch, that the next responses are stamped with.
    ///
    /// The core has no clock, so it never reads one (RFC 9110 section 6.6.1 paragraph 7: an origin server
    /// without a clock MUST NOT generate `Date`). With `Some(t)` it sends `Date` on every `2xx`, `3xx` and
    /// `4xx` response, as paragraph 6 requires of a server with a clock; it also sends it on `5xx`, which the
    /// same paragraph allows. With `None` (the default) or a time past year 9999 it sends none.
    pub fn set_time(&mut self, unix_secs: Option<u64>) {
        self.now = unix_secs;
    }

    /// Chooses what to do with request content (default: [`BodyPolicy::Refuse`]). It applies to
    /// request heads parsed after the call; a body already arriving keeps the limits it started
    /// with.
    pub fn set_body_policy(&mut self, policy: BodyPolicy) {
        self.body_policy = policy;
    }

    /// Sets the time limits (default: [`Timeouts::default`]). They act only through
    /// [`Session::on_time`], except [`Timeouts::drain_bytes`], which [`Session::feed`] applies.
    pub fn set_timeouts(&mut self, timeouts: Timeouts) {
        self.timeouts = timeouts;
    }

    /// Bounds the input held while request content is arriving (default: the bound for a head,
    /// `max_head + 1`; 0 is taken as 1). [`Session::feed`] takes no more than fits. Bytes that
    /// arrived together with the head are held up to the head's bound.
    pub fn set_body_window(&mut self, bytes: usize) {
        self.body_window = Some(bytes.max(1));
    }

    fn sending(&self) -> bool {
        self.head_pos < self.head.len() || self.body.is_some()
    }

    /// Whether response bytes are waiting for [`Session::poll_transmit`].
    #[must_use]
    pub fn has_output(&self) -> bool {
        !self.closed && self.sending()
    }

    /// Whether the connection must be closed once the pending output is written (or now, if none).
    #[must_use]
    pub fn should_close(&self) -> bool {
        self.closed || (self.close_after && !self.sending())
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

    /// Why the session ended the connection, if it did so of its own accord.
    #[must_use]
    pub fn close_reason(&self) -> Option<CloseReason> {
        self.reason
    }

    /// Reports end of stream from the peer. Call it once every byte read before it has been fed.
    ///
    /// A half-close does not say the peer has lost interest (RFC 9112 section 9.6 paragraph 12), so
    /// requests already received are still answered. A request cut short is answered `400` (section
    /// 8 paragraph 1 allows an error response) and the connection closes.
    pub fn peer_closed(&mut self) {
        self.eof = true;
        self.settle();
    }

    /// The nearest limit in time, as of the last [`Session::on_time`]; `None` when there is none, or
    /// when the session has moved on since and has not been told the time again.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Deadline> {
        let kind = self.waiting_for()?;
        // `sync` clears this whenever what is waited for changes.
        let since = self.since?;
        let t = &self.timeouts;
        let (limit, rate) = match kind {
            DeadlineKind::Idle => (t.idle, None),
            DeadlineKind::Head => (t.head, Some((self.inbuf.len() as u64, t.min_head_rate))),
            DeadlineKind::Body => (t.body, Some((self.body_received, t.min_body_rate))),
            DeadlineKind::WriteStall => (t.write_stall, None),
            DeadlineKind::Drain => (t.drain, None),
        };
        let total = limit.and_then(|d| since.checked_add(d));
        let slow = rate.and_then(|(bytes, rate)| rate_deadline(since, t.rate_grace, bytes, rate));
        let at = total.into_iter().chain(slow).min()?;
        Some(Deadline { kind, at })
    }

    /// Tells the session the time, on a clock of the caller's choosing that never goes back, and
    /// acts on a deadline that has passed: see [`Timeouts`] for what each one does. Time spent
    /// waiting is counted from the first call that sees the session waiting.
    pub fn on_time(&mut self, now: Duration) {
        self.since.get_or_insert(now);
        let Some(deadline) = self.next_deadline() else {
            return;
        };
        if now < deadline.at {
            return;
        }
        match deadline.kind {
            DeadlineKind::Idle => {
                self.reason = Some(CloseReason::IdleTimeout);
                self.closed = true;
            }
            DeadlineKind::Head => self.time_out(CloseReason::HeadTimeout),
            DeadlineKind::Body => self.time_out(CloseReason::BodyTimeout),
            DeadlineKind::WriteStall => {
                self.reason = Some(CloseReason::WriteStalled);
                self.abort();
            }
            DeadlineKind::Drain => self.done = true,
        }
        self.sync();
        self.since.get_or_insert(now);
    }

    /// `408` and close for a request that did not arrive (RFC 9110 section 15.5.9).
    fn time_out(&mut self, reason: CloseReason) {
        self.reason = Some(reason);
        let head_only = self.pending_is_head();
        self.refuse(REQUEST_TIMEOUT, &[], head_only);
    }

    /// Whether the request still arriving is a `HEAD`.
    fn pending_is_head(&self) -> bool {
        self.incoming.as_ref().map_or_else(
            || self.inbuf.starts_with(b"HEAD "),
            |i| i.req.method == Method::Head,
        )
    }

    fn waiting_for(&self) -> Option<DeadlineKind> {
        Some(match self.close_stage() {
            CloseStage::Close => return None,
            CloseStage::HalfClose => DeadlineKind::Drain,
            _ if self.sending() => DeadlineKind::WriteStall,
            _ if self.incoming.is_some() => DeadlineKind::Body,
            _ if !self.inbuf.is_empty() => DeadlineKind::Head,
            _ => DeadlineKind::Idle,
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

    /// Ends the connection if the peer has closed and nothing more can be answered.
    fn settle(&mut self) {
        if self.eof && !self.sending() {
            let cut_short = self.incoming.is_some() || !self.inbuf.is_empty();
            if cut_short && !self.closed && !self.close_after {
                self.reason = Some(CloseReason::IncompleteRequest);
                let head_only = self.pending_is_head();
                self.refuse(Status::BadRequest, &[], head_only);
            } else {
                self.abort();
            }
        }
        self.sync();
    }

    /// Feeds received bytes; returns how many were taken. Input after the connection has been
    /// marked for closing is discarded (and counted as taken).
    pub fn feed(&mut self, data: &[u8]) -> usize {
        if self.closed || self.close_after {
            if self.close_stage() == CloseStage::HalfClose {
                self.drained = self.drained.saturating_add(data.len() as u64);
                if self.drained > self.timeouts.drain_bytes {
                    self.done = true;
                }
            }
            return data.len();
        }
        if !self.received && !data.is_empty() {
            self.received = true;
            // RFC 9112 section 9.7 paragraph 2: a TLS client speaks first, with a ClientHello.
            if data[0] == TLS_HANDSHAKE {
                self.reason = Some(CloseReason::TlsOnPlainPort);
                self.abort();
                return data.len();
            }
        }
        let head_cap = self.cfg.limits.max_head.saturating_add(1);
        let cap = match self.body_window {
            Some(window) if self.incoming.is_some() => window,
            _ => head_cap,
        };
        let room = cap.saturating_sub(self.inbuf.len());
        let take = room.min(data.len());
        self.inbuf.extend_from_slice(&data[..take]);
        self.advance();
        self.settle();
        take
    }

    fn advance(&mut self) {
        if self.closed || self.close_after || self.sending() {
            return;
        }
        // Content is not text: none of the head checks below may look at it.
        if self.incoming.is_some() {
            self.drain_content();
            return;
        }
        if self.inbuf.starts_with(b"\r\n") {
            // One leading empty line is ignored (RFC 9112 section 2.2, paragraph 6); a second is not.
            if self.skipped_blank {
                self.fail(ParseError::BadRequestLine);
                return;
            }
            self.skipped_blank = true;
            self.inbuf.drain(..2);
            if self.inbuf.starts_with(b"\r\n") {
                self.fail(ParseError::BadRequestLine);
                return;
            }
        }
        // The request line alone may already be over the limit, terminated or not. This comes first
        // so the answer is the same however the input was cut: a CR that ends the bytes read so far
        // is the start of the terminator, not part of the line, and a later bare LF cannot turn a
        // 414 into a 400.
        let lf = self.inbuf.iter().position(|&b| b == b'\n');
        let first = &self.inbuf[..lf.unwrap_or(self.inbuf.len())];
        let line_len = first
            .strip_suffix(b"\r")
            .filter(|l| !l.contains(&b'\r'))
            .unwrap_or(first)
            .len();
        let max = self.cfg.limits.max_request_line;
        if line_len > max {
            let err = overlong_request_line(&self.inbuf[..line_len], max);
            self.fail(err);
            return;
        }
        let term = self.inbuf.windows(4).position(|w| w == b"\r\n\r\n");
        // A bare LF can never be part of a valid head: refuse now instead of waiting for a
        // terminator that will not come. Only the head being read is examined: bytes of
        // later pipelined requests must not change how this one is answered.
        let scope = term.map_or(self.inbuf.len(), |p| p + 4);
        for (i, &b) in self.inbuf[..scope].iter().enumerate() {
            if b == b'\n' && (i == 0 || self.inbuf[i - 1] != b'\r') {
                self.fail(ParseError::BareCrOrLf);
                return;
            }
        }
        let Some(pos) = term else {
            if self.inbuf.len() > self.cfg.limits.max_head {
                self.fail(ParseError::HeadTooLarge);
            }
            return;
        };
        let end = pos + 4;
        let parse = match self.body_policy {
            BodyPolicy::Refuse => parse_head,
            BodyPolicy::Drain(_) => parse_unframed,
        };
        let options = options_as_get(&self.inbuf[..end]);
        self.options = options.is_some();
        let parsed = match &options {
            // The head limit is on what arrived, which is longer than the rewritten copy.
            Some(_) if end > self.cfg.limits.max_head => Err(ParseError::HeadTooLarge),
            Some(head) => parse(head, &self.cfg.limits),
            None => parse(&self.inbuf[..end], &self.cfg.limits),
        };
        let head_only = self.inbuf.starts_with(b"HEAD ");
        self.inbuf.drain(..end);
        self.skipped_blank = false;
        match parsed {
            Ok(req) => match self.body_policy {
                BodyPolicy::Refuse => self.respond(&req),
                BodyPolicy::Drain(limits) => self.accept(req, limits),
            },
            Err(e) => self.fail_for(e, head_only),
        }
    }

    /// Decides what to do with a head under [`BodyPolicy::Drain`].
    fn accept(&mut self, req: Request, limits: ChunkedLimits) {
        let head_only = req.method == Method::Head;
        let framing = match framing(&req) {
            Ok(f) => f,
            Err(code) => {
                self.refuse(Status::from_error_code(code), &[], head_only);
                return;
            }
        };
        let expect = expectation(&req);
        if expect == Expectation::Unknown {
            let status = StatusLine::EXPECTATION_FAILED;
            // The connection survives only if there is no content left unread
            // (RFC 9112 section 9.3, paragraph 7).
            if framing == Framing::Empty {
                self.simple(status, &[], !req.persistent, head_only);
            } else {
                self.refuse(status, &[], head_only);
            }
            return;
        }
        let content = match framing {
            Framing::Empty => {
                self.respond(&req);
                return;
            }
            // Refused on the declared length, before any content is read.
            Framing::Length(n) if n > limits.max_body => {
                self.refuse(StatusLine::CONTENT_TOO_LARGE, &[], head_only);
                return;
            }
            Framing::Length(n) => Content::Length(n),
            Framing::Chunked => Content::Chunked(Box::new(ChunkedDecoder::new(limits))),
        };
        if expect == Expectation::Continue {
            // A target that will be refused anyway gets its final status now, so the client need
            // not send the content (RFC 9110 section 10.1.1, paragraph 15).
            if !self.options && sanitize_path(&req.path).is_err() {
                // The content will not be read, so the connection cannot be used again
                // (RFC 9112 section 9.3, paragraph 7).
                self.respond(&Request {
                    persistent: false,
                    ..req
                });
                return;
            }
            // Never waits for content (paragraph 16). Content is taken up again once this has
            // been written.
            self.head = encode_status_head(StatusLine::CONTINUE, &[]).unwrap_or_default();
            self.head_pos = 0;
        }
        self.incoming = Some(Incoming { req, content });
        self.body_received = 0;
        if !self.sending() {
            self.drain_content();
        }
    }

    /// Discards what has arrived of the current content and answers once it is complete.
    fn drain_content(&mut self) {
        let Some(mut incoming) = self.incoming.take() else {
            return;
        };
        let step: Result<(usize, bool), ChunkedError> = match &mut incoming.content {
            Content::Length(left) => {
                let n = usize::try_from(*left)
                    .unwrap_or(usize::MAX)
                    .min(self.inbuf.len());
                *left -= n as u64;
                Ok((n, *left == 0))
            }
            Content::Chunked(decoder) => decoder
                .feed_with(&self.inbuf, |_| {})
                .map(|(n, progress)| (n, progress == Progress::Done)),
        };
        match step {
            Ok((n, done)) => {
                self.body_received = self.body_received.saturating_add(n as u64);
                self.inbuf.drain(..n);
                if done {
                    self.respond(&incoming.req);
                } else {
                    self.incoming = Some(incoming);
                }
            }
            Err(e) => {
                let status = if e.is_limit() {
                    StatusLine::CONTENT_TOO_LARGE
                } else {
                    Status::BadRequest.into()
                };
                self.refuse(status, &[], incoming.req.method == Method::Head);
            }
        }
    }

    fn fail(&mut self, err: ParseError) {
        let head_only = self.inbuf.starts_with(b"HEAD ");
        self.fail_for(err, head_only);
    }

    /// Queues the refusal for `err`. The answer to HEAD carries no content (RFC 9110 section 9.3.2,
    /// paragraph 1), errors included; the method is known from the first bytes of the request line.
    fn fail_for(&mut self, err: ParseError, head_only: bool) {
        let status = Status::from_error_code(err.status());
        let extra: Vec<(&str, String)> = if status == Status::MethodNotAllowed {
            vec![("Allow", ALLOW.to_owned())]
        } else {
            Vec::new()
        };
        self.refuse(status, &extra, head_only);
    }

    /// Queues an error response that ends the connection; nothing buffered is looked at again.
    fn refuse(&mut self, status: impl Into<StatusLine>, extra: &[(&str, String)], head_only: bool) {
        self.simple(status, extra, true, head_only);
        self.inbuf.clear();
        self.incoming = None;
    }

    /// Queues a small text response.
    fn simple(
        &mut self,
        status: impl Into<StatusLine>,
        extra: &[(&str, String)],
        close: bool,
        head_only: bool,
    ) {
        let status = status.into();
        let text = format!("{} {}\n", status.code, status.reason);
        let mut headers: Vec<(&str, String)> = vec![
            ("Content-Type", "text/plain; charset=us-ascii".to_owned()),
            ("Content-Length", text.len().to_string()),
        ];
        headers.extend(extra.iter().map(|(n, v)| (*n, v.clone())));
        self.queue(status, &headers, close, None);
        if !head_only {
            self.head.extend_from_slice(text.as_bytes());
        }
    }

    fn queue(
        &mut self,
        status: impl Into<StatusLine>,
        headers: &[(&str, String)],
        close: bool,
        body: Option<Body>,
    ) {
        let status = status.into();
        let mut all: Vec<(&str, &str)> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
        if close {
            all.push(("Connection", "close"));
        }
        let date = self
            .now
            .and_then(|t| format_http_date(t).ok())
            .filter(|_| status.code >= 200);
        let date_text = date.as_ref().and_then(|d| std::str::from_utf8(d).ok());
        if let Some(d) = date_text {
            all.push(("Date", d));
        }
        let head = encode_status_head(status, &all);
        // A provider entity tag or a content type the writer refuses: answer 500 with no content
        // and close, and send none of the file.
        let refused = head.is_err();
        self.head = head.unwrap_or_else(|_| {
            encode_status_head(
                Status::InternalServerError.into(),
                &[("Content-Length", "0"), ("Connection", "close")],
            )
            .unwrap_or_default()
        });
        self.head_pos = 0;
        self.body = body.filter(|b| !refused && !matches!(b.end, End::After(0)));
        if close || refused {
            self.close_after = true;
        }
    }

    // One linear pipeline: path, lookup, preconditions, range, head. Splitting it would only move
    // its locals into argument lists.
    #[allow(clippy::too_many_lines)]
    fn respond(&mut self, req: &Request) {
        let head_only = req.method == Method::Head;
        let close = !req.persistent;
        let keep_alive_hdr = !close && req.version == Version::Http10;
        let mut extra: Vec<(&str, String)> = Vec::new();
        if keep_alive_hdr {
            extra.push(("Connection", "keep-alive".to_owned()));
        }
        // No file is looked up, so the answer says nothing about what exists, and preconditions
        // and `Range` are ignored (RFC 9110 sections 13.2.1 and 14.2).
        if self.options {
            extra.push(("Allow", ALLOW.to_owned()));
            extra.push(("Content-Length", "0".to_owned()));
            self.queue(Status::Ok, &extra, close, None);
            return;
        }
        let Ok(path) = sanitize_path(&req.path) else {
            // A directory request: one trailing "/" on an otherwise good path.
            let directory = req
                .path
                .strip_suffix('/')
                .is_some_and(|p| p.len() > 1 && sanitize_path(p).is_ok());
            if directory {
                self.simple(Status::NotFound, &extra, close, head_only);
            } else {
                self.simple(Status::BadRequest, &[], true, head_only);
            }
            return;
        };
        let mut info = match self.provider.file_info(&path) {
            Ok(Some(i)) => i,
            Ok(None) => {
                // An HTTP/1.0 client that asked for keep-alive must be told it got it
                // (RFC 9112 section 9.3, paragraph 6), a 404 included.
                self.simple(Status::NotFound, &extra, close, head_only);
                return;
            }
            Err(_) => {
                self.simple(Status::InternalServerError, &[], true, head_only);
                return;
            }
        };
        let len = info.len;
        // A server with a clock MUST NOT send a `Last-Modified` later than the message it is in
        // (RFC 9110 section 8.8.2.1, paragraph 4). A clamped time cannot be a strong validator.
        if self
            .now
            .is_some_and(|now| info.last_modified.is_some_and(|modified| modified > now))
        {
            info.last_modified = self.now;
            info.last_modified_is_strong = false;
        }
        // Preconditions come after the checks above and before Range (RFC 9110 section 13.2.1,
        // paragraph 1; section 13.2.2).
        let validators = Validators {
            etag: info.etag.as_deref().and_then(EntityTag::parse),
            last_modified: info.last_modified,
            last_modified_is_strong: info.last_modified_is_strong,
        };
        let outcome =
            evaluate_preconditions(req.method.into(), &req.headers, Some(&validators), self.now);
        let etag = info
            .etag
            .as_deref()
            .filter(|e| EntityTag::parse(e).is_some());
        let last_modified = info
            .last_modified
            .and_then(|t| format_http_date(t).ok())
            .and_then(|d| String::from_utf8(d.to_vec()).ok());
        match outcome {
            CondOutcome::NotModified => {
                // Only the fields RFC 9110 section 15.4.5 lists, `Last-Modified` when there is no
                // `ETag` to guide the cache (paragraph 4); no content and no `Content-Length`.
                if let Some(e) = etag {
                    extra.push(("ETag", e.to_owned()));
                } else if let Some(d) = last_modified {
                    extra.push(("Last-Modified", d));
                }
                self.queue(StatusLine::NOT_MODIFIED, &extra, close, None);
                return;
            }
            CondOutcome::PreconditionFailed => {
                self.simple(StatusLine::PRECONDITION_FAILED, &extra, close, head_only);
                return;
            }
            CondOutcome::Proceed | CondOutcome::ProceedIgnoringRange => {}
        }
        // Range applies to GET only (RFC 9110 section 14.2, paragraph 4), and not when `If-Range`
        // is false (section 13.1.5).
        let range_hdr = if req.method == Method::Get
            && req.header_count("range") == 1
            && outcome == CondOutcome::Proceed
        {
            req.header("range")
        } else {
            None
        };
        let ctype = (self.cfg.content_types)(&path);
        // Content of unknown length is only ever sent whole (RFC 9110 section 14.2, paragraph 3).
        let range = if info.length_unknown {
            RangeOutcome::Full
        } else {
            evaluate_range(range_hdr, len)
        };
        match range {
            RangeOutcome::Full => {
                let mut h = vec![("Content-Type", ctype.to_owned())];
                let mut close = close;
                let end = if !info.length_unknown {
                    h.push(("Content-Length", len.to_string()));
                    h.push(("Accept-Ranges", "bytes".to_owned()));
                    End::After(len)
                } else if framing_for_unknown_length(req.version) == chunked_out::Framing::Chunked {
                    h.push(("Transfer-Encoding", "chunked".to_owned()));
                    End::Chunked(vec![0; CHUNK].into_boxed_slice())
                } else {
                    // Only the close can end it, so keep-alive is not granted.
                    extra.retain(|(n, _)| *n != "Connection");
                    close = true;
                    End::Close
                };
                if let Some(e) = etag {
                    h.push(("ETag", e.to_owned()));
                }
                if let Some(d) = last_modified {
                    h.push(("Last-Modified", d));
                }
                h.extend(extra);
                let body = (!head_only).then_some(Body {
                    path,
                    offset: 0,
                    end,
                });
                self.queue(Status::Ok, &h, close, body);
            }
            RangeOutcome::Partial { start, end } => {
                let n = end - start + 1;
                let mut h = vec![
                    ("Content-Length", n.to_string()),
                    ("Accept-Ranges", "bytes".to_owned()),
                    ("Content-Range", format!("bytes {start}-{end}/{len}")),
                ];
                if let Some(e) = etag {
                    h.push(("ETag", e.to_owned()));
                }
                // A client that sent `If-Range` already holds the other representation fields (RFC
                // 9110 section 15.3.7, paragraph 6).
                if req.header_count("if-range") == 0 {
                    h.push(("Content-Type", ctype.to_owned()));
                    if let Some(d) = last_modified {
                        h.push(("Last-Modified", d));
                    }
                }
                h.extend(extra);
                let body = Body {
                    path,
                    offset: start,
                    end: End::After(n),
                };
                self.queue(Status::PartialContent, &h, close, Some(body));
            }
            RangeOutcome::Unsatisfiable => {
                extra.push(("Content-Range", format!("bytes */{len}")));
                extra.push(("Accept-Ranges", "bytes".to_owned()));
                self.simple(Status::RangeNotSatisfiable, &extra, close, false);
            }
        }
    }

    /// Copies pending response bytes into `buf`, reading file content through the provider.
    /// Returns the number of bytes written: zero when nothing is pending, when `buf` is empty, or
    /// when content that ends with the close (see [`crate::FileInfo::unknown_length`]) turned out
    /// to have ended.
    ///
    /// # Errors
    ///
    /// A provider failure, or a file that ended before its promised length. The response is
    /// already partly sent, so the session marks itself closed: drop the connection.
    pub fn poll_transmit(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut n = 0;
        while n < buf.len() && !self.closed {
            if self.head_pos < self.head.len() {
                let take = (self.head.len() - self.head_pos).min(buf.len() - n);
                buf[n..n + take].copy_from_slice(&self.head[self.head_pos..self.head_pos + take]);
                self.head_pos += take;
                n += take;
            } else if let Some(body) = self.body.as_mut() {
                let room = match &mut body.end {
                    End::After(left) => {
                        let want = usize::try_from(*left)
                            .unwrap_or(usize::MAX)
                            .min(buf.len() - n);
                        &mut buf[n..n + want]
                    }
                    End::Chunked(data) => &mut data[..],
                    End::Close => &mut buf[n..],
                };
                let got = match self.provider.read_at(&body.path, body.offset, room) {
                    Ok(g) => g,
                    Err(e) => {
                        self.abort();
                        return Err(e);
                    }
                };
                body.offset += got as u64;
                match &mut body.end {
                    End::After(left) => {
                        if got == 0 {
                            self.abort();
                            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
                        }
                        *left -= got as u64;
                        n += got;
                        if *left == 0 {
                            self.body = None;
                        }
                    }
                    End::Chunked(data) => {
                        // The framed chunk goes out the way a head does.
                        self.head.clear();
                        self.head_pos = 0;
                        if got == 0 {
                            encode_last_chunk(&mut self.head);
                            self.body = None;
                        } else {
                            encode_chunk(&data[..got], &mut self.head);
                        }
                    }
                    End::Close => {
                        n += got;
                        if got == 0 {
                            self.body = None;
                        }
                    }
                }
            } else {
                // The response is complete.
                self.head.clear();
                self.head_pos = 0;
                if self.close_after {
                    self.closed = true;
                    break;
                }
                self.advance();
                if !self.sending() {
                    break;
                }
            }
        }
        if !self.sending() && !self.closed {
            // Drained exactly at the end of a response: finish it now so a pipelined request
            // already in the buffer is started even though the caller saw `n == buf.len()`.
            self.head.clear();
            self.head_pos = 0;
            if self.close_after {
                self.closed = true;
            } else {
                self.advance();
            }
        }
        if n > 0 {
            self.since = None;
        }
        self.settle();
        Ok(n)
    }

    /// Ends the connection now: nothing more is sent or read.
    fn abort(&mut self) {
        self.closed = true;
        self.done = true;
        self.incoming = None;
        self.head.clear();
        self.head_pos = 0;
        self.body = None;
        self.inbuf.clear();
    }
}
