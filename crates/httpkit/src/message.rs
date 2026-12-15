//! The byte classes of an HTTP/1.1 message that the server parser, the client and the chunked
//! decoder all ask about: `tchar`, token, and what a field value may hold. They are here so that
//! the three cannot drift apart. Nothing in this module is public.

/// `tchar` of RFC 9110 section 5.6.2 paragraph 2.
pub(crate) const fn is_tchar(b: u8) -> bool {
    matches!(
        b,
        b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`'
            | b'|' | b'~' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z'
    )
}

/// `token = 1*tchar`.
pub(crate) fn is_token(s: &[u8]) -> bool {
    !s.is_empty() && s.iter().all(|&b| is_tchar(b))
}

/// HTAB, SP, VCHAR or obs-text: the octets of a field value that a response from a peer may
/// hold. Everything from 0x80 up is obs-text; NUL, the other controls and DEL are not allowed.
pub(crate) const fn is_field_text(b: u8) -> bool {
    b == b'\t' || (b >= b' ' && b != 0x7F)
}

/// [`is_field_text`] without obs-text: HTAB, SP and VCHAR. This is what a value that this crate
/// reads from a request, or is given to send, may hold.
pub(crate) const fn is_field_text_ascii(b: u8) -> bool {
    b.is_ascii() && is_field_text(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_a_nonempty_run_of_tchar() {
        assert!(is_token(b"Content-Length"));
        assert!(is_token(b"!#$%&'*+-.^_`|~09azAZ"));
        assert!(!is_token(b""));
        assert!(!is_token(b"a b"));
        assert!(!is_token(b"a:b"));
        assert!(!is_token("\u{e9}".as_bytes()));
    }

    #[test]
    fn field_text_classes_differ_only_above_ascii() {
        for b in 0..=255u8 {
            let ascii = b == b'\t' || (0x20..0x7f).contains(&b);
            assert_eq!(is_field_text_ascii(b), ascii, "{b:#x}");
            assert_eq!(is_field_text(b), ascii || b >= 0x80, "{b:#x}");
        }
    }
}
