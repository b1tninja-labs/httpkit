//! Request-head parser: strict, allocation-bounded, ASCII only.
//!
//! The parser takes the complete head (request line, field lines, terminating empty line) and
//! either returns a [`Request`] or a [`ParseError`] that maps to one status code. It is
//! deliberately stricter than RFC 9112 requires where leniency is a smuggling risk:
//!
//! * only CRLF terminates a line; a bare LF or bare CR is refused (RFC 9112 section 2.2 allows
//!   either refusal or repair; repair differs between implementations, which is the attack);
//! * exactly one SP between request-line parts (section 3 allows lenient whitespace);
//! * obsolete line folding is refused with 400 (section 5.2, first option);
//! * whitespace before the colon is refused with 400 (section 5.1, a MUST);
//! * any byte outside printable ASCII (plus HTAB inside values) is refused.

use core::fmt;
use core::net::{Ipv4Addr, Ipv6Addr};

use crate::{message, octets, redact};

/// Size limits applied while parsing. Exceeding one is a refusal, never a truncation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Longest request line, excluding CRLF. RFC 9112 section 3 recommends supporting at least 8000.
    pub max_request_line: usize,
    /// Longest field line, excluding CRLF.
    pub max_header_line: usize,
    /// Most field lines.
    pub max_headers: usize,
    /// Largest head in total, including the final CRLF CRLF.
    pub max_head: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_request_line: 8192,
            max_header_line: 8192,
            max_headers: 64,
            max_head: 16 * 1024,
        }
    }
}

/// A request method this server answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// `GET`.
    Get,
    /// `HEAD`.
    Head,
}

/// The HTTP version of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    /// `HTTP/1.0`.
    Http10,
    /// `HTTP/1.1`.
    Http11,
}

/// A host as it appeared in the target or in `Host`. Never used for routing; the server serves
/// the same files for every host, but a malformed one is still refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    /// A registered name (RFC 3986 `reg-name`, without percent-encoding).
    Name(String),
    /// A dotted-quad IPv4 address.
    V4(Ipv4Addr),
    /// A bracketed IPv6 literal (no zone identifier, no `IPvFuture`).
    V6(Ipv6Addr),
}

/// `uri-host [ ":" port ]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authority {
    /// The host.
    pub host: Host,
    /// The port, if present.
    pub port: Option<u16>,
}

/// A parsed, validated request head.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    /// The method.
    pub method: Method,
    /// The version.
    pub version: Version,
    /// The raw path, still percent-encoded, always starting with `/`. Pass to
    /// [`crate::sanitize_path`].
    pub path: String,
    /// The raw query, if any (never used to pick a file).
    pub query: Option<String>,
    /// The effective authority: from the absolute-form target if given (RFC 9112 section 3.2.2,
    /// paragraph 8), else from `Host`. `None` for an HTTP/1.0 request without `Host`.
    pub authority: Option<Authority>,
    /// Field lines, names lowercased, values trimmed of surrounding SP/HTAB, in order.
    pub headers: Vec<(String, String)>,
    /// Whether the connection stays open after the response (RFC 9112 section 9.3).
    pub persistent: bool,
}

/// Credential fields and the query are redacted.
impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            method,
            version,
            path,
            query,
            authority,
            headers,
            persistent,
        } = self;
        f.debug_struct("Request")
            .field("method", method)
            .field("version", version)
            .field("path", path)
            .field("query", &query.as_ref().map(|_| redact::Hidden))
            .field("authority", authority)
            .field("headers", &redact::Fields(headers, &[]))
            .field("persistent", persistent)
            .finish()
    }
}

impl Request {
    /// The first value of the header called `name` (lowercase), if any.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// The combined value of the field called `name` (lowercase): every line's value, in order,
    /// joined with `", "` (RFC 9110 sections 5.2 and 5.3). `None` if there is no such line.
    ///
    /// Meaningful for list-based fields only; [`Request::header`] is enough for a singleton field.
    #[must_use]
    pub fn combined_header(&self, name: &str) -> Option<String> {
        let mut values = self
            .headers
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.as_str());
        let mut combined = values.next()?.to_owned();
        for value in values {
            combined.push_str(", ");
            combined.push_str(value);
        }
        Some(combined)
    }

    /// How many field lines are called `name` (lowercase).
    #[must_use]
    pub fn header_count(&self, name: &str) -> usize {
        self.headers.iter().filter(|(n, _)| n == name).count()
    }
}

