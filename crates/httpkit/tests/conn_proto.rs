//! `conn.http10` (RFC 9112 section 9.3 paragraph 3, appendix C.2.2), `conn.upgrade` (RFC 9110
//! section 7.8, RFC 9931) and `conn.expect` (RFC 9110 section 10.1.1).
#![allow(missing_docs)]

mod conn_common;

use conn_common::{S, draining, feed_all, get, one, output, session, statuses};
use httpkit::CloseStage;

fn answer(mut s: S, request: &str) -> Vec<u8> {
    feed_all(&mut s, request.as_bytes());
    output(&mut s)
}

#[test]
fn conn_http10_keep_alive_is_honoured_and_every_response_is_length_delimited() {
    for (method, path, fields, status) in [
        ("GET", "/boot/a.efi", "", 200),
        ("HEAD", "/boot/a.efi", "", 200),
        ("GET", "/boot/a.efi", "Range: bytes=1-2\r\n", 206),
        ("GET", "/boot/a.efi", "Range: bytes=5000-\r\n", 416),
        ("GET", "/boot/a.efi", "If-None-Match: *\r\n", 304),
        ("GET", "/boot/a.efi", "If-Match: \"x\"\r\n", 412),
        ("GET", "/nope", "", 404),
    ] {
        for option in ["keep-alive", "Keep-Alive", "x, KEEP-ALIVE"] {
            let mut s = session();
            let request = format!(
                "{method} {path} HTTP/1.0\r\nConnection: {option}\r\nKeep-Alive: timeout=1\r\n\
                 {fields}\r\n"
            );
            feed_all(&mut s, request.as_bytes());
            let r = one(&mut s, method == "HEAD");
            assert_eq!(r.status, status);
            assert_eq!(r.header("connection"), Some("keep-alive"), "{status}");
            // The `Keep-Alive` field is neither obeyed nor sent.
            assert_eq!(r.header("keep-alive"), None);
            assert_eq!(r.header("transfer-encoding"), None);
            // 304 ends at its head (RFC 9112 section 6.3 item 1); the rest declare a length.
            assert_eq!(r.header("content-length").is_some(), status != 304);
            assert_eq!(s.close_stage(), CloseStage::Open, "{status}");
            feed_all(&mut s, b"GET /boot/a.efi HTTP/1.0\r\n\r\n");
            assert_eq!(statuses(&mut s), [200]);
        }
    }
}

#[test]
fn conn_http10_without_keep_alive_or_with_close_the_connection_closes() {
    for fields in [
        "",
        "Connection: close\r\n",
        "Connection: keep-alive, close\r\n",
        "Keep-Alive: timeout=5\r\n",
    ] {
        let mut s = session();
        let request = format!("GET /boot/a.efi HTTP/1.0\r\n{fields}\r\n");
        feed_all(&mut s, request.as_bytes());
        let r = one(&mut s, false);
        assert_eq!(r.header("connection"), Some("close"), "{fields}");
        assert!(s.should_close(), "{fields}");
    }
}

#[test]
fn conn_upgrade_is_ignored_and_nothing_switches() {
    let plain = "GET /boot/a.efi HTTP/1.1\r\nHost: h\r\n\r\n";
    for token in ["websocket", "h2c", "TLS/1.0", "HTTP/3.0", "a, b"] {
        for (mut s, connection) in [
            (session(), "upgrade"),
            (draining(), "Upgrade, HTTP2-Settings"),
        ] {
            let request = format!(
                "GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nConnection: {connection}\r\n\
                 Upgrade: {token}\r\n\r\n"
            );
            feed_all(&mut s, request.as_bytes());
            // Byte for byte the answer to the request without them: no 101, no `Upgrade`.
            assert_eq!(output(&mut s), answer(session(), plain), "{token}");
            assert_eq!(s.close_stage(), CloseStage::Open);
            feed_all(&mut s, &get("/boot/a.efi"));
            assert_eq!(statuses(&mut s), [200], "still HTTP/1.1");
        }
    }
    // HTTP/1.0: ignored all the same (RFC 9110 section 7.8 paragraph 14).
    let asked = "GET /boot/a.efi HTTP/1.0\r\nConnection: upgrade\r\nUpgrade: websocket\r\n\r\n";
    assert_eq!(
        answer(session(), asked),
        answer(session(), "GET /boot/a.efi HTTP/1.0\r\n\r\n")
    );
}

