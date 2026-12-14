//! The client against a hostile server and a careless caller: truncation, injection, faulty
//! framing, limits at and one over, unsolicited data, damaged input and input that never ends.
#![allow(missing_docs)]

mod client_common;
mod hostile_common;

use client_common::{FIXTURES, Outcome, drain, run, run_pieces, sent, spec};
use hostile_common::{Xorshift, iterations};
use httpkit::ChunkedError;
use httpkit::client::{ClientConnection, ClientError, ClientLimits, RequestSpec};

#[test]
fn hostile_client_every_prefix_is_waited_for_and_is_an_error_at_the_close() {
    for f in FIXTURES {
        for cut in 0..f.input.len() {
            let prefix = &f.input[..cut];
            let open = run(f.method, prefix, false);
            assert_eq!(
                (open.error, &open.response),
                (None, &None),
                "{} {cut}",
                f.name
            );
            let closed = run(f.method, prefix, true);
            let head_done = prefix.windows(4).any(|w| w == b"\r\n\r\n");
            if f.close && head_done {
                // Close-delimited: the close is the end (RFC 9112 section 8 paragraph 4).
                let body = closed.response.unwrap().body;
                assert!(f.body.starts_with(&body), "{} {cut}", f.name);
                continue;
            }
            let want = if cut == 0 {
                ClientError::NoResponse
            } else {
                ClientError::Truncated
            };
            assert_eq!(
                (closed.error, closed.response, closed.reusable),
                (Some(want), None, false),
                "{} {cut}",
                f.name
            );
        }
    }
}

#[test]
fn hostile_client_a_close_after_only_interim_responses_is_truncation() {
    let outcome = run("GET", b"HTTP/1.1 100 Continue\r\n\r\n", true);
    assert_eq!(outcome.error, Some(ClientError::Truncated));
}

/// Nothing is queued, and the connection is as it was.
fn refused(request: &RequestSpec<'_>, want: ClientError) {
    let mut connection = ClientConnection::new(ClientLimits::default());
    assert_eq!(connection.send_request(request), Err(want), "{request:?}");
    assert_eq!(connection.poll_transmit(&mut [0; 64]), 0, "{request:?}");
    assert!(connection.is_reusable());
    connection.send_request(&spec("GET", "/")).unwrap();
}

#[test]
fn hostile_client_injection_in_the_method_target_and_host() {
    for method in [
        "",
        "GET ",
        " GET",
        "GET / HTTP/1.1\r\nX: y",
        "G\rET",
        "G\nET",
        "G\0ET",
        "G\tET",
        "G(T",
        "G\u{e9}T",
        "CONNECT",
    ] {
        refused(&spec(method, "/"), ClientError::InvalidMethod);
    }
    for target in [
        "",
        "a",
        "http://example.org/",
        "//a b",
        "/a b",
        "/ ",
        " /",
        "/\t",
        "/a\r\nX: y",
        "/a\n",
        "/a\r",
        "/\0",
        "/\x7f",
        "/\x1b",
        "/\u{e9}",
        "/a#b",
        "*",
    ] {
        refused(&spec("GET", target), ClientError::InvalidTarget);
    }
    refused(&spec("OPTIONS", "**"), ClientError::InvalidTarget);
    for host in [
        "",
        " ",
        "a b",
        "a\r\nX: y",
        "a\n",
        "a\0",
        "a\t",
        " a",
        "a ",
        "user@a",
        "a/b",
        "a:",
        "a:65536",
        "a:1:2",
        "[::1",
        "[zz]",
        "%41",
        "\u{e9}",
    ] {
        let request = RequestSpec {
            host,
            ..spec("GET", "/")
        };
        refused(&request, ClientError::InvalidHost);
    }
}

#[test]
fn hostile_client_injection_in_the_fields() {
    for name in [
        "", "a b", "a:", "a\r\nb", "a\n", "a\0", " a", "a ", "\u{e9}",
    ] {
        let headers = [("ok", "1"), (name, "v")];
        let request = RequestSpec {
            headers: &headers,
            ..spec("GET", "/")
        };
        refused(&request, ClientError::InvalidHeaderName);
    }
    for value in [
        "v\r\nX: y",
        "v\n",
        "v\r",
        "\0",
        "a\x01b",
        "a\x7fb",
        "a\x0bb",
        "\u{e9}",
        "\u{85}",
    ] {
        let headers = [("x", value)];
        let request = RequestSpec {
            headers: &headers,
            ..spec("GET", "/")
        };
        refused(&request, ClientError::InvalidHeaderValue);
    }
}

