//! Helpers for the client suites: request specs, a driver that feeds a response cut at chosen
//! points, and the fixtures both suites split, truncate and damage.
#![allow(dead_code, missing_docs)]

use httpkit::client::{ClientConnection, ClientError, ClientLimits, RequestSpec, Response};

pub fn spec<'a>(method: &'a str, target: &'a str) -> RequestSpec<'a> {
    RequestSpec {
        method,
        target,
        host: "example.org",
        headers: &[],
        body: b"",
    }
}

/// Everything `poll_transmit` has, taken `step` octets at a time.
pub fn drain(connection: &mut ClientConnection, step: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = vec![0; step];
    loop {
        let n = connection.poll_transmit(&mut buf);
        if n == 0 {
            return out;
        }
        out.extend_from_slice(&buf[..n]);
    }
}

/// A connection on which `method /` has been written out.
pub fn sent(method: &str, limits: ClientLimits) -> ClientConnection {
    let mut connection = ClientConnection::new(limits);
    connection.send_request(&spec(method, "/")).unwrap();
    drain(&mut connection, 4096);
    connection
}

/// Everything a caller can observe about one response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub error: Option<ClientError>,
    pub response: Option<Response>,
    pub reusable: bool,
}

/// Feeds `pieces` until one is refused, then closes if `close`.
pub fn run_pieces(method: &str, limits: ClientLimits, pieces: &[&[u8]], close: bool) -> Outcome {
    let mut connection = sent(method, limits);
    let mut error = None;
    for piece in pieces {
        match connection.feed(piece) {
            Ok(n) => assert_eq!(n, piece.len()),
            Err(e) => {
                error = Some(e);
                break;
            }
        }
    }
    if close && error.is_none() {
        error = connection.finish().err();
    }
    let response = connection.poll_response();
    assert_eq!(connection.poll_response(), None, "a response is given once");
    // An error after a complete response is not returned by `feed`; it is kept.
    let error = error.or(connection.failure());
    Outcome {
        error,
        response,
        reusable: connection.is_reusable(),
    }
}

pub fn run(method: &str, input: &[u8], close: bool) -> Outcome {
    run_pieces(method, ClientLimits::default(), &[input], close)
}

pub struct Fixture {
    pub name: &'static str,
    pub method: &'static str,
    pub input: &'static [u8],
    /// The server closes after `input`.
    pub close: bool,
    pub status: u16,
    pub body: &'static [u8],
    pub reusable: bool,
}

const fn fixture(
    name: &'static str,
    method: &'static str,
    input: &'static [u8],
    status: u16,
    body: &'static [u8],
    reusable: bool,
) -> Fixture {
    Fixture {
        name,
        method,
        input,
        close: false,
        status,
        body,
        reusable,
    }
}

/// Well-formed responses. A fixture with `close` set is close-delimited.
pub const FIXTURES: &[Fixture] = &[
    fixture(
        "length",
        "GET",
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello",
        200,
        b"hello",
        true,
    ),
    fixture(
        "empty length",
        "GET",
        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
        200,
        b"",
        true,
    ),
    fixture(
        "repeated length",
        "GET",
        b"HTTP/1.1 200 OK\r\nContent-Length: 3, 3\r\nContent-Length: 03\r\n\r\nabc",
        200,
        b"abc",
        true,
    ),
    fixture(
        "chunked",
        "GET",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
          3;x=\"y\"\r\nabc\r\n2\r\nde\r\n0\r\nT: v\r\n\r\n",
        200,
        b"abcde",
        true,
    ),
    fixture(
        "folded",
        "GET",
        b"HTTP/1.1 200 OK\r\nContent-Length:\r\n 2\r\nX: a \r\n\tb\r\n \r\n\r\nok",
        200,
        b"ok",
        false,
    ),
    fixture(
        "interim then final",
        "GET",
        b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nLink: </a>\r\n\
          Content-Length: 9\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
        200,
        b"ok",
        true,
    ),
    fixture(
        "head",
        "HEAD",
        b"HTTP/1.1 200 OK\r\nContent-Length: 100000\r\n\r\n",
        200,
        b"",
        true,
    ),
    fixture(
        "no content",
        "GET",
        b"HTTP/1.1 204 No Content\r\n\r\n",
        204,
        b"",
        true,
    ),
    fixture(
        "not modified",
        "GET",
        b"HTTP/1.1 304 Not Modified\r\nTransfer-Encoding: chunked\r\nContent-Length: 4\r\n\r\n",
        304,
        b"",
        true,
    ),
    fixture(
        "server closes",
        "GET",
        b"HTTP/1.1 503 \r\nConnection: close\r\nContent-Length: 4\r\n\r\nbusy",
        503,
        b"busy",
        false,
    ),
    fixture(
        "http 1.0",
        "GET",
        b"HTTP/1.0 200 OK\r\nContent-Length: 1\r\n\r\nx",
        200,
        b"x",
        false,
    ),
    fixture(
        "http 1.0 keep-alive",
        "GET",
        b"HTTP/1.0 200 OK\r\nConnection: Keep-Alive\r\nContent-Length: 1\r\n\r\nx",
        200,
        b"x",
        true,
    ),
    Fixture {
        name: "close delimited",
        method: "GET",
        input: b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nall of it\r\n\r\n",
        close: true,
        status: 200,
        body: b"all of it\r\n\r\n",
        reusable: false,
    },
];
