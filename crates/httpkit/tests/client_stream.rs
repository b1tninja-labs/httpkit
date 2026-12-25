//! `client::exchange_to`: the body goes to a sink as it is decoded, under a cap of its own.
#![allow(missing_docs)]

mod client_common;

use std::io::{self, Cursor, Read, Write};

use client_common::spec;
use httpkit::client::{
    ClientConnection, ClientError, ClientLimits, ExchangeError, StreamError, Streamed, exchange,
    exchange_to,
};

/// Serves `head`, then `left` octets of content in the framing `head` announced, made as they are
/// asked for, then `tail`. A request is swallowed.
struct Server {
    pending: Cursor<Vec<u8>>,
    left: usize,
    chunked: bool,
    tail: Option<Vec<u8>>,
    /// After everything, a reset instead of end of file.
    reset: bool,
}

impl Server {
    fn new(response: &[u8]) -> Self {
        Self {
            pending: Cursor::new(response.to_vec()),
            left: 0,
            chunked: false,
            tail: None,
            reset: false,
        }
    }

    /// A well-formed response of `len` octets of `x` in each framing: length, chunked, close.
    fn framed(framing: &str, len: usize) -> Self {
        let head = match framing {
            "length" => format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\n\r\n"),
            "chunked" => "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_owned(),
            _ => "HTTP/1.1 200 OK\r\n\r\n".to_owned(),
        };
        let mut server = Self::new(head.as_bytes());
        server.left = len;
        server.chunked = framing == "chunked";
        server.tail = server.chunked.then(|| b"0\r\n\r\n".to_vec());
        server
    }
}

const FRAMINGS: [&str; 3] = ["length", "chunked", "close"];

impl Read for Server {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.pending.read(buf)?;
        if n > 0 {
            return Ok(n);
        }
        let next = if self.left > 0 {
            let n = self.left.min(3000);
            self.left -= n;
            let data = vec![b'x'; n];
            if self.chunked {
                let mut chunk = format!("{n:x}\r\n").into_bytes();
                chunk.extend(data);
                chunk.extend(b"\r\n");
                chunk
            } else {
                data
            }
        } else if let Some(tail) = self.tail.take() {
            tail
        } else if self.reset {
            return Err(io::ErrorKind::ConnectionReset.into());
        } else {
            return Ok(0);
        };
        self.pending = Cursor::new(next);
        self.pending.read(buf)
    }
}

impl Write for Server {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Counts what arrives without keeping it.
#[derive(Default)]
struct Count {
    total: usize,
    largest: usize,
    flushed: bool,
}

impl Write for Count {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        assert!(data.iter().all(|&b| b == b'x'));
        self.total += data.len();
        self.largest = self.largest.max(data.len());
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.flushed = true;
        Ok(())
    }
}

fn fetch<W: Write>(
    connection: &mut ClientConnection,
    server: &mut Server,
    sink: &mut W,
    cap: u64,
) -> Result<Streamed, StreamError> {
    exchange_to(connection, server, &spec("GET", "/"), sink, cap)
}

fn fresh() -> ClientConnection {
    ClientConnection::new(ClientLimits::default())
}

