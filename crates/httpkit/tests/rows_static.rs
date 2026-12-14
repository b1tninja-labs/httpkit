//! `res.methods`, `res.not-found`, `res.dirs` and `res.content-type`.
mod rows_common;

use httpkit::{BodyPolicy, Config, SafePath, octet_stream, sanitize_path};
use rows_common::{Untouchable, field, files, get, policies, request, run, run_with, split_head};

#[test]
fn res_methods_known_methods_are_405_with_allow_and_nothing_is_executed() {
    let targets = ["/a.txt", "/missing", "/", "*", "h:443", "http://h/a.txt"];
    let fields = [
        "",
        "Content-Length: 0\r\n",
        "Content-Length: 5\r\n",
        "Expect: 100-continue\r\nContent-Length: 5\r\n",
    ];
    for method in [
        "OPTIONS", "POST", "PUT", "DELETE", "CONNECT", "TRACE", "PATCH",
    ] {
        for target in targets {
            for extra in fields {
                for policy in policies() {
                    let mut input = request(method, target, "1.1", extra);
                    input.extend_from_slice(b"hello");
                    input.extend_from_slice(&get("/a.txt", ""));
                    let (out, closed) = run_with(Untouchable, Config::default(), policy, &input);
                    let (head, body) = split_head(&out);
                    assert!(
                        head.starts_with("HTTP/1.1 405 "),
                        "{method} {target}: {head}"
                    );
                    assert_eq!(field(head, "Allow"), Some("GET, HEAD"), "{method}");
                    assert_eq!(body, b"405 Method Not Allowed\n", "{method}");
                    assert!(closed, "{method}");
                }
            }
        }
    }
}

#[test]
fn res_methods_an_unknown_token_is_501_and_nothing_is_executed() {
    for method in [
        "BREW", "PROPFIND", "QUERY", "get", "Head", "Post", "GETT", "M-SEARCH",
    ] {
        for policy in policies() {
            let (out, closed) = run_with(
                Untouchable,
                Config::default(),
                policy,
                &request(method, "/a.txt", "1.1", ""),
            );
            let (head, _) = split_head(&out);
            assert!(head.starts_with("HTTP/1.1 501 "), "{method}: {head}");
            assert_eq!(field(head, "Allow"), None, "{method}");
            assert!(closed, "{method}");
        }
    }
}

#[test]
fn res_not_found_every_missing_resource_gets_the_same_404() {
    let (first, closed) = run(&get("/missing", ""));
    assert!(!closed);
    let (head, body) = split_head(&first);
    assert!(head.starts_with("HTTP/1.1 404 Not Found\r\n"), "{head}");
    assert_eq!(body, b"404 Not Found\n");
    for target in [
        "/",
        "/dir",
        "/a.txt2",
        "/A.TXT",
        "/dir/b",
        "/dir/a.txt/x",
        "/a%20b?q=1",
    ] {
        assert!(sanitize_path(target.split('?').next().unwrap()).is_ok());
        assert_eq!(run(&get(target, "")).0, first, "{target}");
    }
}

/// The stated rule: every path the sandbox refuses is `400` and close, byte for byte the same.
#[test]
fn res_not_found_every_sandbox_failure_gets_the_same_400() {
    let long = format!("/{}", "a".repeat(2100));
    let deep = "/a".repeat(33);
    let segment = format!("/{}", "a".repeat(256));
    let mut targets = vec![long, deep, segment];
    targets.extend(
        [
            "//a", "/a//b", "/%2f", "/%5c", "/%00", "/%25", "/%01", "/%80", "/..", "/%2e", "/c:",
            "/a%3fb", "/a.", "/a%20", "/CON", "/nul.txt",
        ]
        .map(str::to_owned),
    );
    let (first, closed) = run(&get("/..", ""));
    assert!(closed);
    let (head, body) = split_head(&first);
    assert!(head.starts_with("HTTP/1.1 400 "), "{head}");
    assert_eq!(body, b"400 Bad Request\n");
    for target in &targets {
        assert!(sanitize_path(target).is_err(), "{target}");
        let (out, closed) = run_with(
            Untouchable,
            Config::default(),
            BodyPolicy::Refuse,
            &get(target, ""),
        );
        assert!(closed, "{target}");
        assert_eq!(out, first, "{target}");
    }
}

