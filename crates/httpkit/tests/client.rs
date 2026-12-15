//! The HTTP/1.1 client: what it writes, how it reads each framing of RFC 9112 section 6.3, when a
//! connection is reused, and `exchange` over an in-memory stream.
#![allow(missing_docs)]

mod client_common;

use std::collections::VecDeque;
use std::error::Error as _;
use std::io::{self, Read, Write};
use std::ops::ControlFlow;

use client_common::{FIXTURES, drain, run, run_pieces, sent, spec};
use httpkit::client::{
    ClientConnection, ClientError, ClientLimits, ExchangeError, RequestSpec, exchange,
    exchange_with,
};
use httpkit::{Config, MemoryFiles, Session, Version};

fn written(request: &RequestSpec<'_>) -> Vec<u8> {
    let mut connection = ClientConnection::new(ClientLimits::default());
    connection.send_request(request).unwrap();
    drain(&mut connection, 7)
}

#[test]
fn default_limits_are_the_documented_ones() {
    let limits = ClientLimits::default();
    assert_eq!(
        (
            limits.max_head,
            limits.max_fields,
            limits.max_body,
            limits.max_interim
        ),
        (16384, 64, 65536, 8)
    );
    let chunked = httpkit::ChunkedLimits::default();
    assert_eq!(
        (
            limits.max_size_line,
            limits.max_chunk_ext_total,
            limits.max_trailer_total,
            limits.max_trailer_fields,
            limits.max_chunk_overhead
        ),
        (
            chunked.max_size_line,
            chunked.max_chunk_ext_total,
            chunked.max_trailer_total,
            chunked.max_trailer_fields,
            chunked.max_chunk_overhead
        )
    );
}

#[test]
fn the_request_has_host_first_and_a_length_only_where_one_belongs() {
    assert_eq!(
        written(&spec("GET", "/a?b=%20")),
        b"GET /a?b=%20 HTTP/1.1\r\nHost: example.org\r\n\r\n"
    );
    for method in ["POST", "PUT", "PATCH"] {
        assert_eq!(
            written(&spec(method, "/")),
            format!("{method} / HTTP/1.1\r\nHost: example.org\r\nContent-Length: 0\r\n\r\n")
                .into_bytes()
        );
    }
    for method in ["HEAD", "DELETE", "post"] {
        assert!(
            !written(&spec(method, "/"))
                .windows(7)
                .any(|w| w == b"Content")
        );
    }
    let request = RequestSpec {
        method: "DELETE",
        target: "/x",
        host: "[2001:db8::1]:8443",
        headers: &[("A", "1"), ("B", ""), ("C", "x\ty z")],
        body: b"abc",
    };
    assert_eq!(
        written(&request),
        b"DELETE /x HTTP/1.1\r\nHost: [2001:db8::1]:8443\r\nA: 1\r\nB: \r\nC: x\ty z\r\n\
          Content-Length: 3\r\n\r\nabc"
    );
    assert_eq!(
        written(&spec("OPTIONS", "*")),
        b"OPTIONS * HTTP/1.1\r\nHost: example.org\r\n\r\n"
    );
}

#[test]
fn poll_transmit_with_no_room_takes_nothing() {
    let mut connection = ClientConnection::new(ClientLimits::default());
    assert_eq!(connection.poll_transmit(&mut [0; 8]), 0);
    connection.send_request(&spec("GET", "/")).unwrap();
    assert_eq!(connection.poll_transmit(&mut []), 0);
    assert!(drain(&mut connection, 1).starts_with(b"GET / "));
}

#[test]
fn every_fixture_is_read() {
    for f in FIXTURES {
        let outcome = run(f.method, f.input, f.close);
        assert_eq!(outcome.error, None, "{}", f.name);
        let response = outcome.response.expect(f.name);
        assert_eq!(
            (response.status, &response.body[..], outcome.reusable),
            (f.status, f.body, f.reusable),
            "{}",
            f.name
        );
    }
}

#[test]
fn every_split_of_every_fixture_gives_the_same_outcome() {
    for f in FIXTURES {
        let whole = run(f.method, f.input, f.close);
        let limits = ClientLimits::default();
        for cut in 0..=f.input.len() {
            let pieces = [&f.input[..cut], &f.input[cut..]];
            let split = run_pieces(f.method, limits, &pieces, f.close);
            assert_eq!(split, whole, "{} cut at {cut}", f.name);
        }
        let bytes: Vec<&[u8]> = f.input.chunks(1).collect();
        assert_eq!(
            run_pieces(f.method, limits, &bytes, f.close),
            whole,
            "{} octet by octet",
            f.name
        );
    }
}

#[test]
fn fields_are_lowercased_trimmed_and_looked_up_without_case() {
    let outcome = run(
        "GET",
        b"HTTP/1.1 200 OK\r\nX-Two:  a b \t\r\nX-two:second\r\nX-Empty:\r\nX-Obs: \x85\xa0\r\n\
          Content-Length: 0\r\n\r\n",
        false,
    );
    let response = outcome.response.unwrap();
    assert_eq!(response.headers[0], ("x-two".to_owned(), "a b".to_owned()));
    assert_eq!(response.header("X-TWO"), Some("a b"));
    assert_eq!(response.header("x-empty"), Some(""));
    // obs-text is opaque: one character per octet, and Unicode whitespace is not trimmed.
    assert_eq!(response.header("x-obs"), Some("\u{85}\u{a0}"));
    assert_eq!(response.header("absent"), None);
    assert_eq!(response.headers.len(), 5);
}

