//! Hostile input, part two: request smuggling, header and target abuse, through the session.
//!
//! Each case is followed by a hidden second request. A refused request must be answered exactly
//! once, with `Connection: close`, and the hidden one never (RFC 9112 section 11.2: a server that
//! cannot trust the framing must close; section 9.3 paragraph 7: the remaining data on a persistent
//! connection would be misinterpreted as the next request).
#![allow(clippy::cast_possible_truncation, clippy::too_many_lines)] // test code: fixture sizes are tiny
mod common;
mod hostile_common;

use common::parse_responses;
use hostile_common::{run_one_shot, statuses};
use std::fmt::Write as _;

const HIDDEN: &str = "GET /x HTTP/1.1\r\nHost: h\r\n\r\n";

fn refused(name: &str, head: &str, want: u16) {
    let input = format!("{head}{HIDDEN}");
    let r = run_one_shot(input.as_bytes());
    let codes = statuses(&r.out);
    assert_eq!(codes, [want], "{name}");
    assert!(r.closed, "{name}: must close");
    let text = String::from_utf8_lossy(&r.out);
    assert!(text.contains("\r\nConnection: close\r\n"), "{name}");
}

#[test]
fn framing_ambiguity_is_refused_and_nothing_behind_it_is_answered() {
    let cases: &[(&str, &str, u16)] = &[
        // RFC 9112 section 6.1 (paragraph 15) and 6.3 item 3: both Transfer-Encoding and
        // Content-Length is an error that should close the connection.
        (
            "CL.TE zero",
            "GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 0\r\nTransfer-Encoding: chunked\r\n\r\n",
            400,
        ),
        (
            "TE.CL zero",
            "GET /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\nContent-Length: 0\r\n\r\n",
            400,
        ),
        (
            "TE identity",
            "GET /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: identity\r\n\r\n",
            400,
        ),
        (
            "TE empty value",
            "GET /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding:\r\n\r\n",
            400,
        ),
        (
            "TE twice",
            "GET /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n\r\n",
            400,
        ),
        (
            "TE list",
            "GET /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: gzip, chunked\r\n\r\n",
            501,
        ),
        (
            "TE plus CL on 1.0",
            "GET /x HTTP/1.0\r\nContent-Length: 0\r\nTransfer-Encoding: chunked\r\n\r\n",
            400,
        ),
        (
            "TE value with vertical tab",
            "GET /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: \u{b}chunked\r\n\r\n",
            400,
        ),
        (
            "TE name with NUL",
            "GET /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding\u{0}: chunked\r\n\r\n",
            400,
        ),
        (
            "TE name with trailing tab",
            "GET /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding\t: chunked\r\n\r\n",
            400,
        ),
        (
            "TE name with 8-bit byte",
            "GET /x HTTP/1.1\r\nHost: h\r\nTransfer-Encodin\u{e9}: chunked\r\n\r\n",
            400,
        ),
        // RFC 9112 section 6.3 item 5: repeated Content-Length must be identical or be refused.
        (
            "CL 1 then 1",
            "GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\n",
            400,
        ),
        (
            "CL 0 then 00 then 1",
            "GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 0\r\nContent-Length: 00\r\nContent-Length: 1\r\n\r\n",
            400,
        ),
        (
            "CL with space before colon",
            "GET /x HTTP/1.1\r\nHost: h\r\nContent-Length : 0\r\n\r\n",
            400,
        ),
        (
            "CL with leading vertical tab",
            "GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: \u{b}0\r\n\r\n",
            400,
        ),
        (
            "CL comma only",
            "GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: ,\r\n\r\n",
            400,
        ),
        (
            "CL trailing comma",
            "GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 0,\r\n\r\n",
            400,
        ),
        (
            "CL unicode digit",
            "GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: \u{663}\r\n\r\n",
            400,
        ),
        (
            "CL huge",
            "GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 340282366920938463463374607431768211456\r\n\r\n",
            400,
        ),
        (
            "CL 1 on HEAD",
            "HEAD /x HTTP/1.1\r\nHost: h\r\nContent-Length: 1\r\n\r\n",
            400,
        ),
        // RFC 9112 section 2.2 paragraph 3 and 5.2: no repair of folded lines or bare CR.
        (
            "obs-fold after CL",
            "GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 0\r\n  \r\n\r\n",
            400,
        ),
        (
            "obs-fold HTAB",
            "GET /x HTTP/1.1\r\nHost: h\r\nX: a\r\n\tb\r\n\r\n",
            400,
        ),
        (
            "fold as first field line",
            "GET /x HTTP/1.1\r\n\tHost: h\r\n\r\n",
            400,
        ),
        (
            "bare LF line",
            "GET /x HTTP/1.1\r\nHost: h\nContent-Length: 0\r\n\r\n",
            400,
        ),
        ("bare LF head end", "GET /x HTTP/1.1\r\nHost: h\n\n", 400),
        ("LF CRLF head end", "GET /x HTTP/1.1\r\nHost: h\n\r\n", 400),
        ("CR CR LF", "GET /x HTTP/1.1\r\nHost: h\r\r\n\r\n", 400),
        (
            "CR alone ends a line",
            "GET /x HTTP/1.1\rHost: h\r\n\r\n",
            400,
        ),
        (
            "CR inside the request line",
            "GET /x\rHTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        // RFC 9112 section 5.1: whitespace between name and colon: 400.
        (
            "space before colon",
            "GET /x HTTP/1.1\r\nHost : h\r\n\r\n",
            400,
        ),
        (
            "tab before colon",
            "GET /x HTTP/1.1\r\nHost\t: h\r\n\r\n",
            400,
        ),
        (
            "colon first",
            "GET /x HTTP/1.1\r\nHost: h\r\n:\r\n\r\n",
            400,
        ),
        (
            "no colon",
            "GET /x HTTP/1.1\r\nHost: h\r\nGarbage\r\n\r\n",
            400,
        ),
        // NUL, controls and non-ASCII anywhere.
        (
            "NUL in method",
            "G\u{0}T /x HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "NUL in version",
            "GET /x HTTP/1.1\u{0}\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "NUL in host",
            "GET /x HTTP/1.1\r\nHost: h\u{0}\r\n\r\n",
            400,
        ),
        ("NUL in uri", "GET /x\u{0} HTTP/1.1\r\nHost: h\r\n\r\n", 400),
        (
            "ESC in value",
            "GET /x HTTP/1.1\r\nHost: h\r\nX: \u{1b}[2J\r\n\r\n",
            400,
        ),
        (
            "DEL in name",
            "GET /x HTTP/1.1\r\nHo\u{7f}st: h\r\n\r\n",
            400,
        ),
        (
            "utf-8 in uri",
            "GET /caf\u{e9} HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "utf-8 in host",
            "GET /x HTTP/1.1\r\nHost: caf\u{e9}\r\n\r\n",
            400,
        ),
        (
            "utf-8 in query",
            "GET /x?q=\u{e9} HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "utf-8 in method",
            "G\u{e9}T /x HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        // RFC 9112 section 3.2: exactly one Host in HTTP/1.1.
        ("Host missing", "GET /x HTTP/1.1\r\n\r\n", 400),
        (
            "Host twice, same",
            "GET /x HTTP/1.1\r\nHost: h\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "Host twice, case differs",
            "GET /x HTTP/1.1\r\nHost: h\r\nhOsT: g\r\n\r\n",
            400,
        ),
        (
            "Host with path",
            "GET /x HTTP/1.1\r\nHost: h/evil\r\n\r\n",
            400,
        ),
        (
            "Host with userinfo",
            "GET /x HTTP/1.1\r\nHost: u@h\r\n\r\n",
            400,
        ),
        (
            "Host with CRLF smuggled by encoding",
            "GET /x HTTP/1.1\r\nHost: h%0d%0aX\r\n\r\n",
            400,
        ),
        (
            "Host port overflow",
            "GET /x HTTP/1.1\r\nHost: h:65536\r\n\r\n",
            400,
        ),
        (
            "Host comma list",
            "GET /x HTTP/1.1\r\nHost: h, g\r\n\r\n",
            400,
        ),
        // Request line shapes.
        ("two spaces", "GET  /x HTTP/1.1\r\nHost: h\r\n\r\n", 400),
        (
            "tab separators",
            "GET\t/x\tHTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        ("leading space", " GET /x HTTP/1.1\r\nHost: h\r\n\r\n", 400),
        ("trailing space", "GET /x HTTP/1.1 \r\nHost: h\r\n\r\n", 400),
        (
            "lowercase method",
            "get /x HTTP/1.1\r\nHost: h\r\n\r\n",
            501,
        ),
        (
            "lowercase version",
            "GET /x http/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        ("version 1.1.1", "GET /x HTTP/1.1.1\r\nHost: h\r\n\r\n", 400),
        (
            "version without minor",
            "GET /x HTTP/1\r\nHost: h\r\n\r\n",
            400,
        ),
        ("HTTP/0.9 simple request", "GET /x\r\n\r\n", 400),
        ("HTTP/2 preface", "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n", 501),
        (
            "TLS ClientHello",
            "\u{16}\u{3}\u{1}\u{2}\u{0}\u{1}\u{0}\u{1}\u{fc}\u{3}\u{3}\r\n\r\n",
            400,
        ),
        (
            "method CONNECT authority-form",
            "CONNECT h:80 HTTP/1.1\r\nHost: h:80\r\n\r\n",
            405,
        ),
        (
            "OPTIONS asterisk-form",
            "OPTIONS * HTTP/1.1\r\nHost: h\r\n\r\n",
            405,
        ),
        (
            "GET asterisk-form",
            "GET * HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "GET authority-form",
            "GET h:80 HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "GET https absolute-form",
            "GET https://h/x HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "GET absolute-form no slash after userinfo",
            "GET http://u:p@h/x HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "GET absolute-form empty host",
            "GET http:///x HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "GET absolute-form scheme only",
            "GET http:// HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "GET absolute-form bad port",
            "GET http://h:99999/x HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "GET absolute-form with fragment",
            "GET http://h/x#f HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "GET scheme-relative",
            "GET //h/x HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "GET backslash",
            "GET /boot\\a.efi HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
        ),
        (
            "Expect 100 with CL",
            "GET /x HTTP/1.1\r\nHost: h\r\nExpect: 100-continue\r\nContent-Length: 5\r\n\r\n",
            400,
        ),
    ];
    for (name, head, want) in cases {
        refused(name, head, *want);
    }
}

#[test]
fn target_abuse_is_never_served_and_never_reaches_the_file_system() {
    // RFC 3986 section 5.2.4 removes dot segments; this server instead refuses them, because a
    // path that is "corrected" and then served is a filter bypass (RFC 9112 section 3.2.1 note on
    // reconstruction). Each target below would resolve to the served file /x if normalised.
    let targets = [
        "/./x",
        "/../x",
        "/a/../x",
        "/boot/../x",
        "/%2e/x",
        "/%2E%2E/x",
        "/.%2e/x",
        "/%2e./x",
        "/a/%2e%2e/x",
        "/boot%2f..%2fx",
        "/boot%2F..%2Fx",
        "/boot/%2e%2e%2fx",
        "/..%2fx",
        "/..%5cx",
        "/..%5Cx",
        "/boot%5c..%5cx",
        "/boot\\..\\x",
        "/x/",
        "//x",
        "///x",
        "/x%00",
        "/x%00.txt",
        "/%00x",
        "/x%2",
        "/x%",
        "/x%g0",
        "/x%0g",
        "/x%%32",
        "/%252e%252e/x",
        "/x%252f",
        "/x%25",
        "/x::$DATA",
        "/x%3a%3a%24DATA",
        "/c:/x",
        "/C%3A/x",
        "/x.",
        "/x%2e",
        "/x%20",
        "/%20x",
        "/CON",
        "/nul.txt",
        "/boot/aux.efi",
        "/x?../",
        "/x%3f",
        "/x%2a",
        "/x%3c",
        "/%7f",
        "/%01",
        "/%0d%0a",
        "/%ff",
        "/%c3%a9",
        "/%e2%80%ae",
    ];
    for t in targets {
        let input = format!("GET {t} HTTP/1.1\r\nHost: h\r\n\r\n{HIDDEN}");
        let r = run_one_shot(input.as_bytes());
        let codes = statuses(&r.out);
        // `/x?../` is a valid request for /x with a query: the query never reaches the lookup.
        if t == "/x?../" {
            assert_eq!(codes, [200, 200], "{t}");
            continue;
        }
        // `%0d%0a`, `%7f` ... are refused at the sandbox with 400, and everything refused closes.
        assert_eq!(codes, [400], "{t}: {:?}", String::from_utf8_lossy(&r.out));
        assert!(r.closed, "{t}");
    }
}

#[test]
fn query_and_absolute_form_resolve_to_the_same_single_file() {
    // RFC 9112 section 3.2.2: an absolute-form target is the request URI; the path is still
    // sandboxed and the query is ignored for file selection.
    let want = {
        let r = run_one_shot(b"GET /x HTTP/1.1\r\nHost: h\r\n\r\n");
        r.out
    };
    for t in [
        "/x?",
        "/x?a=b",
        "/x?%2e%2e/",
        "/x?../../etc/passwd",
        "http://h/x",
        "http://other.example:81/x?q",
        "HTTP://[::1]:80/x",
        "hTtP://1.2.3.4/x",
    ] {
        let r = run_one_shot(format!("GET {t} HTTP/1.1\r\nHost: h\r\n\r\n").as_bytes());
        assert_eq!(r.out, want, "{t}");
        assert!(!r.closed);
    }
    // And an absolute-form path is sandboxed exactly like an origin-form one.
    for t in [
        "http://h/../x",
        "http://h/%2e%2e/x",
        "http://h//x",
        "http://h/a%2fb",
    ] {
        let r = run_one_shot(format!("GET {t} HTTP/1.1\r\nHost: h\r\n\r\n{HIDDEN}").as_bytes());
        assert_eq!(statuses(&r.out), [400], "{t}");
        assert!(r.closed);
    }
}

#[test]
fn http_1_0_requests_get_sane_framing() {
    // RFC 9112 section 9.3 paragraph 3: HTTP/1.0 closes unless keep-alive is asked for.
    let r = run_one_shot(b"GET /x HTTP/1.0\r\n\r\nGET /x HTTP/1.0\r\n\r\n");
    assert_eq!(statuses(&r.out), [200]);
    assert!(r.closed);
    let r =
        run_one_shot(b"GET /x HTTP/1.0\r\nConnection: keep-alive\r\n\r\nGET /x HTTP/1.0\r\n\r\n");
    assert_eq!(statuses(&r.out), [200, 200]);
    assert!(r.closed, "second request had no keep-alive");
}

#[test]
fn http_1_0_keep_alive_is_confirmed_on_every_persistent_answer() {
    // RFC 9112 section 9.3 paragraph 6: an HTTP/1.0 client treats a response without a
    // "keep-alive" connection option as the end of the connection, so a server that keeps the
    // connection open must say so on every response, a 404 included.
    for target in ["/x", "/missing", "/boot/a.efi"] {
        let input = format!("GET {target} HTTP/1.0\r\nConnection: keep-alive\r\n\r\n");
        let r = run_one_shot(input.as_bytes());
        assert!(!r.closed, "{target}: stays open");
        let resp = &parse_responses(&r.out, &[])[0];
        assert_eq!(resp.header("Connection"), Some("keep-alive"), "{target}");
    }
}

#[test]
fn error_responses_to_head_carry_no_content() {
    // RFC 9110 section 9.3.2 paragraph 1: the server MUST NOT send content in the response to HEAD.
    // That holds for error responses too, including the ones produced before the head is parsed.
    let heads = [
        "HEAD /x HTTP/1.1\r\nHost: h\r\nContent-Length: 4\r\n\r\n",
        "HEAD /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n",
        "HEAD /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\nContent-Length: 0\r\n\r\n",
        "HEAD /x HTTP/1.1\r\n\r\n",
        "HEAD /x HTTP/2.0\r\nHost: h\r\n\r\n",
        "HEAD /x HTTP/1.1\r\nHost : h\r\n\r\n",
        "HEAD /a/../x HTTP/1.1\r\nHost: h\r\n\r\n",
        "HEAD /\u{e9} HTTP/1.1\r\nHost: h\r\n\r\n",
        "HEAD /x HTTP/1.1\nHost: h\n\n",
        "HEAD /x HTTP/1.1\r\nHost: h\r\n bad\r\n\r\n",
    ];
    for h in heads {
        let r = run_one_shot(h.as_bytes());
        let end = r
            .out
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("a response")
            + 4;
        assert_eq!(
            r.out.len(),
            end,
            "HEAD error body for {h:?}: {:?}",
            String::from_utf8_lossy(&r.out[end..])
        );
        assert!(r.closed);
    }
    // And the 404 and the oversize ones (the latter are detected before the method is parsed).
    let r = run_one_shot(b"HEAD /nope HTTP/1.1\r\nHost: h\r\n\r\n");
    assert!(r.out.ends_with(b"\r\n\r\n"));
    let big = format!("HEAD /{} HTTP/1.1\r\nHost: h\r\n\r\n", "a".repeat(9000));
    let r = run_one_shot(big.as_bytes());
    assert!(
        r.out.ends_with(b"\r\n\r\n"),
        "{:?}",
        String::from_utf8_lossy(&r.out)
    );
}

#[test]
fn head_and_get_error_responses_differ_only_by_the_body() {
    // RFC 9110 section 9.3.2 paragraph 2: HEAD gets the same header fields as GET would.
    let get = run_one_shot(b"GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 4\r\n\r\n").out;
    let head = run_one_shot(b"HEAD /x HTTP/1.1\r\nHost: h\r\nContent-Length: 4\r\n\r\n").out;
    let split = |v: &[u8]| v.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    assert_eq!(head, get[..split(&get)]);
}

#[test]
fn many_equal_content_length_zero_values_are_accepted() {
    // RFC 9112 section 6.3 item 5: a list of identical values is replaced by one value.
    let r = run_one_shot(b"GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 0, 0, 00\r\n\r\n");
    assert_eq!(statuses(&r.out), [200]);
    let r = run_one_shot(
        b"GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n",
    );
    assert_eq!(statuses(&r.out), [200]);
}

#[test]
fn absurd_header_counts_and_sizes_are_refused_by_the_session() {
    let mut h = String::from("GET /x HTTP/1.1\r\nHost: h\r\n");
    for i in 0..63 {
        write!(h, "X-{i}: v\r\n").unwrap();
    }
    h.push_str("\r\n");
    // 1 Host + 63 = 64 field lines: the limit exactly.
    assert_eq!(statuses(&run_one_shot(h.as_bytes()).out), [200]);
    let h65 = h.replacen("\r\n\r\n", "\r\nX-extra: v\r\n\r\n", 1);
    let r = run_one_shot(h65.as_bytes());
    assert_eq!(statuses(&r.out), [431]);
    assert!(r.closed);
    // 50 000 tiny field lines: refused at the head cap, nothing more taken than the cap.
    let mut flood = String::from("GET /x HTTP/1.1\r\nHost: h\r\n");
    for _ in 0..50_000 {
        flood.push_str("a:b\r\n");
    }
    flood.push_str("\r\n");
    let r = run_one_shot(flood.as_bytes());
    assert_eq!(statuses(&r.out), [431]);
    assert!(r.closed);
    // One field line of exactly 8192 bytes is fine, 8193 is not.
    let line = |n: usize| {
        format!(
            "GET /x HTTP/1.1\r\nHost: h\r\nX: {}\r\n\r\n",
            "a".repeat(n - 3)
        )
    };
    assert_eq!(statuses(&run_one_shot(line(8192).as_bytes()).out), [200]);
    assert_eq!(statuses(&run_one_shot(line(8193).as_bytes()).out), [431]);
    // A request line of 8192 bytes passes the parser's length limit, 8193 is 414.
    let rl = |n: usize| {
        let pad = n - "GET / HTTP/1.1".len();
        format!("GET /{} HTTP/1.1\r\nHost: h\r\n\r\n", "a".repeat(pad))
    };
    assert_eq!(statuses(&run_one_shot(rl(8193).as_bytes()).out), [414]);
    // 64 KiB and 1 MiB of URI: 414 (the bound on what is buffered is in `hostile_limits`).
    for n in [65_536, 1 << 20] {
        let r = run_one_shot(rl(n).as_bytes());
        assert_eq!(statuses(&r.out), [414], "{n}");
    }
}

#[test]
fn a_huge_uri_under_the_line_limit_is_refused_by_the_sandbox_not_served() {
    // 8000 bytes of path is under the request-line limit (RFC 9112 section 3: support at least
    // 8000), over the sandbox's 2048 byte cap and its 255 byte segment cap.
    let one_segment = format!("GET /{} HTTP/1.1\r\nHost: h\r\n\r\n", "a".repeat(8000));
    let r = run_one_shot(one_segment.as_bytes());
    assert_eq!(statuses(&r.out), [400]);
    let many_segments = format!("GET {} HTTP/1.1\r\nHost: h\r\n\r\n", "/a".repeat(3000));
    let r = run_one_shot(many_segments.as_bytes());
    assert_eq!(statuses(&r.out), [400]);
    let query = format!("GET /x?{} HTTP/1.1\r\nHost: h\r\n\r\n", "q".repeat(8000));
    assert_eq!(statuses(&run_one_shot(query.as_bytes()).out), [200]);
}

/// `smug.cl-forms` (RFC 9110 section 8.6: `Content-Length = 1*DIGIT`; RFC 9112 6.3 item 5): the forms
/// the table above does not list, each refused with 400 and a close, never repaired.
#[test]
fn content_length_decimal_point_unit_and_embedded_forms_are_refused() {
    for value in ["1.0", "5k", "5 bytes", "1e3", "0 0", "0,1", "١٢", "00x0"] {
        let head = format!("GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: {value}\r\n\r\n");
        refused(&format!("CL {value}"), &head, 400);
    }
}

/// RFC 9112 section 6.3 item 4: a final coding other than `chunked` is 400 (a MUST), also with the
/// default body policy; `gzip, chunked` frames correctly and is the unimplemented-coding 501.
#[test]
fn transfer_codings_not_ending_in_chunked_are_400_by_default() {
    for (value, want) in [
        ("gzip", 400),
        ("chunked, gzip", 400),
        ("chunked;q=1", 400),
        ("chunked, chunked", 400),
        (",", 400),
        ("xchunked", 400),
        ("CHUNKED", 501),
        ("gzip, chunked", 501),
        ("chunked,", 501),
    ] {
        let head = format!("GET /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: {value}\r\n\r\n");
        refused(&format!("TE {value}"), &head, want);
    }
}