#[test]
fn hostile_client_fields_that_belong_to_the_client_are_refused() {
    for name in [
        "Host",
        "host",
        "Content-Length",
        "content-LENGTH",
        "Transfer-Encoding",
        "TE",
        "Upgrade",
    ] {
        let headers = [(name, "close")];
        let request = RequestSpec {
            headers: &headers,
            ..spec("POST", "/")
        };
        refused(&request, ClientError::ReservedHeader);
    }
    for value in ["", "keep-alive", "close, keep-alive", "upgrade", "closed"] {
        let headers = [("Connection", value)];
        let request = RequestSpec {
            headers: &headers,
            ..spec("GET", "/")
        };
        refused(&request, ClientError::ReservedHeader);
    }
}

#[test]
fn hostile_client_a_refusal_after_close_leaves_it_unsent() {
    // The refused request must not turn the connection into a closing one.
    let request = RequestSpec {
        headers: &[("Connection", "close"), ("Host", "x")],
        ..spec("GET", "/")
    };
    refused(&request, ClientError::ReservedHeader);
}

/// Refused with `want`, then stays refused.
fn faulty(method: &str, input: &[u8], want: ClientError) {
    let shown = String::from_utf8_lossy(input).into_owned();
    let mut connection = sent(method, ClientLimits::default());
    assert_eq!(connection.feed(input), Err(want), "{shown:?}");
    assert!(!connection.is_reusable(), "{shown:?}");
    assert_eq!(connection.poll_response(), None, "{shown:?}");
    assert_eq!(connection.poll_transmit(&mut [0; 64]), 0);
    assert_eq!(connection.feed(b"x"), Err(want));
    assert_eq!(connection.feed(b""), Err(want));
    assert_eq!(connection.finish(), Err(want));
    assert_eq!(
        connection.send_request(&spec("GET", "/")),
        Err(ClientError::NotReusable)
    );
    // However it is cut.
    let bytes: Vec<&[u8]> = input.chunks(1).collect();
    let outcome = run_pieces(method, ClientLimits::default(), &bytes, false);
    assert_eq!(outcome.error, Some(want), "{shown:?} octet by octet");
}

#[test]
fn hostile_client_faulty_status_lines() {
    use ClientError::{BadStatusLine, UnsupportedVersion};
    for line in [
        "",
        "HTTP/1.1",
        "HTTP/1.1 ",
        "HTTP/1.1 20",
        "HTTP/1.1 200OK",
        "HTTP/1.1 200\t",
        "HTTP/1.1 2000",
        "HTTP/1.1  200 OK",
        "HTTP/1.1\t200 OK",
        "HTTP/1.1 20 OK",
        "HTTP/1.1 2000 OK",
        "HTTP/1.1 2x0 OK",
        "HTTP/1.1 +20 OK",
        "http/1.1 200 OK",
        "HTTP/1 200 OK",
        "HTTP/x.1 200 OK",
        "HTTP/1.x 200 OK",
        "HTTP/1,1 200 OK",
        "ICY 200 OK",
        " HTTP/1.1 200 OK",
        "HTTP/1.1 200 a\0b",
        "HTTP/1.1 200 a\x7fb",
    ] {
        faulty("GET", format!("{line}\r\n\r\n").as_bytes(), BadStatusLine);
    }
    faulty("GET", b"\r\nHTTP/1.1 200 OK\r\n\r\n", BadStatusLine);
    faulty("GET", b"HTTP/2.0 200 OK\r\n\r\n", UnsupportedVersion);
    faulty("GET", b"HTTP/0.9 200 OK\r\n\r\n", UnsupportedVersion);
}

#[test]
fn hostile_client_lines_end_in_crlf_only() {
    for input in [
        &b"HTTP/1.1 200 OK\n"[..],
        b"\n",
        b"HTTP/1.1 200 OK\rX",
        b"HTTP/1.1 200 OK\r\r\n",
        b"HTTP/1.1 200 OK\r\nA: b\n",
        b"HTTP/1.1 200 OK\r\nA: b\rc\r\n\r\n",
        b"HTTP/1.1 200 OK\r\n\n",
    ] {
        faulty("GET", input, ClientError::BareCrOrLf);
    }
}

