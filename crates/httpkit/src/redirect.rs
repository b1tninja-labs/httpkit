//! Following redirects (RFC 9110 sections 10.2.2 and 15.4) without opening anything.
//!
//! A [`Redirect`] holds the request as it is to be sent next. The caller performs the exchange,
//! with whatever connection and TLS the target needs, and gives the status and fields of the
//! response to [`Redirect::on_response`], which either says the response is the final one or
//! rewrites the request. [`follow`] is that loop over a closure.
//!
//! ```
//! use httpkit::client::{ClientConnection, ClientError, ClientLimits};
//! use httpkit::redirect::{Redirect, RedirectPolicy, follow};
//! use httpkit::uri::{HttpUri, Scheme};
//!
//! let start = HttpUri::parse("https://example.org/old").unwrap();
//! let headers = [("Authorization", "Bearer t")];
//! let mut redirect = Redirect::new(RedirectPolicy::new(5), "GET", start, &headers, b"");
//! let response = follow(
//!     &mut redirect,
//!     |next| next.uri().scheme() == Scheme::Https && next.uri().host() == "example.org",
//!     |target, spec| {
//!         // A real caller connects to `target.host()` and `target.port()` here.
//!         let answer: &[u8] = if target.path() == "/old" {
//!             b"HTTP/1.1 308 R\r\nLocation: new\r\nContent-Length: 0\r\n\r\n"
//!         } else {
//!             b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"
//!         };
//!         let mut connection = ClientConnection::new(ClientLimits::default());
//!         connection.send_request(spec)?;
//!         connection.advance_transmit(connection.pending_transmit().len());
//!         connection.feed(answer)?;
//!         connection.poll_response().ok_or(ClientError::Truncated)
//!     },
//! )
//! .unwrap();
//! assert_eq!(response.status, 200);
//! assert_eq!(redirect.uri().to_string(), "https://example.org/new");
//! ```
//!
//! # What is followed
//!
//! `301`, `302`, `303`, `307` and `308` with one `Location`. Any other status, `300` included, and
//! a redirect status without `Location` are final responses (section 15.4 paragraph 4 and section
//! 15.4.1 leave automatic redirection optional). `Location` is resolved against the current target
//! and takes its fragment if it has none (section 10.2.2 paragraphs 3 and 5).
//!
//! | Status | Method | Content |
//! | --- | --- | --- |
//! | `301`, `302` | `POST` becomes `GET` (sections 15.4.2 and 15.4.3 allow it); others stay | dropped with `POST`, else kept |
//! | `303` | `GET` and `HEAD` stay; others become `GET` (section 15.4.4) | dropped when the method changes |
//! | `307`, `308` | unchanged (section 15.4.8 says MUST NOT change; section 15.4.9) | kept |
//!
//! The fields are those of the first request, changed as section 15.4 paragraph 6 says:
//!
//! * `Host` is written from the new target; `Keep-Alive`, `Proxy-Connection`, `TE`,
//!   `Transfer-Encoding` and `Upgrade` are removed;
//! * when the content is dropped, so are every `Content-*` field, `Digest`, `Repr-Digest`,
//!   `Last-Modified` and `Expect`;
//! * when the origin (section 4.3.1) changes, `Authorization`, `Cookie`, `Proxy-Authorization`,
//!   `Set-Cookie`, the common key fields (`X-API-Key`, `API-Key`, `X-Auth-Token`, `X-CSRF-Token`,
//!   `X-Amz-Security-Token`), `Referer`, `Origin` and the fields named with
//!   [`RedirectPolicy::sensitive_header`] are removed, and do not come back.
//!
//! A redirect can ask for an unsafe request to be repeated elsewhere, with its content (section
//! 15.4 paragraph 4 asks for care). Content is not sent to another origin unless
//! [`RedirectPolicy::allow_cross_origin_content`] says so. The predicate is shown the method,
//! whether there is content and whether the origin changes, and can refuse. Section 15.4
//! paragraph 7 asks a client to stop cycles: the limit of [`RedirectPolicy::new`] does that.