/// Why a head was refused. [`ParseError::status`] says what to answer; every one of them closes
/// the connection afterwards, because the framing of what follows is no longer trustworthy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// The request line is longer than the limit, or the target is (414).
    RequestLineTooLong,
    /// The head, a field line or the field count exceeds a limit (431).
    HeadTooLarge,
    /// The request line is not `method SP target SP version` with single spaces.
    BadRequestLine,
    /// The method is not a token.
    BadMethod,
    /// A method this server knows of but does not serve (405).
    MethodNotAllowed,
    /// A syntactically valid method this server has never heard of (501).
    MethodNotImplemented,
    /// `HTTP/` followed by something that is not `DIGIT "." DIGIT`.
    BadVersion,
    /// A well-formed version other than 1.0 and 1.1 (505).
    VersionNotSupported,
    /// Not origin-form or `http://` absolute-form, or illegal characters or escapes in it.
    BadTarget,
    /// A bare CR or LF, or a CRLF CRLF inside what was handed over as one head.
    BareCrOrLf,
    /// A NUL, control or non-ASCII byte.
    BadByte,
    /// A field line beginning with SP or HTAB (obs-fold, or whitespace after the request line).
    ObsFold,
    /// A field line without a colon, with an empty or non-token name, or whitespace before the colon;
    /// or `Content-Type` lines with differing values.
    BadFieldLine,
    /// Missing, repeated or malformed `Host` (RFC 9112 section 3.2, paragraph 6).
    BadHost,
    /// Malformed `Content-Length`, or differing repeated values (RFC 9112 section 6.3, item 5).
    BadContentLength,
    /// `Content-Length` greater than zero: this server reads no request bodies.
    BodyNotSupported,
    /// `Transfer-Encoding` together with `Content-Length`, on an HTTP/1.0 request, or not ending in a single
    /// `chunked` coding
    /// (RFC 9112 section 6.1, paragraphs 15 and 16).
    ConflictingFraming,
    /// Any `Transfer-Encoding` (501, RFC 9112 section 6.1, paragraph 11).
    TransferEncodingUnsupported,
}

impl ParseError {
    /// The status code to answer with.
    #[must_use]
    pub fn status(self) -> u16 {
        match self {
            Self::RequestLineTooLong => 414,
            Self::HeadTooLarge => 431,
            Self::MethodNotAllowed => 405,
            Self::MethodNotImplemented | Self::TransferEncodingUnsupported => 501,
            Self::VersionNotSupported => 505,
            _ => 400,
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "request refused ({}): {self:?}", self.status())
    }
}

impl std::error::Error for ParseError {}

/// The refusal for a request line longer than `limit` (the caller has checked that it is). If the
/// first `limit + 1` octets hold no SP and are all `tchar`, the method itself is the long part and
/// the answer is 501 (RFC 9112 section 3, paragraph 4: a method longer than any the server
/// implements SHOULD be 501); otherwise the target is, and the answer is 414 (same paragraph, MUST).
/// Only the first `limit + 1` octets are read, so the answer cannot depend on how the line arrived.
pub(crate) fn overlong_request_line(line: &[u8], limit: usize) -> ParseError {
    let probe = octets::upto(line, limit.saturating_add(1));
    if probe.iter().all(|&b| message::is_tchar(b)) {
        ParseError::MethodNotImplemented
    } else {
        ParseError::RequestLineTooLong
    }
}

fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

fn is_sub_delim(b: u8) -> bool {
    b"!$&'()*+,;=".contains(&b)
}

/// RFC 3986 `pchar`, with `%` handled separately, plus the extra characters allowed in the part.
fn valid_pct_string(s: &str, extra: &[u8]) -> bool {
    let mut octets = s.bytes();
    while let Some(c) = octets.next() {
        if c == b'%' {
            if !(0..2).all(|_| octets.next().is_some_and(|h| h.is_ascii_hexdigit())) {
                return false;
            }
            continue;
        }
        if !(is_unreserved(c) || is_sub_delim(c) || c == b':' || c == b'@' || extra.contains(&c)) {
            return false;
        }
    }
    true
}

