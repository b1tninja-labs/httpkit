//! Table tests for the request-head parser.
#![allow(clippy::cast_possible_truncation, clippy::too_many_lines)] // test code: fixture sizes are tiny
mod common;

use httpkit::{Host, Limits, Method, ParseError, Version, parse_head};

fn p(s: &str) -> Result<httpkit::Request, ParseError> {
    parse_head(s.as_bytes(), &Limits::default())
}

#[test]
fn valid_heads() {
    let r = p("GET /boot/a.efi HTTP/1.1\r\nHost: 10.0.0.1:8080\r\n\r\n").unwrap();
    assert_eq!(r.method, Method::Get);
    assert_eq!(r.version, Version::Http11);
    assert_eq!(r.path, "/boot/a.efi");
    assert!(r.persistent);
    assert_eq!(r.authority.unwrap().port, Some(8080));

    let r = p("HEAD / HTTP/1.1\r\nHost: example\r\nConnection: close\r\n\r\n").unwrap();
    assert_eq!(r.method, Method::Head);
    assert!(!r.persistent);

    // HTTP/1.0 without Host is fine, and closes by default.
    let r = p("GET /x HTTP/1.0\r\n\r\n").unwrap();
    assert!(!r.persistent);
    assert!(r.authority.is_none());
    // ... unless keep-alive is asked for.
    assert!(
        p("GET /x HTTP/1.0\r\nConnection: Keep-Alive\r\n\r\n")
            .unwrap()
            .persistent
    );
    // close beats keep-alive.
    assert!(
        !p("GET /x HTTP/1.0\r\nConnection: keep-alive, close\r\n\r\n")
            .unwrap()
            .persistent
    );

    // Query kept raw and apart from the path.
    let r = p("GET /a?b=%20c HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
    assert_eq!(
        (r.path.as_str(), r.query.as_deref()),
        ("/a", Some("b=%20c"))
    );

    // Header names are case-insensitive, values trimmed, tab allowed.
    let r = p("GET / HTTP/1.1\r\nHOST:\t h \r\nX-A:  v\t\r\n\r\n").unwrap();
    assert_eq!(r.header("x-a"), Some("v"));
    assert_eq!(r.header("host"), Some("h"));

    // Content-Length: 0 and repeated identical values are fine.
    assert!(p("GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 0\r\n\r\n").is_ok());
    assert!(p("GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 0, 00\r\n\r\n").is_ok());
}

#[test]
fn absolute_form_wins_over_host() {
    let r = p("GET http://boot.example:81/a/b?q HTTP/1.1\r\nHost: other\r\n\r\n").unwrap();
    assert_eq!(r.path, "/a/b");
    assert_eq!(r.query.as_deref(), Some("q"));
    let a = r.authority.unwrap();
    assert_eq!(a.host, Host::Name("boot.example".into()));
    assert_eq!(a.port, Some(81));
    // Scheme is case-insensitive; empty path becomes "/".
    let r = p("GET HTTP://[2001:db8::1]:8080 HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    assert_eq!(r.path, "/");
    assert!(matches!(r.authority.unwrap().host, Host::V6(_)));
    let r = p("GET http://h?x=1 HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    assert_eq!((r.path.as_str(), r.query.as_deref()), ("/", Some("x=1")));
    // Host header is still required and validated even in absolute-form.
    assert_eq!(
        p("GET http://h/ HTTP/1.1\r\n\r\n"),
        Err(ParseError::BadHost)
    );
}

#[test]
fn invalid_heads() {
    use ParseError::*;
    let cases: &[(&str, ParseError, u16)] = &[
        ("GET / HTTP/1.1\r\n\r\n", BadHost, 400), // no Host
        ("GET / HTTP/1.1\r\nHost: a\r\nHost: a\r\n\r\n", BadHost, 400),
        ("GET / HTTP/1.1\r\nHost: \r\n\r\n", BadHost, 400),
        ("GET / HTTP/1.1\r\nHost: a b\r\n\r\n", BadHost, 400),
        ("GET / HTTP/1.1 x\r\nHost: h\r\n\r\n", BadRequestLine, 400),
        ("GET /a b HTTP/1.1\r\nHost: h\r\n\r\n", BadRequestLine, 400),
        ("GET / HTTP/1.1\r\nHost: a:99999\r\n\r\n", BadHost, 400),
        ("GET / HTTP/1.1\r\nHost: a:\r\n\r\n", BadHost, 400),
        ("GET / HTTP/1.1\r\nHost: a@b\r\n\r\n", BadHost, 400),
        ("GET / HTTP/1.1\r\nHost: [::1\r\n\r\n", BadHost, 400),
        (
            "GET / HTTP/1.1\r\nHost: [fe80::1%25eth0]\r\n\r\n",
            BadHost,
            400,
        ),
        ("GET / HTTP/1.1\r\nHost: [v1.x]\r\n\r\n", BadHost, 400),
        ("GET  / HTTP/1.1\r\nHost: h\r\n\r\n", BadRequestLine, 400), // double space
        ("GET / HTTP/1.1 \r\nHost: h\r\n\r\n", BadRequestLine, 400),
        ("GET /\r\nHost: h\r\n\r\n", BadRequestLine, 400), // HTTP/0.9 shape
        ("GET\t/ HTTP/1.1\r\nHost: h\r\n\r\n", BadRequestLine, 400),
        (
            "get / HTTP/1.1\r\nHost: h\r\n\r\n",
            MethodNotImplemented,
            501,
        ),
        (
            "BREW / HTTP/1.1\r\nHost: h\r\n\r\n",
            MethodNotImplemented,
            501,
        ),
        ("G(T / HTTP/1.1\r\nHost: h\r\n\r\n", BadMethod, 400),
        ("POST / HTTP/1.1\r\nHost: h\r\n\r\n", MethodNotAllowed, 405),
        (
            "OPTIONS * HTTP/1.1\r\nHost: h\r\n\r\n",
            MethodNotAllowed,
            405,
        ),
        (
            "CONNECT h:80 HTTP/1.1\r\nHost: h\r\n\r\n",
            MethodNotAllowed,
            405,
        ),
        (
            "GET / HTTP/2.0\r\nHost: h\r\n\r\n",
            VersionNotSupported,
            505,
        ),
        (
            "GET / HTTP/0.9\r\nHost: h\r\n\r\n",
            VersionNotSupported,
            505,
        ),
        ("GET / http/1.1\r\nHost: h\r\n\r\n", BadVersion, 400),
        ("GET / HTTP/1\r\nHost: h\r\n\r\n", BadVersion, 400),
        ("GET / HTTP/1.10\r\nHost: h\r\n\r\n", BadVersion, 400),
        ("GET * HTTP/1.1\r\nHost: h\r\n\r\n", BadTarget, 400),
        ("GET h:80 HTTP/1.1\r\nHost: h\r\n\r\n", BadTarget, 400),
        ("GET https://h/ HTTP/1.1\r\nHost: h\r\n\r\n", BadTarget, 400),
        ("GET ftp://h/ HTTP/1.1\r\nHost: h\r\n\r\n", BadTarget, 400),
        (
            "GET http://u@h/ HTTP/1.1\r\nHost: h\r\n\r\n",
            BadTarget,
            400,
        ),
        ("GET a/b HTTP/1.1\r\nHost: h\r\n\r\n", BadTarget, 400),
        ("GET /a#frag HTTP/1.1\r\nHost: h\r\n\r\n", BadTarget, 400),
        ("GET /a\\b HTTP/1.1\r\nHost: h\r\n\r\n", BadTarget, 400),
        ("GET /a%2 HTTP/1.1\r\nHost: h\r\n\r\n", BadTarget, 400),
        ("GET /a%zz HTTP/1.1\r\nHost: h\r\n\r\n", BadTarget, 400),
        ("GET /a% HTTP/1.1\r\nHost: h\r\n\r\n", BadTarget, 400),
        ("GET /a\"b HTTP/1.1\r\nHost: h\r\n\r\n", BadTarget, 400),
        ("GET /a?b#c HTTP/1.1\r\nHost: h\r\n\r\n", BadTarget, 400),
        ("GET / HTTP/1.1\r\nHost: h\r\n bad\r\n\r\n", ObsFold, 400),
        ("GET / HTTP/1.1\r\n Host: h\r\n\r\n", ObsFold, 400),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nX: a\r\n\tb\r\n\r\n",
            ObsFold,
            400,
        ),
        ("GET / HTTP/1.1\r\nHost : h\r\n\r\n", BadFieldLine, 400),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nNoColon\r\n\r\n",
            BadFieldLine,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\n: v\r\n\r\n",
            BadFieldLine,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nA B: v\r\n\r\n",
            BadFieldLine,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\n\r\n",
            BodyNotSupported,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 99999999999999999999999\r\n\r\n",
            BodyNotSupported,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: -1\r\n\r\n",
            BadContentLength,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: +1\r\n\r\n",
            BadContentLength,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 1 2\r\n\r\n",
            BadContentLength,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 0x1\r\n\r\n",
            BadContentLength,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length:\r\n\r\n",
            BadContentLength,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 0\r\nContent-Length: 1\r\n\r\n",
            BadContentLength,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 0, 1\r\n\r\n",
            BadContentLength,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n",
            TransferEncodingUnsupported,
            501,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: gzip\r\n\r\n",
            ConflictingFraming,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\nContent-Length: 0\r\n\r\n",
            ConflictingFraming,
            400,
        ),
        (
            "GET / HTTP/1.0\r\nTransfer-Encoding: chunked\r\n\r\n",
            ConflictingFraming,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nX: a\u{0}b\r\n\r\n",
            BadByte,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nX: a\u{7f}b\r\n\r\n",
            BadByte,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nX: caf\u{e9}\r\n\r\n",
            BadByte,
            400,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nX: a\rb\r\n\r\n",
            BareCrOrLf,
            400,
        ),
        ("GET / HTTP/1.1\nHost: h\n\n", BareCrOrLf, 400),
        ("GET / HTTP/1.1\r\nHost: h\r\n\r\n\r\n", BadFieldLine, 400),
        ("", BareCrOrLf, 400),
    ];
    for (input, want, status) in cases {
        let got = p(input);
        assert_eq!(got.as_ref().err(), Some(want), "input {input:?} -> {got:?}");
        assert_eq!(want.status(), *status, "status for {input:?}");
    }
}

#[test]
fn limits_are_enforced() {
    let l = Limits {
        max_request_line: 40,
        max_header_line: 30,
        max_headers: 3,
        max_head: 200,
    };
    let ok = "GET /abc HTTP/1.1\r\nHost: h\r\n\r\n";
    assert!(parse_head(ok.as_bytes(), &l).is_ok());
    let long_line = format!("GET /{} HTTP/1.1\r\nHost: h\r\n\r\n", "a".repeat(40));
    assert_eq!(
        parse_head(long_line.as_bytes(), &l),
        Err(ParseError::RequestLineTooLong)
    );
    let long_hdr = format!("GET / HTTP/1.1\r\nHost: h\r\nX: {}\r\n\r\n", "a".repeat(30));
    assert_eq!(
        parse_head(long_hdr.as_bytes(), &l),
        Err(ParseError::HeadTooLarge)
    );
    let many = "GET / HTTP/1.1\r\nHost: h\r\nA: 1\r\nB: 2\r\nC: 3\r\n\r\n";
    assert_eq!(
        parse_head(many.as_bytes(), &l),
        Err(ParseError::HeadTooLarge)
    );
    let big = format!(
        "GET / HTTP/1.1\r\nHost: h\r\nA: {}\r\nB: {}\r\nC: {}\r\n\r\n",
        "a".repeat(25),
        "b".repeat(25),
        "c".repeat(25)
    );
    let l2 = Limits {
        max_headers: 10,
        max_head: 100,
        ..l
    };
    assert_eq!(
        parse_head(big.as_bytes(), &l2),
        Err(ParseError::HeadTooLarge)
    );
    // Exactly at the limits passes: header line of 30 octets.
    let at = format!("GET / HTTP/1.1\r\nHost: h\r\nX: {}\r\n\r\n", "a".repeat(27));
    assert!(parse_head(at.as_bytes(), &l).is_ok());
}

#[test]
fn default_limits_accept_8000_octet_request_line() {
    // RFC 9112 section 3, paragraph 5: support at least 8000 octets.
    let t = format!("GET /{} HTTP/1.1\r\nHost: h\r\n\r\n", "a".repeat(7900));
    assert!(p(&t).is_ok());
}

/// RFC 9110 section 6.2 paragraph 8: a higher minor version of HTTP/1 SHOULD be processed as 1.1,
/// with everything 1.1 requires (here: `Host`).
#[test]
fn a_higher_minor_version_is_served_as_http_1_1() {
    for v in ["HTTP/1.2", "HTTP/1.9"] {
        let r = p(&format!("GET /x {v}\r\nHost: h\r\n\r\n")).unwrap();
        assert_eq!(r.version, httpkit::Version::Http11, "{v}");
        assert!(r.persistent, "{v}");
        assert!(p(&format!("GET /x {v}\r\n\r\n")).is_err(), "{v} needs Host");
    }
}
