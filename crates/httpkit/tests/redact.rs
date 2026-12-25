//! `Debug` (and, for errors, `Display`) must be safe to log: no credential-bearing field value, no
//! query, fragment or userinfo of a target, and no buffered octets.
#![allow(missing_docs)]

use core::fmt::Debug;

use httpkit::chunked::{ChunkedDecoder, ChunkedLimits, Progress, TrailerField};
use httpkit::client::{ClientConnection, ClientLimits, RequestSpec, Response};
use httpkit::conn::{self, ConnConfig, Connection, Event, Transport};
use httpkit::redirect::{FollowError, Redirect, RedirectError, RedirectPolicy};
use httpkit::uri::HttpUri;
use httpkit::{Limits, Status, Version, encode_head, parse_head};

/// Every secret in these tests contains it.
const SECRET: &str = "s3cr3t";

/// Neither as text nor as the list of numbers that `Debug` makes of octets.
fn assert_clean(shown: &str) {
    assert!(!shown.contains(SECRET), "leaked: {shown}");
    let numbers: Vec<String> = SECRET.bytes().map(|b| b.to_string()).collect();
    let flat: String = shown.split_whitespace().collect();
    assert!(!flat.contains(&numbers.join(",")), "leaked octets: {shown}");
}

/// The plain and the pretty form, both clean; the plain one is returned.
fn debug<T: Debug + ?Sized>(value: &T) -> String {
    assert_clean(&format!("{value:#?}"));
    let shown = format!("{value:?}");
    assert_clean(&shown);
    shown
}

fn has(shown: &str, parts: &[&str]) {
    for part in parts {
        assert!(shown.contains(part), "no {part:?} in {shown}");
    }
}

const CREDENTIALS: &[(&str, &str)] = &[
    ("Authorization", "Bearer s3cr3t-a"),
    ("PROXY-AUTHORIZATION", "Basic s3cr3t-b"),
    ("cookie", "id=s3cr3t-c"),
    ("Set-Cookie", "id=s3cr3t-d"),
    ("X-Api-Key", "s3cr3t-e"),
    ("X-Auth-Token", "s3cr3t-f"),
    ("Accept", "text/plain"),
];

fn head_with_credentials(start: &str) -> Vec<u8> {
    let mut text = format!("{start}\r\n");
    for (name, value) in CREDENTIALS {
        for part in [*name, ": ", *value, "\r\n"] {
            text.push_str(part);
        }
    }
    text.push_str("\r\n");
    text.into_bytes()
}

#[test]
fn request_spec() {
    let spec = RequestSpec {
        method: "POST",
        target: "/path?token=s3cr3t",
        host: "user:s3cr3t@example.org",
        headers: CREDENTIALS,
        body: b"password=s3cr3t",
    };
    let shown = debug(&spec);
    has(
        &shown,
        &[
            "POST",
            "/path?<redacted>",
            "@example.org",
            "\"Authorization\"",
            "text/plain",
            "15 bytes",
        ],
    );
}

#[test]
fn uri() {
    let uri = HttpUri::parse("https://example.org:8443/p?sig=s3cr3t#access_token=s3cr3t").unwrap();
    let shown = debug(&uri);
    has(&shown, &["example.org", "8443", "/p?<redacted>"]);
    // `Display` is the URI itself and stays whole.
    assert_eq!(
        uri.to_string(),
        "https://example.org:8443/p?sig=s3cr3t#access_token=s3cr3t"
    );
}

#[test]
fn redirect_and_its_policy_names() {
    let uri = HttpUri::parse("https://example.org/start?code=s3cr3t").unwrap();
    let mut headers = CREDENTIALS.to_vec();
    headers.push(("X-Custom-Key", "s3cr3t-custom"));
    let policy = RedirectPolicy::new(3).sensitive_header("x-custom-KEY");
    let redirect = Redirect::new(policy, "PUT", uri, &headers, b"s3cr3t body");
    let shown = debug(&redirect);
    has(
        &shown,
        &[
            "PUT",
            "/start?<redacted>",
            "X-Custom-Key",
            "text/plain",
            "11 bytes",
        ],
    );
}

fn response() -> Response {
    Response {
        version: Version::Http11,
        status: 302,
        headers: vec![
            ("set-cookie".to_owned(), "id=s3cr3t".to_owned()),
            (
                "location".to_owned(),
                "https://u:s3cr3t@example.org/cb?code=s3cr3t".to_owned(),
            ),
            ("content-location".to_owned(), "//s3cr3t@h/x".to_owned()),
            ("referer".to_owned(), "/from#s3cr3t".to_owned()),
            ("server".to_owned(), "unit".to_owned()),
        ],
        body: b"s3cr3t page".to_vec(),
    }
}

#[test]
fn client_response_and_follow_error() {
    let shown = debug(&response());
    has(
        &shown,
        &[
            "302",
            "set-cookie",
            "@example.org/cb?<redacted>",
            "@h/x",
            "/from#<redacted>",
            "unit",
            "11 bytes",
        ],
    );
    let error: FollowError<std::io::Error> = FollowError::Redirect {
        error: RedirectError::Refused,
        response: Box::new(response()),
    };
    debug(&error);
    assert_clean(&error.to_string());
}

#[test]
fn client_connection_buffers() {
    let mut connection = ClientConnection::new(ClientLimits::default());
    connection
        .send_request(&RequestSpec {
            method: "POST",
            target: "/?k=s3cr3t",
            host: "example.org",
            headers: &[("Authorization", "Bearer s3cr3t")],
            body: b"s3cr3t",
        })
        .unwrap();
    has(&debug(&connection), &["ClientConnection"]);
    connection.advance_transmit(usize::MAX);
    // Part of a head, then part of a body.
    connection
        .feed(b"HTTP/1.1 200 OK\r\nSet-Cookie: id=s3cr3t\r\n")
        .unwrap();
    debug(&connection);
    connection
        .feed(b"Content-Length: 20\r\n\r\ns3cr3t")
        .unwrap();
    debug(&connection);
}

