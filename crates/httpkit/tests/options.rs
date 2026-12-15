//! `res.options`: `OPTIONS *` and `OPTIONS /path` are `200` with `Allow` and no content.
mod rows_common;

use httpkit::{BodyPolicy, ChunkedLimits, Config, Limits, Session};
use rows_common::{Untouchable, field, files, policies, request, run_with, split_head};

const OK: &str = "HTTP/1.1 200 OK\r\nAllow: GET, HEAD, OPTIONS\r\nContent-Length: 0\r\n\r\n";

fn drain() -> BodyPolicy {
    BodyPolicy::Drain(ChunkedLimits::default())
}

fn options(target: &str, fields: &str) -> Vec<u8> {
    request("OPTIONS", target, "1.1", fields)
}

/// The output as text, and whether the session wants the connection closed. The provider panics
/// if it is asked for anything.
fn answer(policy: BodyPolicy, input: &[u8]) -> (String, bool) {
    let (out, closed) = run_with(Untouchable, Config::default(), policy, input);
    (String::from_utf8(out).unwrap(), closed)
}

fn status(out: &str) -> &str {
    &out[..out.find("\r\n").unwrap()]
}

#[test]
fn res_options_asterisk_and_any_path_are_200_with_allow_and_nothing_is_looked_up() {
    for target in [
        "*",
        "/",
        "/a.txt",
        "/missing",
        "/dir/",
        "/a/../b",
        "/a?q=1",
        "http://h",
        "http://h/a.txt",
    ] {
        for policy in policies() {
            // Twice: the connection stays open.
            let mut input = options(target, "");
            input.extend(options(target, "Content-Length: 0\r\n"));
            let (out, closed) = answer(policy, &input);
            assert_eq!(out, format!("{OK}{OK}"), "{target}");
            assert!(!closed, "{target}");
        }
    }
}

#[test]
fn res_options_ignores_preconditions_and_range() {
    let fields = "If-Match: \"x\"\r\nIf-None-Match: *\r\nRange: bytes=0-1\r\n\
        If-Unmodified-Since: Thu, 01 Jan 1970 00:00:00 GMT\r\n";
    for target in ["*", "/a.txt"] {
        let (out, _) = answer(BodyPolicy::Refuse, &options(target, fields));
        assert_eq!(out, OK, "{target}");
    }
}

#[test]
fn res_options_follows_the_connection_rules() {
    let (out, closed) = answer(BodyPolicy::Refuse, &options("*", "Connection: close\r\n"));
    let (head, body) = split_head(out.as_bytes());
    assert_eq!(field(head, "Connection"), Some("close"));
    assert!(body.is_empty() && closed);
    let (out, closed) = answer(BodyPolicy::Refuse, b"OPTIONS * HTTP/1.0\r\n\r\n");
    assert_eq!((field(&out, "Connection"), closed), (Some("close"), true));
    let (out, closed) = answer(
        BodyPolicy::Refuse,
        b"OPTIONS * HTTP/1.0\r\nConnection: keep-alive\r\n\r\n",
    );
    assert_eq!(
        (field(&out, "Connection"), closed),
        (Some("keep-alive"), false)
    );
}

