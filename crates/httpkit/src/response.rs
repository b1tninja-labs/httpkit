//! Response status lines and heads. Bodies are the session's business.

use core::fmt;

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
/// never split the response (RFC 9112 section 11.1).
///
/// # Errors
///
/// Returns [`ResponseError`] on an unsafe name or value.
pub fn encode_head(status: Status, headers: &[(&str, &str)]) -> Result<Vec<u8>, ResponseError> {
    let mut out = format!("HTTP/1.1 {} {}\r\n", status.code(), status.reason());
    for (n, v) in headers {
        let name_ok = !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        let value_ok = v.bytes().all(|b| b == b'\t' || (0x20..0x7f).contains(&b));
        if !name_ok || !value_ok {
            return Err(ResponseError(format!("{n}: {v:?}")));
        }
        out.push_str(n);
        out.push_str(": ");
        out.push_str(v);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    Ok(out.into_bytes())
}
