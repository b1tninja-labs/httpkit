//! Tests written for the mutants of `docs/sweeps/http.md` that survived the existing suites. Each
//! test names the mutant id it kills.
#![allow(clippy::too_many_lines)] // test code
mod hostile_common;

use hostile_common::{run_one_shot, statuses};
use httpkit::ParseError::{BadMethod, BadRequestLine, BadTarget, BadVersion};
use httpkit::{Limits, ParseError, Request, parse_head};

fn p(s: &str) -> Result<Request, ParseError> {
    parse_head(s.as_bytes(), &Limits::default())
}

/// R01, R02: the set of bytes accepted in a field name and in a method is exactly `tchar`
/// (RFC 9110 section 5.6.2), checked for every ASCII byte.
#[test]
fn field_name_and_method_accept_exactly_the_tchar_set() {
    for b in 0x21u8..0x7f {
        let c = char::from(b);
        let tchar = c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
        let name = p(&format!("GET / HTTP/1.1\r\nHost: h\r\nX{c}Y: v\r\n\r\n"));
        // `:` ends the name and `%`... every other byte is judged inside the name.
        if c == ':' {
            assert!(name.is_ok(), "{c:?}");
            continue;
        }
        assert_eq!(name.is_ok(), tchar, "field name byte {c:?}");
        let method = p(&format!("Z{c}Z / HTTP/1.1\r\nHost: h\r\n\r\n"));
        match (tchar, method) {
            (true, Err(ParseError::MethodNotImplemented)) | (false, Err(BadMethod)) => {}
            (t, m) => panic!("method byte {c:?} tchar={t}: {m:?}"),
        }
    }
    // R02: an empty name is not a token.
    assert_eq!(
        p("GET / HTTP/1.1\r\nHost: h\r\n: v\r\n\r\n").unwrap_err(),
        ParseError::BadFieldLine
    );
    assert_eq!(
        p(" / HTTP/1.1\r\nHost: h\r\n\r\n").unwrap_err(),
        BadRequestLine
    );
}

/// R04: one good and one bad hex digit after `%` is a bad escape, in the path and in the query.
#[test]
fn percent_escape_needs_two_hex_digits_not_one() {
    for t in [
        "/a%4g", "/a%g4", "/a?%4g", "/a?%g4", "/a%4", "/a?%4", "/a%41%4",
    ] {
        assert_eq!(
            p(&format!("GET {t} HTTP/1.1\r\nHost: h\r\n\r\n")).unwrap_err(),
            BadTarget,
            "{t}"
        );
    }
    for t in ["/a%41", "/a%4a", "/a%4A", "/a?%41", "/a%41%42"] {
        assert!(
            p(&format!("GET {t} HTTP/1.1\r\nHost: h\r\n\r\n")).is_ok(),
            "{t}"
        );
    }
}

