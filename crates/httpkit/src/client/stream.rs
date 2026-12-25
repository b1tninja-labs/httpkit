//! [`exchange_to`]: an exchange whose response content goes to a sink as it is decoded.

use core::fmt;
use core::ops::ControlFlow;
use std::io::{self, Read, Write};

use super::{ClientConnection, ExchangeError, RequestSpec, Response, run};

/// A response whose content went to the sink of [`exchange_to`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Streamed {
    /// The status line and fields. Its `body` is empty.
    pub response: Response,
    /// Octets of content written to the sink.
    pub body_len: u64,
}

/// Why [`exchange_to`] failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum StreamError {
    /// The exchange failed, as [`exchange`](super::exchange) does: the request or the response was
    /// refused (a body cut short is `Truncated`, one over the cap `BodyTooLarge`), or the stream
    /// failed.
    Exchange(ExchangeError),
    /// Writing to or flushing the sink failed.
    Sink(io::Error),
}

impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exchange(e) => write!(f, "{e}"),
            Self::Sink(e) => write!(f, "sink: {e}"),
        }
    }
}

impl core::error::Error for StreamError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Exchange(e) => Some(e),
            Self::Sink(e) => Some(e),
        }
    }
}

impl From<ExchangeError> for StreamError {
    fn from(e: ExchangeError) -> Self {
        Self::Exchange(e)
    }
}

/// Writes what the connection has decoded to `sink` and lets go of it.
fn deliver<W: Write + ?Sized>(connection: &mut ClientConnection, sink: &mut W) -> io::Result<()> {
    // At most one of the two is there: the response being read, or the one just ended.
    let Some(response) = connection.current.as_mut().or(connection.ready.as_mut()) else {
        return Ok(());
    };
    if response.body.is_empty() {
        return Ok(());
    }
    sink.write_all(&response.body)?;
    let written = u64::try_from(response.body.len()).unwrap_or(u64::MAX);
    response.body.clear();
    connection.streamed = connection.streamed.saturating_add(written);
    Ok(())
}

/// [`exchange`](super::exchange), with the response content written to `sink` as it is decoded
/// instead of kept.
///
/// `max_body` is the most content accepted, counted after chunked framing is removed, however the
/// body is framed. For this exchange it takes the place of
/// [`ClientLimits::max_body`](super::ClientLimits::max_body), and may be far larger. A
/// `Content-Length` over it is refused before anything is written; otherwise the sink never
/// receives more than `max_body` octets. The other limits hold as set on the connection. Note that
/// [`ClientLimits::max_chunk_overhead`](super::ClientLimits::max_chunk_overhead) (256 KiB by
/// default) is counted over the whole body, so a large chunked download needs it raised: with
/// 8 KiB chunks and plain size lines the default allows 32767 of them, 8 KiB less than 256 MiB.
///
/// Memory does not grow with the body: what one read of at most 4096 octets decodes is written out
/// before the next.
///
/// **The sink receives content before the response is known to be complete**, and whatever the
/// status is: check [`Streamed::response`]'s status, and on any error discard what was written.
/// A body cut short is always an error. Nothing is verified before it is written.
///
/// The sink is flushed once the response has ended. Time limits are those of `exchange`: none
/// here; wrap the stream in a [`Deadline`](super::Deadline). A blocking sink is not bounded by it.
///
/// ```
/// use std::io::Cursor;
///
/// use httpkit::client::{self, ClientConnection, ClientLimits, RequestSpec};
///
/// /// Reads the canned response and swallows the request.
/// struct Canned(Cursor<&'static [u8]>);
/// # impl std::io::Read for Canned {
/// #     fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> { self.0.read(buf) }
/// # }
/// # impl std::io::Write for Canned {
/// #     fn write(&mut self, data: &[u8]) -> std::io::Result<usize> { Ok(data.len()) }
/// #     fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
/// # }
///
/// let mut stream = Canned(Cursor::new(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello"));
/// let mut connection = ClientConnection::new(ClientLimits::default());
/// let request = RequestSpec {
///     method: "GET",
///     target: "/file",
///     host: "example.org",
///     headers: &[],
///     body: b"",
/// };
/// let mut file = Vec::new(); // any `Write`
/// let done = client::exchange_to(&mut connection, &mut stream, &request, &mut file, 1 << 30)?;
/// assert_eq!((done.response.status, done.body_len, &file[..]), (200, 5, &b"hello"[..]));
/// # Ok::<(), client::StreamError>(())
/// ```
///
/// # Errors
///
/// [`StreamError::Exchange`] for what `exchange` refuses, [`StreamError::Sink`] for the sink's own
/// failure. After a sink failure the connection is aborted and holds no response to take.
pub fn exchange_to<S: Read + Write + ?Sized, W: Write + ?Sized>(
    connection: &mut ClientConnection,
    stream: &mut S,
    spec: &RequestSpec<'_>,
    sink: &mut W,
    max_body: u64,
) -> Result<Streamed, StreamError> {
    let mut failure = None;
    connection.body_cap = Some(max_body);
    let result = run(
        connection,
        stream,
        spec,
        || ControlFlow::Continue(()),
        |connection| match deliver(connection, sink) {
            Ok(()) => ControlFlow::Continue(()),
            Err(e) => {
                failure = Some(e);
                ControlFlow::Break(())
            }
        },
    );
    connection.body_cap = None;
    if let Some(e) = failure {
        connection.closing = true;
        // A response that had ended is waiting with its earlier content gone to the sink: what is
        // left is a short body, not a response (RFC 9112 section 8 paragraph 2).
        connection.ready = None;
        return Err(StreamError::Sink(e));
    }
    let response = result?;
    if let Err(e) = sink.flush() {
        connection.closing = true;
        return Err(StreamError::Sink(e));
    }
    Ok(Streamed {
        response: Response {
            body: Vec::new(),
            ..response
        },
        body_len: connection.streamed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ClientLimits;

    /// The sink only sees what is written, not what is kept: look inside.
    #[test]
    fn delivered_content_is_not_kept() {
        let mut connection = ClientConnection::new(ClientLimits::default());
        connection.body_cap = Some(1 << 30);
        connection
            .send_request(&RequestSpec {
                method: "GET",
                target: "/",
                host: "a",
                headers: &[],
                body: b"",
            })
            .unwrap();
        connection.advance_transmit(usize::MAX);
        connection.feed(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
        for _ in 0..1000 {
            connection.feed(&[0; 4096]).unwrap();
            deliver(&mut connection, &mut io::sink()).unwrap();
        }
        let body = &connection.current.as_ref().unwrap().body;
        assert!(body.is_empty() && body.capacity() <= 8192);
        assert_eq!(connection.streamed, 1000 * 4096);
    }
}