#[test]
fn any_reason_phrase_and_minor_version_are_accepted() {
    for line in [
        "HTTP/1.1 200 ",
        "HTTP/1.1 200",
        "HTTP/1.1 200 A\tlong reason \u{e9}",
        "HTTP/1.9 200 OK",
    ] {
        let input = format!("{line}\r\nContent-Length: 0\r\n\r\n");
        let outcome = run("GET", input.as_bytes(), false);
        assert_eq!(outcome.response.map(|r| r.status), Some(200), "{line}");
        assert!(outcome.reusable, "{line}");
    }
    // Out of range codes are passed on (RFC 9110 section 15 paragraph 6).
    let outcome = run("GET", b"HTTP/1.1 999 ?\r\nContent-Length: 0\r\n\r\n", false);
    assert_eq!(outcome.response.map(|r| r.status), Some(999));
}

/// RFC 9112 section 7.4 paragraph 6: with no `TE` sent, `chunked` is the only acceptable coding.
#[test]
fn chunked_is_the_only_transfer_coding_accepted() {
    for fields in [
        "Transfer-Encoding: chunked",
        "Transfer-Encoding: CHUNKED",
        "Transfer-Encoding: , chunked ,",
    ] {
        let input = format!("HTTP/1.1 200 OK\r\n{fields}\r\n\r\n2\r\nzz\r\n0\r\n\r\n");
        let outcome = run("GET", input.as_bytes(), false);
        assert_eq!(outcome.response.unwrap().body, b"zz", "{fields}");
        assert!(outcome.reusable);
    }
    for fields in [
        "Transfer-Encoding: gzip",
        "Transfer-Encoding: chunked, gzip",
        "Transfer-Encoding: gzip, chunked",
        "Transfer-Encoding: identity",
        "Transfer-Encoding: GZIP;level=1",
        "Transfer-Encoding: deflate\r\nTransfer-Encoding: chunked",
        "Transfer-Encoding: gzip;p=\"q\", chunked",
        "Transfer-Encoding: x;p=\"a,chunked",
    ] {
        let input = format!("HTTP/1.1 200 OK\r\n{fields}\r\n\r\n0\r\n\r\n");
        for close in [false, true] {
            let outcome = run("GET", input.as_bytes(), close);
            assert_eq!(
                (outcome.error, outcome.response, outcome.reusable),
                (Some(ClientError::UnsupportedTransferCoding), None, false),
                "{fields}"
            );
        }
        // Where there is no content the field frames nothing and is not judged.
        let outcome = run(
            "HEAD",
            input.split_inclusive("\r\n\r\n").next().unwrap().as_bytes(),
            false,
        );
        assert_eq!(outcome.error, None, "{fields}");
        assert!(outcome.response.is_some());
    }
}

/// A comma in a quoted parameter splits a member; the response is refused either way.
#[test]
fn a_quoted_comma_cannot_make_a_coding_look_like_chunked() {
    let input = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: x;p=\"a,chunked\"\r\n\r\n0\r\n\r\n";
    let outcome = run("GET", input, false);
    assert_eq!(outcome.error, Some(ClientError::BadTransferEncoding));
    assert_eq!(outcome.response, None);
}

#[test]
fn the_response_says_which_version_it_is() {
    for (line, version) in [
        ("HTTP/1.0 200 OK", Version::Http10),
        ("HTTP/1.1 200 OK", Version::Http11),
        ("HTTP/1.7 200", Version::Http11),
    ] {
        let input = format!("{line}\r\nContent-Length: 0\r\n\r\n");
        let outcome = run("GET", input.as_bytes(), false);
        assert_eq!(outcome.response.unwrap().version, version, "{line}");
    }
    // The version is the final head's, not an interim one's.
    let outcome = run(
        "GET",
        b"HTTP/1.1 100 \r\n\r\nHTTP/1.0 200 \r\nContent-Length: 0\r\n\r\n",
        false,
    );
    assert_eq!(outcome.response.unwrap().version, Version::Http10);
}

/// RFC 9112 section 3.2.1 with RFC 3986 sections 2 and 3.3 and 3.4: every ASCII octet, in a path
/// and in a query.
#[test]
fn a_target_holds_exactly_the_characters_of_origin_form() {
    const ALLOWED: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789\
                           -._~!$&'()*+,;=:@/?";
    for b in 0..=127u8 {
        let c = char::from(b);
        for target in [format!("/{c}"), format!("/a{c}b"), format!("/?q={c}")] {
            let got = spec("GET", &target).validate();
            if ALLOWED.contains(c) {
                assert_eq!(got, Ok(()), "{target:?}");
            } else {
                assert_eq!(got, Err(ClientError::InvalidTarget), "{target:?}");
            }
        }
    }
    for target in [
        "/",
        "//",
        "//a//",
        "/a/./..",
        "/?",
        "/??/?",
        "/%00",
        "/%aF%Fa%09",
        "/a?x=%2F&y=a+b",
        "/dns-query?dns=AAABAAABAAAAAAAAA3d3dwdleGFtcGxlA2NvbQAAAQAB",
    ] {
        assert_eq!(spec("GET", target).validate(), Ok(()), "{target}");
    }
    for target in [
        "/%", "/%2", "/%g0", "/%0g", "/a%", "/?%", "/?a=%1", "/%%20", "/%2%20", "/{a}", "/\"",
        "/<a>", "/a\\b", "/[1]", "/a|b", "/^", "/`", "?a", "%2F",
    ] {
        assert_eq!(
            spec("GET", target).validate(),
            Err(ClientError::InvalidTarget),
            "{target}"
        );
    }
    assert_eq!(spec("OPTIONS", "*").validate(), Ok(()));
    assert_eq!(spec("OPTIONS", "/*").validate(), Ok(()));
    for (method, target) in [("GET", "*"), ("options", "*"), ("OPTIONS", "*/")] {
        assert_eq!(
            spec(method, target).validate(),
            Err(ClientError::InvalidTarget),
            "{method} {target}"
        );
    }
}