#[test]
fn hostile_client_faulty_field_lines() {
    for line in [
        "no colon",
        ": no name",
        "A : space before the colon",
        "A\t: tab before the colon",
        "A B: space in name",
        "A: nul\0",
        "A: ctl\x01",
        "A: del\x7f",
        "A(: delimiter",
    ] {
        let input = format!("HTTP/1.1 200 OK\r\n{line}\r\n\r\n");
        faulty("GET", input.as_bytes(), ClientError::BadFieldLine);
        let input = format!("HTTP/1.1 200 OK\r\nX: y\r\n{line}\r\n\r\n");
        faulty("GET", input.as_bytes(), ClientError::BadFieldLine);
    }
    faulty(
        "GET",
        b"HTTP/1.1 200 OK\r\n\x80: y\r\n\r\n",
        ClientError::BadFieldLine,
    );
}

#[test]
fn hostile_client_faulty_framing() {
    use ClientError::{BadContentLength, BadTransferEncoding, BodyTooLarge, ConflictingFraming};
    let head = |fields: &str| format!("HTTP/1.1 200 OK\r\n{fields}\r\n\r\n").into_bytes();
    for fields in [
        "Content-Length: ",
        "Content-Length: -1",
        "Content-Length: +1",
        "Content-Length: 0x10",
        "Content-Length: 1.0",
        "Content-Length: 1 2",
        "Content-Length: 1,",
        "Content-Length: 1, 2",
        "Content-Length: 1\r\nContent-Length: 2",
        "Content-Length: 1\r\nContent-Length: x",
        "Content-Length: \u{a0}1",
    ] {
        faulty("GET", &head(fields), BadContentLength);
    }
    for fields in [
        "Content-Length: 65537",
        "Content-Length: 18446744073709551615",
        "Content-Length: 18446744073709551616",
        "Content-Length: 99999999999999999999999999999999999999",
    ] {
        faulty("GET", &head(fields), BodyTooLarge);
    }
    for fields in [
        "Transfer-Encoding: chunked\r\nContent-Length: 0",
        "Content-Length: 5\r\nTransfer-Encoding: gzip",
        "Transfer-Encoding: chunked\r\nContent-Length: nonsense",
    ] {
        faulty("GET", &head(fields), ConflictingFraming);
    }
    faulty(
        "GET",
        b"HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
        ConflictingFraming,
    );
    for fields in [
        "Transfer-Encoding: ",
        "Transfer-Encoding: , ,",
        "Transfer-Encoding: chunked, chunked",
        "Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked",
        "Transfer-Encoding: chunked, gzip, chunked",
        "Transfer-Encoding: chunked;a=b",
        "Transfer-Encoding: chunked ; a=b, gzip",
        "Transfer-Encoding: \"chunked\"",
        "Transfer-Encoding: chunked x",
        "Transfer-Encoding: gz ip, chunked",
        "Transfer-Encoding: ;a=b",
        "Transfer-Encoding: chunked\u{e9}",
    ] {
        faulty("GET", &head(fields), BadTransferEncoding);
    }
    for fields in [
        "Transfer-Encoding: gzip",
        "Transfer-Encoding: gzip, chunked",
        "Transfer-Encoding: chunked, gzip",
        "Transfer-Encoding: x;p=\"a,chunked",
    ] {
        faulty("GET", &head(fields), ClientError::UnsupportedTransferCoding);
    }
    faulty(
        "GET",
        b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: h2c\r\n\r\n",
        ClientError::SwitchingProtocols,
    );
}

#[test]
fn hostile_client_faulty_chunks() {
    let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    for (body, want) in [
        ("x\r\n", ClientError::Chunked(ChunkedError::ChunkSizeSyntax)),
        ("1\n", ClientError::Chunked(ChunkedError::BareLf)),
        (
            "1\r\nab\r\n",
            ClientError::Chunked(ChunkedError::DataTerminator),
        ),
        (
            "ffffffffffffffffff\r\n",
            ClientError::Chunked(ChunkedError::ChunkSizeOverflow),
        ),
        ("ffffffffffffffff\r\n", ClientError::BodyTooLarge),
        ("10001\r\n", ClientError::BodyTooLarge),
        // Trailers are dropped unread, and a folded one is still refused.
        (
            "0\r\nA: b\r\n c\r\n\r\n",
            ClientError::Chunked(ChunkedError::TrailerSyntax),
        ),
    ] {
        faulty("GET", format!("{head}{body}").as_bytes(), want);
    }
}

