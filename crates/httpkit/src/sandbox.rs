//! Path sandbox: a pure function from the raw (still percent-encoded) path of a request target to
//! a [`SafePath`], or a reason for refusing it.
//!
//! The server never joins the result onto a directory itself; a [`crate::FileProvider`] receives
//! the already-validated segments. Everything that could escape a directory, or alias another
//! file on Windows, is refused rather than normalised, because a request-target the server
//! "corrects" and then serves is the shape of a filter bypass (RFC 9112 section 3.2, paragraph 4).
//!
//! Decoding follows RFC 3986 section 2.1 (percent-encoding) and is applied exactly once per
//! segment (RFC 3986 section 2.4: decoding twice misreads an already-decoded string), after the
//! path has been split on the *raw* `/` so an encoded slash can never become a separator.

use core::fmt;

/// Longest raw path accepted, in bytes.
pub const MAX_PATH_LEN: usize = 2048;
/// Most segments accepted.
pub const MAX_SEGMENTS: usize = 32;
/// Longest decoded segment accepted, in bytes.
pub const MAX_SEGMENT_LEN: usize = 255;

/// Why a path was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathError {
    /// The path does not start with `/`.
    NotAbsolute,
    /// The raw path is longer than [`MAX_PATH_LEN`].
    TooLong,
    /// More than [`MAX_SEGMENTS`] segments.
    TooManySegments,
    /// A decoded segment is longer than [`MAX_SEGMENT_LEN`].
    SegmentTooLong,
    /// An empty segment (`//`, or a trailing `/`).
    EmptySegment,
    /// A literal or `%00` NUL byte.
    Nul,
    /// A literal backslash.
    Backslash,
    /// `%2f` / `%2F` inside a segment.
    EncodedSlash,
    /// `%5c` / `%5C` inside a segment.
    EncodedBackslash,
    /// A `%` not followed by two hex digits.
    BadEscape,
    /// A decoded `%` (from `%25`): the path may be double-encoded.
    DoubleEncoding,
    /// A control character (raw or decoded), including DEL.
    Control,
    /// A non-ASCII byte, raw or decoded.
    NonAscii,
    /// A segment that is `.`, `..` or only dots.
    Traversal,
    /// A `:` in a segment: a drive letter (`C:`) or an NTFS alternate data stream.
    Colon,
    /// One of `< > " | ? *`, which Windows file systems reject.
    ForbiddenChar,
    /// A segment with a leading or trailing space or a trailing dot, which Windows drops.
    TrailingDotOrSpace,
    /// A Windows reserved device name (`CON`, `NUL`, `COM1`, `LPT1`, ...), with or without extension.
    ReservedName,
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "path refused: {self:?}")
    }
}

impl std::error::Error for PathError {}

/// A request path that passed the sandbox: decoded, ASCII, free of separators and traversal.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SafePath {
    segments: Vec<String>,
}

impl SafePath {
    /// The decoded segments, none of which is empty, dotted-only or contains a separator.
    #[must_use]
    pub fn segments(&self) -> &[String] {
        &self.segments
    }

    /// The path as `/a/b/c` (just `/` for no segments). Safe to log; not to join onto a directory
    /// without the provider's own containment check.
    #[must_use]
    pub fn to_url_path(&self) -> String {
        if self.segments.is_empty() {
            "/".to_owned()
        } else {
            let mut s = String::new();
            for seg in &self.segments {
                s.push('/');
                s.push_str(seg);
            }
            s
        }
    }

    /// The last segment, if any.
    #[must_use]
    pub fn file_name(&self) -> Option<&str> {
        self.segments.last().map(String::as_str)
    }
}

const RESERVED: &[&str] = &["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$"];

fn is_reserved_device(segment: &str) -> bool {
    let stem = segment
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ');
    let up = stem.to_ascii_uppercase();
    if RESERVED.contains(&up.as_str()) {
        return true;
    }
    for prefix in ["COM", "LPT"] {
        if let Some(rest) = up.strip_prefix(prefix) {
            if rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit() {
                return true;
            }
        }
    }
    false
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_segment(raw: &str) -> Result<String, PathError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut pos = 0;
    while pos < bytes.len() {
        let byte = bytes[pos];
        let value = if byte == b'%' {
            let hi = bytes.get(pos + 1).copied().and_then(hex);
            let lo = bytes.get(pos + 2).copied().and_then(hex);
            let (Some(hi), Some(lo)) = (hi, lo) else {
                return Err(PathError::BadEscape);
            };
            pos += 3;
            let value = (hi << 4) | lo;
            match value {
                0x00 => return Err(PathError::Nul),
                b'/' => return Err(PathError::EncodedSlash),
                b'\\' => return Err(PathError::EncodedBackslash),
                b'%' => return Err(PathError::DoubleEncoding),
                _ => value,
            }
        } else {
            pos += 1;
            byte
        };
        match value {
            0x00 => return Err(PathError::Nul),
            b'\\' => return Err(PathError::Backslash),
            0x01..=0x1f | 0x7f => return Err(PathError::Control),
            0x80..=0xff => return Err(PathError::NonAscii),
            b':' => return Err(PathError::Colon),
            b'<' | b'>' | b'"' | b'|' | b'?' | b'*' => return Err(PathError::ForbiddenChar),
            _ => out.push(value),
        }
    }
    // Every byte is ASCII by the match above.
    String::from_utf8(out).map_err(|_| PathError::NonAscii)
}

/// Validates the raw path component of a request target (no query, no fragment).
///
/// `/` alone is accepted and yields a path with no segments; whether that names a file is the
/// provider's decision.
///
/// # Errors
///
/// Returns the first [`PathError`] found; the caller should answer 400 and close.
pub fn sanitize_path(raw: &str) -> Result<SafePath, PathError> {
    if raw.len() > MAX_PATH_LEN {
        return Err(PathError::TooLong);
    }
    let Some(rest) = raw.strip_prefix('/') else {
        return Err(PathError::NotAbsolute);
    };
    if rest.is_empty() {
        return Ok(SafePath {
            segments: Vec::new(),
        });
    }
    let mut segments = Vec::new();
    for raw_seg in rest.split('/') {
        if raw_seg.is_empty() {
            return Err(PathError::EmptySegment);
        }
        if segments.len() >= MAX_SEGMENTS {
            return Err(PathError::TooManySegments);
        }
        let seg = decode_segment(raw_seg)?;
        if seg.len() > MAX_SEGMENT_LEN {
            return Err(PathError::SegmentTooLong);
        }
        if seg.bytes().all(|b| b == b'.') {
            return Err(PathError::Traversal);
        }
        if seg.starts_with(' ') || seg.ends_with(' ') || seg.ends_with('.') {
            return Err(PathError::TrailingDotOrSpace);
        }
        if is_reserved_device(&seg) {
            return Err(PathError::ReservedName);
        }
        segments.push(seg);
    }
    Ok(SafePath { segments })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain() {
        let p = sanitize_path("/boot/bootx64.efi").unwrap();
        assert_eq!(p.segments(), ["boot", "bootx64.efi"]);
        assert_eq!(p.to_url_path(), "/boot/bootx64.efi");
        assert_eq!(p.file_name(), Some("bootx64.efi"));
    }

    #[test]
    fn decodes_once() {
        assert_eq!(sanitize_path("/a%20b").unwrap().segments(), ["a b"]);
        assert_eq!(sanitize_path("/%41").unwrap().segments(), ["A"]);
    }
}