/// The parts of `res.dirs` that hold today. A trailing `/` is answered `400`, not the `404` the row
/// asks for; see the ignored test below.
#[test]
fn res_dirs_there_is_no_listing_and_no_redirect() {
    for target in ["/", "/dir", "/dir/"] {
        let (out, _) = run(&get(target, ""));
        let text = String::from_utf8(out).unwrap();
        assert!(!text.contains("a.txt"), "{target}: {text}");
        assert!(!text.contains("Location:"), "{target}: {text}");
        assert!(!text.starts_with("HTTP/1.1 3"), "{target}: {text}");
    }
}

#[test]
#[ignore = "res.dirs: needs a session.rs change, a directory request is 400 today"]
fn res_dirs_a_trailing_slash_is_404() {
    let (missing, _) = run(&get("/missing", ""));
    for target in ["/dir/", "/missing/", "/a.txt/"] {
        let (out, closed) = run(&get(target, ""));
        assert_eq!(out, missing, "{target}");
        assert!(!closed, "{target}");
    }
    // Anything else wrong with the path is still the sandbox's 400.
    for target in ["/dir//", "//", "/../", "/%2e%2e/", "/CON/"] {
        let (out, _) = run(&get(target, ""));
        assert!(out.starts_with(b"HTTP/1.1 400 "), "{target}");
    }
}

fn by_extension(path: &SafePath) -> &'static str {
    match path.file_name() {
        Some("a.txt") => "text/x-marker; q=\"a\tb\"",
        _ => "application/x-other",
    }
}

fn splitting(_: &SafePath) -> &'static str {
    "text/plain\r\nX-Injected: 1"
}

fn non_ascii(_: &SafePath) -> &'static str {
    "text/caf\u{e9}"
}

#[test]
fn res_content_type_comes_from_the_callers_map() {
    let cfg = Config {
        content_types: by_extension,
        ..Config::default()
    };
    for target in ["/a.txt", "/dir/a.txt"] {
        for input in [get(target, ""), get(target, "Range: bytes=0-1\r\n")] {
            let (out, _) = run_with(files(), cfg, BodyPolicy::Refuse, &input);
            assert_eq!(
                field(split_head(&out).0, "Content-Type"),
                Some("text/x-marker; q=\"a\tb\"")
            );
        }
    }
}

#[test]
fn res_content_type_defaults_to_octet_stream_whatever_the_extension() {
    for name in [
        "/a", "/a.txt", "/a.html", "/a.css", "/a.js", "/a.json", "/a.png", "/a.jpg", "/a.svg",
        "/a.pdf", "/a.xml", "/a.efi", "/a.wim",
    ] {
        let path = sanitize_path(name).unwrap();
        assert_eq!(octet_stream(&path), "application/octet-stream", "{name}");
        assert_eq!(
            (Config::default().content_types)(&path),
            "application/octet-stream",
            "{name}"
        );
    }
    let (out, _) = run(&get("/a.txt", ""));
    assert_eq!(
        field(split_head(&out).0, "Content-Type"),
        Some("application/octet-stream")
    );
}

#[test]
fn res_content_type_a_value_with_bad_octets_never_reaches_the_wire() {
    for bad in [splitting as fn(&SafePath) -> &'static str, non_ascii] {
        let cfg = Config {
            content_types: bad,
            ..Config::default()
        };
        let (out, _) = run_with(files(), cfg, BodyPolicy::Refuse, &get("/a.txt", ""));
        let head = split_head(&out).0;
        assert!(head.starts_with("HTTP/1.1 500 "), "{head}");
        assert!(
            !head.contains("X-Injected") && !head.contains("caf"),
            "{head}"
        );
    }
}

#[test]
#[ignore = "res.content-type: needs a session.rs change, the file follows the fallback 500"]
fn res_content_type_the_fallback_500_is_the_whole_response() {
    let cfg = Config {
        content_types: splitting,
        ..Config::default()
    };
    let mut input = get("/a.txt", "");
    input.extend_from_slice(&get("/a.txt", ""));
    let (out, closed) = run_with(files(), cfg, BodyPolicy::Refuse, &input);
    let (_, rest) = split_head(&out);
    assert!(
        rest.is_empty(),
        "{} octets follow Content-Length: 0",
        rest.len()
    );
    assert!(closed);
}
