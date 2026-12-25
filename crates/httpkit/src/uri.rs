//! A small strict parser for URI references and `http` and `https` URIs, and the reference
//! resolution of RFC 3986 section 5.
//!
//! Strict means that a text either matches the grammar of RFC 3986 (sections 3 and 4) or is
//! refused: nothing is trimmed, re-encoded or repaired, a backslash is not a slash and only ASCII
//! is accepted. The one form of host the grammar has and this module does not read is `IPvFuture`
//! (section 3.2.2 paragraph 7).
//!
//! ```
//! use httpkit::uri::HttpUri;
//!
//! let base = HttpUri::parse("https://Example.org/a/b?q").unwrap();
//! let next = base.join("../c").unwrap();
//! assert_eq!(next.to_string(), "https://example.org/c");
//! assert!(next.same_origin(&base));
//! ```

use core::fmt;
use core::net::Ipv6Addr;

use crate::redact;

/// Why a URI reference or an `http` or `https` URI was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum UriError {
    /// Not a URI reference of RFC 3986, or a resolved path that could not be written back.
    Syntax,
    /// A URI with a scheme was needed.
    NotAbsolute,
    /// A scheme other than `http` and `https`.
    UnsupportedScheme,
    /// Userinfo in an `http` or `https` URI (RFC 9110 section 4.2.4 paragraph 4).
    Userinfo,
    /// No host (RFC 9110 sections 4.2.1 and 4.2.2), or one with percent-encoding.
    Host,
    /// A port above 65535.
    Port,
    /// Longer than the caller's limit.
    TooLong,
}

impl fmt::Display for UriError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Syntax => "not a URI reference",
            Self::NotAbsolute => "not an absolute URI",
            Self::UnsupportedScheme => "scheme is not http or https",
            Self::Userinfo => "userinfo in an http URI",
            Self::Host => "missing or unsupported host",
            Self::Port => "port out of range",
            Self::TooLong => "URI is too long",
        })
    }
}

impl core::error::Error for UriError {}

/// The five components of a reference (RFC 3986 section 3). `None` is undefined, which section 5.3
/// keeps apart from empty.
#[derive(Clone, Copy)]
struct Parts<'a> {
    scheme: Option<&'a str>,
    authority: Option<&'a str>,
    path: &'a str,
    query: Option<&'a str>,
    fragment: Option<&'a str>,
}

/// An authority, split (section 3.2).
struct Authority<'a> {
    userinfo: Option<&'a str>,
    host: &'a str,
    /// Digits only, possibly none.
    port: &'a str,
}

/// `unreserved`, `sub-delims`, `pct-encoded` (sections 2.1 to 2.3) and the octets of `more`.
fn is_made_of(text: &str, more: &[u8]) -> bool {
    let mut octets = text.bytes();
    while let Some(b) = octets.next() {
        let allowed = match b {
            b'%' => (0..2).all(|_| octets.next().is_some_and(|h| h.is_ascii_hexdigit())),
            _ => b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=".contains(&b) || more.contains(&b),
        };
        if !allowed {
            return false;
        }
    }
    true
}

fn split_authority(text: &str) -> Result<Authority<'_>, UriError> {
    let (userinfo, rest) = match text.split_once('@') {
        Some((userinfo, rest)) => (Some(userinfo), rest),
        None => (None, text),
    };
    if !userinfo.is_none_or(|u| is_made_of(u, b":")) {
        return Err(UriError::Syntax);
    }
    let (host, port) = if let Some(literal) = rest.strip_prefix('[') {
        let (address, after) = literal.split_once(']').ok_or(UriError::Syntax)?;
        address.parse::<Ipv6Addr>().map_err(|_| UriError::Syntax)?;
        let port = match after {
            "" => "",
            _ => after.strip_prefix(':').ok_or(UriError::Syntax)?,
        };
        // The brackets stay with the host.
        let end = address.len().saturating_add(2);
        (rest.get(..end).ok_or(UriError::Syntax)?, port)
    } else {
        let (host, port) = rest.split_once(':').unwrap_or((rest, ""));
        if !is_made_of(host, b"") {
            return Err(UriError::Syntax);
        }
        (host, port)
    };
    if !port.bytes().all(|b| b.is_ascii_digit()) {
        return Err(UriError::Syntax);
    }
    Ok(Authority {
        userinfo,
        host,
        port,
    })
}

