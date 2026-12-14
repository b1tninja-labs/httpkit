//! The HTTP/1.1 client: what it writes, how it reads each framing of RFC 9112 section 6.3, when a
//! connection is reused, and `exchange` over an in-memory stream.
#![allow(missing_docs)]

mod client_common;

use std::collections::VecDeque;
use std::error::Error as _;
use std::io::{self, Read, Write};

use client_common::{FIXTURES, drain, run, run_pieces, sent, spec};
use httpkit::client::{
    ClientConnection, ClientError, ClientLimits, ExchangeError, RequestSpec, exchange,
};
use httpkit::{Config, MemoryFiles, Session};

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
    assert_eq!(limits.chunked, httpkit::ChunkedLimits::default());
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

#[test]
fn a_final_coding_other_than_chunked_is_read_to_the_close_and_left_applied() {
    for coding in ["gzip", "chunked, gzip", "identity", "GZIP;level=1"] {
        let input = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: {coding}\r\n\r\n0\r\n\r\n");
        let open = run("GET", input.as_bytes(), false);
        assert_eq!((open.error, open.response), (None, None), "{coding}");
        assert!(!open.reusable);
        let closed = run("GET", input.as_bytes(), true);
        assert_eq!(closed.response.unwrap().body, b"0\r\n\r\n", "{coding}");
    }
    // `gzip, chunked` across one or two lines: chunked is removed, gzip stays.
    for fields in [
        "Transfer-Encoding: gzip, CHUNKED",
        "Transfer-Encoding: gzip\r\nTransfer-Encoding: , chunked ,",
    ] {
        let input = format!("HTTP/1.1 200 OK\r\n{fields}\r\n\r\n2\r\nzz\r\n0\r\n\r\n");
        let outcome = run("GET", input.as_bytes(), false);
        assert_eq!(outcome.response.unwrap().body, b"zz", "{fields}");
        assert!(outcome.reusable);
    }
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
        if let Some(kind) = self.write_error {
            return Err(kind.into());
        }
        let n = match self.write_step {
            0 => buf.len(),
            step => buf.len().min(step),
        };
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
            assert_eq!(connection.finish(), Ok(()));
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
            "Transfer-Encoding: gzip,\r\n chunked",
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