#[test]
fn conn_upgrade_with_100_continue_is_still_no_101() {
    let mut s = draining();
    feed_all(
        &mut s,
        b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nContent-Length: 2\r\nExpect: 100-continue\r\n\
          Connection: upgrade\r\nUpgrade: websocket\r\n\r\n",
    );
    assert_eq!(statuses(&mut s), [100]);
    feed_all(&mut s, b"ab");
    assert_eq!(statuses(&mut s), [200]);
}

#[test]
fn conn_upgrade_optimistic_bytes_after_it_are_read_as_http_and_refused() {
    // RFC 9931 section 6.1: TLS sent before the answer is not a request, nothing after it is one.
    let mut s = session();
    let mut wire =
        b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nConnection: upgrade\r\nUpgrade: TLS/1.0\r\n\r\n"
            .to_vec();
    wire.extend_from_slice(b"\x16\x03\x01\x00\x05\x01\x00\n");
    wire.extend_from_slice(&get("/boot/a.efi"));
    feed_all(&mut s, &wire);
    assert_eq!(statuses(&mut s), [200, 400]);
    assert!(s.should_close());
}

#[test]
fn conn_upgrade_connect_is_refused_and_closed() {
    // RFC 9931 section 8 asks this of proxies; this server, which tunnels nothing, does it anyway.
    for mut s in [session(), draining()] {
        let mut wire = b"CONNECT h:80 HTTP/1.1\r\nHost: h:80\r\n\r\n".to_vec();
        wire.extend_from_slice(&get("/boot/a.efi"));
        feed_all(&mut s, &wire);
        let r = one(&mut s, false);
        assert_eq!((r.status, r.header("connection")), (405, Some("close")));
        assert!(s.should_close());
    }
}

fn expecting(version: &str, expect: &str, length: usize) -> String {
    format!(
        "GET /boot/a.efi {version}\r\nHost: h\r\nContent-Length: {length}\r\n\
         Expect: {expect}\r\n\r\n"
    )
}

#[test]
fn conn_expect_under_drain_continue_then_the_answer_and_anything_else_is_417() {
    for expect in ["100-continue", "100-Continue", "100-continue, 100-continue"] {
        let mut s = draining();
        feed_all(&mut s, expecting("HTTP/1.1", expect, 2).as_bytes());
        assert_eq!(statuses(&mut s), [100], "{expect}");
        feed_all(&mut s, b"ab");
        assert_eq!(statuses(&mut s), [200], "{expect}");
    }
    for expect in ["x", "100-continue, x", "x=1"] {
        for length in [0, 2] {
            let mut s = draining();
            feed_all(&mut s, expecting("HTTP/1.1", expect, length).as_bytes());
            assert_eq!(statuses(&mut s), [417], "{expect} {length}");
        }
    }
}

#[test]
fn conn_expect_is_ignored_on_http10() {
    for expect in ["100-continue", "x"] {
        let mut s = draining();
        feed_all(&mut s, expecting("HTTP/1.0", expect, 2).as_bytes());
        assert!(!s.has_output(), "{expect}");
        feed_all(&mut s, b"ab");
        assert_eq!(statuses(&mut s), [200], "{expect}");
    }
}

/// Pins the default, which the row does not describe: RFC 9110 section 10.1.1 paragraph 5 makes 417
/// optional, and under `BodyPolicy::Refuse` `Expect` is not looked at.
#[test]
fn conn_expect_is_not_looked_at_by_default() {
    let mut s = session();
    feed_all(&mut s, expecting("HTTP/1.1", "x", 0).as_bytes());
    assert_eq!(statuses(&mut s), [200]);
}