#[test]
fn res_options_content_is_refused_by_default_and_discarded_under_drain() {
    let hidden = String::from_utf8(request("GET", "/hidden", "1.1", "")).unwrap();
    let length = format!("Content-Length: {}\r\n", hidden.len());
    let chunked = "Transfer-Encoding: chunked\r\n";
    let chunks = format!("{:x}\r\n{hidden}\r\n0\r\n\r\n", hidden.len());
    for target in ["*", "/", "/a.txt", "/dir/"] {
        for (fields, content, refusal) in [
            (length.as_str(), hidden.as_str(), "400 Bad Request"),
            (chunked, chunks.as_str(), "501 Not Implemented"),
        ] {
            let mut input = options(target, fields);
            input.extend_from_slice(content.as_bytes());
            input.extend(options("*", ""));

            let (out, closed) = answer(BodyPolicy::Refuse, &input);
            assert_eq!(status(&out), format!("HTTP/1.1 {refusal}"), "{target}");
            assert_eq!(out.matches("HTTP/1.1 ").count(), 1, "{out}");
            assert!(closed);

            // The content is not the next request, and the one after it is.
            let (out, closed) = answer(drain(), &input);
            assert_eq!(out, format!("{OK}{OK}"), "{target} {fields}");
            assert!(!closed);

            // With `Expect` the client is told to go on, whatever the target.
            let expecting = format!("{fields}Expect: 100-continue\r\n");
            let mut input = options(target, &expecting);
            input.extend_from_slice(content.as_bytes());
            let (out, closed) = answer(drain(), &input);
            assert_eq!(
                out,
                format!("HTTP/1.1 100 Continue\r\n\r\n{OK}"),
                "{target}"
            );
            assert!(!closed);
        }
    }
}

#[test]
fn res_options_heads_are_held_to_the_same_rules_as_get() {
    for (head, want) in [
        (
            "OPTIONS h:80 HTTP/1.1\r\nHost: h\r\n\r\n",
            "400 Bad Request",
        ),
        ("OPTIONS ** HTTP/1.1\r\nHost: h\r\n\r\n", "400 Bad Request"),
        ("OPTIONS  * HTTP/1.1\r\nHost: h\r\n\r\n", "400 Bad Request"),
        ("OPTIONS *  HTTP/1.1\r\nHost: h\r\n\r\n", "400 Bad Request"),
        ("OPTIONS * HTTP/1.1\r\n\r\n", "400 Bad Request"),
        (
            "OPTIONS /%zz HTTP/1.1\r\nHost: h\r\n\r\n",
            "400 Bad Request",
        ),
        (
            "OPTIONS * HTTP/1.1\r\nHost: h\r\nHost: h\r\n\r\n",
            "400 Bad Request",
        ),
        (
            "OPTIONS * HTTP/2.0\r\nHost: h\r\n\r\n",
            "505 HTTP Version Not Supported",
        ),
        (
            "options * HTTP/1.1\r\nHost: h\r\n\r\n",
            "501 Not Implemented",
        ),
        ("GET * HTTP/1.1\r\nHost: h\r\n\r\n", "400 Bad Request"),
    ] {
        for policy in policies() {
            let (out, closed) = answer(policy, head.as_bytes());
            assert_eq!(status(&out), format!("HTTP/1.1 {want}"), "{head:?}");
            assert!(closed, "{head:?}");
        }
    }
}

#[test]
fn res_options_head_limit_counts_the_bytes_that_arrived() {
    let head = options("*", "");
    for (max_head, want) in [(head.len(), 200), (head.len() - 1, 431)] {
        let cfg = Config {
            limits: Limits {
                max_head,
                ..Limits::default()
            },
            ..Config::default()
        };
        // All at once, so the terminator is seen together with the head.
        let mut session = Session::new(files(), cfg);
        let _ = session.feed(&head);
        let mut buf = [0; 256];
        let n = session.poll_transmit(&mut buf).unwrap();
        let out = std::str::from_utf8(&buf[..n]).unwrap();
        assert!(out.starts_with(&format!("HTTP/1.1 {want} ")), "{out}");
    }
}

#[test]
fn res_options_is_the_same_however_the_bytes_arrive() {
    let mut input = options("*", "Content-Length: 3\r\n");
    input.extend_from_slice(b"abc");
    input.extend(options("/x", ""));
    let mut session = Session::new(files(), Config::default());
    session.set_body_policy(drain());
    let mut out = Vec::new();
    let mut buf = [0; 7];
    for octet in &input {
        assert_eq!(session.feed(std::slice::from_ref(octet)), 1);
        while session.has_output() {
            let n = session.poll_transmit(&mut buf).unwrap();
            out.extend_from_slice(&buf[..n]);
        }
    }
    assert_eq!(out, format!("{OK}{OK}").into_bytes());
}
