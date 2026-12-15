//! `conn.error-close`: every framing error is answered with a fixed response and closes; another
//! error leaves the connection usable only once the request was read and framed (RFC 9112 section
//! 6.3 items 4 and 5, section 9.3 paragraph 7).
#![allow(missing_docs)]

mod conn_common;

use conn_common::{
    S, draining, feed_all, files, get, no_limits, output, parse_responses, secs, session, statuses,
};
use httpkit::{CloseStage, Config, Limits, Session};

/// Sends `bad` with a good request behind it; returns the one response to `bad`.
fn refused(mut s: S, bad: &[u8]) -> Vec<u8> {
    let name = String::from_utf8_lossy(bad).into_owned();
    feed_all(&mut s, &[bad, &get("/boot/a.efi")].concat());
    let out = output(&mut s);
    let all = parse_responses(&out, &[bad.starts_with(b"HEAD ")]);
    assert_eq!(all.len(), 1, "{name}");
    assert_eq!(all[0].header("connection"), Some("close"), "{name}");
    assert!(s.should_close(), "{name}");
    assert_ne!(s.close_stage(), CloseStage::Open, "{name}");
    feed_all(&mut s, &get("/boot/a.efi"));
    assert_eq!(output(&mut s), b"", "{name}");
    out
}

/// The exact bytes of a refusal: nothing of the request is in them.
fn fixed(status: &str, extra: &str) -> Vec<u8> {
    let text = format!("{status}\n");
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=us-ascii\r\n\
         Content-Length: {}\r\n{extra}Connection: close\r\n\r\n{text}",
        text.len()
    )
    .into_bytes()
}

const BAD: &str = "400 Bad Request";

fn request(fields: &str, body: &str) -> Vec<u8> {
    format!("GET /boot/a.efi HTTP/1.1\r\nHost: h\r\n{fields}\r\n{body}").into_bytes()
}

#[test]
fn conn_error_close_every_head_error_is_the_fixed_response_and_closes() {
    let cases: Vec<(Vec<u8>, &str, &str)> = vec![
        (b"GET  /x HTTP/1.1\r\nHost: h\r\n\r\n".to_vec(), BAD, ""),
        (b"GET /x HTTP/1.1\nHost: h\n\n".to_vec(), BAD, ""),
        (b"GET /x HTTP/1.1\r\n\r\n".to_vec(), BAD, ""),
        (
            b"GET /%2e%2e/x HTTP/1.1\r\nHost: h\r\n\r\n".to_vec(),
            BAD,
            "",
        ),
        (request(" folded\r\n", ""), BAD, ""),
        (request("A : b\r\n", ""), BAD, ""),
        (request("A: \u{7f}\r\n", ""), BAD, ""),
        (request("Content-Length: x\r\n", ""), BAD, ""),
        (
            request("Content-Length: 1\r\nContent-Length: 2\r\n", ""),
            BAD,
            "",
        ),
        (
            request("Content-Length: 1\r\nTransfer-Encoding: chunked\r\n", ""),
            BAD,
            "",
        ),
        (request("Transfer-Encoding: chunked, gzip\r\n", ""), BAD, ""),
        (
            b"GET /x HTTP/2.0\r\nHost: h\r\n\r\n".to_vec(),
            "505 HTTP Version Not Supported",
            "",
        ),
        (
            b"MOVE /x HTTP/1.1\r\nHost: h\r\n\r\n".to_vec(),
            "501 Not Implemented",
            "",
        ),
        (
            b"POST /x HTTP/1.1\r\nHost: h\r\n\r\n".to_vec(),
            "405 Method Not Allowed",
            "Allow: GET, HEAD, OPTIONS\r\n",
        ),
        (
            request(&"A: b\r\n".repeat(64), ""),
            "431 Request Header Fields Too Large",
            "",
        ),
        (
            format!("GET /{} HTTP/1.1\r\nHost: h\r\n\r\n", "a".repeat(9000)).into_bytes(),
            "414 URI Too Long",
            "",
        ),
    ];
    for (bad, status, extra) in cases {
        for s in [session(), draining()] {
            assert_eq!(refused(s, &bad), fixed(status, extra), "{status}");
        }
    }
}