#[test]
fn validate_refuses_what_send_request_refuses() {
    let good = spec("GET", "/");
    let cases = [
        (spec("G T", "/"), ClientError::InvalidMethod),
        (spec("GET", "a"), ClientError::InvalidTarget),
        (RequestSpec { host: "", ..good }, ClientError::InvalidHost),
        (
            RequestSpec {
                headers: &[("a b", "1")],
                ..good
            },
            ClientError::InvalidHeaderName,
        ),
        (
            RequestSpec {
                headers: &[("a", "\r")],
                ..good
            },
            ClientError::InvalidHeaderValue,
        ),
        (
            RequestSpec {
                headers: &[("Host", "x")],
                ..good
            },
            ClientError::ReservedHeader,
        ),
    ];
    for (request, want) in cases {
        assert_eq!(request.validate(), Err(want));
        let mut connection = ClientConnection::new(ClientLimits::default());
        assert_eq!(connection.send_request(&request), Err(want));
    }
    let close = RequestSpec {
        headers: &[("Connection", "close")],
        ..good
    };
    assert_eq!(close.validate(), Ok(()));
}

#[test]
fn pending_transmit_is_borrowed_and_advanced_without_a_copy() {
    let request = RequestSpec {
        body: b"content",
        ..spec("POST", "/p")
    };
    let expected = written(&request);
    let mut connection = ClientConnection::new(ClientLimits::default());
    assert_eq!(connection.pending_transmit(), b"");
    connection.advance_transmit(3);
    connection.send_request(&request).unwrap();
    // Head and content in one slice.
    assert_eq!(connection.pending_transmit(), expected);
    connection.advance_transmit(0);
    connection.advance_transmit(5);
    assert_eq!(connection.pending_transmit(), &expected[5..]);
    // It agrees with the copying call.
    let mut buf = [0; 4];
    assert_eq!(connection.poll_transmit(&mut buf), 4);
    assert_eq!(connection.pending_transmit(), &expected[9..]);
    connection.advance_transmit(usize::MAX);
    assert_eq!(connection.pending_transmit(), b"");
    assert_eq!(connection.poll_transmit(&mut buf), 0);
    // Counted as sent: a response is now taken, and leaves the connection reusable.
    connection
        .feed(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
        .unwrap();
    assert!(connection.poll_response().is_some());
    assert!(connection.is_reusable());
}

#[test]
fn advancing_part_of_the_head_is_not_enough_for_a_response() {
    let mut connection = ClientConnection::new(ClientLimits::default());
    connection.send_request(&spec("GET", "/")).unwrap();
    let head = connection.pending_transmit().len();
    connection.advance_transmit(head - 1);
    assert_eq!(connection.feed(b"H"), Err(ClientError::UnsolicitedData));
    assert!(!connection.response_started());
}

/// The pattern `feed(data)?; poll_response()` keeps a good response whatever follows it.
#[test]
fn a_complete_response_is_not_lost_to_what_follows_it() {
    const GOOD: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nx";
    let mut connection = sent("GET", ClientLimits::default());
    let mut together = GOOD.to_vec();
    together.extend_from_slice(b"junk");
    assert_eq!(connection.feed(&together), Ok(together.len()));
    // Known at once, returned later.
    assert_eq!(connection.failure(), Some(ClientError::UnsolicitedData));
    assert!(!connection.is_reusable());
    assert_eq!(connection.feed(b"more"), Ok(4));
    assert_eq!(connection.finish(), Ok(()));
    assert_eq!(
        connection.send_request(&spec("GET", "/")),
        Err(ClientError::RequestOutstanding)
    );
    assert_eq!(connection.poll_response().unwrap().body, b"x");
    assert_eq!(connection.feed(b""), Err(ClientError::UnsolicitedData));
    assert_eq!(connection.feed(b"x"), Err(ClientError::UnsolicitedData));
    assert_eq!(connection.finish(), Err(ClientError::UnsolicitedData));
    assert_eq!(
        connection.send_request(&spec("GET", "/")),
        Err(ClientError::NotReusable)
    );
}

#[test]
fn abort_never_completes_a_body_and_says_how_far_it_got() {
    // Nothing of a response, part of a head, only an interim response, part of each framing.
    for (input, want) in [
        (&b""[..], ClientError::NoResponse),
        (b"H", ClientError::Truncated),
        (b"HTTP/1.1 100 Continue\r\n\r\n", ClientError::Truncated),
        (
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhe",
            ClientError::Truncated,
        ),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n",
            ClientError::Truncated,
        ),
        // `finish` would call this one complete.
        (b"HTTP/1.1 200 OK\r\n\r\npart", ClientError::Truncated),
    ] {
        let mut connection = sent("GET", ClientLimits::default());
        connection.feed(input).unwrap();
        assert_eq!(connection.response_started(), !input.is_empty());
        assert_eq!(connection.abort(), want, "{}", input.escape_ascii());
        assert_eq!(connection.abort(), want, "it stays");
        assert_eq!(connection.failure(), Some(want));
        assert_eq!(connection.response_started(), !input.is_empty());
        assert_eq!(connection.finish(), Err(want));
        assert_eq!(connection.feed(b"x"), Err(want));
        assert_eq!(connection.poll_response(), None);
        assert!(!connection.is_reusable());
        assert_eq!(
            connection.send_request(&spec("GET", "/")),
            Err(ClientError::NotReusable)
        );
    }
}