#[test]
fn client_connection_inside_a_chunked_trailer() {
    let mut connection = ClientConnection::new(ClientLimits::default());
    connection
        .send_request(&RequestSpec {
            method: "GET",
            target: "/",
            host: "example.org",
            headers: &[],
            body: b"",
        })
        .unwrap();
    connection.advance_transmit(usize::MAX);
    connection
        .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nSet-Cookie: s3cr3t\r\nCookie: s3cr3t")
        .unwrap();
    debug(&connection);
}

#[test]
fn server_request() {
    let head = head_with_credentials("GET /f?token=s3cr3t HTTP/1.1\r\nHost: example.org");
    let request = parse_head(&head, &Limits::default()).unwrap();
    let shown = debug(&request);
    has(
        &shown,
        &["/f", "authorization", "text/plain", "example.org"],
    );
}

#[test]
fn conn_request_head_and_events() {
    let mut connection = Connection::new(ConnConfig::default(), Transport::Plain);
    connection.feed(&head_with_credentials(
        "PUT /f?token=s3cr3t HTTP/1.1\r\nHost: example.org\r\nTransfer-Encoding: chunked",
    ));
    connection.feed(b"6\r\ns3cr3t\r\n0\r\nAuthorization: s3cr3t\r\n\r\n");
    let mut seen = Vec::new();
    while let Some(event) = connection.poll_event() {
        let shown = debug(&event);
        match event {
            Event::Head(head) => {
                has(&debug(&*head), &["PUT", "/f", "text/plain"]);
                seen.push("head");
            }
            Event::Body(_) => {
                has(&shown, &["6 bytes"]);
                seen.push("body");
            }
            Event::End(_) => {
                has(&shown, &["Authorization"]);
                seen.push("end");
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(seen, ["head", "body", "end"]);
}

#[test]
fn conn_response() {
    let response = conn::Response::new(200)
        .header("Set-Cookie", "id=s3cr3t")
        .header("Content-Type", "text/plain")
        .body(b"s3cr3t".to_vec());
    has(
        &debug(&response),
        &["200", "Set-Cookie", "text/plain", "6 bytes"],
    );
}

#[test]
fn trailers_and_the_decoder_that_holds_them() {
    let field = TrailerField {
        name: "Set-Cookie".to_owned(),
        value: "s3cr3t".to_owned(),
    };
    has(&debug(&field), &["Set-Cookie", "<redacted>"]);

    let mut decoder = ChunkedDecoder::new(ChunkedLimits::default());
    let mut body = Vec::new();
    // Stops inside the second trailer value.
    let (_, progress) = decoder
        .feed(b"0\r\nCookie: s3cr3t\r\nAuthorization: s3cr3t", &mut body)
        .unwrap();
    assert_eq!(progress, Progress::NeedMore);
    has(&debug(&decoder), &["ChunkedDecoder", "Cookie"]);
}

#[test]
fn response_error() {
    for (name, value) in [
        ("Authorization", "Bearer s3cr3t\n"),
        ("set-cookie", "s3cr3t\r\n"),
        // A name with something stuck to it is refused; it is still recognised.
        ("Cookie ", "s3cr3t"),
        ("Cookie: s3cr3t", "x"),
        ("Location", "/x?code=s3cr3t\n"),
    ] {
        let error = encode_head(Status::Ok, &[(name, value)]).unwrap_err();
        debug(&error);
        assert_clean(&error.to_string());
    }
    let error = encode_head(Status::Ok, &[("X-Note", "a\nb")]).unwrap_err();
    assert_eq!(error.0, "X-Note: \"a\\nb\"");
}

#[test]
fn a_secret_name_with_any_stray_character_is_still_recognised() {
    for name in [
        "Cookie\0",
        "\u{feff}Authorization",
        "Authorization\u{7f}",
        "\"Set-Cookie\"",
        "X-Api-Key;",
    ] {
        let error = encode_head(Status::Ok, &[(name, "s3cr3t")]).unwrap_err();
        debug(&error);
        assert_clean(&error.to_string());
    }
}

#[test]
fn userinfo_in_a_host_field() {
    let spec = RequestSpec {
        method: "GET",
        target: "/",
        host: "example.org",
        headers: &[("HOST", "u:s3cr3t@example.org")],
        body: b"",
    };
    has(&debug(&spec), &["@example.org"]);
}

#[test]
fn network_path_userinfo_behind_leading_whitespace() {
    for value in [" //u:s3cr3t@h/x", "\t//u:s3cr3t@h/x"] {
        let response = conn::Response::new(302).header("Location", value);
        has(&debug(&response), &["@h/x"]);
    }
    let error = encode_head(Status::Ok, &[("Location", "\r\n//u:s3cr3t@h/x")]).unwrap_err();
    debug(&error);
    assert_clean(&error.to_string());
}

#[test]
fn a_refused_name_cannot_start_a_new_log_line() {
    for name in [
        "X\r\nforged: yes",
        "X\nforged",
        "X\u{2028}forged",
        "X\u{1b}[2J",
    ] {
        let error = encode_head(Status::Ok, &[(name, "v")]).unwrap_err();
        let shown = error.to_string();
        let raw = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
        assert!(!shown.contains(raw), "raw control character: {shown:?}");
    }
}