use core::fmt;

use crate::client::{RequestSpec, Response};
use crate::redact;
use crate::uri::{HttpUri, Scheme, UriError};

/// What may be followed. Built from [`RedirectPolicy::new`], which gives the strict choices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedirectPolicy {
    max_redirects: usize,
    https_to_http: bool,
    cross_origin_content: bool,
    max_uri: usize,
    sensitive: Vec<String>,
}

impl RedirectPolicy {
    /// At most `max_redirects` redirects (zero follows none), never from `https` to `http`, no
    /// content to another origin, URIs of at most 8000 octets (the least RFC 9110 section 4.1
    /// paragraph 5 recommends supporting).
    #[must_use]
    pub const fn new(max_redirects: usize) -> Self {
        Self {
            max_redirects,
            https_to_http: false,
            cross_origin_content: false,
            max_uri: 8000,
            sensitive: Vec::new(),
        }
    }

    /// Also follows from `https` to `http`.
    #[must_use]
    pub fn allow_https_to_http(mut self) -> Self {
        self.https_to_http = true;
        self
    }

    /// Also sends the request's content to another origin, when the status keeps it: `307`,
    /// `308`, and `301` or `302` for a method other than `POST`.
    #[must_use]
    pub fn allow_cross_origin_content(mut self) -> Self {
        self.cross_origin_content = true;
        self
    }

    /// The longest `Location` value, and the longest URI it may resolve to, in octets.
    #[must_use]
    pub fn max_uri_length(mut self, octets: usize) -> Self {
        self.max_uri = octets;
        self
    }

    /// A further field to remove when the origin changes, such as one carrying a key under a name
    /// of your own.
    ///
    /// Its value is redacted when the [`Redirect`] is printed with `{:?}`. It is **not** redacted
    /// when the [`RequestSpec`] of [`Redirect::spec`] is printed: that type knows only the
    /// standard credential fields, not the names given here.
    #[must_use]
    pub fn sensitive_header(mut self, name: &str) -> Self {
        self.sensitive.push(name.to_owned());
        self
    }
}

/// The request a redirect asks for, as shown to the caller's predicate before it is accepted.
#[derive(Debug, Clone, Copy)]
pub struct NextHop<'a> {
    uri: &'a HttpUri,
    method: &'a str,
    status: u16,
    cross_origin: bool,
    has_content: bool,
}

impl<'a> NextHop<'a> {
    /// The absolute target.
    #[must_use]
    pub const fn uri(&self) -> &'a HttpUri {
        self.uri
    }

    /// The method that would be used.
    #[must_use]
    pub const fn method(&self) -> &'a str {
        self.method
    }

    /// The status that asked for it.
    #[must_use]
    pub const fn status(&self) -> u16 {
        self.status
    }

    /// Whether the origin differs from that of the request just answered.
    #[must_use]
    pub const fn cross_origin(&self) -> bool {
        self.cross_origin
    }

    /// Whether content would be sent.
    #[must_use]
    pub const fn has_content(&self) -> bool {
        self.has_content
    }
}

/// What a response means for the request.
///
/// A later release may add an outcome, so a `match` outside this crate needs a wildcard arm:
///
/// ```compile_fail,E0004
/// fn name(step: httpkit::redirect::Step) -> &'static str {
///     match step {
///         httpkit::redirect::Step::Final => "final",
///         httpkit::redirect::Step::Follow => "follow",
///     }
/// }
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The response is the final one; nothing was changed.
    Final,
    /// Send [`Redirect::spec`] to [`Redirect::uri`].
    Follow,
}

/// Why a redirect was not followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RedirectError {
    /// The limit of [`RedirectPolicy::new`] is used up.
    TooManyRedirects,
    /// More than one `Location` field line (RFC 9110 section 10.2.2 paragraph 3: one reference).
    MultipleLocation,
    /// `Location` is not a reference to an acceptable `http` or `https` URI.
    Location(UriError),
    /// From `https` to `http`.
    Downgrade,
    /// The content would go to another origin, and the policy does not say it may.
    CrossOriginContent,
    /// The caller's predicate said no.
    Refused,
}