fn with(edit: impl FnOnce(&mut ClientLimits)) -> ClientLimits {
    let mut limits = ClientLimits::default();
    edit(&mut limits);
    limits
}

fn under(limits: ClientLimits, input: &[u8], close: bool) -> Outcome {
    let whole = run_pieces("GET", limits, &[input], close);
    let bytes: Vec<&[u8]> = input.chunks(1).collect();
    assert_eq!(run_pieces("GET", limits, &bytes, close), whole);
    whole
}

/// `at` is read and `over` is refused with `want`.
fn boundary(limits: ClientLimits, at: &str, over: &str, close: bool, want: ClientError) {
    let ok = under(limits, at.as_bytes(), close);
    assert_eq!(ok.error, None, "{at:?}");
    assert!(ok.response.is_some(), "{at:?}");
    let refused = under(limits, over.as_bytes(), close);
    assert_eq!(refused.error, Some(want), "{over:?}");
    assert_eq!(refused.response, None, "{over:?}");
    assert!(!refused.reusable);
}

fn ok_head(fields: &str) -> String {
    format!("HTTP/1.1 200 OK\r\n{fields}Content-Length: 0\r\n\r\n")
}

#[test]
fn hostile_client_max_head_at_and_one_over() {
    let n = 200;
    let head = |n: usize| {
        let base = ok_head("X: \r\n").len();
        ok_head(&format!("X: {}\r\n", "a".repeat(n - base)))
    };
    assert_eq!(head(n).len(), n);
    let limits = with(|l| l.max_head = n);
    boundary(
        limits,
        &head(n),
        &head(n + 1),
        false,
        ClientError::HeadTooLarge,
    );
    // The bound is on each head, not on their sum.
    let interim = format!("HTTP/1.1 100 \r\n\r\n{}", head(n));
    assert_eq!(under(limits, interim.as_bytes(), false).error, None);
    // At the default.
    let n = ClientLimits::default().max_head;
    boundary(
        ClientLimits::default(),
        &head(n),
        &head(n + 1),
        false,
        ClientError::HeadTooLarge,
    );
    let zero = with(|l| l.max_head = 0);
    assert_eq!(
        under(zero, b"H", false).error,
        Some(ClientError::HeadTooLarge)
    );
}

#[test]
fn hostile_client_max_fields_at_and_one_over() {
    for n in [1, ClientLimits::default().max_fields] {
        boundary(
            with(|l| l.max_fields = n),
            &ok_head(&"A: b\r\n".repeat(n - 1)),
            &ok_head(&"A: b\r\n".repeat(n)),
            false,
            ClientError::TooManyFields,
        );
    }
}

#[test]
fn hostile_client_max_body_at_and_one_over_in_every_framing() {
    let limits = with(|l| l.max_body = 5);
    let length = |n: usize| {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {n}\r\n\r\n{}",
            "b".repeat(n)
        )
    };
    boundary(
        limits,
        &length(5),
        &length(6),
        false,
        ClientError::BodyTooLarge,
    );
    let chunked = |last: &str| {
        format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nbbb\r\n{last}0\r\n\r\n")
    };
    boundary(
        limits,
        &chunked("2\r\nbb\r\n"),
        &chunked("3\r\nbbb\r\n"),
        false,
        ClientError::BodyTooLarge,
    );
    let until_close = |n: usize| format!("HTTP/1.1 200 OK\r\n\r\n{}", "b".repeat(n));
    boundary(
        limits,
        &until_close(5),
        &until_close(6),
        true,
        ClientError::BodyTooLarge,
    );
    // The default, and zero.
    let n = ClientLimits::default().max_body;
    boundary(
        ClientLimits::default(),
        &length(n),
        &length(n + 1),
        false,
        ClientError::BodyTooLarge,
    );
    boundary(
        ClientLimits::default(),
        &until_close(n),
        &until_close(n + 1),
        true,
        ClientError::BodyTooLarge,
    );
    boundary(
        with(|l| l.max_body = 0),
        &length(0),
        &length(1),
        false,
        ClientError::BodyTooLarge,
    );
}

