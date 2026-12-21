//! `client::Deadline`: a whole-exchange limit, judged by the caller, over any `Read + Write`.
#![allow(missing_docs)]

mod client_common;

use std::cell::Cell;
use std::io::{self, Cursor, Read, Write};

use client_common::spec;
use httpkit::client::{
    ClientConnection, ClientLimits, Deadline, ExchangeError, StreamError, exchange, exchange_to,
};

/// Gives one octet a read, and counts the calls made into it.
struct Dribble<'a> {
    response: Cursor<Vec<u8>>,
    calls: &'a Cell<usize>,
}

impl Read for Dribble<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.calls.set(self.calls.get() + 1);
        let n = buf.len().min(1);
        self.response.read(&mut buf[..n])
    }
}

impl Write for Dribble<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.calls.set(self.calls.get() + 1);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.calls.set(self.calls.get() + 1);
        Ok(())
    }
}

const RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";

fn dribble(calls: &Cell<usize>) -> Dribble<'_> {
    Dribble {
        response: Cursor::new(RESPONSE.to_vec()),
        calls,
    }
}

#[test]
fn an_expired_deadline_stops_before_every_kind_of_call() {
    // One write, one flush, then reads: expiry at 0 stops the write, at 1 the flush, at 2 the
    // first read, and later a read in the middle.
    for limit in [0, 1, 2, 10] {
        let calls = Cell::new(0);
        let mut connection = ClientConnection::new(ClientLimits::default());
        let mut stream = Deadline::new(dribble(&calls), || calls.get() >= limit);
        let result = exchange(&mut connection, &mut stream, &spec("GET", "/"));
        assert!(
            matches!(&result, Err(ExchangeError::Io(e)) if e.kind() == io::ErrorKind::TimedOut),
            "{limit}: {result:?}"
        );
        assert!(stream.passed());
        assert_eq!(calls.get(), limit, "no call after expiry");
        assert!(!connection.is_reusable());
    }
}

#[test]
fn a_deadline_not_reached_changes_nothing() {
    let calls = Cell::new(0);
    let mut connection = ClientConnection::new(ClientLimits::default());
    let mut stream = Deadline::new(dribble(&calls), || false);
    let response = exchange(&mut connection, &mut stream, &spec("GET", "/")).unwrap();
    assert_eq!(response.body, b"hello");
    assert!(!stream.passed());
}

#[test]
fn a_time_out_of_the_stream_is_not_taken_for_the_deadline() {
    let mut full = [0_u8; 0];
    let mut connection = ClientConnection::new(ClientLimits::default());
    let mut stream = Deadline::new(Cursor::new(&mut full[..]), || false);
    assert!(exchange(&mut connection, &mut stream, &spec("GET", "/")).is_err());
    assert!(!stream.passed());
}

#[test]
fn a_deadline_ends_a_streamed_body_that_dribbles() {
    let calls = Cell::new(0);
    // All of the head and two octets of content.
    let limit = 2 + RESPONSE.len() - 3;
    let mut connection = ClientConnection::new(ClientLimits::default());
    let mut stream = Deadline::new(dribble(&calls), || calls.get() >= limit);
    let mut sink = Vec::new();
    let result = exchange_to(
        &mut connection,
        &mut stream,
        &spec("GET", "/"),
        &mut sink,
        100,
    );
    assert!(
        matches!(&result, Err(StreamError::Exchange(ExchangeError::Io(e))) if e.kind() == io::ErrorKind::TimedOut),
        "{result:?}"
    );
    assert_eq!(sink, b"he");
    assert!(stream.passed() && !connection.is_reusable());
}