#[test]
fn abort_of_an_idle_connection_keeps_a_response_that_had_ended() {
    let mut connection = ClientConnection::new(ClientLimits::default());
    assert_eq!(connection.abort(), ClientError::Aborted);
    assert_eq!(connection.finish(), Err(ClientError::Aborted));
    assert!(!connection.is_reusable());

    let mut connection = sent("GET", ClientLimits::default());
    connection
        .feed(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nx")
        .unwrap();
    assert_eq!(connection.abort(), ClientError::Aborted);
    assert_eq!(connection.finish(), Ok(()), "it has not been taken yet");
    assert_eq!(connection.poll_response().unwrap().body, b"x");
    assert_eq!(connection.finish(), Err(ClientError::Aborted));

    // While the request is still going out, a response is due.
    let mut connection = ClientConnection::new(ClientLimits::default());
    connection.send_request(&spec("GET", "/")).unwrap();
    assert_eq!(connection.abort(), ClientError::NoResponse);
    assert_eq!(connection.pending_transmit(), b"");

    // An earlier failure is the one reported.
    let mut connection = sent("GET", ClientLimits::default());
    connection.feed(b"junk\r\n\r\n").unwrap_err();
    assert_eq!(connection.abort(), ClientError::BadStatusLine);
}

#[test]
fn response_started_belongs_to_the_last_request() {
    let mut connection = ClientConnection::new(ClientLimits::default());
    assert!(!connection.response_started());
    for _ in 0..2 {
        connection.send_request(&spec("GET", "/")).unwrap();
        assert!(!connection.response_started());
        drain(&mut connection, 64);
        connection.feed(b"").unwrap();
        assert!(!connection.response_started());
        connection.feed(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
        assert!(connection.response_started());
        // A refused request changes nothing.
        connection.send_request(&spec("GET", "/")).unwrap_err();
        assert!(connection.response_started());
        connection.poll_response().unwrap();
        connection.send_request(&spec("GET", "a")).unwrap_err();
        assert!(connection.response_started());
    }
    // Data when nothing is due is no response.
    let mut connection = ClientConnection::new(ClientLimits::default());
    connection.feed(b"x").unwrap_err();
    assert!(!connection.response_started());
}

#[test]
fn a_close_delimited_body_ends_only_at_the_close() {
    let mut connection = sent("GET", ClientLimits::default());
    connection.feed(b"HTTP/1.1 200 OK\r\n\r\nab").unwrap();
    assert!(!connection.is_reusable(), "known at the head");
    connection.feed(b"cd").unwrap();
    assert_eq!(connection.poll_response(), None);
    assert_eq!(connection.finish(), Ok(()));
    assert_eq!(connection.finish(), Ok(()), "closing twice is harmless");
    assert_eq!(connection.poll_response().unwrap().body, b"abcd");
}

#[test]
fn a_connection_carries_one_request_after_another() {
    let mut connection = ClientConnection::new(ClientLimits::default());
    for (n, method) in ["GET", "HEAD", "GET"].into_iter().enumerate() {
        connection.send_request(&spec(method, "/")).unwrap();
        assert_eq!(
            connection.send_request(&spec("GET", "/")),
            Err(ClientError::RequestOutstanding)
        );
        drain(&mut connection, 64);
        connection.feed(b"").unwrap();
        // The interim count starts again with each request.
        for _ in 0..ClientLimits::default().max_interim {
            connection.feed(b"HTTP/1.1 100 \r\n\r\n").unwrap();
        }
        let body = if method == "HEAD" { "" } else { "hi" };
        connection
            .feed(format!("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{body}").as_bytes())
            .unwrap();
        // Still outstanding until the response is taken.
        assert_eq!(
            connection.send_request(&spec("GET", "/")),
            Err(ClientError::RequestOutstanding),
            "request {n}"
        );
        assert_eq!(connection.poll_response().unwrap().body, body.as_bytes());
        assert!(connection.is_reusable());
    }
    assert_eq!(connection.finish(), Ok(()), "closing an idle connection");
    assert!(!connection.is_reusable());
    assert_eq!(
        connection.send_request(&spec("GET", "/")),
        Err(ClientError::NotReusable)
    );
}

#[test]
fn a_request_that_says_close_ends_the_connection() {
    let mut connection = ClientConnection::new(ClientLimits::default());
    let request = RequestSpec {
        headers: &[("Connection", " Close ")],
        ..spec("GET", "/")
    };
    connection.send_request(&request).unwrap();
    assert!(!connection.is_reusable());
    drain(&mut connection, 64);
    connection
        .feed(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\ny")
        .unwrap();
    assert_eq!(connection.poll_response().unwrap().body, b"y");
    assert_eq!(
        connection.send_request(&spec("GET", "/")),
        Err(ClientError::NotReusable)
    );
}

#[test]
fn an_interim_response_that_says_close_is_believed() {
    let outcome = run(
        "GET",
        b"HTTP/1.1 100 \r\nConnection: close\r\n\r\nHTTP/1.1 200 \r\nContent-Length: 0\r\n\r\n",
        false,
    );
    assert!(outcome.response.is_some());
    assert!(!outcome.reusable);
}

#[test]
fn close_wins_over_keep_alive() {
    let outcome = run(
        "GET",
        b"HTTP/1.0 200 \r\nConnection: keep-alive, close\r\nContent-Length: 0\r\n\r\n",
        false,
    );
    assert!(!outcome.reusable);
}

/// Pumps a client against this crate's own server until the response is complete.
fn against_session(
    client: &mut ClientConnection,
    server: &mut Session<MemoryFiles>,
    request: &RequestSpec<'_>,
    step: usize,
) -> httpkit::client::Response {
    client.send_request(request).unwrap();
    let mut buf = vec![0; step];
    loop {
        let n = client.poll_transmit(&mut buf);
        if n == 0 {
            break;
        }
        assert_eq!(server.feed(&buf[..n]), n);
    }
    while server.has_output() {
        let n = server.poll_transmit(&mut buf).unwrap();
        client.feed(&buf[..n]).unwrap();
    }
    client.poll_response().expect("a complete response")
}

#[test]
fn round_trips_against_the_session() {
    let mut files = MemoryFiles::new();
    let data: Vec<u8> = (0..5000u32)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();
    files.insert("/f", data.clone());
    for step in [1, 13, 4096] {
        let mut server = Session::new(files.clone(), Config::default());
        let mut client = ClientConnection::new(ClientLimits::default());
        let got = against_session(&mut client, &mut server, &spec("GET", "/f"), step);
        assert_eq!((got.status, &got.body), (200, &data));
        let head = against_session(&mut client, &mut server, &spec("HEAD", "/f"), step);
        assert_eq!((head.status, head.body.len()), (200, 0));
        assert_eq!(head.header("Content-Length"), Some("5000"));
        let range = RequestSpec {
            headers: &[("Range", "bytes=10-19")],
            ..spec("GET", "/f")
        };
        let part = against_session(&mut client, &mut server, &range, step);
        assert_eq!((part.status, &part.body[..]), (206, &data[10..20]));
        let missing = against_session(&mut client, &mut server, &spec("GET", "/no"), step);
        assert_eq!(missing.status, 404);
        assert!(client.is_reusable());
        // A refusal closes on both sides.
        let post = RequestSpec {
            body: b"x",
            ..spec("POST", "/f")
        };
        let refused = against_session(&mut client, &mut server, &post, step);
        assert_eq!(refused.status, 405);
        assert!(!client.is_reusable());
        assert!(server.should_close());
    }
}

/// The POST of RFC 8484 section 4.1.1 (paragraphs 6 and 7) sent as HTTP/1.1, and the response of
/// section 4.2.2 (paragraphs 2 and 3).
const QUERY: &[u8] = b"\x00\x00\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x03www\
    \x07example\x03com\x00\x00\x01\x00\x01";
const ANSWER: &[u8] = b"\x00\x00\x81\x80\x00\x01\x00\x01\x00\x00\x00\x00\x03www\
    \x07example\x03com\x00\x00\x1c\x00\x01\xc0\x0c\x00\x1c\x00\x01\x00\x00\x0e\x7d\x00\x10\
    \x20\x01\x0d\xb8\xab\xcd\x00\x12\x00\x01\x00\x02\x00\x03\x00\x04";

fn doh_spec() -> RequestSpec<'static> {
    RequestSpec {
        method: "POST",
        target: "/dns-query",
        host: "dnsserver.example.net",
        headers: &[
            ("Accept", "application/dns-message"),
            ("Content-Type", "application/dns-message"),
        ],
        body: QUERY,
    }
}

fn doh_response() -> Vec<u8> {
    let mut r = b"HTTP/1.1 200 OK\r\nContent-Type: application/dns-message\r\n\
        Content-Length: 61\r\nCache-Control: max-age=3709\r\n\r\n"
        .to_vec();
    r.extend_from_slice(ANSWER);
    r
}

#[test]
fn a_dns_over_https_post() {
    assert_eq!((QUERY.len(), ANSWER.len()), (33, 61));
    let mut expected = b"POST /dns-query HTTP/1.1\r\nHost: dnsserver.example.net\r\n\
        Accept: application/dns-message\r\nContent-Type: application/dns-message\r\n\
        Content-Length: 33\r\n\r\n"
        .to_vec();
    expected.extend_from_slice(QUERY);
    assert_eq!(written(&doh_spec()), expected);

    let response = doh_response();
    for cut in 0..=response.len() {
        let mut connection = ClientConnection::new(ClientLimits::default());
        connection.send_request(&doh_spec()).unwrap();
        drain(&mut connection, 4096);
        connection.feed(&response[..cut]).unwrap();
        connection.feed(&response[cut..]).unwrap();
        let got = connection.poll_response().unwrap();
        assert_eq!(got.status, 200, "cut at {cut}");
        assert_eq!(got.header("content-type"), Some("application/dns-message"));
        assert_eq!(got.header("cache-control"), Some("max-age=3709"));
        assert_eq!(got.body, ANSWER);
        assert!(connection.is_reusable());
    }
}

/// A stream that yields scripted reads and records what was written.
#[derive(Default)]
struct Script {
    reads: VecDeque<io::Result<Vec<u8>>>,
    written: Vec<u8>,
    flushed: bool,
    /// Octets accepted per `write` (0: as many as offered).
    write_step: usize,
    write_error: Option<io::ErrorKind>,
    /// With `write_error`: octets accepted before the failure.
    write_room: usize,
    flush_error: Option<io::ErrorKind>,
}

impl Script {
    fn of(reads: &[&[u8]]) -> Self {
        Self {
            reads: reads.iter().map(|r| Ok(r.to_vec())).collect(),
            ..Self::default()
        }
    }
}

impl Read for Script {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        assert!(self.flushed, "the request is flushed before reading");
        match self.reads.pop_front() {
            None => Ok(0),
            Some(Err(e)) => Err(e),
            Some(Ok(mut data)) => {
                let n = data.len().min(buf.len());
                buf[..n].copy_from_slice(&data[..n]);
                if n < data.len() {
                    self.reads.push_front(Ok(data.split_off(n)));
                }
                Ok(n)
            }
        }
    }
}

impl Write for Script {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut n = match self.write_step {
            0 => buf.len(),
            step => buf.len().min(step),
        };
        if let Some(kind) = self.write_error {
            n = n.min(self.write_room - self.written.len());
            if n == 0 {
                // A real stream is read after a failed write.
                self.flushed = true;
                return Err(kind.into());
            }
        }
        self.written.extend_from_slice(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flushed = true;
        self.flush_error.map_or(Ok(()), |kind| Err(kind.into()))
    }
}

fn client() -> ClientConnection {
    ClientConnection::new(ClientLimits::default())
}

#[test]
fn exchange_writes_the_request_and_reads_the_response() {
    let response = doh_response();
    let pieces: Vec<&[u8]> = response.chunks(1).collect();
    let mut stream = Script::of(&pieces);
    stream.write_step = 5;
    stream
        .reads
        .insert(3, Err(io::ErrorKind::Interrupted.into()));
    let mut connection = client();
    let got = exchange(&mut connection, &mut stream, &doh_spec()).unwrap();
    assert_eq!(got.body, ANSWER);
    assert_eq!(stream.written, written(&doh_spec()));
    assert!(connection.is_reusable());
    assert!(stream.reads.is_empty());
    // And again on the same stream and connection.
    stream.reads.push_back(Ok(response.clone()));
    let again = exchange(&mut connection, &mut stream, &doh_spec()).unwrap();
    assert_eq!(again, got);
}

#[test]
fn exchange_sends_a_request_and_reads_a_body_larger_than_its_buffer() {
    let body = vec![b'q'; 20_000];
    let request = RequestSpec {
        body: &body,
        ..spec("POST", "/")
    };
    let mut response = b"HTTP/1.1 200 OK\r\nContent-Length: 20000\r\n\r\n".to_vec();
    response.extend_from_slice(&body);
    let mut stream = Script::of(&[&response]);
    let mut connection = client();
    let got = exchange(&mut connection, &mut stream, &request).unwrap();
    assert_eq!(got.body, body);
    assert_eq!(stream.written, written(&request));
}

#[test]
fn exchange_takes_the_close_as_the_end_of_a_close_delimited_body() {
    let mut stream = Script::of(&[b"HTTP/1.1 200 OK\r\n\r\nab", b"cd"]);
    let mut connection = client();
    let got = exchange(&mut connection, &mut stream, &spec("GET", "/")).unwrap();
    assert_eq!(got.body, b"abcd");
    assert!(!connection.is_reusable());
}

#[test]
fn exchange_keeps_a_complete_response_that_junk_follows() {
    let mut stream = Script::of(&[b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nxjunk"]);
    let mut connection = client();
    let got = exchange(&mut connection, &mut stream, &spec("GET", "/")).unwrap();
    assert_eq!(got.body, b"x");
    assert!(!connection.is_reusable());
}

#[test]
fn exchange_reports_refusals_and_stream_failures() {
    // A close before any octet, and one inside the response.
    for (reads, want) in [
        (vec![], ClientError::NoResponse),
        (vec![&b"HTTP/1.1 2"[..]], ClientError::Truncated),
        (vec![&b"junk\r\n\r\n"[..]], ClientError::BadStatusLine),
    ] {
        let mut connection = client();
        let error =
            exchange(&mut connection, &mut Script::of(&reads), &spec("GET", "/")).unwrap_err();
        assert!(
            matches!(error, ExchangeError::Client(e) if e == want),
            "{error}"
        );
        assert_eq!(error.to_string(), want.to_string());
        assert_eq!(error.source().unwrap().to_string(), want.to_string());
        assert!(!connection.is_reusable());
    }

    let kinds = [
        io::ErrorKind::WouldBlock,
        io::ErrorKind::UnexpectedEof,
        io::ErrorKind::ConnectionReset,
    ];
    for kind in kinds {
        let mut reading = Script {
            reads: VecDeque::from([
                Ok(b"HTTP/1.1 200 OK\r\n\r\npart".to_vec()),
                Err(kind.into()),
            ]),
            ..Script::default()
        };
        let mut writing = Script {
            write_error: Some(kind),
            ..Script::default()
        };
        let mut flushing = Script {
            flush_error: Some(kind),
            ..Script::default()
        };
        for stream in [&mut reading, &mut writing, &mut flushing] {
            let mut connection = client();
            let error = exchange(&mut connection, stream, &spec("GET", "/")).unwrap_err();
            assert!(
                matches!(&error, ExchangeError::Io(e) if e.kind() == kind),
                "{error}"
            );
            assert!(error.to_string().starts_with("transport: "));
            assert!(error.source().is_some());
            // The connection is finished with; a half read response is not completed later.
            assert!(!connection.is_reusable());
            let started = connection.response_started();
            let want = if started {
                ClientError::Truncated
            } else {
                ClientError::NoResponse
            };
            assert_eq!(connection.finish(), Err(want));
            assert_eq!(connection.poll_response(), None);
            assert_eq!(connection.poll_transmit(&mut [0; 64]), 0);
            assert_eq!(
                connection.send_request(&spec("GET", "/")),
                Err(ClientError::NotReusable)
            );
        }
    }
}

#[test]
fn exchange_refuses_a_bad_request_without_touching_the_stream_or_the_connection() {
    let mut connection = client();
    let mut stream = Script::default();
    let error = exchange(&mut connection, &mut stream, &spec("GET", "no-slash")).unwrap_err();
    assert!(matches!(
        error,
        ExchangeError::Client(ClientError::InvalidTarget)
    ));
    assert!(stream.written.is_empty() && !stream.flushed);
    assert!(connection.is_reusable());
}

/// The server end of a connection is this crate's `Session`.
struct Loopback(Session<MemoryFiles>);

impl Read for Loopback {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.poll_transmit(buf)
    }
}

impl Write for Loopback {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Ok(self.0.feed(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn exchange_against_the_session() {
    let mut files = MemoryFiles::new();
    files.insert("/f", b"contents".to_vec());
    let mut stream: Box<dyn ReadWrite> = Box::new(Loopback(Session::new(files, Config::default())));
    let mut connection = client();
    for method in ["GET", "HEAD", "GET"] {
        // `S` may be unsized, so a boxed stream works.
        let got = exchange(&mut connection, stream.as_mut(), &spec(method, "/f")).unwrap();
        let want: &[u8] = if method == "HEAD" { b"" } else { b"contents" };
        assert_eq!((got.status, &got.body[..]), (200, want));
    }
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

/// RFC 9112 section 5.2: obs-fold is OWS CRLF RWS, and each one is replaced by SP before the value
/// is looked at.
#[test]
fn obsolete_line_folds_in_a_response_are_replaced_by_sp() {
    for (field, want) in [
        ("X: a\r\n b", "a b"),
        ("X: a\r\n\tb", "a b"),
        ("X: a \t \r\n \t b \t", "a b"),
        ("X:\r\n b", "b"),
        ("X: \r\n\t\r\n b", "b"),
        ("X: a\r\n ", "a"),
        ("X: a\r\n b\r\n c", "a b c"),
        // Two folds, one SP each.
        ("X: a\r\n \r\n b", "a  b"),
        // Whitespace inside a line is not part of a fold.
        ("X: a  b\r\n c\t d", "a  b c\t d"),
        ("X: a\r\n \u{e9}", "a \u{c3}\u{a9}"),
        // A continuation that looks like a field line is part of the value.
        ("X: a\r\n Content-Length: 9", "a Content-Length: 9"),
    ] {
        let input = format!("HTTP/1.1 200 OK\r\nW: 1\r\n{field}\r\nContent-Length: 2\r\n\r\nhi");
        let outcome = run("GET", input.as_bytes(), false);
        assert_eq!(outcome.error, None, "{field:?}");
        let response = outcome.response.unwrap();
        assert_eq!(response.header("x"), Some(want), "{field:?}");
        assert_eq!(response.header("w"), Some("1"), "{field:?}");
        assert_eq!(response.headers.len(), 3, "{field:?}");
        assert_eq!(response.body, b"hi", "{field:?}");
        assert!(!outcome.reusable, "{field:?}");
    }
}

#[test]
fn folded_framing_fields_frame_the_body_by_the_unfolded_value() {
    for (fields, content, body) in [
        ("Content-Length:\r\n 2", "hi", "hi"),
        ("Content-Length: 2,\r\n 2", "hi", "hi"),
        (
            "Transfer-Encoding:\r\n chunked",
            "2\r\nhi\r\n0\r\n\r\n",
            "hi",
        ),
        (
            "Transfer-Encoding: ,\r\n chunked",
            "2\r\nhi\r\n0\r\n\r\n",
            "hi",
        ),
    ] {
        let input = format!("HTTP/1.1 200 OK\r\n{fields}\r\n\r\n{content}");
        let outcome = run("GET", input.as_bytes(), false);
        assert_eq!(outcome.error, None, "{fields:?}");
        assert_eq!(
            outcome.response.unwrap().body,
            body.as_bytes(),
            "{fields:?}"
        );
        assert!(!outcome.reusable, "{fields:?}");
    }
}

/// Another reader of the same octets might not unfold, so nothing more is sent after a fold.
#[test]
fn a_fold_in_any_head_ends_reuse() {
    let plain = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
    assert!(run("GET", plain, false).reusable);
    for input in [
        &b"HTTP/1.1 200 OK\r\nConnection:\r\n close\r\nContent-Length: 0\r\n\r\n"[..],
        b"HTTP/1.1 200 OK\r\nConnection: keep-alive,\r\n x\r\nContent-Length: 0\r\n\r\n",
        b"HTTP/1.1 100 \r\nA: b\r\n c\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
        b"HTTP/1.1 204 No Content\r\nA: b\r\n c\r\n\r\n",
    ] {
        let outcome = run("GET", input, false);
        assert_eq!(outcome.error, None, "{}", input.escape_ascii());
        assert!(outcome.response.is_some());
        assert!(!outcome.reusable, "{}", input.escape_ascii());
    }
    // It does not outlive the connection's own state: a later clean head cannot undo it.
    let mut connection = sent("GET", ClientLimits::default());
    connection
        .feed(b"HTTP/1.1 200 OK\r\nContent-Length:\r\n 0\r\n\r\n")
        .unwrap();
    connection.poll_response().unwrap();
    assert_eq!(
        connection.send_request(&spec("GET", "/")),
        Err(ClientError::NotReusable)
    );
}

const LATE: &[u8] = b"HTTP/1.1 413 Content Too Large\r\nContent-Length: 0\r\n\r\n";

/// RFC 9112 section 9.5 paragraph 5: a server may refuse a request and stop before it has the
/// content. What it said is read although the write failed.
#[test]
fn exchange_reads_an_answer_after_writing_fails_once_the_head_has_left() {
    let body = vec![b'b'; 100];
    let request = RequestSpec {
        body: &body,
        ..spec("PUT", "/")
    };
    let head = written(&request).len() - body.len();
    for room in [head, head + 1, head + 99] {
        let mut stream = Script {
            write_error: Some(io::ErrorKind::BrokenPipe),
            write_room: room,
            ..Script::of(&[LATE])
        };
        let mut connection = client();
        let got = exchange(&mut connection, &mut stream, &request).unwrap();
        assert_eq!(got.status, 413, "{room}");
        assert!(!connection.is_reusable());
        assert_eq!(connection.pending_transmit(), b"");
    }
    // With the head unfinished nothing can be an answer, and nothing is read.
    let mut stream = Script {
        write_error: Some(io::ErrorKind::BrokenPipe),
        write_room: head - 1,
        ..Script::of(&[LATE])
    };
    let mut connection = client();
    let error = exchange(&mut connection, &mut stream, &request).unwrap_err();
    assert!(matches!(error, ExchangeError::Io(_)), "{error}");
    assert_eq!(stream.reads.len(), 1);
    assert_eq!(connection.failure(), Some(ClientError::NoResponse));

    // Without a whole response the error is the one from writing.
    for reads in [
        vec![],
        vec![Ok(b"HTTP/1.1 4".to_vec())],
        vec![Ok(b"junk\r\n\r\n".to_vec())],
        vec![Err(io::ErrorKind::ConnectionReset.into())],
    ] {
        let mut stream = Script {
            write_error: Some(io::ErrorKind::BrokenPipe),
            write_room: head,
            reads: VecDeque::from(reads),
            ..Script::default()
        };
        let mut connection = client();
        let error = exchange(&mut connection, &mut stream, &request).unwrap_err();
        assert!(
            matches!(&error, ExchangeError::Io(e) if e.kind() == io::ErrorKind::BrokenPipe),
            "{error}"
        );
        assert!(!connection.is_reusable());
    }

    // After a failed flush the request counts as sent, and reuse still ends.
    let mut stream = Script {
        flush_error: Some(io::ErrorKind::BrokenPipe),
        ..Script::of(&[LATE])
    };
    let mut connection = client();
    let got = exchange(&mut connection, &mut stream, &request).unwrap();
    assert_eq!(got.status, 413);
    assert!(!connection.is_reusable());
}

#[test]
fn a_write_of_nothing_is_an_error_and_an_interrupted_write_is_retried() {
    struct Sink {
        results: VecDeque<io::Result<usize>>,
        taken: Vec<usize>,
    }
    impl Read for Sink {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
    }
    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.taken.push(buf.len());
            self.results.pop_front().unwrap_or(Ok(buf.len()))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let body = vec![b'b'; 10_000];
    let request = RequestSpec {
        body: &body,
        ..spec("PUT", "/")
    };
    let mut stream = Sink {
        results: VecDeque::from([Err(io::ErrorKind::Interrupted.into()), Ok(0)]),
        taken: Vec::new(),
    };
    let error = exchange(&mut client(), &mut stream, &request).unwrap_err();
    assert!(
        matches!(&error, ExchangeError::Io(e) if e.kind() == io::ErrorKind::WriteZero),
        "{error}"
    );
    assert_eq!(stream.taken, [4096, 4096]);
}

/// A server that answers an octet at a time, for ever: interim responses never end it, so only
/// the caller can.
struct Drip {
    at: usize,
    reads: usize,
}

impl Read for Drip {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        const HEAD: &[u8] = b"HTTP/1.1 200 OK\r\nX: y\r\n";
        self.reads += 1;
        assert!(self.reads < 1000, "not stopped");
        buf[0] = HEAD.get(self.at).copied().unwrap_or(b'v');
        self.at += 1;
        Ok(1)
    }
}

impl Write for Drip {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn exchange_with_stops_a_server_that_sends_an_octet_at_a_time() {
    let mut stream = Drip { at: 0, reads: 0 };
    let mut connection = client();
    let mut calls = 0;
    let error = exchange_with(&mut connection, &mut stream, &spec("GET", "/"), || {
        calls += 1;
        if calls > 50 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .unwrap_err();
    assert!(matches!(error, ExchangeError::Cancelled), "{error}");
    assert_eq!(error.to_string(), "cancelled by the caller");
    assert!(error.source().is_none());
    // One write, one flush, then a check before each read.
    assert_eq!(stream.reads, 48);
    assert!(connection.response_started());
    assert_eq!(connection.failure(), Some(ClientError::Truncated));
    assert!(!connection.is_reusable());
}

#[test]
fn exchange_with_is_checked_before_every_call_into_the_stream() {
    let request = RequestSpec {
        body: &[b'b'; 5000],
        ..spec("POST", "/")
    };
    let response: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
    // Two writes, a flush and two reads: five calls.
    for allowed in 0..=5 {
        let mut stream = Script::of(&[&response[..10], &response[10..]]);
        let mut connection = client();
        let mut calls = 0;
        let result = exchange_with(&mut connection, &mut stream, &request, || {
            calls += 1;
            if calls > allowed {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        if allowed == 5 {
            assert_eq!(result.unwrap().body, b"ok");
            assert!(connection.is_reusable());
            assert_eq!(calls, 5);
        } else {
            assert!(matches!(result, Err(ExchangeError::Cancelled)), "{allowed}");
            assert!(!connection.is_reusable());
            assert_eq!(stream.written.len() > 4096, allowed >= 2, "{allowed}");
            assert_eq!(stream.flushed, allowed >= 3, "{allowed}");
            assert_eq!(connection.response_started(), allowed >= 4, "{allowed}");
        }
    }
    // It is heard while listening after a failed write too.
    let mut stream = Script {
        flush_error: Some(io::ErrorKind::BrokenPipe),
        ..Script::of(&[response])
    };
    let mut calls = 0;
    let error = exchange_with(&mut client(), &mut stream, &spec("GET", "/"), || {
        calls += 1;
        if calls > 2 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .unwrap_err();
    assert!(matches!(error, ExchangeError::Cancelled), "{error}");
}

/// A stream whose `read` says it gave more than the buffer holds, against the contract of `Read`.
struct Overclaims;

impl Read for Overclaims {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        Ok(buf.len() + 1)
    }
}

impl Write for Overclaims {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn hostile_panic_a_stream_that_claims_more_than_it_was_given_is_an_error() {
    let mut connection = ClientConnection::new(ClientLimits::default());
    let error = exchange(&mut connection, &mut Overclaims, &spec("GET", "/")).unwrap_err();
    assert!(
        matches!(&error, ExchangeError::Io(e) if e.kind() == io::ErrorKind::InvalidData),
        "{error:?}"
    );
    assert!(!connection.is_reusable());
}