/// Parses `uri-host [ ":" port ]` as it may appear in `Host` (RFC 9110 section 7.2) or in the
/// authority of an absolute-form target.
///
/// Stricter than RFC 3986: the host must be non-empty, contains no percent-encoding, and an IPv6
/// literal must be a plain address (no zone identifier, no `IPvFuture`); a `:` must be followed by
/// at least one digit and the port must fit in 16 bits.
///
/// # Errors
///
/// Returns [`ParseError::BadHost`].
pub fn parse_authority(s: &str) -> Result<Authority, ParseError> {
    let (host_part, port_part) = if let Some(rest) = s.strip_prefix('[') {
        let (lit, after) = rest.split_once(']').ok_or(ParseError::BadHost)?;
        let v6: Ipv6Addr = lit.parse().map_err(|_| ParseError::BadHost)?;
        let port = match after {
            "" => None,
            _ => Some(after.strip_prefix(':').ok_or(ParseError::BadHost)?),
        };
        (Host::V6(v6), port)
    } else {
        let (h, p) = match s.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (s, None),
        };
        if h.is_empty() || !h.bytes().all(|b| is_unreserved(b) || is_sub_delim(b)) {
            return Err(ParseError::BadHost);
        }
        let host = h
            .parse::<Ipv4Addr>()
            .map_or_else(|_| Host::Name(h.to_owned()), Host::V4);
        (host, p)
    };
    let port = match port_part {
        None => None,
        Some(p) => {
            if p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ParseError::BadHost);
            }
            Some(p.parse::<u16>().map_err(|_| ParseError::BadHost)?)
        }
    };
    Ok(Authority {
        host: host_part,
        port,
    })
}

const KNOWN_UNSERVED: &[&str] = &[
    "POST", "PUT", "DELETE", "CONNECT", "OPTIONS", "TRACE", "PATCH",
];

struct Target {
    path: String,
    query: Option<String>,
    authority: Option<Authority>,
}

/// `scheme` is the one an absolute-form target may name, with its `://`. `options` says the method
/// is `OPTIONS`, for which an absolute-form target with an empty path and no query is the
/// server-wide request, delivered as `*` (RFC 9110 section 4.2.3 paragraph 4, RFC 9112 section
/// 3.2.4 paragraph 5).
fn parse_target(t: &str, scheme: &str, options: bool) -> Result<Target, ParseError> {
    if t.starts_with('/') {
        return finish_target(t, None);
    }
    let Some((_, after)) = t
        .split_at_checked(scheme.len())
        .filter(|(named, after)| !after.is_empty() && named.eq_ignore_ascii_case(scheme))
    else {
        return Err(ParseError::BadTarget);
    };
    let end = after.find(['/', '?']).unwrap_or(after.len());
    let (authority, tail) = after.split_at_checked(end).unwrap_or((after, ""));
    let auth = parse_authority(authority).map_err(|_| ParseError::BadTarget)?;
    if options && tail.is_empty() {
        return Ok(Target {
            path: "*".to_owned(),
            query: None,
            authority: Some(auth),
        });
    }
    // origin-form requires "/" for an empty path (RFC 9112 section 3.2.1, paragraph 3).
    let tail = if tail.starts_with('?') || tail.is_empty() {
        format!("/{tail}")
    } else {
        tail.to_owned()
    };
    finish_target(&tail, Some(auth))
}

fn finish_target(rest: &str, authority: Option<Authority>) -> Result<Target, ParseError> {
    let (path, query) = match rest.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (rest, None),
    };
    if !path.starts_with('/') || !valid_pct_string(path, b"/") {
        return Err(ParseError::BadTarget);
    }
    if let Some(q) = query {
        if !valid_pct_string(q, b"/?") {
            return Err(ParseError::BadTarget);
        }
    }
    Ok(Target {
        path: path.to_owned(),
        query: query.map(str::to_owned),
        authority,
    })
}

/// The one value of the `Content-Length` lines (RFC 9112 section 6.3, item 5); `None` if it is
/// valid but does not fit 64 bits.
pub(crate) fn parse_content_length(values: &[&str]) -> Result<Option<u64>, ParseError> {
    let mut seen: Option<&str> = None;
    for v in values {
        for item in v.split(',') {
            let item = item.trim_matches([' ', '\t']);
            if item.is_empty() || !item.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ParseError::BadContentLength);
            }
            let canon = item.trim_start_matches('0');
            match seen {
                None => seen = Some(canon),
                Some(s) if s == canon => {}
                Some(_) => return Err(ParseError::BadContentLength),
            }
        }
    }
    let canon = seen.unwrap_or("");
    if canon.is_empty() {
        return Ok(Some(0));
    }
    Ok(canon.parse::<u64>().ok())
}

