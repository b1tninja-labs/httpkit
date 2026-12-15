//! `msg.octets`, `msg.method`, `msg.fields.combine` and `resp.errors`.
//!
//! The RFC sections were read through the `rfc_read` tool; the registered method names and status
//! descriptions are those of `docs/registries.md`.
#![allow(clippy::too_many_lines)] // test code
mod rows_common;

use std::time::Duration;

use httpkit::{BodyPolicy, ChunkedLimits, Config, Limits, Method, ParseError, Session, parse_head};
use rows_common::{Broken, HeadOnly, field, files, get, policies, request, run_with, split_head};

/// One request on a fresh connection: the output and whether the session wants to close.
fn answer(policy: BodyPolicy, input: &[u8]) -> (Vec<u8>, bool) {
    run_with(files(), Config::default(), policy, input)
}

fn status_of(out: &[u8]) -> u16 {
    split_head(out).0[9..12].parse().unwrap()
}

/// Feeds `input` cut in two at `at`, draining between, and returns the output.
fn answer_cut(input: &[u8], at: usize) -> Vec<u8> {
    let mut s = Session::new(files(), Config::default());
    let mut out = Vec::new();
    let mut buf = [0u8; 256];
    for part in [&input[..at], &input[at..]] {
        let mut pos = 0;
        loop {
            pos += s.feed(&part[pos..]);
            while s.has_output() {
                let n = s.poll_transmit(&mut buf).unwrap();
                out.extend_from_slice(&buf[..n]);
            }
            if pos == part.len() {
                break;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// msg.octets
// ---------------------------------------------------------------------------------------------

/// RFC 9112 section 2.2 paragraph 2: a message is parsed as octets, never as a stream of
/// characters. No octet above 0x7F is ever decoded into a character: each one is refused, wherever
/// it is and however the input is cut.
#[test]
fn msg_octets_every_high_octet_is_refused_in_every_position_and_split() {
    let base: &[u8] = b"GET /a.txt HTTP/1.1\r\nHost: h\r\nX-A: v\r\n\r\n";
    for high in 0x80..=0xFFu8 {
        for at in [0, 2, 5, 11, 22, 27, 32, 35] {
            let mut input = base.to_vec();
            input[at] = high;
            assert_eq!(
                parse_head(&input, &Limits::default()).unwrap_err(),
                ParseError::BadByte,
                "{high:#x} at {at}"
            );
            let (out, closed) = answer(BodyPolicy::Refuse, &input);
            assert_eq!((status_of(&out), closed), (400, true), "{high:#x} at {at}");
        }
    }
    // A multi-octet character cut between two reads is judged as its octets.
    let input = "GET /a.txt HTTP/1.1\r\nHost: h\r\nX-A: \u{20ac}\r\n\r\n".as_bytes();
    let whole = answer(BodyPolicy::Refuse, input).0;
    assert_eq!(status_of(&whole), 400);
    for at in 1..input.len() {
        assert_eq!(answer_cut(input, at), whole, "cut at {at}");
    }
}

/// The same paragraph names the danger: an invalid multi-octet sequence that contains LF. The LF
/// is found as an octet, not swallowed with the lead octet in front of it, so the bare LF is
/// refused at once: no terminator is sent here.
#[test]
fn msg_octets_a_line_feed_behind_a_lead_octet_is_still_a_line_feed() {
    for lead in [0xC2u8, 0xE2, 0xF0] {
        let mut input = b"GET /a.txt HTTP/1.1\r\nHost: h\r\nX-A: v".to_vec();
        input.push(lead);
        input.push(b'\n');
        let (out, closed) = answer(BodyPolicy::Refuse, &input);
        assert!(!out.is_empty(), "{lead:#x}: the line feed was not seen");
        assert_eq!((status_of(&out), closed), (400, true), "{lead:#x}");
    }
}

/// Positions and limits are counted in octets. Each input here is over a limit in octets and
/// under it in characters.
#[test]
fn msg_octets_limits_count_octets_not_characters() {
    let limits = Limits::default();
    // 4100 two-octet characters: 8214 octets, 4114 characters, limit 8192.
    let line = format!("GET /{} HTTP/1.1\r\nHost: h\r\n\r\n", "\u{e9}".repeat(4100));
    assert_eq!(
        parse_head(line.as_bytes(), &limits).unwrap_err(),
        ParseError::RequestLineTooLong
    );
    assert_eq!(
        status_of(&answer(BodyPolicy::Refuse, line.as_bytes()).0),
        414
    );
    // A head that never ends: over 16 KiB in octets, under it in characters.
    let mut head = String::from("GET / HTTP/1.1\r\n");
    while head.len() <= limits.max_head {
        head.push_str("X: ");
        head.push_str(&"\u{20ac}".repeat(1000));
        head.push_str("\r\n");
    }
    assert!(head.chars().count() < limits.max_head);
    assert_eq!(
        status_of(&answer(BodyPolicy::Refuse, head.as_bytes()).0),
        431
    );
}

// ---------------------------------------------------------------------------------------------
// msg.method
// ---------------------------------------------------------------------------------------------

/// The methods the crate knows and does not serve. `OPTIONS` is in the set; how a session answers
/// it is `res.options`, so only the parser's classification is pinned for it here.
const KNOWN_UNSERVED: [&str; 7] = [
    "CONNECT", "DELETE", "OPTIONS", "PATCH", "POST", "PUT", "TRACE",
];

/// RFC 9110 section 9.1 paragraphs 5 and 10: the method is case-sensitive; unrecognised or not
/// implemented is 501; known but not allowed for the resource is 405, with `Allow`; RFC 9112
/// section 3.1: it is a token, and anything else is 400.
#[test]
fn msg_method_known_is_405_with_allow_unknown_is_501_and_a_non_token_is_400() {
    let head = |m: &str| format!("{m} /a.txt HTTP/1.1\r\nHost: h\r\n\r\n");
    let parse = |m: &str| parse_head(head(m).as_bytes(), &Limits::default());
    assert_eq!(parse("GET").unwrap().method, Method::Get);
    assert_eq!(parse("HEAD").unwrap().method, Method::Head);
    for m in KNOWN_UNSERVED {
        assert_eq!(parse(m).unwrap_err(), ParseError::MethodNotAllowed, "{m}");
        // Case-sensitive: the lowercase spelling is a different, unknown method.
        let lower = m.to_ascii_lowercase();
        assert_eq!(
            parse(&lower).unwrap_err(),
            ParseError::MethodNotImplemented,
            "{lower}"
        );
    }
    for policy in policies() {
        for m in KNOWN_UNSERVED.iter().filter(|m| **m != "OPTIONS") {
            let (out, closed) = answer(policy, head(m).as_bytes());
            assert_eq!((status_of(&out), closed), (405, true), "{m}");
            let allow = field(split_head(&out).0, "Allow").expect("405 carries Allow");
            assert!(allow.starts_with("GET, HEAD"), "{m}: {allow}");
        }
        for m in [
            "get",
            "Head",
            "BREW",
            "PROPFIND",
            "M-SEARCH",
            "!#$%&'*+-.^_`|~",
        ] {
            let (out, closed) = answer(policy, head(m).as_bytes());
            assert_eq!((status_of(&out), closed), (501, true), "{m}");
        }
        for m in ["G(T", "GET,", "G:T", "\"GET\"", "G{T}"] {
            let (out, closed) = answer(policy, head(m).as_bytes());
            assert_eq!((status_of(&out), closed), (400, true), "{m}");
            assert_eq!(parse(m).unwrap_err(), ParseError::BadMethod, "{m}");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// msg.fields.combine
// ---------------------------------------------------------------------------------------------

/// RFC 9110 sections 5.2 and 5.3: repeated lines of a list-based field are one list, in order.
#[test]
fn msg_fields_combine_list_lines_are_joined_in_order_with_comma_sp() {
    let r = parse_head(
        b"GET / HTTP/1.1\r\nHost: h\r\nAccept: b , c\r\nX: 1\r\nACCEPT: a\r\nAccept:\r\n\r\n",
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(r.combined_header("accept").as_deref(), Some("b , c, a, "));
    assert_eq!(r.combined_header("x").as_deref(), Some("1"));
    assert_eq!(r.combined_header("y"), None);
    // The session reads its own list fields across lines.
    let (out, closed) = answer(
        BodyPolicy::Refuse,
        &get("/a.txt", "Connection: x\r\nConnection: close\r\n"),
    );
    assert_eq!((status_of(&out), closed), (200, true));
    for fields in [
        "If-None-Match: \"a\"\r\nIf-None-Match: \"v1\"\r\n",
        "If-None-Match: \"v1\"\r\nIf-None-Match: \"a\"\r\n",
    ] {
        let (out, _) = run_with(
            HeadOnly,
            Config::default(),
            BodyPolicy::Refuse,
            &get("/a.txt", fields),
        );
        assert_eq!(status_of(&out), 304, "{fields}");
    }
}

/// A singleton field repeated with differing values is refused, or, where RFC 9110 says to ignore
/// a bad value, ignored; no line is ever picked over another. Under both body policies.
#[test]
fn msg_fields_combine_differing_singletons_are_refused_or_ignored_never_picked() {
    let refused = [
        "Content-Type: text/plain\r\nContent-Type: text/html\r\n",
        "content-type: a/b\r\nX: y\r\nCONTENT-TYPE: a/c\r\n",
        "Content-Type: a/b\r\nContent-Type: a/b\r\nContent-Type: A/B\r\n",
        "Content-Type: a/b\r\nContent-Type:\r\n",
        "Content-Length: 0\r\nContent-Length: 1\r\n",
        "Host: h\r\n",
    ];
    for policy in policies() {
        for fields in refused {
            let (out, closed) = answer(policy, &get("/a.txt", fields));
            assert_eq!((status_of(&out), closed), (400, true), "{fields}");
        }
        // The same value twice is one value (`Host` excepted: RFC 9112 section 3.2 paragraph 6).
        for fields in [
            "Content-Type: a/b\r\nContent-Type:  a/b \r\n",
            "Content-Length: 0\r\nContent-Length: 0\r\n",
        ] {
            let (out, closed) = answer(policy, &get("/a.txt", fields));
            assert_eq!((status_of(&out), closed), (200, false), "{fields}");
        }
        // Two `Range` lines: `Range` is ignored (RFC 9110 section 14.2 paragraph 6).
        for fields in [
            "Range: bytes=0-1\r\nRange: bytes=2-3\r\n",
            "Range: bytes=0-1\r\nRange: bytes=0-1\r\n",
        ] {
            let (out, _) = answer(policy, &get("/a.txt", fields));
            assert_eq!(status_of(&out), 200, "{fields}");
        }
    }
    assert_eq!(
        parse_head(
            &get("/a.txt", "Content-Type: a/b\r\nContent-Type: a/c\r\n"),
            &Limits::default()
        )
        .unwrap_err(),
        ParseError::BadFieldLine
    );
}

/// The rule is applied to the whole field section, never mid-stream: nothing is answered until the
/// empty line has arrived, even with the conflict already in the buffer.
#[test]
fn msg_fields_combine_is_judged_only_once_the_section_is_complete() {
    let mut s = Session::new(files(), Config::default());
    let part = b"GET /a.txt HTTP/1.1\r\nContent-Type: a/b\r\nContent-Type: a/c\r\n";
    assert_eq!(s.feed(part), part.len());
    assert!(!s.has_output() && !s.should_close());
    s.feed(b"Host: h\r\n\r\n");
    assert!(s.has_output());
}

// ---------------------------------------------------------------------------------------------
// resp.errors
// ---------------------------------------------------------------------------------------------

/// Every error response a session can give, produced once each: the registered description as the
/// reason, a one-line constant body, and `Connection: close` exactly where the connection cannot
/// be reused. `411` is never sent: a request with no length has no content (RFC 9112 section 6.3
/// item 7), and no resource requires any.
#[test]
fn resp_errors_are_a_fixed_set_with_fixed_reasons_bodies_and_close() {
    let drain = BodyPolicy::Drain(ChunkedLimits {
        max_body: 10,
        ..ChunkedLimits::default()
    });
    let long_target = get(&format!("/{}", "a".repeat(9000)), "");
    let long_field = get("/a.txt", &format!("X: {}\r\n", "a".repeat(9000)));
    let refuse = BodyPolicy::Refuse;
    let mut cases: Vec<(&str, bool, Vec<u8>, bool)> = Vec::new();
    let mut add = |line: &'static str, close: bool, policy: BodyPolicy, input: &[u8]| {
        let (out, closed) = answer(policy, input);
        cases.push((line, close, out, closed));
    };
    add("400 Bad Request", true, refuse, b"nonsense\r\n\r\n");
    add("404 Not Found", false, refuse, &get("/missing", ""));
    add(
        "405 Method Not Allowed",
        true,
        refuse,
        &request("POST", "/a.txt", "1.1", ""),
    );
    add(
        "413 Content Too Large",
        true,
        drain,
        &get("/a.txt", "Content-Length: 11\r\n"),
    );
    add("414 URI Too Long", true, refuse, &long_target);
    add(
        "416 Range Not Satisfiable",
        false,
        refuse,
        &get("/a.txt", "Range: bytes=500-\r\n"),
    );
    add(
        "417 Expectation Failed",
        false,
        drain,
        &get("/a.txt", "Expect: x\r\n"),
    );
    add(
        "417 Expectation Failed",
        true,
        drain,
        &get("/a.txt", "Expect: x\r\nContent-Length: 1\r\n"),
    );
    add(
        "431 Request Header Fields Too Large",
        true,
        refuse,
        &long_field,
    );
    add(
        "501 Not Implemented",
        true,
        refuse,
        &request("BREW", "/a.txt", "1.1", ""),
    );
    add(
        "505 HTTP Version Not Supported",
        true,
        refuse,
        &request("GET", "/a.txt", "2.0", ""),
    );

    let (out, closed) = run_with(
        HeadOnly,
        Config::default(),
        refuse,
        &get("/a.txt", "If-Match: \"other\"\r\n"),
    );
    cases.push(("412 Precondition Failed", false, out, closed));
    let (out, closed) = run_with(Broken, Config::default(), refuse, &get("/a.txt", ""));
    cases.push(("500 Internal Server Error", true, out, closed));

    let mut slow = Session::new(files(), Config::default());
    slow.feed(b"GET /a.txt HTTP/1.1\r\n");
    slow.on_time(Duration::ZERO);
    slow.on_time(Duration::from_secs(100_000));
    let mut buf = [0u8; 512];
    let n = slow.poll_transmit(&mut buf).unwrap();
    cases.push((
        "408 Request Timeout",
        true,
        buf[..n].to_vec(),
        slow.should_close(),
    ));

    let mut seen: Vec<u16> = Vec::new();
    for (line, close, out, closed) in &cases {
        let (head, body) = split_head(out);
        assert!(
            head.starts_with(&format!("HTTP/1.1 {line}\r\n")),
            "{line}: {head}"
        );
        assert_eq!(body, format!("{line}\n").as_bytes(), "{line}");
        assert_eq!(
            field(head, "Content-Length"),
            Some(body.len().to_string().as_str())
        );
        assert_eq!(field(head, "Connection") == Some("close"), *close, "{line}");
        assert_eq!(closed, close, "{line}");
        seen.push(line[..3].parse().unwrap());
    }
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(
        seen,
        [
            400, 404, 405, 408, 412, 413, 414, 416, 417, 431, 500, 501, 505
        ]
    );
}