#[test]
fn hostile_client_max_interim_at_and_one_over() {
    let interim = |n: usize| format!("{}{}", "HTTP/1.1 100 \r\n\r\n".repeat(n), ok_head(""));
    for n in [0, 2, ClientLimits::default().max_interim] {
        boundary(
            with(|l| l.max_interim = n),
            &interim(n),
            &interim(n + 1),
            false,
            ClientError::TooManyInterim,
        );
    }
}

#[test]
fn hostile_client_chunked_framing_limits_are_the_callers() {
    let chunked =
        |body: &str| format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{body}");
    let set = |edit: fn(&mut ClientLimits)| with(edit);
    for (limits, at, over, want) in [
        (
            set(|c| c.max_size_line = 3),
            "001\r\nx\r\n0\r\n\r\n",
            "0001\r\nx\r\n0\r\n\r\n",
            ChunkedError::SizeLineTooLong,
        ),
        (
            set(|c| c.max_chunk_ext_total = 2),
            "0;a\r\n\r\n",
            "0;ab\r\n\r\n",
            ChunkedError::ExtensionsTooLarge,
        ),
        (
            set(|c| c.max_trailer_total = 5),
            "0\r\nA:b\r\n\r\n",
            "0\r\nA:bc\r\n\r\n",
            ChunkedError::TrailerTooLarge,
        ),
        (
            set(|c| c.max_trailer_fields = 1),
            "0\r\nA:b\r\n\r\n",
            "0\r\nA:b\r\nA:b\r\n\r\n",
            ChunkedError::TrailerTooManyFields,
        ),
        (
            set(|c| c.max_chunk_overhead = 5),
            "0\r\n\r\n",
            "00\r\n\r\n",
            ChunkedError::OverheadExceeded,
        ),
    ] {
        boundary(
            limits,
            &chunked(at),
            &chunked(over),
            false,
            ClientError::Chunked(want),
        );
    }
}

const COMPLETE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nx";

#[test]
fn hostile_client_data_before_the_request_is_not_its_response() {
    let mut connection = ClientConnection::new(ClientLimits::default());
    assert_eq!(connection.feed(b""), Ok(0));
    assert!(connection.is_reusable());
    assert_eq!(connection.feed(COMPLETE), Err(ClientError::UnsolicitedData));
    assert!(!connection.is_reusable());
    assert_eq!(connection.poll_response(), None);
    assert_eq!(
        connection.send_request(&spec("GET", "/")),
        Err(ClientError::NotReusable)
    );
}

#[test]
fn hostile_client_data_before_the_request_head_has_left_is_not_its_response() {
    let request = RequestSpec {
        body: b"body",
        ..spec("POST", "/")
    };
    let mut whole = ClientConnection::new(ClientLimits::default());
    whole.send_request(&request).unwrap();
    let bytes = drain(&mut whole, 4096);
    let head = bytes.len() - 4;
    for taken in 0..=bytes.len() {
        let mut connection = ClientConnection::new(ClientLimits::default());
        connection.send_request(&request).unwrap();
        let mut buf = vec![0; taken];
        assert_eq!(connection.poll_transmit(&mut buf), taken);
        let fed = connection.feed(COMPLETE);
        if taken < head {
            assert_eq!(fed, Err(ClientError::UnsolicitedData), "{taken}");
            assert_eq!(connection.poll_response(), None);
        } else {
            // The head is gone: a server may answer before the content (RFC 9112 section 9.5
            // paragraph 5). Unsent content is then dropped and the connection not reused.
            assert_eq!(fed, Ok(COMPLETE.len()), "{taken}");
            assert_eq!(connection.poll_response().unwrap().body, b"x");
            assert_eq!(connection.is_reusable(), taken == bytes.len(), "{taken}");
            assert_eq!(connection.poll_transmit(&mut [0; 64]), 0);
        }
    }
}

#[test]
fn hostile_client_an_early_answer_still_arriving_leaves_the_body_to_send() {
    let request = RequestSpec {
        body: b"body",
        ..spec("POST", "/")
    };
    let mut connection = ClientConnection::new(ClientLimits::default());
    connection.send_request(&request).unwrap();
    let mut buf = [0; 4096];
    let mut whole = ClientConnection::new(ClientLimits::default());
    whole.send_request(&request).unwrap();
    let head = drain(&mut whole, 4096).len() - 4;
    assert_eq!(connection.poll_transmit(&mut buf[..head]), head);
    connection.feed(b"HTTP/1.1 100 Continue\r\n\r\n").unwrap();
    assert_eq!(drain(&mut connection, 64), b"body");
    connection.feed(COMPLETE).unwrap();
    assert!(connection.is_reusable());
}