/// The methods [`Request`] can carry.
fn served_method(method: &str) -> Result<Method, ParseError> {
    match method {
        "GET" => Ok(Method::Get),
        "HEAD" => Ok(Method::Head),
        m if KNOWN_UNSERVED.contains(&m) => Err(ParseError::MethodNotAllowed),
        _ => Err(ParseError::MethodNotImplemented),
    }
}

/// Request line: method SP request-target SP HTTP-version (RFC 9112 section 3). `classify` is
/// given the method token and says what to make of it.
fn parse_request_line<M>(
    request_line: &str,
    limits: &Limits,
    scheme: &str,
    classify: impl FnOnce(&str) -> Result<M, ParseError>,
) -> Result<(M, Version, Target), ParseError> {
    let mut parts = request_line.split(' ');
    let (Some(method_s), Some(target_s), Some(version_s), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(ParseError::BadRequestLine);
    };
    if method_s.is_empty() || target_s.is_empty() || version_s.is_empty() {
        return Err(ParseError::BadRequestLine);
    }
    if !message::is_token(method_s.as_bytes()) {
        return Err(ParseError::BadMethod);
    }
    let method = classify(method_s)?;
    let version = match version_s {
        "HTTP/1.1" => Version::Http11,
        "HTTP/1.0" => Version::Http10,
        // A higher minor version of a major version this server implements is processed as the
        // highest one it conforms to (RFC 9110 section 6.2, paragraph 8).
        v if v.len() == 8
            && v.starts_with("HTTP/1.")
            && matches!(v.as_bytes().get(7), Some(b'2'..=b'9')) =>
        {
            Version::Http11
        }
        v => {
            let well_formed = matches!(
                v.as_bytes(),
                [b'H', b'T', b'T', b'P', b'/', major, b'.', minor]
                    if major.is_ascii_digit() && minor.is_ascii_digit()
            );
            return Err(if well_formed {
                ParseError::VersionNotSupported
            } else {
                ParseError::BadVersion
            });
        }
    };
    if target_s.len() > limits.max_request_line {
        return Err(ParseError::RequestLineTooLong);
    }
    // asterisk-form is only for a server-wide OPTIONS (RFC 9112 section 3.2.4). Only `conn` can get
    // here with that method: `parse_head` has refused it in `classify`, and `Session` rewrites it.
    let target = if target_s == "*" && method_s == "OPTIONS" {
        Target {
            path: target_s.to_owned(),
            query: None,
            authority: None,
        }
    } else {
        parse_target(target_s, scheme, method_s == "OPTIONS")?
    };
    Ok((method, version, target))
}

/// Message framing: this server reads no request body (RFC 9112 sections 6.1 and 6.3).
fn check_framing(headers: &[(String, String)], version: Version) -> Result<(), ParseError> {
    let cl_values: Vec<&str> = headers
        .iter()
        .filter(|(n, _)| n == "content-length")
        .map(|(_, v)| v.as_str())
        .collect();
    let has_te = headers.iter().any(|(n, _)| n == "transfer-encoding");
    let cl = if cl_values.is_empty() {
        Some(0)
    } else {
        parse_content_length(&cl_values)?
    };
    if has_te {
        if !cl_values.is_empty() || version == Version::Http10 {
            return Err(ParseError::ConflictingFraming);
        }
        // RFC 9112 section 6.3 item 4: a request whose final coding is not chunked has no
        // determinable length, and the server MUST answer 400 (section 6.1 paragraph 4 forbids
        // applying chunked twice). Coding names are case-insensitive (section 7 paragraph 2).
        let codings: Vec<&str> = headers
            .iter()
            .filter(|(n, _)| n == "transfer-encoding")
            .flat_map(|(_, v)| crate::body::list_members(v))
            .collect();
        let chunked = |c: &str| {
            let name = c.split(';').next().unwrap_or(c);
            name.trim_end_matches([' ', '\t'])
                .eq_ignore_ascii_case("chunked")
        };
        let well_framed = codings.iter().all(|c| crate::body::is_transfer_coding(c))
            && codings.split_last().is_some_and(|(last, before)| {
                last.eq_ignore_ascii_case("chunked") && !before.iter().any(|c| chunked(c))
            });
        return Err(if well_framed {
            ParseError::TransferEncodingUnsupported
        } else {
            ParseError::ConflictingFraming
        });
    }
    if cl != Some(0) {
        return Err(ParseError::BodyNotSupported);
    }
    Ok(())
}