/// `URI-reference` (section 4.1), checked.
fn parse_reference(text: &str) -> Result<Parts<'_>, UriError> {
    let (text, fragment) = match text.split_once('#') {
        Some((text, fragment)) => (text, Some(fragment)),
        None => (text, None),
    };
    let (text, query) = match text.split_once('?') {
        Some((text, query)) => (text, Some(query)),
        None => (text, None),
    };
    // A colon before the first slash ends a scheme: the first segment of a relative path cannot
    // hold one (section 4.2).
    let (scheme, rest) = match text.split_once(':') {
        Some((scheme, rest)) if !scheme.contains('/') => {
            let mut octets = scheme.bytes();
            // Section 3.1.
            if !octets.next().is_some_and(|b| b.is_ascii_alphabetic())
                || !octets.all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
            {
                return Err(UriError::Syntax);
            }
            (Some(scheme), rest)
        }
        _ => (None, text),
    };
    let (authority, path) = match rest.strip_prefix("//") {
        Some(after) => {
            let end = after.find('/').unwrap_or(after.len());
            let (authority, path) = after.split_at_checked(end).ok_or(UriError::Syntax)?;
            split_authority(authority)?;
            (Some(authority), path)
        }
        None => (None, rest),
    };
    let tail = |part: Option<&str>| part.is_none_or(|p| is_made_of(p, b":@/?"));
    if !is_made_of(path, b":@/") || !tail(query) || !tail(fragment) {
        return Err(UriError::Syntax);
    }
    Ok(Parts {
        scheme,
        authority,
        path,
        query,
        fragment,
    })
}

/// Section 5.2.4, by its two buffers, the steps lettered as there.
fn remove_dot_segments(path: &str) -> String {
    let mut input = path;
    let mut output = String::with_capacity(path.len());
    let pop = |output: &mut String| {
        let end = output.rfind('/').unwrap_or(0);
        output.truncate(end);
    };
    while !input.is_empty() {
        if let Some(rest) = input
            .strip_prefix("../")
            .or_else(|| input.strip_prefix("./"))
        {
            input = rest; // A
        } else if input.starts_with("/./") {
            input = input.strip_prefix("/.").unwrap_or_default(); // B
        } else if input == "/." {
            input = "/"; // B
        } else if input.starts_with("/../") {
            input = input.strip_prefix("/..").unwrap_or_default(); // C
            pop(&mut output);
        } else if input == "/.." {
            input = "/"; // C
            pop(&mut output);
        } else if input == "." || input == ".." {
            input = ""; // D
        } else {
            // E: the first segment, with the slash before it if there is one.
            let lead = usize::from(input.starts_with('/'));
            let end = input
                .get(lead..)
                .and_then(|rest| rest.find('/'))
                .map_or(input.len(), |at| at.saturating_add(lead));
            let (segment, rest) = input.split_at_checked(end).unwrap_or((input, ""));
            output.push_str(segment);
            input = rest;
        }
    }
    output
}

/// A target URI, in components.
struct Target<'a> {
    scheme: &'a str,
    authority: Option<&'a str>,
    path: String,
    query: Option<&'a str>,
    fragment: Option<&'a str>,
}

