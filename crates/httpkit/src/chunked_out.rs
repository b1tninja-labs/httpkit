//! The chunked transfer coding, encoder side, for responses.
//!
//! RFC 9112 section 7.1 paragraph 2:
//!
//! ```text
//! chunked-body = *chunk last-chunk trailer-section CRLF
//! chunk        = chunk-size [ chunk-ext ] CRLF chunk-data CRLF
//! chunk-size   = 1*HEXDIG
//! last-chunk   = 1*("0") [ chunk-ext ] CRLF
//! chunk-data   = 1*OCTET
//! ```
//!
//! This module writes exactly that, with no chunk extensions (paragraph 6 of 7.1 says the coding
//! defines no parameters; 7.1.1 makes extensions optional) and no trailer section, so the body
//! ends `0\r\n\r\n`.
//!
//! The encoder keeps no state about the request or the status. Whether a response may carry a
//! body at all is the caller's decision: RFC 9112 section 6.3 paragraph 2 item 1 says a response
//! to `HEAD` and any `1xx`, `204` or `304` ends at the first empty line after the fields, and
//! section 6.1 paragraph 10 forbids `Transfer-Encoding` on `1xx` and `204`. The caller must not
//! call anything here for those responses, and must not send `Content-Length` together with
//! `Transfer-Encoding` (RFC 9112 section 6.2 paragraph 2).

use crate::request::Version;

/// How a response of unknown length is delimited. See [`framing_for_unknown_length`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    /// Send `Transfer-Encoding: chunked` and use [`encode_chunk`] and [`encode_last_chunk`].
    Chunked,
    /// Send no `Transfer-Encoding` and no `Content-Length`, write the body raw, and close the
    /// connection at its end; the caller must also send `Connection: close`.
    CloseDelimited,
}

/// The framing for a response whose length is not known before the head is sent.
///
/// RFC 9112 section 6.1 paragraph 13: a server MUST NOT send `Transfer-Encoding` unless the
/// request indicates HTTP/1.1 (or later minor revisions); so an HTTP/1.0 request gets a
/// close-delimited body (section 6.3 paragraph 2 item 8), although paragraph 3 of 6.3 says a
/// server SHOULD prefer length- or chunk-delimited messages "whenever possible": when the length
/// is known, send `Content-Length` and do not call this.
///
/// This does not look at the method or status; see the module documentation.
#[must_use]
pub fn framing_for_unknown_length(request_version: Version) -> Framing {
    match request_version {
        Version::Http11 => Framing::Chunked,
        Version::Http10 => Framing::CloseDelimited,
    }
}

/// Appends one chunk of `data` to `out` and returns the number of octets appended.
///
/// The form is `chunk-size CRLF chunk-data CRLF` with `chunk-size` in lowercase hexadecimal and no
/// leading zeros (RFC 9112 section 7.1 paragraph 2; `HEXDIG` is case-insensitive in ABNF, and
/// lowercase is this crate's choice). Empty `data` appends nothing and returns 0: a chunk of size
/// zero is the `last-chunk`, which ends the body (section 7.1 paragraph 3), so an empty write must
/// never become one. Use [`encode_last_chunk`] to finish.
pub fn encode_chunk(data: &[u8], out: &mut Vec<u8>) -> usize {
    if data.is_empty() {
        return 0;
    }
    let before = out.len();
    let size = format!("{:x}", data.len());
    out.extend_from_slice(size.as_bytes());
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(data);
    out.extend_from_slice(b"\r\n");
    out.len().saturating_sub(before)
}

/// Appends the `last-chunk` and the empty line that ends a body with no trailer section:
/// `0\r\n\r\n` (RFC 9112 section 7.1 paragraph 2, with `trailer-section` empty). Returns the
/// number of octets appended.
pub fn encode_last_chunk(out: &mut Vec<u8>) -> usize {
    const LAST: &[u8] = b"0\r\n\r\n";
    out.extend_from_slice(LAST);
    LAST.len()
}