/// Whether the connection persists after the response (RFC 9112 section 9.3).
fn is_persistent(headers: &[(String, String)], version: Version) -> bool {
    let mut close = false;
    let mut keep_alive = false;
    for (n, v) in headers {
        if n == "connection" {
            for tok in v.split(',') {
                let tok = tok.trim_matches([' ', '\t']);
                if tok.eq_ignore_ascii_case("close") {
                    close = true;
                } else if tok.eq_ignore_ascii_case("keep-alive") {
                    keep_alive = true;
                }
            }
        }
    }
    !close
        && match version {
            Version::Http11 => true,
            Version::Http10 => keep_alive,
        }
}

/// Parses one complete request head, which must end with the empty line (`CRLF CRLF`).
///
/// # Errors
///
/// Returns the [`ParseError`] describing the first problem found.
pub fn parse_head(head: &[u8], limits: &Limits) -> Result<Request, ParseError> {
    let req = parse_unframed(head, limits)?;
    check_framing(&req.headers, req.version)?;
    Ok(req)
}

/// [`parse_head`] without the refusal of request content: the caller decides the framing.
pub(crate) fn parse_unframed(head: &[u8], limits: &Limits) -> Result<Request, ParseError> {
    let parts = parse_parts(head, limits, "http://", served_method)?;
    Ok(Request {
        method: parts.method,
        version: parts.version,
        path: parts.path,
        query: parts.query,
        authority: parts.authority,
        headers: parts.headers,
        persistent: parts.persistent,
    })
}

/// A head with its method as `classify` returned it; otherwise the fields of [`Request`].
pub(crate) struct Parts<M> {
    pub(crate) method: M,
    pub(crate) version: Version,
    pub(crate) path: String,
    pub(crate) query: Option<String>,
    pub(crate) authority: Option<Authority>,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) persistent: bool,
}

/// The one head parser. `scheme` is what an absolute-form target may name (`http://` or
/// `https://`), `classify` which methods are taken.
pub(crate) fn parse_parts<M>(
    head: &[u8],
    limits: &Limits,
    scheme: &str,
    classify: impl FnOnce(&str) -> Result<M, ParseError>,
) -> Result<Parts<M>, ParseError> {
    // A request line over its limit is 414 whatever the size of the rest: a session that sees the
    // line before the head is complete answers 414, and the answer must not depend on whether the
    // terminator arrived in the same read.
    let first_line = head
        .windows(2)
        .position(|w| w == b"\r\n")
        .unwrap_or(head.len());
    if first_line > limits.max_request_line {
        return Err(overlong_request_line(
            octets::upto(head, first_line),
            limits.max_request_line,
        ));
    }
    if head.len() > limits.max_head {
        return Err(ParseError::HeadTooLarge);
    }
    let body = head
        .strip_suffix(b"\r\n\r\n")
        .ok_or(ParseError::BareCrOrLf)?;
    if body
        .iter()
        .any(|&b| !(b == b'\r' || b == b'\n' || message::is_field_text_ascii(b)))
    {
        return Err(ParseError::BadByte);
    }
    // Lines are delimited as octets; text exists only for one delimited line at a time.
    let mut rest = Some(body);
    let mut lines = core::iter::from_fn(|| {
        let current = rest?;
        let found = current.windows(2).position(|w| w == b"\r\n");
        rest = found.map(|end| octets::after(current, end.saturating_add(2)));
        let line = found.map_or(current, |end| octets::upto(current, end));
        Some(core::str::from_utf8(line).map_err(|_| ParseError::BadByte))
    });
    let request_line = lines.next().unwrap_or(Ok(""))?;
    let field_lines = lines.collect::<Result<Vec<&str>, _>>()?;
    if request_line.contains(['\r', '\n']) || field_lines.iter().any(|l| l.contains(['\r', '\n'])) {
        return Err(ParseError::BareCrOrLf);
    }

    let (method, version, target) = parse_request_line(request_line, limits, scheme, classify)?;

    // Field lines (RFC 9112 section 5).
    if field_lines.len() > limits.max_headers {
        return Err(ParseError::HeadTooLarge);
    }
    let mut headers: Vec<(String, String)> = Vec::with_capacity(field_lines.len());
    for line in &field_lines {
        if line.len() > limits.max_header_line {
            return Err(ParseError::HeadTooLarge);
        }
        if line.starts_with([' ', '\t']) {
            return Err(ParseError::ObsFold);
        }
        let (name, value) = line.split_once(':').ok_or(ParseError::BadFieldLine)?;
        if !message::is_token(name.as_bytes()) {
            return Err(ParseError::BadFieldLine);
        }
        headers.push((
            name.to_ascii_lowercase(),
            value.trim_matches([' ', '\t']).to_owned(),
        ));
    }

    // Host (RFC 9112 section 3.2, paragraphs 5-6; absolute-form wins per section 3.2.2).
    let host_values: Vec<&str> = headers
        .iter()
        .filter(|(n, _)| n == "host")
        .map(|(_, v)| v.as_str())
        .collect();
    if host_values.len() > 1 {
        return Err(ParseError::BadHost);
    }
    let host_auth = match host_values.first() {
        Some(v) => Some(parse_authority(v)?),
        None if version == Version::Http11 => return Err(ParseError::BadHost),
        None => None,
    };
    let authority = target.authority.or(host_auth);

    // `Content-Type` is a singleton (RFC 9110 section 8.3, paragraph 7). Recipients that pick one
    // of several lines disagree about which, so differing lines are refused. Judged here, after the
    // whole field section has been read (section 5.3, paragraph 6).
    let mut types = headers.iter().filter(|(n, _)| n == "content-type");
    if let Some((_, first)) = types.next() {
        if types.any(|(_, v)| v != first) {
            return Err(ParseError::BadFieldLine);
        }
    }

    let persistent = is_persistent(&headers, version);

    Ok(Parts {
        method,
        version,
        path: target.path,
        query: target.query,
        authority,
        headers,
        persistent,
    })
}

