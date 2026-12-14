//! `resp.writer`, `resp.length`, `resp.bodiless`, `resp.no-echo` and `resp.version`.
mod rows_common;

use httpkit::{BodyPolicy, Config, Status, encode_head};
use rows_common::{
    Broken, HeadOnly, field, files, get, policies, request, run, run_with, split_head,
};

/// Every status, listed so that a new variant fails to compile here.
const STATUSES: [Status; 11] = [
    Status::Ok,
    Status::PartialContent,
    Status::BadRequest,
    Status::NotFound,
    Status::MethodNotAllowed,
    Status::UriTooLong,
    Status::RangeNotSatisfiable,
    Status::HeaderFieldsTooLarge,
    Status::InternalServerError,
    Status::NotImplemented,
    Status::VersionNotSupported,
];

#[test]
fn resp_writer_status_lines_are_the_crates_own_and_in_range() {
    for s in STATUSES {
        match s {
            Status::Ok
            | Status::PartialContent
            | Status::BadRequest
            | Status::NotFound
            | Status::MethodNotAllowed
            | Status::UriTooLong
            | Status::RangeNotSatisfiable
            | Status::HeaderFieldsTooLarge
            | Status::InternalServerError
            | Status::NotImplemented
            | Status::VersionNotSupported => {}
        }
        // None is 1xx or 204, so no caller can ask for a response that must have no length.
        assert!((200..=599).contains(&s.code()) && s.code() != 204, "{s:?}");
        let head = encode_head(s, &[]).unwrap();
        assert_eq!(
            head,
            format!("HTTP/1.1 {} {}\r\n\r\n", s.code(), s.reason()).into_bytes()
        );
    }
}

#[test]
fn resp_writer_never_sends_content_length_with_transfer_encoding() {
    for (cl, te) in [
        ("Content-Length", "Transfer-Encoding"),
        ("content-length", "TRANSFER-ENCODING"),
    ] {
        for headers in [[(cl, "1"), (te, "chunked")], [(te, "chunked"), (cl, "1")]] {
            assert!(encode_head(Status::Ok, &headers).is_err(), "{headers:?}");
        }
        assert!(encode_head(Status::Ok, &[(cl, "1")]).is_ok());
        assert!(encode_head(Status::Ok, &[(te, "chunked")]).is_ok());
    }
}

#[test]
fn resp_writer_refuses_names_that_are_not_tokens_and_values_with_bad_octets() {
    for name in ["", "A B", "A:", "A\r\n", "A\u{e9}", "(a)"] {
        assert!(encode_head(Status::Ok, &[(name, "v")]).is_err(), "{name:?}");
    }
    for b in 0..=255u8 {
        let value = format!("a{}b", char::from(b));
        let allowed = b == b'\t' || (0x20..=0x7e).contains(&b);
        assert_eq!(
            encode_head(Status::Ok, &[("X", &value)]).is_ok(),
            allowed,
            "{b:#04x}"
        );
    }
}

/// Every response the session sends with content: its `Content-Length` is the content's length.
#[test]
fn resp_length_every_response_with_content_states_its_length() {
    let long = "a".repeat(9000);
    let cases: Vec<Vec<u8>> = vec![
        get("/a.txt", ""),
        get("/a.txt", "Range: bytes=1-3\r\n"),
        get("/a.txt", "Range: bytes=500-\r\n"),
        get("/a.txt", "If-Match: \"x\"\r\n"),
        get("/missing", ""),
        get("/%2e%2e", ""),
        get(&format!("/{long}"), ""),
        get("/a.txt", &format!("X: {long}\r\n")),
        request("POST", "/a.txt", "1.1", ""),
        request("BREW", "/a.txt", "1.1", ""),
        request("GET", "/a.txt", "3.0", ""),
    ];
    for input in cases {
        let (out, _) = run(&input);
        let (head, body) = split_head(&out);
        assert!(!body.is_empty(), "{head}");
        assert_eq!(
            field(head, "Content-Length"),
            Some(body.len().to_string().as_str()),
            "{head}"
        );
        assert_eq!(field(head, "Transfer-Encoding"), None);
    }
    let (out, _) = run_with(
        Broken,
        Config::default(),
        BodyPolicy::Refuse,
        &get("/a", ""),
    );
    let (head, body) = split_head(&out);
    assert_eq!(
        field(head, "Content-Length"),
        Some(body.len().to_string().as_str())
    );
}