fn refusal(result: Result<Streamed, StreamError>) -> ClientError {
    match result {
        Err(StreamError::Exchange(ExchangeError::Client(e))) => e,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_body_far_over_max_body_reaches_the_sink_in_bounded_pieces() {
    const LEN: usize = 1 << 20;
    for framing in FRAMINGS {
        let mut connection = fresh();
        let mut sink = Count::default();
        let done = fetch(
            &mut connection,
            &mut Server::framed(framing, LEN),
            &mut sink,
            1 << 23,
        )
        .unwrap();
        assert_eq!(done.response.status, 200, "{framing}");
        assert_eq!(done.response.body.capacity(), 0, "{framing}");
        assert_eq!((done.body_len, sink.total), (LEN as u64, LEN), "{framing}");
        assert!(sink.largest <= 4096, "{framing}: {}", sink.largest);
        assert!(sink.flushed, "{framing}");
        assert_eq!(connection.is_reusable(), framing != "close");
    }
}

#[test]
fn the_cap_is_accepted_at_and_refused_one_over_in_every_framing() {
    for framing in FRAMINGS {
        for len in [5, 70_000] {
            let mut sink = Count::default();
            let done = fetch(
                &mut fresh(),
                &mut Server::framed(framing, len),
                &mut sink,
                len as u64,
            )
            .unwrap();
            assert_eq!(done.body_len, len as u64, "{framing}");

            let mut sink = Count::default();
            let mut connection = fresh();
            let result = fetch(
                &mut connection,
                &mut Server::framed(framing, len + 1),
                &mut sink,
                len as u64,
            );
            assert_eq!(refusal(result), ClientError::BodyTooLarge, "{framing}");
            assert!(sink.total <= len, "{framing}: {} > {len}", sink.total);
            assert!(!connection.is_reusable());
        }
    }
}

#[test]
fn a_truncated_body_is_an_error_in_every_framing() {
    let cut: [&[u8]; 3] = [
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nxxx",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nxxx\r\n",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nxxx",
    ];
    for response in cut {
        let mut sink = Count::default();
        let result = fetch(&mut fresh(), &mut Server::new(response), &mut sink, 100);
        assert_eq!(refusal(result), ClientError::Truncated);
        assert_eq!(sink.total, 3);
    }
    // A close-delimited body ended by a reset is not complete.
    let mut server = Server::framed("close", 3);
    server.reset = true;
    let result = fetch(&mut fresh(), &mut server, &mut Count::default(), 100);
    assert!(matches!(
        result,
        Err(StreamError::Exchange(ExchangeError::Io(e))) if e.kind() == io::ErrorKind::ConnectionReset
    ));
}

/// Fails at the first write, or only at the flush.
struct Broken {
    on_write: bool,
}

impl Write for Broken {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.on_write {
            Err(io::ErrorKind::StorageFull.into())
        } else {
            Ok(data.len())
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::StorageFull.into())
    }
}

#[test]
fn a_sink_failure_is_surfaced_and_ends_the_connection() {
    for framing in FRAMINGS {
        for on_write in [true, false] {
            let mut connection = fresh();
            let result = fetch(
                &mut connection,
                &mut Server::framed(framing, 10_000),
                &mut Broken { on_write },
                1 << 20,
            );
            assert!(
                matches!(&result, Err(StreamError::Sink(e)) if e.kind() == io::ErrorKind::StorageFull),
                "{framing} {on_write}: {result:?}"
            );
            assert!(!connection.is_reusable(), "{framing} {on_write}");
        }
    }
    // A sink that takes nothing is a failure too, not a loop.
    let mut full = [0_u8; 2];
    let mut room: &mut [u8] = &mut full;
    let result = fetch(
        &mut fresh(),
        &mut Server::framed("length", 3),
        &mut room,
        100,
    );
    assert!(matches!(result, Err(StreamError::Sink(e)) if e.kind() == io::ErrorKind::WriteZero));
}

#[test]
fn the_cap_lasts_for_one_exchange() {
    let mut connection = fresh();
    fetch(
        &mut connection,
        &mut Server::framed("length", 100_000),
        &mut Count::default(),
        1 << 20,
    )
    .unwrap();
    let again = exchange(
        &mut connection,
        &mut Server::framed("length", 65_537),
        &spec("GET", "/"),
    );
    assert!(matches!(
        again,
        Err(ExchangeError::Client(ClientError::BodyTooLarge))
    ));

    let mut connection = fresh();
    fetch(
        &mut connection,
        &mut Server::framed("length", 2),
        &mut Count::default(),
        2,
    )
    .unwrap();
    let again = exchange(
        &mut connection,
        &mut Server::framed("length", 3),
        &spec("GET", "/"),
    );
    assert_eq!(again.unwrap().body, b"xxx");
}

#[test]
fn a_complete_response_is_kept_and_a_bodiless_one_writes_nothing() {
    let mut connection = fresh();
    let mut sink = Vec::new();
    let done = fetch(
        &mut connection,
        &mut Server::new(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nokjunk"),
        &mut sink,
        100,
    )
    .unwrap();
    assert_eq!((done.body_len, &sink[..]), (2, &b"ok"[..]));
    assert!(!connection.is_reusable());

    let mut sink = Vec::new();
    let done = fetch(
        &mut fresh(),
        &mut Server::new(b"HTTP/1.1 204 No Content\r\n\r\n"),
        &mut sink,
        0,
    )
    .unwrap();
    assert_eq!(
        (done.response.status, done.body_len, sink.len()),
        (204, 0, 0)
    );
}

/// Takes `room` octets, then fails.
struct FailsAfter {
    room: usize,
}

impl Write for FailsAfter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > self.room {
            return Err(io::ErrorKind::StorageFull.into());
        }
        self.room -= data.len();
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The sink fails on the last piece, after the response has ended. What is left of it is not a
/// response: its earlier content is gone, so it must not be there to take.
#[test]
fn a_sink_failure_leaves_no_short_response_to_take() {
    for framing in FRAMINGS {
        for room in [0, 3000, 9000] {
            let mut connection = fresh();
            let result = fetch(
                &mut connection,
                &mut Server::framed(framing, 10_000),
                &mut FailsAfter { room },
                1 << 20,
            );
            assert!(matches!(result, Err(StreamError::Sink(_))), "{result:?}");
            assert_eq!(connection.poll_response(), None, "{framing} {room}");
        }
    }
    // The whole response in one read: it has ended before the sink is first asked.
    let mut connection = fresh();
    let result = fetch(
        &mut connection,
        &mut Server::new(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"),
        &mut FailsAfter { room: 0 },
        100,
    );
    assert!(matches!(result, Err(StreamError::Sink(_))), "{result:?}");
    assert_eq!(connection.poll_response(), None);
}
