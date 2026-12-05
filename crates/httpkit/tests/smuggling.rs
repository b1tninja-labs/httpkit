//! Smuggling and injection corpus, run through the whole session: every hostile request must be
//! answered once with the expected status, the connection must be closed, and a second request
//! hidden behind it must never be answered.
#![allow(clippy::cast_possible_truncation, clippy::too_many_lines)] // test code: fixture sizes are tiny
mod common;

use common::{drive_whole, parse_responses};

const HIDDEN: &str = "GET /boot/a.efi HTTP/1.1\r\nHost: h\r\n\r\n";

fn check(name: &str, head: &str, want: u16) {
    let input = format!("{head}{HIDDEN}");
    let (out, closed) = drive_whole(input.as_bytes());
    let rs = parse_responses(&out, &[]);
    assert_eq!(
        rs.len(),
        1,
        "{name}: exactly one response, got {}",
        rs.len()
    );
    assert_eq!(rs[0].status, want, "{name}");
    assert!(closed, "{name}: must close");
    assert_eq!(rs[0].header("Connection"), Some("close"), "{name}");
}

#[test]
fn corpus() {
    let cases: &[(&str, &str, u16)] = &[
        (
            "CL.TE",
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n",
            400,
        ),
        (
            "TE.CL",
            "GET / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\nContent-Length: 4\r\n\r\n",
            400,
        ),
        (
            "TE chunked",
            "GET / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
            501,
        ),
        (
            "TE obfuscated case",
            "GET / HTTP/1.1\r\nHost: h\r\ntransfer-ENCODING: chunked\r\n\r\n",
            501,
        ),
        (
            "TE obfuscated trailing ws",
            "GET / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding : chunked\r\n\r\n",
            400,
        ),
        (
            "TE leading tab fold",
            "GET / HTTP/1.1\r\nHost: h\r\n\tTransfer-Encoding: chunked\r\n\r\n",
            400,
        ),
        (
            "TE xchunked",
            "GET / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: xchunked\r\n\r\n",
            501,
        ),
        (
            "TE with 1.0",
            "GET / HTTP/1.0\r\nTransfer-Encoding: chunked\r\n\r\n",
            400,
        ),
        (
            "CL dup differing",
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 0\r\nContent-Length: 40\r\n\r\n",
            400,
        ),
        (
            "CL list differing",
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 0, 40\r\n\r\n",
            400,
        ),
        (
            "CL body",
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 38\r\n\r\n",
            400,
        ),
        (
            "CL plus sign",
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: +0\r\n\r\n",
            400,
        ),
        (
            "CL hex",
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 0x0\r\n\r\n",
            400,
        ),
        (
            "CL overflow",
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 18446744073709551616\r\n\r\n",
            400,
        ),
        (
            "obs-fold continuation of Host",
            "GET / HTTP/1.1\r\nHost: h\r\n evil\r\n\r\n",
            400,
        ),
        (
            "space after request line",
            "GET / HTTP/1.1\r\n Host: h\r\n\r\n",
            400,
        ),
        ("bare LF line ends", "GET / HTTP/1.1\nHost: h\n\n", 400),
        (
            "bare LF mid-head",
            "GET / HTTP/1.1\r\nHost: h\nX: y\r\n\r\n",
            400,
        ),
        (
            "bare CR in value",
            "GET / HTTP/1.1\r\nHost: h\r\nX: a\rGET /evil HTTP/1.1\r\n\r\n",
            400,
        ),
        (
            "CRLF in target via raw bytes",
            "GET /a\r\nX: y HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "NUL in value",
            "GET / HTTP/1.1\r\nHost: h\r\nX: a\u{0}b\r\n\r\n",
            400,
        ),
        (
            "NUL in target",
            "GET /a\u{0}b HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "encoded CRLF in target is data not a break",
            "GET /a%0d%0aX:%20y HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "duplicate Host",
            "GET / HTTP/1.1\r\nHost: h\r\nHost: evil\r\n\r\n",
            400,
        ),
        ("Host with CR", "GET / HTTP/1.1\r\nHost: h\rX\r\n\r\n", 400),
        ("Host userinfo", "GET / HTTP/1.1\r\nHost: u@h\r\n\r\n", 400),
        (
            "absolute-form userinfo",
            "GET http://u@h/ HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        ("HTTP/0.9 style", "GET /\r\n\r\n", 400),
        (
            "request line with 2 spaces",
            "GET  / HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "request line with tab",
            "GET\t/ HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "absolute-form with space in path",
            "GET /a b HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "method with control",
            "G\u{1}T / HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "two leading empty lines",
            "\r\n\r\nGET / HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        ("unknown version", "GET / HTTP/1.9\r\nHost: h\r\n\r\n", 505),
        (
            "POST with body",
            "POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 37\r\n\r\n",
            405,
        ),
        ("CONNECT", "CONNECT h:80 HTTP/1.1\r\nHost: h\r\n\r\n", 405),
    ];
    for (name, head, want) in cases {
        check(name, head, *want);
    }
}

#[test]
fn leading_blank_line_is_tolerated_once() {
    let (out, _) = drive_whole(b"\r\nGET /boot/a.efi HTTP/1.1\r\nHost: h\r\n\r\n");
    assert_eq!(parse_responses(&out, &[])[0].status, 200);
}

#[test]
fn upgrade_header_is_ignored_not_honoured() {
    let (out, _) = drive_whole(
        b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
    );
    let r = &parse_responses(&out, &[])[0];
    assert_eq!(r.status, 200);
    assert!(r.header("Upgrade").is_none());
    assert!(r.header("Connection").is_none());
}

#[test]
fn response_never_reflects_request_bytes() {
    // A hostile path must not appear in any response header.
    let (out, _) = drive_whole(b"GET /..%0d%0aSet-Cookie:x HTTP/1.1\r\nHost: h\r\n\r\n");
    let text = String::from_utf8_lossy(&out);
    assert!(!text.contains("Set-Cookie"), "{text}");
}

#[test]
fn expect_continue_is_not_answered_with_100() {
    // No body is ever read, so 100-continue would be a lie; the GET is simply answered.
    let (out, _) =
        drive_whole(b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nExpect: 100-continue\r\n\r\n");
    let rs = parse_responses(&out, &[]);
    assert_eq!(rs.len(), 1);
    assert_eq!(rs[0].status, 200);
}