impl fmt::Display for RedirectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyRedirects => f.write_str("too many redirects"),
            Self::MultipleLocation => f.write_str("more than one Location field"),
            Self::Location(e) => write!(f, "unusable Location: {e}"),
            Self::Downgrade => f.write_str("redirect from https to http refused"),
            Self::CrossOriginContent => {
                f.write_str("redirect would send the content to another origin")
            }
            Self::Refused => f.write_str("redirect refused by the caller"),
        }
    }
}

impl core::error::Error for RedirectError {}

/// One request and the redirects followed for it. See the [module documentation](self).
#[derive(Clone)]
pub struct Redirect<'a> {
    policy: RedirectPolicy,
    method: &'a str,
    uri: HttpUri,
    headers: Vec<(&'a str, &'a str)>,
    body: &'a [u8],
    followed: usize,
}

/// Credential fields, those named to [`RedirectPolicy::sensitive_header`] included, are redacted
/// and the content is only counted. Printing [`Redirect::spec`] does not redact the named fields.
impl fmt::Debug for Redirect<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            policy,
            method,
            uri,
            headers,
            body,
            followed,
        } = self;
        f.debug_struct("Redirect")
            .field("policy", policy)
            .field("method", method)
            .field("uri", uri)
            .field("headers", &redact::Fields(headers, &policy.sensitive))
            .field("body", &redact::Octets(body.len()))
            .field("followed", followed)
            .finish()
    }
}

impl<'a> Redirect<'a> {
    /// The first request: `method` to `uri` with these fields and content. They are checked when
    /// sent, not here; `Host` is not among the fields.
    #[must_use]
    pub fn new(
        policy: RedirectPolicy,
        method: &'a str,
        uri: HttpUri,
        headers: &[(&'a str, &'a str)],
        body: &'a [u8],
    ) -> Self {
        Self {
            policy,
            method,
            uri,
            headers: headers.to_vec(),
            body,
            followed: 0,
        }
    }

