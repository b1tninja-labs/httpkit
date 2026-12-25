//! Response status lines and heads. Bodies are the session's business.

use core::fmt;

use crate::redact;

/// The statuses this server can emit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// 200.
    Ok,
    /// 206.
    PartialContent,
    /// 400.
    BadRequest,
    /// 404.
    NotFound,
    /// 405 (always with `Allow`).
    MethodNotAllowed,
    /// 414.
    UriTooLong,
    /// 416 (always with `Content-Range: bytes */len`).
    RangeNotSatisfiable,
    /// 431, defined by RFC 6585 section 5.
    HeaderFieldsTooLarge,
    /// 500.
    InternalServerError,
    /// 501.
    NotImplemented,
    /// 505.
    VersionNotSupported,
}

impl Status {
    /// The numeric code.
    #[must_use]
    pub fn code(self) -> u16 {
        match self {
            Self::Ok => 200,
            Self::PartialContent => 206,
            Self::BadRequest => 400,
            Self::NotFound => 404,
            Self::MethodNotAllowed => 405,
            Self::UriTooLong => 414,
            Self::RangeNotSatisfiable => 416,
            Self::HeaderFieldsTooLarge => 431,
            Self::InternalServerError => 500,
            Self::NotImplemented => 501,
            Self::VersionNotSupported => 505,
        }
    }

    /// The reason phrase.
    #[must_use]
    pub fn reason(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::PartialContent => "Partial Content",
            Self::BadRequest => "Bad Request",
            Self::NotFound => "Not Found",
            Self::MethodNotAllowed => "Method Not Allowed",
            Self::UriTooLong => "URI Too Long",
            Self::RangeNotSatisfiable => "Range Not Satisfiable",
            Self::HeaderFieldsTooLarge => "Request Header Fields Too Large",
            Self::InternalServerError => "Internal Server Error",
            Self::NotImplemented => "Not Implemented",
            Self::VersionNotSupported => "HTTP Version Not Supported",
        }
    }

    /// Maps a [`crate::ParseError::status`] code back to a status.
    #[must_use]
    pub fn from_error_code(code: u16) -> Self {
        match code {
            405 => Self::MethodNotAllowed,
            414 => Self::UriTooLong,
            431 => Self::HeaderFieldsTooLarge,
            501 => Self::NotImplemented,
            505 => Self::VersionNotSupported,
            _ => Self::BadRequest,
        }
    }
}

/// A header name or value that would corrupt the head (CR, LF, NUL, other controls).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseError(pub String);

impl fmt::Display for ResponseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unsafe response header: {}", self.0)
    }
}

impl std::error::Error for ResponseError {}

/// Serialises `HTTP/1.1 <code> <reason>`, the headers and the empty line. Names must be tokens;
/// values must contain only printable ASCII, SP and HTAB, so a value derived from a request can
/// never split the response (RFC 9112 section 11.1). `Content-Length` together with
/// `Transfer-Encoding` is refused (RFC 9112 section 6.2 paragraph 2).
///
/// # Errors
///
/// Returns [`ResponseError`] on an unsafe name or value, or on both framing fields.
pub fn encode_head(status: Status, headers: &[(&str, &str)]) -> Result<Vec<u8>, ResponseError> {
    encode_status_head(status.into(), headers)
}

/// A status code and its reason phrase. [`Status`] is an exhaustive public enum, so the codes
/// added after 0.1.0 are values of this type instead of new variants.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StatusLine {
    pub(crate) code: u16,
    pub(crate) reason: &'static str,
}

impl StatusLine {
    /// RFC 9110 section 15.2.1.
    pub(crate) const CONTINUE: Self = Self {
        code: 100,
        reason: "Continue",
    };
    /// RFC 9110 section 15.4.5.
    pub(crate) const NOT_MODIFIED: Self = Self {
        code: 304,
        reason: "Not Modified",
    };
    /// RFC 9110 section 15.5.13.
    pub(crate) const PRECONDITION_FAILED: Self = Self {
        code: 412,
        reason: "Precondition Failed",
    };
    /// RFC 9110 section 15.5.14.
    pub(crate) const CONTENT_TOO_LARGE: Self = Self {
        code: 413,
        reason: "Content Too Large",
    };
    /// RFC 9110 section 15.5.18.
    pub(crate) const EXPECTATION_FAILED: Self = Self {
        code: 417,
        reason: "Expectation Failed",
    };
}

impl From<Status> for StatusLine {
    fn from(s: Status) -> Self {
        Self {
            code: s.code(),
            reason: s.reason(),
        }
    }
}

pub(crate) fn encode_status_head(
    status: StatusLine,
    headers: &[(&str, &str)],
) -> Result<Vec<u8>, ResponseError> {
    let has = |name: &str| headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name));
    if has("content-length") && has("transfer-encoding") {
        return Err(ResponseError(
            "Content-Length with Transfer-Encoding".to_owned(),
        ));
    }
    let mut out = format!("HTTP/1.1 {} {}\r\n", status.code, status.reason);
    for (n, v) in headers {
        let name_ok = !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        let value_ok = v.bytes().all(crate::message::is_field_text_ascii);
        if !name_ok || !value_ok {
            let (n, v) = (redact::name(n), redact::value(n, v, &[]));
            // The refused name may hold anything, a line break included.
            return Err(ResponseError(format!("{}: {v:?}", n.escape_debug())));
        }
        out.push_str(n);
        out.push_str(": ");
        out.push_str(v);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    Ok(out.into_bytes())
}