/// Section 5.2.2, the strict form; `base` has a scheme.
fn transform<'a>(base: Parts<'a>, r: Parts<'a>) -> Result<Target<'a>, UriError> {
    let base_scheme = base.scheme.ok_or(UriError::NotAbsolute)?;
    let (authority, path, query) = if r.scheme.is_some() || r.authority.is_some() {
        (r.authority, remove_dot_segments(r.path), r.query)
    } else if r.path.is_empty() {
        (base.authority, base.path.to_owned(), r.query.or(base.query))
    } else if r.path.starts_with('/') {
        (base.authority, remove_dot_segments(r.path), r.query)
    } else {
        // Section 5.2.3.
        let merged = if base.authority.is_some() && base.path.is_empty() {
            format!("/{}", r.path)
        } else {
            let end = base.path.rfind('/').map_or(0, |at| at.saturating_add(1));
            let directory = base.path.get(..end).unwrap_or_default();
            format!("{directory}{}", r.path)
        };
        (base.authority, remove_dot_segments(&merged), r.query)
    };
    Ok(Target {
        scheme: r.scheme.unwrap_or(base_scheme),
        authority,
        path,
        query,
        fragment: r.fragment,
    })
}

/// Resolves `reference` against the absolute URI `base` (RFC 3986 section 5.2, as a strict parser)
/// and writes the result out (section 5.3). Any scheme is accepted; nothing is normalised beyond
/// the removal of dot segments. A fragment of `base` is not part of a base URI (section 5.1) and is
/// ignored. The length is not bounded here.
///
/// # Errors
///
/// [`UriError::Syntax`] when either text is not a URI reference, or when the resolved path begins
/// with `//` and there is no authority, which would read back as one;
/// [`UriError::NotAbsolute`] when `base` has no scheme.
pub fn resolve(base: &str, reference: &str) -> Result<String, UriError> {
    let target = transform(parse_reference(base)?, parse_reference(reference)?)?;
    if target.authority.is_none() && target.path.starts_with("//") {
        return Err(UriError::Syntax);
    }
    let mut out = format!("{}:", target.scheme);
    for (mark, part) in [
        ("//", target.authority),
        ("", Some(target.path.as_str())),
        ("?", target.query),
        ("#", target.fragment),
    ] {
        if let Some(part) = part {
            out.push_str(mark);
            out.push_str(part);
        }
    }
    Ok(out)
}

/// The scheme of an [`HttpUri`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    /// `http`.
    Http,
    /// `https`.
    Https,
}

impl Scheme {
    /// The name, in lower case.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }

    /// 80 or 443 (RFC 9110 sections 4.2.1 and 4.2.2).
    #[must_use]
    pub const fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }
}

/// An `http` or `https` URI (RFC 9110 section 4.2), with a fragment if the reference had one.
///
/// The scheme and host are held in lower case, the port is always known, an empty path is `/`
/// (section 4.2.3 paragraph 4) and dot segments are removed. Percent-encodings are left as
/// written: [`HttpUri::path`] is not decoded.
///
/// `Debug` redacts the query and the fragment, which often carry tokens. `Display` is the URI
/// itself and writes them.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpUri {
    scheme: Scheme,
    host: String,
    port: u16,
    /// `host`, with `:port` when it is not the default.
    authority: String,
    /// The path, with `?query` when there is one.
    target: String,
    path_len: usize,
    fragment: Option<String>,
}

impl fmt::Debug for HttpUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            scheme,
            host,
            port,
            authority,
            target,
            path_len,
            fragment,
        } = self;
        f.debug_struct("HttpUri")
            .field("scheme", scheme)
            .field("host", host)
            .field("port", port)
            .field("authority", authority)
            .field("target", &redact::uri(target))
            .field("path_len", path_len)
            .field("fragment", &fragment.as_ref().map(|_| redact::Hidden))
            .finish()
    }
}

impl HttpUri {
    /// Reads an absolute `http` or `https` URI.
    ///
    /// # Errors
    ///
    /// Why `text` is not one.
    pub fn parse(text: &str) -> Result<Self, UriError> {
        let parts = parse_reference(text)?;
        let scheme = parts.scheme.ok_or(UriError::NotAbsolute)?;
        Self::build(Target {
            scheme,
            authority: parts.authority,
            path: remove_dot_segments(parts.path),
            query: parts.query,
            fragment: parts.fragment,
        })
    }