    /// The request to send now.
    ///
    /// Printed with `{:?}`, it redacts the standard credential fields only: the values of fields
    /// named to [`RedirectPolicy::sensitive_header`] are shown. Print the [`Redirect`] instead.
    #[must_use]
    pub fn spec(&self) -> RequestSpec<'_> {
        RequestSpec {
            method: self.method,
            target: self.uri.request_target(),
            host: self.uri.host_header(),
            headers: &self.headers,
            body: self.body,
        }
    }

    /// Where to send it.
    #[must_use]
    pub const fn uri(&self) -> &HttpUri {
        &self.uri
    }

    /// How many redirects have been followed.
    #[must_use]
    pub const fn followed(&self) -> usize {
        self.followed
    }

    /// Reads the response to [`Redirect::spec`]: its status and its field lines, as
    /// [`Response::headers`] holds them. `allow` is asked last, about a target that has passed
    /// every other check.
    ///
    /// # Errors
    ///
    /// Why the redirect is not followed. Nothing is changed by an error.
    pub fn on_response(
        &mut self,
        status: u16,
        headers: &[(String, String)],
        allow: impl FnOnce(&NextHop<'_>) -> bool,
    ) -> Result<Step, RedirectError> {
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Ok(Step::Final);
        }
        let mut locations = headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("location"));
        let Some((_, location)) = locations.next() else {
            return Ok(Step::Final);
        };
        if locations.next().is_some() {
            return Err(RedirectError::MultipleLocation);
        }
        if self.followed >= self.policy.max_redirects {
            return Err(RedirectError::TooManyRedirects);
        }
        let too_long = RedirectError::Location(UriError::TooLong);
        if location.len() > self.policy.max_uri {
            return Err(too_long);
        }
        let mut next = self.uri.join(location).map_err(RedirectError::Location)?;
        next.inherit_fragment(&self.uri);
        if next.to_string().len() > self.policy.max_uri {
            return Err(too_long);
        }
        if self.uri.scheme() == Scheme::Https
            && next.scheme() == Scheme::Http
            && !self.policy.https_to_http
        {
            return Err(RedirectError::Downgrade);
        }
        let to_get = match status {
            301 | 302 => self.method == "POST",
            303 => !matches!(self.method, "GET" | "HEAD"),
            _ => false,
        };
        let method = if to_get { "GET" } else { self.method };
        let body: &[u8] = if to_get { &[] } else { self.body };
        let cross_origin = !self.uri.same_origin(&next);
        if cross_origin && !body.is_empty() && !self.policy.cross_origin_content {
            return Err(RedirectError::CrossOriginContent);
        }
        let hop = NextHop {
            uri: &next,
            method,
            status,
            cross_origin,
            has_content: !body.is_empty(),
        };
        if !allow(&hop) {
            return Err(RedirectError::Refused);
        }
        let sensitive = &self.policy.sensitive;
        self.headers.retain(|&(name, _)| {
            let is = |other: &str| name.eq_ignore_ascii_case(other);
            let of_the_connection = [
                "host",
                "keep-alive",
                "proxy-connection",
                "te",
                "transfer-encoding",
                "upgrade",
            ]
            .into_iter()
            .any(is);
            let of_the_content = name
                .get(..8)
                .is_some_and(|start| start.eq_ignore_ascii_case("content-"))
                || ["digest", "repr-digest", "last-modified", "expect"]
                    .into_iter()
                    .any(is);
            // What is secret in a log is secret from another origin. `Referer` and `Origin` say
            // where the request came from (RFC 9110 section 15.4 paragraph 6).
            let secret = redact::SECRET.iter().any(|s| is(s))
                || is("referer")
                || is("origin")
                || sensitive.iter().any(|s| is(s));
            !(of_the_connection || to_get && of_the_content || cross_origin && secret)
        });
        self.method = method;
        self.body = body;
        self.uri = next;
        self.followed = self.followed.saturating_add(1);
        Ok(Step::Follow)
    }
}

/// Why [`follow`] failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum FollowError<E> {
    /// The caller's exchange failed.
    Exchange(E),
    /// A redirect was not followed.
    Redirect {
        /// Why.
        error: RedirectError,
        /// The response that asked for it.
        response: Box<Response>,
    },
}

impl<E: fmt::Display> fmt::Display for FollowError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exchange(e) => write!(f, "{e}"),
            Self::Redirect { error, .. } => write!(f, "{error}"),
        }
    }
}

impl<E: core::error::Error + 'static> core::error::Error for FollowError<E> {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Exchange(e) => Some(e),
            Self::Redirect { error, .. } => Some(error),
        }
    }
}

/// Calls `perform` for the request of `redirect`, and again for each redirect followed, until a
/// final response. `perform` opens or reuses whatever leads to the target's origin and makes one
/// exchange; `allow` is the predicate of [`Redirect::on_response`]. Afterwards `redirect` says
/// where the response came from.
///
/// # Errors
///
/// [`FollowError::Exchange`] with `perform`'s error, or [`FollowError::Redirect`].
pub fn follow<E>(
    redirect: &mut Redirect<'_>,
    mut allow: impl FnMut(&NextHop<'_>) -> bool,
    mut perform: impl FnMut(&HttpUri, &RequestSpec<'_>) -> Result<Response, E>,
) -> Result<Response, FollowError<E>> {
    loop {
        let response = perform(redirect.uri(), &redirect.spec()).map_err(FollowError::Exchange)?;
        match redirect.on_response(response.status, &response.headers, &mut allow) {
            Ok(Step::Follow) => {}
            Ok(Step::Final) => return Ok(response),
            Err(error) => {
                return Err(FollowError::Redirect {
                    error,
                    response: Box::new(response),
                });
            }
        }
    }
}