/// R10: `?` and `/` are legal inside a query (RFC 3986 section 3.4).
#[test]
fn query_may_contain_question_mark_and_slash() {
    let r = p("GET /a?b?c/d HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
    assert_eq!((r.path.as_str(), r.query.as_deref()), ("/a", Some("b?c/d")));
    let r = p("GET http://h/a?b?c/d HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
    assert_eq!(r.query.as_deref(), Some("b?c/d"));
}

/// R14: an empty part of the request line is the request-line error, not a method, target or
/// version error. All are 400; the variant is what a log or a caller sees.
#[test]
fn empty_request_line_parts_are_reported_as_a_bad_request_line() {
    for l in [
        "GET / ",
        "GET  HTTP/1.1",
        " / HTTP/1.1",
        "GET / HTTP/1.1 ",
        " GET / HTTP/1.1",
    ] {
        assert_eq!(
            p(&format!("{l}\r\nHost: h\r\n\r\n")).unwrap_err(),
            BadRequestLine,
            "{l:?}"
        );
    }
}

/// R16: `HTTP/` followed by a non-digit is malformed (400), not an unsupported version (505).
#[test]
fn version_with_a_non_digit_is_malformed_not_unsupported() {
    for v in [
        "HTTP/x.1",
        "HTTP/1.x",
        "HTTP/..",
        "HTTP/1,1",
        "HTTP/-1.1",
        "HTTP/ 1.1",
    ] {
        let e = p(&format!("GET / {v}\r\nHost: h\r\n\r\n")).unwrap_err();
        assert!(matches!(e, BadVersion | BadRequestLine), "{v}: {e:?}");
        assert_eq!(e.status(), 400, "{v}");
    }
    assert_eq!(
        p("GET / HTTP/x.1\r\nHost: h\r\n\r\n").unwrap_err(),
        BadVersion
    );
    assert_eq!(
        p("GET / HTTP/1.x\r\nHost: h\r\n\r\n").unwrap_err(),
        BadVersion
    );
}

/// R21: connection options are case-insensitive (RFC 9110 section 7.6.1).
#[test]
fn connection_close_is_case_insensitive() {
    for v in ["Close", "CLOSE", "cLoSe", "keep-alive, CLOSE", "x ,Close"] {
        let r = p(&format!(
            "GET / HTTP/1.1\r\nHost: h\r\nConnection: {v}\r\n\r\n"
        ))
        .unwrap();
        assert!(!r.persistent, "{v}");
    }
    let r = run_one_shot(b"GET /x HTTP/1.1\r\nHost: h\r\nConnection: Close\r\n\r\nGET /x HTTP/1.1\r\nHost: h\r\n\r\n");
    assert_eq!(statuses(&r.out), [200]);
    assert!(r.closed);
}

/// R22, R25: the head limit and the request-line limit are inclusive, at the parser.
#[test]
fn head_and_request_line_limits_are_inclusive() {
    let limits = Limits {
        max_request_line: 40,
        max_header_line: 200,
        max_headers: 4,
        max_head: 100,
    };
    let line = |n: usize| format!("GET /{} HTTP/1.1", "a".repeat(n - "GET / HTTP/1.1".len()));
    let ok = format!("{}\r\nHost: h\r\n\r\n", line(40));
    assert!(
        parse_head(ok.as_bytes(), &limits).is_ok(),
        "request line of exactly 40"
    );
    let over = format!("{}\r\nHost: h\r\n\r\n", line(41));
    assert_eq!(
        parse_head(over.as_bytes(), &limits).unwrap_err(),
        ParseError::RequestLineTooLong
    );
    // A head of exactly max_head bytes parses; one more is HeadTooLarge.
    let fixed = "GET / HTTP/1.1\r\nHost: h\r\nX: \r\n\r\n".len();
    let pad = |n: usize| format!("GET / HTTP/1.1\r\nHost: h\r\nX: {}\r\n\r\n", "b".repeat(n));
    let at = pad(100 - fixed);
    assert_eq!(at.len(), 100);
    assert!(parse_head(at.as_bytes(), &limits).is_ok());
    let past = pad(100 - fixed + 1);
    assert_eq!(
        parse_head(past.as_bytes(), &limits).unwrap_err(),
        ParseError::HeadTooLarge
    );
}

/// S08: the one tolerated empty line applies to every request on the connection, not only the
/// first (RFC 9112 section 2.2 paragraph 6).
#[test]
fn each_pipelined_request_may_be_preceded_by_one_empty_line() {
    let r = run_one_shot(b"\r\nGET /x HTTP/1.1\r\nHost: h\r\n\r\n\r\nGET /x HTTP/1.1\r\nHost: h\r\n\r\n\r\nGET /x HTTP/1.1\r\nHost: h\r\n\r\n");
    assert_eq!(statuses(&r.out), [200, 200, 200]);
    assert!(!r.closed);
    let r = run_one_shot(
        b"GET /x HTTP/1.1\r\nHost: h\r\n\r\n\r\n\r\nGET /x HTTP/1.1\r\nHost: h\r\n\r\n",
    );
    assert_eq!(statuses(&r.out), [200, 400], "two empty lines are refused");
}

/// S20: a connection marked for closing is still open while its response is being written.
#[test]
fn should_close_waits_for_the_pending_output() {
    use httpkit::{Config, Session};
    let mut s = Session::new(hostile_common::small_files(), Config::default());
    s.feed(b"GET /x HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n");
    assert!(s.has_output());
    assert!(!s.should_close(), "response not yet written");
    let mut buf = [0u8; 4096];
    while s.has_output() {
        s.poll_transmit(&mut buf).unwrap();
    }
    assert!(s.should_close());
    // The same for a refusal.
    let mut s = Session::new(hostile_common::small_files(), Config::default());
    s.feed(b"GET /x HTTP/1.1\r\n\r\n");
    assert!(s.has_output() && !s.should_close());
}

/// S01: once refused, everything the client keeps sending is discarded and counted as taken, even
/// before the refusal has been written.
#[test]
fn input_after_a_refusal_is_discarded_even_before_the_answer_is_written() {
    use httpkit::{Config, Session};
    let mut s = Session::new(hostile_common::small_files(), Config::default());
    s.feed(b"GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 1\r\n\r\n");
    assert!(s.has_output());
    let junk = vec![b'z'; 1 << 20];
    assert_eq!(s.feed(&junk), junk.len());
    // And the same behind Connection: close.
    let mut s = Session::new(hostile_common::small_files(), Config::default());
    s.feed(b"GET /x HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n");
    assert_eq!(s.feed(&junk), junk.len());
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    while s.has_output() {
        let n = s.poll_transmit(&mut buf).unwrap();
        out.extend_from_slice(&buf[..n]);
    }
    assert_eq!(statuses(&out), [200]);
}

/// B01: a raw path of exactly 2048 bytes is accepted, 2049 is `TooLong`.
#[test]
fn path_length_limit_is_inclusive() {
    use httpkit::PathError;
    let seg = "a".repeat(255);
    let at = format!("/{}", [seg.as_str(); 8].join("/"));
    assert_eq!(at.len(), 8 * 255 + 8, "= 2048");
    assert!(httpkit::sanitize_path(&at).is_ok());
    let over = format!("{at}a");
    assert_eq!(over.len(), 2049);
    assert_eq!(
        httpkit::sanitize_path(&over).unwrap_err(),
        PathError::TooLong
    );
}

/// G09: numbers wrap nowhere: 2^64 + 5 is not 5 (RFC 9110 section 14.1.2 paragraph 13).
#[test]
fn range_numbers_saturate_instead_of_wrapping() {
    use httpkit::{RangeOutcome, evaluate_range};
    let wraps_to_5 = "18446744073709551621";
    assert_eq!(
        evaluate_range(Some(&format!("bytes={wraps_to_5}-")), 1000),
        RangeOutcome::Unsatisfiable
    );
    assert_eq!(
        evaluate_range(Some(&format!("bytes=0-{wraps_to_5}")), 1000),
        RangeOutcome::Partial { start: 0, end: 999 }
    );
    assert_eq!(
        evaluate_range(Some(&format!("bytes=-{wraps_to_5}")), 1000),
        RangeOutcome::Partial { start: 0, end: 999 }
    );
}
