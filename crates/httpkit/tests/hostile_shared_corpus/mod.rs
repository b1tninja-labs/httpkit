//! The fixtures shared by the `hostile_shared_*` suites.
//!
//! Three sources, so that "every `smug.*` and `hdr.*` fixture" does not depend on a hand copy:
//!
//! 1. every string literal in the request suites that looks like a request, and every byte-string
//!    literal in the chunked suites, read from the sources themselves (a new literal fixture is
//!    covered without editing this file);
//! 2. the fixtures those suites build with `format!` from a fragment (request lines, field lines,
//!    targets, values), repeated here because no literal holds them whole;
//! 3. the size-limit fixtures of the `hdr.*` rows, built from a `Limits`.
#![allow(dead_code, missing_docs)]

use std::fmt::Write as _;

use httpkit::{Config, Limits, MemoryFiles};

use crate::hostile_shared_lex::{Token, lex};

pub const HIDDEN: &str = "GET /x HTTP/1.1\r\nHost: h\r\n\r\n";

/// A named input.
#[derive(Debug, Clone)]
pub struct Fixture {
    pub name: String,
    pub bytes: Vec<u8>,
}

fn fixture(name: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Fixture {
    Fixture {
        name: name.into(),
        bytes: bytes.into(),
    }
}

/// The files the session fixtures are served from: small, so a run is cheap.
pub fn files() -> MemoryFiles {
    let mut f = MemoryFiles::new();
    f.insert("/x", b"x".to_vec());
    f.insert("/boot/a.efi", (0..200u8).collect());
    f.insert("/empty.bin", Vec::new());
    f
}

pub fn small_limits() -> Limits {
    Limits {
        max_request_line: 64,
        max_header_line: 48,
        max_headers: 4,
        max_head: 160,
    }
}

pub fn config(limits: Limits) -> Config {
    Config {
        limits,
        ..Config::default()
    }
}

fn literals(file: &str, source: &str) -> Vec<Fixture> {
    lex(source)
        .into_iter()
        .filter_map(|t| match t {
            Token::Str(v) => Some(v),
            _ => None,
        })
        .enumerate()
        .map(|(i, v)| fixture(format!("{file}#{i}"), v))
        .collect()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// Source 1, requests.
pub fn extracted_requests() -> Vec<Fixture> {
    let sources = [
        ("smuggling.rs", include_str!("../smuggling.rs")),
        (
            "hostile_smuggling.rs",
            include_str!("../hostile_smuggling.rs"),
        ),
        ("hostile_rows.rs", include_str!("../hostile_rows.rs")),
        ("hostile_limits.rs", include_str!("../hostile_limits.rs")),
        ("hostile_split.rs", include_str!("../hostile_split.rs")),
        ("hostile_sweep.rs", include_str!("../hostile_sweep.rs")),
        ("hostile_range.rs", include_str!("../hostile_range.rs")),
        ("parser.rs", include_str!("../parser.rs")),
        ("session.rs", include_str!("../session.rs")),
    ];
    sources
        .iter()
        .flat_map(|(f, s)| literals(f, s))
        .filter(|f| {
            f.bytes.len() < 4096
                && (contains(&f.bytes, b"\r\n\r\n")
                    || contains(&f.bytes, b"\n\n")
                    || contains(&f.bytes, b"HTTP/"))
        })
        .collect()
}

/// Source 1, chunked streams (fragments included: they are inputs too).
pub fn extracted_chunked() -> Vec<Fixture> {
    let sources = [
        ("chunked.rs", include_str!("../chunked.rs")),
        ("hostile_chunked.rs", include_str!("../hostile_chunked.rs")),
    ];
    sources
        .iter()
        .flat_map(|(f, s)| literals(f, s))
        .filter(|f| f.bytes.len() < 4096 && (f.bytes.contains(&b'\r') || f.bytes.contains(&b'\n')))
        .collect()
}

/// Source 2.
#[allow(clippy::too_many_lines)] // one flat list of fixtures
pub fn built_requests() -> Vec<Fixture> {
    let mut v = Vec::new();
    let mut head = |name: &str, text: String| v.push(fixture(format!("{name}: {text:?}"), text));
    // `smug.reqline-ws`, `smug.no-autocorrect`, `smug.version-forms`, `msg.target.forms`.
    let lines = [
        "GET  /x HTTP/1.1",
        "GET /x  HTTP/1.1",
        " GET /x HTTP/1.1",
        "GET /x HTTP/1.1 ",
        "GET\t/x\tHTTP/1.1",
        "GET /x HTTP/1.1 \t",
        "   ",
        "GET",
        "GET /x",
        "GET /x HTTP/1.1 extra",
        "GET /x HTTP/1.1\t",
        "GET\u{b}/x\u{b}HTTP/1.1",
        "GET\u{c}/x\u{c}HTTP/1.1",
        "GET\r/x\rHTTP/1.1",
        "GET /boot/a.efi junk HTTP/1.1",
        "GET /x ?a=b HTTP/1.1",
        "GET /boot/a.efi\tjunk HTTP/1.1",
        "GET /boot/a.efi\u{1} HTTP/1.1",
        "GET /boot/a.efi\u{7f} HTTP/1.1",
        "GET /boot/a.efi\u{0}junk HTTP/1.1",
        "GET /boot/caf\u{e9} HTTP/1.1",
        "GET /boot/a.efi%2 HTTP/1.1",
        "GET /boot/a.efi%zz HTTP/1.1",
        "GET /boot/a.efi\" HTTP/1.1",
        "GET /boot/a.efi<x> HTTP/1.1",
        "GET /boot\\a.efi HTTP/1.1",
        "GET /boot/a.efi#frag HTTP/1.1",
        "GET /x http/1.1",
        "GET /x HTTP/1.10",
        "GET /x HTTP/01.1",
        "GET /x HTTP/1.",
        "GET /x HTTP/ 1.1",
        "GET /x HTTP/1.1.1",
        "GET /x HTTP/0.9",
        "GET /x HTTP/2.0",
        "GET /x HTTP/1.2",
        "GET http://h/a HTTP/1.1",
        "GET HTTP://h HTTP/1.1",
        "GET http://h?q=1 HTTP/1.1",
        "HEAD * HTTP/1.1",
        "GET h:80 HTTP/1.1",
        "OPTIONS * HTTP/1.1",
        "CONNECT h:80 HTTP/1.1",
        "GET https://h/x HTTP/1.1",
        "GET http:///x HTTP/1.1",
        "GET http://u:p@h/x HTTP/1.1",
        "GET x HTTP/1.1",
        "GET //h/x HTTP/1.1",
    ];
    for l in lines {
        head("request line", format!("{l}\r\nHost: h\r\n\r\n"));
    }
    // `smug.method-forms`.
    for m in [
        "get", "head", "FOO", "PROPFIND", "G.T", "POST", "PUT", "DELETE", "TRACE", "PATCH",
        "GET\t", "G\tT", "G(T", "[GET]", "GET\u{0}", "G\u{e9}T", "G\rT", "",
    ] {
        head("method", format!("{m} /x HTTP/1.1\r\nHost: h\r\n\r\n"));
    }
    head(
        "100-octet method",
        format!("{} /x HTTP/1.1\r\nHost: h\r\n\r\n", "A".repeat(100)),
    );
    // `smug.host-dup`.
    for l in [
        "Host: h\r\nHost: h\r\n",
        "Host: h\r\nHost: g\r\n",
        "HOST: h\r\nHost: g\r\n",
        "Host: h\r\nhOsT: g\r\n",
        "Host: h\r\nX: y\r\nHost: h\r\n",
        "Host:\r\nHost: h\r\n",
        "Host:\r\nhost:\r\n",
        "X: y\r\n",
        "Host:\r\n",
        "Host:  \t \r\n",
    ] {
        head("host lines", format!("GET /x HTTP/1.1\r\n{l}\r\n"));
    }
    // `smug.cl-forms` and the numerals.
    for value in [
        "1.0",
        "5k",
        "5 bytes",
        "1e3",
        "0 0",
        "0,1",
        "00x0",
        "18446744073709551616",
    ] {
        head(
            "content-length",
            format!("GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: {value}\r\n\r\n"),
        );
    }
    // `smug.leftover`: a declared body that is itself a request.
    for n in [1, HIDDEN.len()] {
        head(
            "declared body",
            format!("GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: {n}\r\n\r\n"),
        );
    }
    // Targets the sandbox refuses, and a ranged and a HEAD request.
    for t in [
        "/./x",
        "/../x",
        "/a/../x",
        "/%2e%2e/x",
        "/boot%2f..%2fx",
        "/..%5cx",
        "/x/",
        "//x",
        "/x%00",
        "/x%2",
        "/x%252f",
        "/x::$DATA",
        "/c:/x",
        "/x.",
        "/x%20",
        "/CON",
        "/%7f",
        "/%c3%a9",
        "/x?../",
        "http://h/%2e%2e/x",
    ] {
        head("target", format!("GET {t} HTTP/1.1\r\nHost: h\r\n\r\n"));
    }
    for r in ["bytes=0-9", "bytes=-1", "bytes=9999-", "bytes=0-0,1-1"] {
        head(
            "range",
            format!("GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: {r}\r\n\r\n"),
        );
    }
    v
}

/// Well-formed requests that are served: the ones whose every strict prefix must be waited for.
pub fn valid_requests() -> Vec<Fixture> {
    [
        "GET /x HTTP/1.1\r\nHost: h\r\n\r\n",
        "HEAD /boot/a.efi HTTP/1.1\r\nHost: 10.0.0.1:8080\r\nConnection: close\r\n\r\n",
        "GET /boot/a.efi HTTP/1.1\r\nHost: [2001:db8::1]\r\nRange: bytes=10-99\r\n\r\n",
        "GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: bytes=900-\r\n\r\n",
        "GET http://h/boot/a%2eefi?q=1 HTTP/1.0\r\nConnection: keep-alive\r\n\r\n",
        "\r\nGET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 0\r\n\r\n",
    ]
    .iter()
    .map(|s| fixture(format!("valid {s:?}"), *s))
    .collect()
}

/// Every request fixture of sources 1 and 2 and the valid ones, without duplicates.
pub fn request_fixtures() -> Vec<Fixture> {
    let mut seen = std::collections::BTreeSet::new();
    extracted_requests()
        .into_iter()
        .chain(built_requests())
        .chain(valid_requests())
        .filter(|f| seen.insert(f.bytes.clone()))
        .collect()
}

/// A `GET /x` whose request line is exactly `n` octets (the query never picks the file).
pub fn request_line_of(n: usize) -> String {
    let pad = n - "GET /x? HTTP/1.1".len();
    format!("GET /x?{} HTTP/1.1", "q".repeat(pad))
}

/// A head with exactly `fields` field lines, `Host` included.
pub fn head_with_fields(fields: usize) -> String {
    let mut s = String::from("GET /x HTTP/1.1\r\nHost: h\r\n");
    for i in 1..fields {
        write!(s, "X{i}: v\r\n").expect("writing to a String");
    }
    s.push_str("\r\n");
    s
}

/// A head of exactly `total` octets whose field lines are each at most `line` octets.
pub fn head_of(total: usize, line: usize) -> String {
    let mut s = String::from("GET /x HTTP/1.1\r\nHost: h\r\n");
    loop {
        let left = total - s.len() - 2; // the final CRLF
        if left == 0 {
            break;
        }
        // Each field is "a:" + padding + CRLF; never leave less than 4 octets for the next.
        let mut take = left.min(line + 2);
        if left - take != 0 && left - take < 4 {
            take -= 4;
        }
        s.push_str("a:");
        s.push_str(&"v".repeat(take - 4));
        s.push_str("\r\n");
    }
    s.push_str("\r\n");
    assert_eq!(s.len(), total);
    s
}

/// Source 3: the `hdr.*` shapes at and one over each limit of `l`.
///
/// Two shapes are not here because the session answers them differently according to how they
/// arrive; see [`split_defects`].
pub fn hdr_fixtures(l: &Limits) -> Vec<Fixture> {
    let host = "Host: h\r\n";
    let line = |n: usize| format!("{}\r\n{host}\r\n", request_line_of(n));
    let field = |n: usize| format!("GET /x HTTP/1.1\r\n{host}X: {}\r\n\r\n", "a".repeat(n - 3));
    let mut endless_fields = String::from("GET /x HTTP/1.1\r\nHost: h\r\n");
    while endless_fields.len() <= l.max_head + 40 {
        endless_fields.push_str("a:b\r\n");
    }
    vec![
        fixture("request line one over", line(l.max_request_line + 1)),
        fixture(
            "long method",
            format!(
                "{} /x HTTP/1.1\r\n{host}\r\n",
                "A".repeat(l.max_request_line + 1)
            ),
        ),
        fixture(
            "endless request line",
            format!("GET /{}", "a".repeat(l.max_request_line + 40)),
        ),
        fixture("field line at", field(l.max_header_line)),
        fixture("field line one over", field(l.max_header_line + 1)),
        fixture("field count at", head_with_fields(l.max_headers)),
        fixture("field count one over", head_with_fields(l.max_headers + 1)),
        fixture("head at", head_of(l.max_head, l.max_header_line)),
        fixture("head one over", head_of(l.max_head + 1, l.max_header_line)),
        fixture("endless fields", endless_fields),
    ]
}

/// The two inputs, built on `l`, that the session at this revision answers differently depending
/// on where the bytes were cut (`docs/evidence-hostile.md`, `hostile.differential`).
pub fn split_defects(l: &Limits) -> Vec<Fixture> {
    vec![
        fixture(
            "request line at the limit",
            format!("{}\r\nHost: h\r\n\r\n", request_line_of(l.max_request_line)),
        ),
        fixture(
            "request line one over, then a bare LF",
            format!(
                "{}\r\nHost: h\n\r\n",
                request_line_of(l.max_request_line + 1)
            ),
        ),
    ]
}