#[test]
fn hostile_client_data_after_a_response_is_never_a_second_one() {
    for extra in [COMPLETE, b"\r\n", b"x", b"\0"] {
        let mut together = COMPLETE.to_vec();
        together.extend_from_slice(extra);
        for cut in [COMPLETE.len(), together.len()] {
            let mut connection = sent("GET", ClientLimits::default());
            let first = connection.feed(&together[..cut]);
            assert_eq!(first, Ok(cut));
            if cut == COMPLETE.len() {
                // Still waiting to be taken, so no error yet.
                assert_eq!(connection.feed(&together[cut..]), Ok(together.len() - cut));
            }
            assert_eq!(connection.failure(), Some(ClientError::UnsolicitedData));
            assert!(!connection.is_reusable());
            // The response that had ended is kept; it blocks nothing but is given once.
            assert_eq!(
                connection.send_request(&spec("GET", "/")),
                Err(ClientError::RequestOutstanding)
            );
            assert_eq!(connection.poll_response().unwrap().body, b"x");
            assert_eq!(connection.poll_response(), None);
            assert_eq!(connection.finish(), Err(ClientError::UnsolicitedData));
            assert_eq!(
                connection.send_request(&spec("GET", "/")),
                Err(ClientError::NotReusable)
            );
        }
    }
}

#[test]
fn hostile_client_damaged_responses_never_panic_or_depend_on_the_cut() {
    let limits = with(|l| {
        l.max_body = 64;
        l.max_head = 256;
        l.max_fields = 4;
        l.max_interim = 2;
    });
    let mut rng = Xorshift(0x9E37_79B9_7F4A_7C15);
    for i in 0..iterations(6000) {
        let f = &FIXTURES[rng.below(FIXTURES.len())];
        let mut input = f.input.to_vec();
        for _ in 0..=rng.below(4) {
            let at = rng.below(input.len());
            match rng.below(4) {
                0 => input[at] ^= 1 << rng.below(8),
                1 => input[at] = b"\r\n :;,0f\"\0\xff"[rng.below(11)],
                2 => input.insert(at, input[rng.below(input.len())]),
                _ => {
                    input.remove(at);
                }
            }
        }
        let close = rng.below(2) == 0;
        let whole = run_pieces(f.method, limits, &[&input], close);
        let mut pieces = Vec::new();
        let mut rest = &input[..];
        while !rest.is_empty() {
            let n = 1 + rng.below(rest.len().min(9));
            pieces.push(&rest[..n]);
            rest = &rest[n..];
        }
        let cut = run_pieces(f.method, limits, &pieces, close);
        assert_eq!(cut, whole, "iteration {i}: {}", input.escape_ascii());
        if let Some(r) = &whole.response {
            assert!(r.body.len() <= limits.max_body, "iteration {i}");
            assert!(r.headers.len() <= limits.max_fields, "iteration {i}");
        }
        if whole.error.is_some() {
            assert!(!whole.reusable, "iteration {i}");
        }
    }
}

/// Feeds `unit` after `start` until refused; fails if `most` octets go by first.
fn endless(start: &str, unit: &str, most: usize, want: ClientError) {
    let mut connection = sent("GET", ClientLimits::default());
    connection.feed(start.as_bytes()).unwrap();
    let mut taken = start.len();
    loop {
        match connection.feed(unit.as_bytes()) {
            Ok(n) => taken += n,
            Err(e) => {
                assert_eq!(e, want, "{start:?} then {unit:?}");
                return;
            }
        }
        assert!(taken <= most, "{start:?} then {unit:?}: {taken} octets");
    }
}

