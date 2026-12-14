//! `conn.tls.refused`: a `ClientHello` on the plaintext port (RFC 9846 section 5.1: content type
//! `handshake(22)`).
#![allow(missing_docs)]

mod conn_common;

use conn_common::{S, draining, feed_all, get, output, session, statuses};
use httpkit::{CloseReason, CloseStage};

/// A record header, then bytes that would otherwise make a bare LF and a whole request.
const HELLO: &[u8] = b"\x16\x03\x01\x00\x2a\x01\x00\n GET /boot/a.efi HTTP/1.1\r\nHost: h\r\n\r\n";

fn assert_refused(s: &mut S) {
    assert!(!s.has_output());
    assert_eq!(output(s), b"");
    assert!(s.should_close());
    assert_eq!(s.close_stage(), CloseStage::Close);
    assert_eq!(s.close_reason(), Some(CloseReason::TlsOnPlainPort));
    assert_eq!(s.next_deadline(), None);
}

#[test]
fn conn_tls_refused_a_client_hello_is_closed_without_parsing_or_answering() {
    for mut s in [session(), draining()] {
        feed_all(&mut s, HELLO);
        assert_refused(&mut s);
        // Nothing that follows is looked at either.
        feed_all(&mut s, &get("/boot/a.efi"));
        assert_refused(&mut s);
    }
}

#[test]
fn conn_tls_refused_the_first_octet_alone_is_enough() {
    let mut s = session();
    // Reading nothing is not reading the first octet.
    feed_all(&mut s, b"");
    assert_eq!(s.close_stage(), CloseStage::Open);
    feed_all(&mut s, &[22]);
    assert_refused(&mut s);
}

#[test]
fn conn_tls_refused_only_the_first_octet_of_the_connection_counts() {
    // After a request.
    let mut s = session();
    feed_all(&mut s, &get("/boot/a.efi"));
    assert_eq!(statuses(&mut s), [200]);
    feed_all(&mut s, b"\x16\x03\x01\r\n\r\n");
    assert_eq!(statuses(&mut s), [400]);
    assert_eq!(s.close_reason(), None);
    // After the one empty line that is ignored.
    let mut s = session();
    feed_all(&mut s, b"\r\n\x16\x03\x01\r\n\r\n");
    assert_eq!(statuses(&mut s), [400]);
    assert_eq!(s.close_reason(), None);
}

#[test]
fn conn_tls_refused_other_first_octets_are_answered_as_http() {
    for first in [0u8, 20, 21, 23, 0x80] {
        let mut s = session();
        feed_all(&mut s, &[&[first][..], b" x\r\n\r\n"].concat());
        assert_eq!(statuses(&mut s), [400], "{first}");
        assert_eq!(s.close_reason(), None, "{first}");
    }
}
