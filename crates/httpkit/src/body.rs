//! What a [`crate::Session`] does with a request that carries content: the opt-in policy, the
//! length decision of RFC 9112 section 6.3 and the `Expect` field of RFC 9110 section 10.1.1.
//! Chunk decoding itself is [`crate::chunked`].

use crate::chunked::ChunkedLimits;
use crate::request::{Request, Version, parse_content_length};

/// What a session does with request content. Set with [`crate::Session::set_body_policy`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum BodyPolicy {
    /// Read no content. A positive `Content-Length` is `400`, a `Transfer-Encoding` is `501`
    /// (or `400` with `Content-Length` or on HTTP/1.0), the connection closes, and `Expect` is not
    /// looked at.
    #[default]
    Refuse,
    /// Frame the content as RFC 9112 section 6.3 says, discard it as it arrives, then answer the
    /// request as if it had none. [`ChunkedLimits::max_body`] bounds the content whether it is
    /// framed by `Content-Length` or chunked; the other limits apply to chunked framing only.
    /// Over a limit is `413`, faulty framing `400`, and both close the connection.
    ///
    /// Also turns on `Expect`: `100-continue` on HTTP/1.1 with content is answered with
    /// `100 Continue`, any other expectation with `417`.
    ///
    /// Methods the server does not serve are still refused from the request line, without
    /// reading anything (405 or 501, then close).
    Drain(ChunkedLimits),
}

/// How the content of one request is delimited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Framing {
    /// No content.
    Empty,
    /// This many octets, more than zero.
    Length(u64),
    /// The chunked transfer coding.
    Chunked,
}

/// Non-empty members of every field line called `name`, combined in order (RFC 9110 section 5.3
/// paragraph 1). Empty list elements are ignored (section 5.6.1.2 paragraph 1).
fn members<'a>(headers: &'a [(String, String)], name: &'a str) -> impl Iterator<Item = &'a str> {
    headers
        .iter()
        .filter(move |(n, _)| n == name)
        .flat_map(|(_, v)| v.split(','))
        .map(|m| m.trim_matches([' ', '\t']))
        .filter(|m| !m.is_empty())
}

/// The length decision for a request (RFC 9112 section 6.3). `Err` is the status to answer with
/// before closing.
pub(crate) fn framing(req: &Request) -> Result<Framing, u16> {
    framing_of(req.version, &req.headers)
}

/// [`framing`] from the two things it depends on.
pub(crate) fn framing_of(version: Version, headers: &[(String, String)]) -> Result<Framing, u16> {
    let lengths: Vec<&str> = headers
        .iter()
        .filter(|(n, _)| n == "content-length")
        .map(|(_, v)| v.as_str())
        .collect();
    if headers.iter().any(|(n, _)| n == "transfer-encoding") {
        // Both fields: section 6.1 paragraph 15 and section 6.3 item 3. HTTP/1.0: section 6.1
        // paragraph 16, the framing is faulty.
        if !lengths.is_empty() || version == Version::Http10 {
            return Err(400);
        }
        let codings: Vec<&str> = headers
            .iter()
            .filter(|(n, _)| n == "transfer-encoding")
            .flat_map(|(_, v)| list_members(v))
            .collect();
        if !codings.iter().all(|c| is_transfer_coding(c)) {
            return Err(400);
        }
        // Names are case-insensitive (section 7 paragraph 2). Chunked has no parameters (section
        // 7.1 paragraph 6), so only the bare name counts as the final coding.
        let Some((last, before)) = codings.split_last() else {
            return Err(400);
        };
        // Section 6.3 item 4: chunked not final in a request is 400.
        if !last.eq_ignore_ascii_case("chunked") {
            return Err(400);
        }
        // Section 6.1 paragraph 4: chunked is never applied twice.
        if before.iter().any(|c| {
            let name = c.split(';').next().unwrap_or(c);
            name.trim_end_matches([' ', '\t'])
                .eq_ignore_ascii_case("chunked")
        }) {
            return Err(400);
        }
        // Section 6.1 paragraph 11: a coding this server does not implement is 501.
        if !before.is_empty() {
            return Err(501);
        }
        return Ok(Framing::Chunked);
    }
    if lengths.is_empty() {
        // Section 6.3 item 7.
        return Ok(Framing::Empty);
    }
    // Section 6.3 item 5. A value too large for 64 bits is refused, never rounded down.
    match parse_content_length(&lengths) {
        Ok(Some(0)) => Ok(Framing::Empty),
        Ok(Some(n)) => Ok(Framing::Length(n)),
        Ok(None) | Err(_) => Err(400),
    }
}