#[test]
fn hostile_client_endless_input_is_refused_within_the_limits() {
    let limits = ClientLimits::default();
    let head = limits.max_head;
    let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    endless("", "H", head, ClientError::HeadTooLarge);
    endless("HTTP/1.1 200 ", "r", head, ClientError::HeadTooLarge);
    endless(
        "HTTP/1.1 200 OK\r\nX: ",
        "v",
        head,
        ClientError::HeadTooLarge,
    );
    endless(
        "HTTP/1.1 200 OK\r\n",
        "A: b\r\n",
        head,
        ClientError::HeadTooLarge,
    );
    endless(
        "",
        "HTTP/1.1 100 Continue\r\n\r\n",
        limits.max_interim * 25,
        ClientError::TooManyInterim,
    );
    endless(
        "HTTP/1.1 200 OK\r\n\r\n",
        "bbbbbbbb",
        limits.max_body + 64,
        ClientError::BodyTooLarge,
    );
    let c = limits;
    for (start, unit, most, want) in [
        (
            "0\r\n",
            "A: b\r\n",
            c.max_trailer_fields * 6,
            ChunkedError::TrailerTooManyFields,
        ),
        (
            "0\r\nA: ",
            "v",
            c.max_trailer_total,
            ChunkedError::TrailerTooLarge,
        ),
        ("", "0", c.max_size_line, ChunkedError::SizeLineTooLong),
        (
            "",
            "1;aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\nx\r\n",
            c.max_chunk_ext_total * 2,
            ChunkedError::ExtensionsTooLarge,
        ),
    ] {
        let start = format!("{chunked}{start}");
        endless(&start, unit, start.len() + most, ClientError::Chunked(want));
    }
    // A last chunk that never comes: one-octet chunks cost five framing octets each, so the
    // overhead limit is reached before the default body limit.
    endless(
        chunked,
        "1\r\nx\r\n",
        chunked.len() + c.max_chunk_overhead / 5 * 6 + 16,
        ClientError::Chunked(ChunkedError::OverheadExceeded),
    );
    // Larger chunks reach the body limit.
    let full = format!("100\r\n{}\r\n", "x".repeat(256));
    endless(
        chunked,
        &full,
        chunked.len() + limits.max_body + 2048,
        ClientError::BodyTooLarge,
    );
}

#[test]
fn hostile_client_errors_say_what_happened() {
    let all = [
        ClientError::InvalidMethod,
        ClientError::InvalidTarget,
        ClientError::InvalidHost,
        ClientError::InvalidHeaderName,
        ClientError::InvalidHeaderValue,
        ClientError::ReservedHeader,
        ClientError::RequestOutstanding,
        ClientError::NotReusable,
        ClientError::UnsolicitedData,
        ClientError::BareCrOrLf,
        ClientError::BadStatusLine,
        ClientError::UnsupportedVersion,
        ClientError::BadFieldLine,
        ClientError::HeadTooLarge,
        ClientError::TooManyFields,
        ClientError::TooManyInterim,
        ClientError::SwitchingProtocols,
        ClientError::BadContentLength,
        ClientError::ConflictingFraming,
        ClientError::BadTransferEncoding,
        ClientError::UnsupportedTransferCoding,
        ClientError::BodyTooLarge,
        ClientError::Chunked(ChunkedError::BareLf),
        ClientError::NoResponse,
        ClientError::Truncated,
        ClientError::Aborted,
    ];
    let mut texts: Vec<String> = all.iter().map(ToString::to_string).collect();
    assert!(texts[22].contains(&ChunkedError::BareLf.to_string()));
    texts.sort();
    texts.dedup();
    assert_eq!(texts.len(), all.len());
    assert!(texts.iter().all(|t| !t.is_empty()));
}

/// RFC 9112 section 2.2 paragraph 8: a line beginning with SP or HTAB directly after the status
/// line has nothing to continue. It is refused, not skipped and not read as a field.
#[test]
fn hostile_client_whitespace_before_the_first_field_is_refused() {
    for line in [
        " ",
        "\t",
        " X: y",
        "\tX: y",
        " Content-Length: 0",
        " Transfer-Encoding: chunked",
        " continuation",
    ] {
        for status in ["HTTP/1.1 200 OK", "HTTP/1.1 100 Continue"] {
            for rest in ["", "Content-Length: 0\r\n"] {
                let input = format!("{status}\r\n{line}\r\n{rest}\r\n");
                faulty("GET", input.as_bytes(), ClientError::BadFieldLine);
            }
        }
    }
    // Also in the head that follows an interim response which had fields.
    faulty(
        "GET",
        b"HTTP/1.1 100 \r\nA: b\r\n\r\nHTTP/1.1 200 OK\r\n c\r\n\r\n",
        ClientError::BadFieldLine,
    );
}