#[test]
fn conn_error_close_content_that_is_refused_or_misframed_closes() {
    let chunked = "Transfer-Encoding: chunked\r\n";
    // Refused outright by default.
    let cl = request("Content-Length: 3\r\n", "abc");
    assert_eq!(refused(session(), &cl), fixed(BAD, ""));
    let te = request(chunked, "0\r\n\r\n");
    assert_eq!(refused(session(), &te), fixed("501 Not Implemented", ""));
    // Read, but broken or over a limit.
    for (fields, body, status) in [
        (chunked, "zz\r\n", BAD),
        (chunked, "1\r\nab\r\n", BAD),
        (chunked, "0\r\nbad trailer\r\n\r\n", BAD),
        (chunked, "fffffff\r\n", "413 Content Too Large"),
        ("Content-Length: 99999999\r\n", "", "413 Content Too Large"),
        (
            "Transfer-Encoding: gzip, chunked\r\n",
            "",
            "501 Not Implemented",
        ),
        (
            "Transfer-Encoding: chunked\r\nContent-Length: 1\r\n",
            "",
            BAD,
        ),
    ] {
        let bad = request(fields, body);
        assert_eq!(
            refused(draining(), &bad),
            fixed(status, ""),
            "{fields}{body}"
        );
    }
}

#[test]
fn conn_error_close_a_request_that_times_out_closes() {
    let mut s = session();
    let mut t = no_limits();
    t.head = Some(secs(1));
    s.set_timeouts(t);
    feed_all(&mut s, b"GET /x");
    s.on_time(secs(0));
    s.on_time(secs(1));
    assert_eq!(output(&mut s), fixed("408 Request Timeout", ""));
    assert!(s.should_close());
}

#[test]
fn conn_error_close_other_errors_keep_a_connection_whose_request_was_read() {
    for (request_fields, path, status) in [
        ("", "/nope", 404),
        ("If-Match: \"x\"\r\n", "/boot/a.efi", 412),
        ("Range: bytes=5000-\r\n", "/boot/a.efi", 416),
    ] {
        let mut s = session();
        let first = format!("GET {path} HTTP/1.1\r\nHost: h\r\n{request_fields}\r\n");
        feed_all(&mut s, &[first.as_bytes(), &get("/boot/a.efi")].concat());
        assert_eq!(statuses(&mut s), [status, 200]);
    }
    // 417 on a request without content.
    let mut s = draining();
    feed_all(&mut s, &request("Expect: x\r\n", ""));
    feed_all(&mut s, &get("/boot/a.efi"));
    assert_eq!(statuses(&mut s), [417, 200]);
}

#[test]
fn conn_error_close_an_error_is_not_answered_on_a_reused_connection_before_the_content() {
    // The 404 waits for the content, so the content is never read as the next request.
    let mut s = draining();
    let content = get("/boot/a.efi");
    let head = format!(
        "GET /nope HTTP/1.1\r\nHost: h\r\nContent-Length: {}\r\n\r\n",
        content.len()
    );
    feed_all(&mut s, head.as_bytes());
    assert!(!s.has_output());
    feed_all(&mut s, &content);
    assert_eq!(statuses(&mut s), [404]);
    assert_eq!(s.close_stage(), CloseStage::Open);
}

#[test]
fn conn_error_close_an_error_with_unread_content_closes() {
    // 417 with content still to come.
    let bad = request("Expect: x\r\nContent-Length: 3\r\n", "abc");
    assert_eq!(
        refused(draining(), &bad),
        fixed("417 Expectation Failed", "")
    );
}

#[test]
fn conn_error_close_a_head_that_overflows_the_buffer_is_closed() {
    let limits = Limits {
        max_head: 64,
        ..Limits::default()
    };
    let cfg = Config {
        limits,
        ..Config::default()
    };
    let mut s = Session::new(files(), cfg);
    let bad = request(&"A: b\r\n".repeat(20), "");
    assert!(s.feed(&bad) < bad.len());
    assert_eq!(
        output(&mut s),
        fixed("431 Request Header Fields Too Large", "")
    );
    assert!(s.should_close());
}
