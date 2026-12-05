//! The per-connection state machine. It owns no socket and no clock.
//!
//! Drive it like this:
//!
//! 1. `let n = session.feed(&bytes)`; if `n < bytes.len()` the input buffer is full, so drain
//!    output first and feed the rest later.
//! 2. `while session.has_output() { let n = session.poll_transmit(&mut buf)?; write(&buf[..n]); }`
//! 3. If [`Session::should_close`] is true, close the connection once the output is written.
//!
//! Requests on one connection are answered strictly in order (RFC 9112 section 9.3.2); a second
//! request is not parsed until the first response has been fully handed out. Callers must apply
//! their own idle and total timeouts: a client that never finishes a head is simply waited for.

use std::io;

use crate::date::format_http_date;
use crate::provider::FileProvider;
use crate::range::{RangeOutcome, evaluate_range};
use crate::request::{
    Limits, Method, ParseError, Request, Version, overlong_request_line, parse_head,
};
use crate::response::{Status, encode_head};
use crate::sandbox::{SafePath, sanitize_path};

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
    remaining: u64,
}

/// One HTTP connection.
pub struct Session<P> {
    provider: P,
    cfg: Config,
    inbuf: Vec<u8>,
    skipped_blank: bool,
    head: Vec<u8>,
    head_pos: usize,
    body: Option<Body>,
    close_after: bool,
    closed: bool,
    now: Option<u64>,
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
            close_after: false,
            closed: false,
            now: None,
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

    /// Feeds received bytes; returns how many were taken. Input after the connection has been
    /// marked for closing is discarded (and counted as taken).
    pub fn feed(&mut self, data: &[u8]) -> usize {
        if self.closed || self.close_after {
            return data.len();
        }
        let cap = self.cfg.limits.max_head.saturating_add(1);
        let room = cap.saturating_sub(self.inbuf.len());
        let take = room.min(data.len());
        self.inbuf.extend_from_slice(&data[..take]);
        self.advance();
        take
    }

    fn advance(&mut self) {
        if self.closed || self.close_after || self.sending() {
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
            let l = &self.cfg.limits;
            // The request line alone may already be over the limit, terminated or not.
            let line_len = self
                .inbuf
                .iter()
                .position(|&b| b == b'\n')
                .map_or(self.inbuf.len(), |i| i.saturating_sub(1));
            if line_len > l.max_request_line {
                let err = overlong_request_line(&self.inbuf[..line_len], l.max_request_line);
                self.fail(err);
            } else if self.inbuf.len() > l.max_head {
                self.fail(ParseError::HeadTooLarge);
            }
            return;
        };
        let end = pos + 4;
        let parsed = parse_head(&self.inbuf[..end], &self.cfg.limits);
        let head_only = self.inbuf.starts_with(b"HEAD ");
        self.inbuf.drain(..end);
        self.skipped_blank = false;
        match parsed {
            Ok(req) => self.respond(&req),
            Err(e) => self.fail_for(e, head_only),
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
            vec![("Allow", "GET, HEAD".to_owned())]
        } else {
            Vec::new()
        };
        self.simple(status, &extra, true, head_only);
        self.inbuf.clear();
    }

    /// Queues a small text response.
    fn simple(&mut self, status: Status, extra: &[(&str, String)], close: bool, head_only: bool) {
        let text = format!("{} {}\n", status.code(), status.reason());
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
        status: Status,
        headers: &[(&str, String)],
        close: bool,
        body: Option<Body>,
    ) {
        let mut all: Vec<(&str, &str)> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
        if close {
            all.push(("Connection", "close"));
        }
        let date = self
            .now
            .and_then(|t| format_http_date(t).ok())
            .filter(|_| status.code() >= 200);
        let date_text = date.as_ref().and_then(|d| std::str::from_utf8(d).ok());
        if let Some(d) = date_text {
            all.push(("Date", d));
        }
        let head = encode_head(status, &all).unwrap_or_else(|_| {
            // Unreachable by construction (all values are generated here); fail closed.
            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_vec()
        });
        self.head = head;
        self.head_pos = 0;
        self.body = body.filter(|b| b.remaining > 0);
        if close {
            self.close_after = true;
        }
    }

    fn respond(&mut self, req: &Request) {
        let head_only = req.method == Method::Head;
        let close = !req.persistent;
        let Ok(path) = sanitize_path(&req.path) else {
            self.simple(Status::BadRequest, &[], true, head_only);
            return;
        };
        let keep_alive_hdr = !close && req.version == Version::Http10;
        let mut extra: Vec<(&str, String)> = Vec::new();
        if keep_alive_hdr {
            extra.push(("Connection", "keep-alive".to_owned()));
        }
        let len = match self.provider.file_len(&path) {
            Ok(Some(l)) => l,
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
        // Range applies to GET only (RFC 9110 section 14.2, paragraph 4). If-Range cannot be
        // satisfied because no validator is ever sent, so its presence disables Range
        // (RFC 9110 section 13.1.5, paragraph 13).
        let range_hdr = if req.method == Method::Get
            && req.header_count("range") == 1
            && req.header_count("if-range") == 0
        {
            req.header("range")
        } else {
            None
        };
        let ctype = (self.cfg.content_types)(&path);
        match evaluate_range(range_hdr, len) {
            RangeOutcome::Full => {
                let mut h = vec![
                    ("Content-Type", ctype.to_owned()),
                    ("Content-Length", len.to_string()),
                    ("Accept-Ranges", "bytes".to_owned()),
                ];
                h.extend(extra);
                let body = (!head_only).then_some(Body {
                    path,
                    offset: 0,
                    remaining: len,
                });
                self.queue(Status::Ok, &h, close, body);
            }
            RangeOutcome::Partial { start, end } => {
                let n = end - start + 1;
                let mut h = vec![
                    ("Content-Type", ctype.to_owned()),
                    ("Content-Length", n.to_string()),
                    ("Accept-Ranges", "bytes".to_owned()),
                    ("Content-Range", format!("bytes {start}-{end}/{len}")),
                ];
                h.extend(extra);
                let body = Body {
                    path,
                    offset: start,
                    remaining: n,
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
    /// Returns the number of bytes written (zero when nothing is pending or `buf` is empty).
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
                let want = usize::try_from(body.remaining)
                    .unwrap_or(usize::MAX)
                    .min(buf.len() - n);
                let got =
                    match self
                        .provider
                        .read_at(&body.path, body.offset, &mut buf[n..n + want])
                    {
                        Ok(0) => {
                            self.abort();
                            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
                        }
                        Ok(g) => g,
                        Err(e) => {
                            self.abort();
                            return Err(e);
                        }
                    };
                body.offset += got as u64;
                body.remaining -= got as u64;
                n += got;
                if body.remaining == 0 {
                    self.body = None;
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
        Ok(n)
    }

    fn abort(&mut self) {
        self.closed = true;
        self.head.clear();
        self.head_pos = 0;
        self.body = None;
        self.inbuf.clear();
    }
}