/// Where the next head ends in the input of a connection.
pub(crate) enum Delimited {
    /// Not there yet.
    NeedMore,
    /// The first this many octets are the head.
    Head(usize),
    /// Refused without waiting for more.
    Refused(ParseError),
}

/// Looks for one head at the front of `buf`, dropping one leading empty line (noted in
/// `skipped_blank`, which the caller clears once it has taken a head). `Session` and `conn` both
/// call it, and the order of the checks is what makes the answer independent of how the input was
/// cut.
pub(crate) fn delimit_head(
    buf: &mut Vec<u8>,
    skipped_blank: &mut bool,
    limits: &Limits,
) -> Delimited {
    if buf.starts_with(b"\r\n") {
        // One leading empty line is ignored (RFC 9112 section 2.2, paragraph 6); a second is not.
        if *skipped_blank {
            return Delimited::Refused(ParseError::BadRequestLine);
        }
        *skipped_blank = true;
        octets::consume(buf, 2);
        if buf.starts_with(b"\r\n") {
            return Delimited::Refused(ParseError::BadRequestLine);
        }
    }
    // The request line alone may already be over the limit, terminated or not. This comes before the
    // bare LF check, so that a later bare LF cannot turn a 414 into a 400. A CR that ends the bytes
    // read so far is the start of the terminator, not part of the line.
    let lf = buf.iter().position(|&b| b == b'\n');
    let first = octets::upto(buf, lf.unwrap_or(buf.len()));
    let line_len = first
        .strip_suffix(b"\r")
        .filter(|l| !l.contains(&b'\r'))
        .unwrap_or(first)
        .len();
    if line_len > limits.max_request_line {
        return Delimited::Refused(overlong_request_line(
            octets::upto(buf, line_len),
            limits.max_request_line,
        ));
    }
    let term = buf.windows(4).position(|w| w == b"\r\n\r\n");
    // A bare LF can never be part of a valid head: refuse now. Only the head being read is
    // examined, not later pipelined requests.
    let scope = term.map_or(buf.len(), |p| p.saturating_add(4));
    let head = octets::upto(buf, scope);
    // Each octet with the one before it; the first follows nothing.
    let bare_lf = head
        .iter()
        .zip(core::iter::once(&0).chain(head))
        .any(|(&b, &before)| b == b'\n' && before != b'\r');
    if bare_lf {
        return Delimited::Refused(ParseError::BareCrOrLf);
    }
    match term {
        Some(pos) => Delimited::Head(pos.saturating_add(4)),
        None if buf.len() > limits.max_head => Delimited::Refused(ParseError::HeadTooLarge),
        None => Delimited::NeedMore,
    }
}