/// HEAD and GET of the same request have the same head. A request with `Range` is the exception
/// (the range applies to GET only) and is not in this list.
#[test]
fn resp_length_head_states_the_length_get_would_send() {
    for (target, fields) in [
        ("/a.txt", ""),
        ("/missing", ""),
        ("/%2e%2e", ""),
        ("/a.txt", "If-Match: \"x\"\r\n"),
    ] {
        let (get_out, _) = run(&get(target, fields));
        let (head_out, _) = run(&request("HEAD", target, "1.1", fields));
        let (get_head, get_body) = split_head(&get_out);
        let (head_head, head_body) = split_head(&head_out);
        assert_eq!(get_head, head_head, "{target}");
        assert_eq!(
            field(head_head, "Content-Length"),
            Some(get_body.len().to_string().as_str()),
            "{target}"
        );
        assert!(head_body.is_empty(), "{target}");
    }
}

#[test]
fn resp_bodiless_head_and_304_end_at_the_empty_line_and_the_file_is_never_read() {
    let cases = [
        (request("HEAD", "/f", "1.1", ""), "200"),
        (request("HEAD", "/f", "1.0", ""), "200"),
        (request("HEAD", "/f", "1.1", "Range: bytes=0-9\r\n"), "200"),
        (
            request("HEAD", "/f", "1.1", "If-None-Match: \"v1\"\r\n"),
            "304",
        ),
        (get("/f", "If-None-Match: \"v1\"\r\n"), "304"),
        (get("/f", "If-None-Match: *\r\nRange: bytes=0-9\r\n"), "304"),
        (
            request("HEAD", "/f", "1.1", "If-Match: \"other\"\r\n"),
            "412",
        ),
        (request("HEAD", "/%2e%2e", "1.1", ""), "400"),
    ];
    for policy in policies() {
        for (input, status) in &cases {
            let (out, _) = run_with(HeadOnly, Config::default(), policy, input);
            let (head, rest) = split_head(&out);
            assert_eq!(&head[9..12], *status, "{head}");
            assert!(rest.is_empty(), "{head}{rest:?}");
        }
    }
}

#[test]
fn resp_bodiless_a_head_refused_by_the_parser_or_the_provider_has_no_content() {
    let long = "a".repeat(20_000);
    for input in [
        format!("HEAD /{long} HTTP/1.1\r\nHost: h\r\n\r\n").into_bytes(),
        format!("HEAD / HTTP/1.1\r\nHost: h\r\nX: {long}\r\n\r\n").into_bytes(),
        b"HEAD / HTTP/1.1\r\n\r\n".to_vec(),
        b"HEAD / HTTP/1.1\nHost: h\n\n".to_vec(),
        request("HEAD", "/", "2.0", ""),
        request("HEAD", "/", "1.1", "Content-Length: 1\r\n"),
    ] {
        let (out, _) = run(&input);
        let (head, rest) = split_head(&out);
        assert!(rest.is_empty(), "{head}");
    }
    let (out, _) = run_with(
        Broken,
        Config::default(),
        BodyPolicy::Refuse,
        &request("HEAD", "/f", "1.1", ""),
    );
    assert_eq!(split_head(&out).1, b"");
}

#[test]
fn resp_bodiless_100_continue_is_a_head_and_nothing_else() {
    let input = request(
        "GET",
        "/a.txt",
        "1.1",
        "Expect: 100-continue\r\nContent-Length: 2\r\n",
    );
    let [_, drain] = policies();
    let (out, _) = run_with(files(), Config::default(), drain, &input);
    assert_eq!(out, b"HTTP/1.1 100 Continue\r\n\r\n");
}