    /// The target of `reference` with this URI as base (RFC 3986 section 5.2), strictly: `http:g`
    /// is not a relative reference. The result takes its fragment from `reference` alone.
    ///
    /// # Errors
    ///
    /// Why `reference` is not a URI reference, or why its target is not an `http` or `https` URI.
    pub fn join(&self, reference: &str) -> Result<Self, UriError> {
        let base = Parts {
            scheme: Some(self.scheme.as_str()),
            authority: Some(&self.authority),
            path: self.path(),
            query: self.query(),
            fragment: None,
        };
        Self::build(transform(base, parse_reference(reference)?)?)
    }

    fn build(target: Target<'_>) -> Result<Self, UriError> {
        let scheme = if target.scheme.eq_ignore_ascii_case("http") {
            Scheme::Http
        } else if target.scheme.eq_ignore_ascii_case("https") {
            Scheme::Https
        } else {
            return Err(UriError::UnsupportedScheme);
        };
        let authority = split_authority(target.authority.ok_or(UriError::Host)?)?;
        if authority.userinfo.is_some() {
            return Err(UriError::Userinfo);
        }
        if authority.host.is_empty() || authority.host.contains('%') {
            return Err(UriError::Host);
        }
        let port = match authority.port {
            "" => scheme.default_port(),
            digits => digits.parse().map_err(|_| UriError::Port)?,
        };
        let host = authority.host.to_ascii_lowercase();
        let authority = if port == scheme.default_port() {
            host.clone()
        } else {
            format!("{host}:{port}")
        };
        let mut path = target.path;
        if path.is_empty() {
            path.push('/');
        }
        let path_len = path.len();
        if let Some(query) = target.query {
            path.push('?');
            path.push_str(query);
        }
        Ok(Self {
            scheme,
            host,
            port,
            authority,
            target: path,
            path_len,
            fragment: target.fragment.map(str::to_owned),
        })
    }

    /// The scheme.
    #[must_use]
    pub const fn scheme(&self) -> Scheme {
        self.scheme
    }

    /// The host in lower case, an IPv6 address with its brackets. A name is not resolved and may
    /// be written in ways a resolver reads as an address (RFC 3986 section 7.4).
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port, the scheme's default when none was written.
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.port
    }

    /// The path, percent-encoded, beginning with `/`.
    #[must_use]
    pub fn path(&self) -> &str {
        self.target.get(..self.path_len).unwrap_or_default()
    }

    /// The query, without its `?`.
    #[must_use]
    pub fn query(&self) -> Option<&str> {
        self.target
            .get(self.path_len..)
            .and_then(|rest| rest.strip_prefix('?'))
    }

    /// The fragment, without its `#`. It is never sent.
    #[must_use]
    pub fn fragment(&self) -> Option<&str> {
        self.fragment.as_deref()
    }

    /// The `Host` value: the host, with the port when it is not the default.
    #[must_use]
    pub fn host_header(&self) -> &str {
        &self.authority
    }

    /// The origin-form request target: path and query.
    #[must_use]
    pub fn request_target(&self) -> &str {
        &self.target
    }

    /// Whether scheme, host and port are all equal (RFC 9110 section 4.3.1). Hosts are compared as
    /// written, apart from case: two spellings of one address are two origins.
    #[must_use]
    pub fn same_origin(&self, other: &Self) -> bool {
        (self.scheme, &self.host, self.port) == (other.scheme, &other.host, other.port)
    }

    /// Gives this URI `from`'s fragment if it has none.
    pub(crate) fn inherit_fragment(&mut self, from: &Self) {
        if self.fragment.is_none() {
            self.fragment.clone_from(&from.fragment);
        }
    }
}

impl fmt::Display for HttpUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = self.scheme.as_str();
        write!(f, "{scheme}://{}{}", self.authority, self.target)?;
        match &self.fragment {
            Some(fragment) => write!(f, "#{fragment}"),
            None => Ok(()),
        }
    }
}
