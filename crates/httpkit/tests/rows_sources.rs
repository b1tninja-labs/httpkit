//! The `src.*` rows: what the outside sources say, pinned against what the crate does.
//!
//! * `src.iana`: the tables frozen from the IANA registries (`docs/registries.md`);
//! * `src.new-rfcs`: the decisions on RFC 10008 (QUERY) and RFC 10036 (Incremental),
//!   `docs/rfc-map.md`;
//! * `src.client-view`: what browsers send by the WHATWG Fetch and URL standards,
//!   `docs/sources.md`. None of that obliges the server; the test records what it does with it;
//! * `src.read-daggers`: no row cites a section whose text has not been read.
mod rows_common;

use std::path::Path;

use httpkit::{BodyPolicy, Config, Limits, ParseError, Status, parse_head};
use rows_common::{HeadOnly, field, files, get, policies, request, run, run_with, split_head};

fn status_of(out: &[u8]) -> u16 {
    split_head(out).0[9..12].parse().unwrap()
}

// ---------------------------------------------------------------------------------------------
// src.iana
// ---------------------------------------------------------------------------------------------

/// The HTTP Method Registry as updated 2026-06-17, without the reserved `*`.
const REGISTERED_METHODS: &str = "ACL BASELINE-CONTROL BIND CHECKIN CHECKOUT CONNECT COPY DELETE \
    GET HEAD LABEL LINK LOCK MERGE MKACTIVITY MKCALENDAR MKCOL MKREDIRECTREF MKWORKSPACE MOVE \
    OPTIONS ORDERPATCH PATCH POST PRI PROPFIND PROPPATCH PUT QUERY REBIND REPORT SEARCH TRACE \
    UNBIND UNCHECKOUT UNLINK UNLOCK UPDATE UPDATEREDIRECTREF VERSION-CONTROL";

#[test]
fn src_iana_every_registered_method_is_in_its_frozen_class() {
    let mut served = Vec::new();
    let mut not_allowed = Vec::new();
    let mut not_implemented = 0;
    for m in REGISTERED_METHODS.split_whitespace() {
        let head = format!("{m} / HTTP/1.1\r\nHost: h\r\n\r\n");
        match parse_head(head.as_bytes(), &Limits::default()) {
            Ok(_) => served.push(m),
            Err(ParseError::MethodNotAllowed) => not_allowed.push(m),
            Err(ParseError::MethodNotImplemented) => not_implemented += 1,
            Err(e) => panic!("{m}: {e}"),
        }
    }
    assert_eq!(served, ["GET", "HEAD"]);
    assert_eq!(
        not_allowed,
        [
            "CONNECT", "DELETE", "OPTIONS", "PATCH", "POST", "PUT", "TRACE"
        ]
    );
    assert_eq!(not_implemented, 31);
}

/// Each code the crate can write has the description of the HTTP Status Codes registry
/// (2025-09-15) as its reason. The error codes are driven end to end in `rows_message.rs`.
#[test]
fn src_iana_status_reasons_are_the_registry_descriptions() {
    let table = [
        (Status::Ok, 200, "OK"),
        (Status::PartialContent, 206, "Partial Content"),
        (Status::BadRequest, 400, "Bad Request"),
        (Status::NotFound, 404, "Not Found"),
        (Status::MethodNotAllowed, 405, "Method Not Allowed"),
        (Status::UriTooLong, 414, "URI Too Long"),
        (Status::RangeNotSatisfiable, 416, "Range Not Satisfiable"),
        (
            Status::HeaderFieldsTooLarge,
            431,
            "Request Header Fields Too Large",
        ),
        (Status::InternalServerError, 500, "Internal Server Error"),
        (Status::NotImplemented, 501, "Not Implemented"),
        (
            Status::VersionNotSupported,
            505,
            "HTTP Version Not Supported",
        ),
    ];
    for (status, code, reason) in table {
        assert_eq!((status.code(), status.reason()), (code, reason));
    }
    // 100 and 304 are not in the public enum.
    let (out, _) = run_with(
        files(),
        Config::default(),
        BodyPolicy::Drain(httpkit::ChunkedLimits::default()),
        &get("/a.txt", "Expect: 100-continue\r\nContent-Length: 1\r\n"),
    );
    assert!(out.starts_with(b"HTTP/1.1 100 Continue\r\n\r\n"));
    let (out, _) = run_with(
        HeadOnly,
        Config::default(),
        BodyPolicy::Refuse,
        &get("/a.txt", "If-None-Match: \"v1\"\r\n"),
    );
    assert!(out.starts_with(b"HTTP/1.1 304 Not Modified\r\n"));
}

/// The registry of field names does not say which fields are singletons; the list is frozen from
/// the definitions of the fields the crate reads. A repeated one is refused or ignored.
#[test]
fn src_iana_the_frozen_singleton_fields() {
    let twice = |name: &str, a: &str, b: &str| format!("{name}: {a}\r\n{name}: {b}\r\n");
    for fields in [
        twice("Content-Length", "0", "1"),
        twice("Content-Type", "a/b", "a/c"),
        "Host: h\r\n".to_owned(),
    ] {
        assert_eq!(status_of(&run(&get("/a.txt", &fields)).0), 400, "{fields}");
    }
    let provider_answers = |fields: &str| {
        let (out, _) = run_with(
            HeadOnly,
            Config::default(),
            BodyPolicy::Refuse,
            &request("HEAD", "/a.txt", "1.1", fields),
        );
        status_of(&out)
    };
    let date = "Sun, 06 Nov 1994 08:49:37 GMT";
    // One `If-Unmodified-Since` is evaluated only against a modification date, which `HeadOnly`
    // lacks; the conditional date fields are covered with one in `conditional.rs`.
    for name in ["If-Modified-Since", "If-Unmodified-Since"] {
        assert_eq!(provider_answers(&twice(name, date, date)), 200, "{name}");
    }
    for fields in [
        twice("Range", "bytes=0-1", "bytes=0-1"),
        format!(
            "Range: bytes=0-1\r\n{}",
            twice("If-Range", "\"v1\"", "\"v1\"")
        ),
    ] {
        let (out, _) = run_with(
            files(),
            Config::default(),
            BodyPolicy::Refuse,
            &get("/a.txt", &fields),
        );
        assert_eq!(status_of(&out), 200, "{fields}");
    }
}