/// Requests that fail, one per refusal, with `mark` in the target, a field value and the method.
fn refused(mark: &str) -> Vec<Vec<u8>> {
    let pad = "a".repeat(9000);
    let fields = format!("X-{mark}: {mark}\r\nCookie: {mark}\r\n");
    vec![
        get(&format!("/{mark}"), &fields),
        get(&format!("/{mark}/.."), &fields),
        get(&format!("/{mark}%zz"), &fields),
        get(&format!("/{mark}?{mark}\""), &fields),
        get(&format!("/{mark}{pad}"), &fields),
        get("/a.txt", &format!("{fields}X: {mark}{pad}\r\n")),
        get("/a.txt", &format!("{fields}Range: bytes=900-\r\n")),
        get("/a.txt", &format!("{fields}If-Match: \"{mark}\"\r\n")),
        get("/a.txt", &format!("{fields}Content-Length: {mark}\r\n")),
        [
            get("/a.txt", &format!("{fields}Content-Length: 1\r\n")),
            b"x".to_vec(),
        ]
        .concat(),
        get("/a.txt", &format!("{fields}Transfer-Encoding: {mark}\r\n")),
        get("/a.txt", &format!("{fields}Expect: {mark}\r\n")),
        get("/a.txt", &format!("{fields}Host: {mark}\r\n")),
        get("/a.txt", &format!("{mark} : v\r\n")),
        request(mark, "/a.txt", "1.1", &fields),
        request("POST", &format!("/{mark}"), "1.1", &fields),
        request("GET", &format!("/{mark}"), "9.9", &fields),
        request("GET", "/a.txt", mark, &fields),
    ]
}

#[test]
fn resp_no_echo_error_responses_are_the_same_whatever_the_request_said() {
    for policy in policies() {
        let mut errors = 0;
        for (a, b) in refused("QQONEQQ").iter().zip(&refused("ZZTWOTWOZZ")) {
            let (out_a, _) = run_with(files(), Config::default(), policy, a);
            let (out_b, _) = run_with(files(), Config::default(), policy, b);
            let shown = String::from_utf8_lossy(&out_a).into_owned();
            let status: u16 = shown[9..12].parse().unwrap();
            // `Expect` is not looked at under `Refuse`, so that one is served there.
            if status < 400 {
                assert!(shown.contains("Content-Length: 100"), "{shown}");
                continue;
            }
            errors += 1;
            assert_eq!(out_a, out_b, "{shown}");
            assert!(!shown.contains("QQONEQQ"), "{shown}");
        }
        assert!(errors >= 17, "{errors}");
    }
}

#[test]
fn resp_no_echo_a_provider_error_text_is_not_sent_either() {
    let (out, _) = run_with(
        Broken,
        Config::default(),
        BodyPolicy::Refuse,
        &get("/a", ""),
    );
    let text = String::from_utf8(out).unwrap();
    assert!(text.starts_with("HTTP/1.1 500 "), "{text}");
    assert!(!text.contains("secret"), "{text}");
}

#[test]
fn resp_version_every_response_says_http_1_1() {
    let mut cases = Vec::new();
    for version in ["1.0", "1.1", "1.2", "2.0", "0.9"] {
        for (method, target, fields) in [
            ("GET", "/a.txt", ""),
            ("GET", "/a.txt", "Connection: keep-alive\r\n"),
            ("HEAD", "/a.txt", ""),
            ("GET", "/a.txt", "Range: bytes=1-2\r\n"),
            ("GET", "/a.txt", "Range: bytes=500-\r\n"),
            ("GET", "/missing", ""),
            ("GET", "/%2e", ""),
            ("POST", "/a.txt", ""),
            ("GET", "/a.txt", "Content-Length: 1\r\n"),
        ] {
            let mut input = request(method, target, version, fields);
            if fields.starts_with("Content-Length") {
                input.push(b'x');
            }
            cases.push(input);
        }
    }
    cases.push(request(
        "GET",
        "/a.txt",
        "1.1",
        "Expect: 100-continue\r\nContent-Length: 1\r\n",
    ));
    cases.last_mut().unwrap().push(b'x');
    cases.push(b"nonsense\r\n\r\n".to_vec());
    for policy in policies() {
        for input in &cases {
            let (out, _) = run_with(files(), Config::default(), policy, input);
            assert!(
                out.starts_with(b"HTTP/1.1 "),
                "{}",
                String::from_utf8_lossy(input)
            );
        }
    }
}
