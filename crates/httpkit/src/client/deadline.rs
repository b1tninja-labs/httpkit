//! [`Deadline`]: a limit on a whole exchange, over any `Read + Write`, without a clock.

use std::io::{self, Read, Write};

/// A stream that fails once the caller says time is up.
///
/// `expired` is asked before every `read`, `write` and `flush`. Once it has answered `true`, that
/// call and every later one fail with [`std::io::ErrorKind::TimedOut`] without reaching the stream,
/// and [`Deadline::passed`] is true, which tells this apart from a time-out of the stream's own.
/// The crate reads no clock: `expired` is the caller's.
///
/// **It cannot interrupt a call that is blocked.** Set read and write time-outs on the socket as
/// well; the limit is then overrun by at most one of them.
///
/// Since it is itself a `Read + Write`, it works with [`exchange`](super::exchange),
/// [`exchange_with`](super::exchange_with) and [`exchange_to`](super::exchange_to), and under a TLS
/// engine, to bound a handshake too. One deadline covers as many calls as it is passed to. The
/// connection is aborted by those functions as for any failure of the stream.
///
/// As `exchange` does with any error from writing, one that gets the request head out and then
/// expires still asks to read; that read fails too, and nothing more reaches the stream.
///
/// ```
/// use std::io::{self, Cursor};
/// use std::time::{Duration, Instant};
///
/// use httpkit::client::{self, ClientConnection, ClientLimits, Deadline, ExchangeError, RequestSpec};
///
/// let request = RequestSpec {
///     method: "GET",
///     target: "/",
///     host: "example.org",
///     headers: &[],
///     body: b"",
/// };
/// let socket = Cursor::new(Vec::new()); // a `TcpStream` with its time-outs set
/// let end = Instant::now() + Duration::ZERO;
/// let mut stream = Deadline::new(socket, || Instant::now() >= end);
/// let mut connection = ClientConnection::new(ClientLimits::default());
/// match client::exchange(&mut connection, &mut stream, &request) {
///     Err(ExchangeError::Io(e)) => assert_eq!(e.kind(), io::ErrorKind::TimedOut),
///     other => panic!("{other:?}"),
/// }
/// assert!(stream.passed());
/// ```
#[derive(Debug)]
pub struct Deadline<S, F> {
    inner: S,
    expired: F,
    passed: bool,
}

impl<S, F: FnMut() -> bool> Deadline<S, F> {
    /// Wraps `inner`, which may be a `&mut` borrow of a stream.
    pub const fn new(inner: S, expired: F) -> Self {
        Self {
            inner,
            expired,
            passed: false,
        }
    }

    /// Whether a call has been refused because time was up.
    pub const fn passed(&self) -> bool {
        self.passed
    }

    /// The wrapped stream.
    pub const fn get_ref(&self) -> &S {
        &self.inner
    }

    /// Gives the stream back.
    pub fn into_inner(self) -> S {
        self.inner
    }

    fn check(&mut self) -> io::Result<()> {
        self.passed = self.passed || (self.expired)();
        if self.passed {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "deadline passed"));
        }
        Ok(())
    }
}

impl<S: Read, F: FnMut() -> bool> Read for Deadline<S, F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        self.inner.read(buf)
    }
}

impl<S: Write, F: FnMut() -> bool> Write for Deadline<S, F> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.check()?;
        self.inner.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.check()?;
        self.inner.flush()
    }
}