// ---------------------------------------------------------------------------------------------
// src.new-rfcs
// ---------------------------------------------------------------------------------------------

/// RFC 10008 defines `QUERY`. It is not implemented here, so RFC 9110 section 9.1 paragraph 10
/// makes it 501; its content is not read and the connection closes (RFC 9112 section 9.3
/// paragraph 7: read the content or close).
#[test]
fn src_new_rfcs_query_is_501_and_its_content_is_never_read_as_a_request() {
    let hidden = "GET /a.txt HTTP/1.1\r\nHost: h\r\n\r\n";
    let input = format!(
        "QUERY /a.txt HTTP/1.1\r\nHost: h\r\nContent-Type: a/b\r\nContent-Length: {}\r\n\r\n{hidden}",
        hidden.len()
    );
    for policy in policies() {
        let (out, closed) = run_with(files(), Config::default(), policy, input.as_bytes());
        assert!(closed);
        let (head, body) = split_head(&out);
        assert!(head.starts_with("HTTP/1.1 501 "), "{head}");
        assert_eq!(body, b"501 Not Implemented\n");
    }
}

/// RFC 10036 defines `Incremental`, addressed to intermediaries (section 3 paragraph 8). It changes
/// nothing about how an origin server that buffers no content answers.
#[test]
fn src_new_rfcs_incremental_changes_nothing() {
    let plain = run(&get("/a.txt", ""));
    for value in ["?1", "?0", "yes", ""] {
        let with = run(&get("/a.txt", &format!("Incremental: {value}\r\n")));
        assert_eq!(with, plain, "{value:?}");
    }
    assert_eq!(field(split_head(&plain.0).0, "Incremental"), None);
}

// ---------------------------------------------------------------------------------------------
// src.client-view
// ---------------------------------------------------------------------------------------------

#[test]
fn src_client_view_targets_a_browser_sends() {
    let cases = [
        // URL Standard 1.3: a space is sent as %20.
        ("/dir/a.txt", 200),
        ("/a%20b", 404),
        // Encoded separators are sent as written (4.4); refused.
        ("/dir%2Fa.txt", 400),
        ("/dir%5Ca.txt", 400),
        // A `%` without two hex digits is left as it is.
        ("/a%zz", 400),
        // `.` and `..` spellings are resolved before sending (4.1), so refusing them costs nothing.
        ("/dir/%2e%2e/a.txt", 400),
        ("/dir/%2E/a.txt", 400),
        // Sent unencoded in a path: not in the path percent-encode set.
        ("/a[1].txt", 400),
        ("/a|b", 400),
        // Sent unencoded in a query.
        ("/a.txt?a[]=1", 400),
        ("/a.txt?q={x}^`\\|", 400),
        // A trailing slash is kept.
        ("/dir/", 404),
        ("//a.txt", 400),
        // Non-ASCII arrives percent-encoded as UTF-8.
        ("/caf%C3%A9", 400),
    ];
    for (target, status) in cases {
        assert_eq!(status_of(&run(&get(target, "")).0), status, "{target}");
    }
}

#[test]
fn src_client_view_fields_and_methods_a_browser_sends() {
    // Fetch 2.2.2 and 4.6: the two range forms of downloads and media, a script's suffix range,
    // each with the `Accept-Encoding: identity` that goes with `Range`.
    for (range, content_range) in [
        ("bytes=10-", "bytes 10-99/100"),
        ("bytes=10-19", "bytes 10-19/100"),
        ("bytes=-5", "bytes 95-99/100"),
    ] {
        let fields = format!("Accept-Encoding: identity\r\nRange: {range}\r\n");
        let (out, closed) = run(&get("/a.txt", &fields));
        assert_eq!((status_of(&out), closed), (206, false), "{range}");
        assert_eq!(
            field(split_head(&out).0, "Content-Range"),
            Some(content_range)
        );
    }
    // Fetch 4.6: a validator from the cache.
    let (out, closed) = run_with(
        HeadOnly,
        Config::default(),
        BodyPolicy::Refuse,
        &get("/a.txt", "If-None-Match: \"v1\"\r\n"),
    );
    assert_eq!((status_of(&out), closed), (304, false));
    // Fetch 2.2.1: `patch` is not uppercased, so it arrives as written and is another method.
    let (out, _) = run(&request("patch", "/a.txt", "1.1", ""));
    assert_eq!(status_of(&out), 501);
}

// ---------------------------------------------------------------------------------------------
// src.read-daggers
// ---------------------------------------------------------------------------------------------

/// No row of the matrix carries the mark for "section located, text not read". The document is not
/// part of the published package, so outside the repository there is nothing to check.
#[test]
fn src_read_daggers_no_row_cites_an_unread_section() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    if !root.join("crates/httpkit").is_dir() {
        return;
    }
    let roadmap = std::fs::read_to_string(root.join("ROADMAP.md")).expect("ROADMAP.md");
    let rows: Vec<&str> = roadmap.lines().filter(|l| l.starts_with("| [")).collect();
    assert!(rows.len() > 100, "the matrix was not found");
    for row in rows {
        assert!(!row.contains('\u{2020}'), "unread section: {row}");
    }
}