#[test]
fn hostile_client_a_fold_hides_no_bad_octet() {
    let head = "HTTP/1.1 200 OK\r\nX: y\r\n";
    for line in [" a\0b", " a\x01", "\ta\x7f", " \x0b", " \x0c"] {
        let input = format!("{head}{line}\r\n\r\n");
        faulty("GET", input.as_bytes(), ClientError::BadFieldLine);
    }
    for line in [" a\n", " a\rb", "\n a", "\r a"] {
        let input = format!("{head}{line}\r\n\r\n");
        faulty("GET", input.as_bytes(), ClientError::BareCrOrLf);
    }
    // A fold cannot complete a field line that had no colon, or a name.
    for lines in [
        "Content-Length\r\n : 0",
        "Content-\r\n Length: 0",
        "Content-Length \r\n : 0",
    ] {
        let input = format!("HTTP/1.1 200 OK\r\n{lines}\r\n\r\n");
        faulty("GET", input.as_bytes(), ClientError::BadFieldLine);
    }
}

/// The framing rules see the unfolded value, so a fold cannot smuggle one past them.
#[test]
fn hostile_client_folded_framing_fields_are_judged_unfolded() {
    use ClientError::{BadContentLength, BadTransferEncoding, BodyTooLarge, ConflictingFraming};
    for (fields, want) in [
        ("Content-Length: 1\r\n 2", BadContentLength),
        ("Content-Length: 1,\r\n 2", BadContentLength),
        ("Content-Length: 1\r\n ,2", BadContentLength),
        ("Content-Length:\r\n ", BadContentLength),
        (
            "Content-Length: 2\r\n Transfer-Encoding: chunked",
            BadContentLength,
        ),
        (
            "Content-Length: 2\r\nContent-Length:\r\n 3",
            BadContentLength,
        ),
        ("Content-Length:\r\n 65537", BodyTooLarge),
        ("Transfer-Encoding:\r\n ", BadTransferEncoding),
        ("Transfer-Encoding: chunk\r\n ed", BadTransferEncoding),
        ("Transfer-Encoding: chunked\r\n x", BadTransferEncoding),
        ("Transfer-Encoding: chunked\r\n ;a=b", BadTransferEncoding),
        (
            "Transfer-Encoding: chunked,\r\n chunked",
            BadTransferEncoding,
        ),
        (
            "Transfer-Encoding: gzip,\r\n chunked",
            ClientError::UnsupportedTransferCoding,
        ),
        (
            "Transfer-Encoding: chunked\r\n Content-Length: 5",
            BadTransferEncoding,
        ),
        (
            "Transfer-Encoding:\r\n chunked\r\nContent-Length: 0",
            ConflictingFraming,
        ),
        (
            "Content-Length:\r\n 0\r\nTransfer-Encoding: chunked",
            ConflictingFraming,
        ),
    ] {
        let input = format!("HTTP/1.1 200 OK\r\n{fields}\r\n\r\n");
        faulty("GET", input.as_bytes(), want);
    }
    faulty(
        "GET",
        b"HTTP/1.0 200 OK\r\nTransfer-Encoding:\r\n chunked\r\n\r\n",
        ConflictingFraming,
    );
}

#[test]
fn hostile_client_folded_heads_stay_within_the_limits() {
    let head = |n: usize| {
        let base = ok_head("X: a\r\n \r\n").len();
        ok_head(&format!("X: a\r\n {}\r\n", "a".repeat(n - base)))
    };
    let n = 200;
    assert_eq!(head(n).len(), n);
    boundary(
        with(|l| l.max_head = n),
        &head(n),
        &head(n + 1),
        false,
        ClientError::HeadTooLarge,
    );
    // A continuation line is not a field line.
    let one = with(|l| l.max_fields = 1);
    let folded = format!(
        "HTTP/1.1 200 OK\r\nContent-Length:\r\n{} 0\r\n\r\n",
        " \r\n".repeat(100)
    );
    assert_eq!(under(one, folded.as_bytes(), false).error, None);
    for unit in [" c\r\n", " \r\n", "\t\r\n"] {
        endless(
            "HTTP/1.1 200 OK\r\nA: b\r\n",
            unit,
            ClientLimits::default().max_head,
            ClientError::HeadTooLarge,
        );
    }
}