/// The members of a list value: split at commas outside quoted strings.
pub(crate) fn list_members(value: &str) -> Vec<&str> {
    let (mut quoted, mut escaped, mut start) = (false, false, 0);
    let mut out = Vec::new();
    for (at, b) in value.bytes().enumerate() {
        match b {
            _ if escaped => escaped = false,
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            b',' if !quoted => {
                out.push(value.get(start..at).unwrap_or_default());
                start = at.saturating_add(1);
            }
            _ => {}
        }
    }
    out.push(value.get(start..).unwrap_or_default());
    out.into_iter()
        .map(|m| m.trim_matches([' ', '\t']))
        .filter(|m| !m.is_empty())
        .collect()
}

/// `token *( OWS ";" OWS token BWS "=" BWS ( token / quoted-string ) )` (RFC 9110 section 10.1.4).
pub(crate) fn is_transfer_coding(member: &str) -> bool {
    fn token(s: &str) -> Option<&str> {
        let end = s
            .bytes()
            .position(|b| !(b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)))
            .unwrap_or(s.len());
        s.get(end..).filter(|_| end > 0)
    }
    fn quoted(s: &str) -> Option<&str> {
        let mut bytes = s.strip_prefix('"')?.bytes().enumerate();
        while let Some((at, b)) = bytes.next() {
            match b {
                b'"' => return s.get(at.saturating_add(2)..),
                b'\\' => {
                    bytes.next()?;
                }
                _ => {}
            }
        }
        None
    }
    let ows = [' ', '\t'];
    let Some(mut rest) = token(member) else {
        return false;
    };
    loop {
        rest = rest.trim_start_matches(ows);
        if rest.is_empty() {
            return true;
        }
        let Some(after) = rest
            .strip_prefix(';')
            .and_then(|r| token(r.trim_start_matches(ows)))
            .and_then(|r| r.trim_start_matches(ows).strip_prefix('='))
        else {
            return false;
        };
        let value = after.trim_start_matches(ows);
        let Some(next) = quoted(value).or_else(|| token(value)) else {
            return false;
        };
        rest = next;
    }
}

/// What the `Expect` fields of a request ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Expectation {
    /// Nothing to act on.
    Nothing,
    /// `100-continue`.
    Continue,
    /// Something this server cannot meet: 417 (RFC 9110 section 10.1.1 paragraph 5).
    Unknown,
}

/// Reads `Expect` (RFC 9110 section 10.1.1). HTTP/1.0 requests are not looked at: paragraph 13
/// says to ignore `100-continue` there, and paragraph 5 leaves 417 optional.
pub(crate) fn expectation(req: &Request) -> Expectation {
    expectation_of(req.version, &req.headers)
}

/// [`expectation`] from the two things it depends on.
pub(crate) fn expectation_of(version: Version, headers: &[(String, String)]) -> Expectation {
    if version == Version::Http10 {
        return Expectation::Nothing;
    }
    let mut found = Expectation::Nothing;
    for member in members(headers, "expect") {
        // The value is case-insensitive (paragraph 3).
        if !member.eq_ignore_ascii_case("100-continue") {
            return Expectation::Unknown;
        }
        found = Expectation::Continue;
    }
    found
}
