//! The client over real byte streams on loopback: against this crate's `Session`, and against
//! hand-written servers that dribble, chunk, send interim responses, close early, send too much or
//! stop. Every socket has a time-out, so nothing here can hang.
#![allow(missing_docs)]

mod client_common;

use std::cell::Cell;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::ops::ControlFlow;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use client_common::{FIXTURES, spec};
use httpkit::client::{
    ClientConnection, ClientError, ClientLimits, ExchangeError, RequestSpec, Response, exchange,
    exchange_with,
};
use httpkit::{Config, FileInfo, FileProvider, MemoryFiles, SafePath, Session};

/// Long enough never to fire in a passing test, short enough to end a failing one.
const PATIENCE: Duration = Duration::from_secs(60);
/// For the tests in which the time-out is the expected outcome.
const STALL: Duration = Duration::from_millis(200);

fn timed(stream: TcpStream, limit: Duration) -> TcpStream {
    stream.set_read_timeout(Some(limit)).unwrap();
    stream.set_write_timeout(Some(limit)).unwrap();
    stream.set_nodelay(true).unwrap();
    stream
}

fn connect(addr: SocketAddr) -> TcpStream {
    timed(TcpStream::connect(addr).unwrap(), PATIENCE)
}

/// A server that handles one connection with `script`. Join it to see its assertions.
fn serve(script: impl FnOnce(TcpStream) + Send + 'static) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || script(timed(listener.accept().unwrap().0, PATIENCE)));
    (addr, server)
}

/// Reads one request head, octet by octet so that nothing after it is taken.
fn read_head(stream: &mut TcpStream) -> String {
    let mut head = Vec::new();
    let mut octet = [0];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut octet).unwrap();
        head.push(octet[0]);
    }
    String::from_utf8(head).unwrap()
}

/// Reads until the client closes. An unread octet here would turn our close into a reset.
fn until_closed(stream: &mut TcpStream) -> usize {
    let mut buf = [0; 4096];
    let mut total = 0;
    loop {
        match stream.read(&mut buf) {
            Ok(0) => return total,
            Ok(n) => total += n,
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => return total,
            Err(e) => panic!("the client did not close: {e}"),
        }
    }
}

/// Writes `data` one octet at a time, pausing often enough that reads see it in small pieces.
fn dribble(stream: &mut TcpStream, data: &[u8]) {
    for (n, octet) in data.iter().enumerate() {
        // The client may have all it wants and be gone.
        if stream.write_all(&[*octet]).is_err() {
            return;
        }
        if n % 7 == 0 {
            thread::sleep(Duration::from_millis(1));
        }
    }
}

/// The sans-I/O calls over a non-blocking socket: writing and reading take turns, `step` octets
/// at most each time. Returns what `exchange` would, without its stream errors.
fn by_hand(
    connection: &mut ClientConnection,
    stream: &mut TcpStream,
    request: &RequestSpec<'_>,
    step: usize,
) -> Result<Response, ClientError> {
    connection.send_request(request)?;
    stream.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + PATIENCE;
    let mut pending = Vec::new();
    let mut buf = vec![0; step];
    let result = loop {
        assert!(Instant::now() < deadline, "no outcome");
        let mut idle = true;
        if pending.is_empty() {
            let n = connection.poll_transmit(&mut buf);
            pending.extend_from_slice(&buf[..n]);
        }
        if !pending.is_empty() {
            match stream.write(&pending) {
                Ok(n) => {
                    pending.drain(..n);
                    idle = false;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => panic!("write: {e}"),
            }
        }
        let fed = match stream.read(&mut buf) {
            Ok(0) => connection.finish(),
            Ok(n) => {
                idle = false;
                connection.feed(&buf[..n]).map(|_| ())
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(()),
            Err(e) => panic!("read: {e}"),
        };
        if let Some(response) = connection.poll_response() {
            break Ok(response);
        }
        if let Err(e) = fed {
            break Err(e);
        }
        if idle {
            thread::sleep(Duration::from_millis(1));
        }
    };
    stream.set_nonblocking(false).unwrap();
    result
}

#[derive(Debug, Clone, Copy)]
enum Driver {
    Exchange,
    ByHand(usize),
}

const DRIVERS: [Driver; 3] = [Driver::Exchange, Driver::ByHand(1), Driver::ByHand(4096)];

fn run(
    driver: Driver,
    connection: &mut ClientConnection,
    stream: &mut TcpStream,
    request: &RequestSpec<'_>,
) -> Result<Response, ClientError> {
    match driver {
        Driver::Exchange => exchange(connection, stream, request).map_err(|e| match e {
            ExchangeError::Client(e) => e,
            other => panic!("{other}"),
        }),
        Driver::ByHand(step) => by_hand(connection, stream, request, step),
    }
}

fn client() -> ClientConnection {
    ClientConnection::new(ClientLimits::default())
}

// Against `Session`.

/// `MemoryFiles` with an entity tag, so that `304` can be asked for.
#[derive(Clone)]
struct Tagged(MemoryFiles);

impl FileProvider for Tagged {
    fn file_len(&self, path: &SafePath) -> io::Result<Option<u64>> {
        self.0.file_len(path)
    }

    fn file_info(&self, path: &SafePath) -> io::Result<Option<FileInfo>> {
        Ok(self
            .file_len(path)?
            .map(|len| FileInfo::new(len).with_etag("\"v1\"")))
    }

    fn read_at(&self, path: &SafePath, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read_at(path, offset, buf)
    }
}

fn content() -> Vec<u8> {
    (0..20_000u32)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect()
}

/// Drives a `Session` over one accepted connection until it says close or the client goes.
fn session_server(mut stream: TcpStream) {
    let mut files = MemoryFiles::new();
    files.insert("/f", content());
    files.insert("/empty", Vec::new());
    let mut session = Session::new(Tagged(files), Config::default());
    let mut input = [0; 1000];
    let mut output = [0; 1500];
    while !session.should_close() {
        let n = stream.read(&mut input).unwrap();
        if n == 0 {
            return;
        }
        let mut rest = &input[..n];
        loop {
            rest = &rest[session.feed(rest)..];
            while session.has_output() {
                let n = session.poll_transmit(&mut output).unwrap();
                stream.write_all(&output[..n]).unwrap();
            }
            if rest.is_empty() {
                break;
            }
        }
    }
    stream.shutdown(Shutdown::Write).unwrap();
    until_closed(&mut stream);
}

#[test]
fn one_connection_to_a_session_carries_get_head_range_304_and_404() {
    let data = content();
    for driver in DRIVERS {
        // The server accepts once, so every answer below comes over the same connection.
        let (addr, server) = serve(session_server);
        let mut stream = connect(addr);
        let mut connection = client();
        let mut ask = |method: &str, target: &str, headers: &[(&str, &str)]| {
            let request = RequestSpec {
                headers,
                ..spec(method, target)
            };
            let response = run(driver, &mut connection, &mut stream, &request).unwrap();
            assert!(connection.is_reusable(), "{driver:?} {method} {target}");
            response
        };
        let got = ask("GET", "/f", &[]);
        assert_eq!((got.status, &got.body), (200, &data), "{driver:?}");
        let head = ask("HEAD", "/f", &[]);
        assert_eq!((head.status, head.body.len()), (200, 0));
        assert_eq!(head.header("content-length"), Some("20000"));
        let part = ask("GET", "/f", &[("Range", "bytes=100-199")]);
        assert_eq!((part.status, &part.body[..]), (206, &data[100..200]));
        assert_eq!(part.header("content-range"), Some("bytes 100-199/20000"));
        let suffix = ask("GET", "/f", &[("Range", "bytes=-5")]);
        assert_eq!((suffix.status, &suffix.body[..]), (206, &data[19_995..]));
        let beyond = ask("GET", "/f", &[("Range", "bytes=20000-")]);
        assert_eq!(beyond.status, 416);
        for method in ["GET", "HEAD"] {
            let same = ask(method, "/f", &[("If-None-Match", "\"v1\"")]);
            assert_eq!((same.status, same.body.len()), (304, 0));
            assert_eq!(same.header("etag"), Some("\"v1\""));
        }
        assert_eq!(ask("GET", "/no", &[]).status, 404);
        let empty = ask("GET", "/empty", &[]);
        assert_eq!((empty.status, empty.body.len()), (200, 0));
        assert_eq!(ask("GET", "/f", &[]).body, data);
        drop(stream);
        server.join().unwrap();
    }
}

#[test]
fn a_session_that_is_told_to_close_does_and_the_client_knows() {
    for driver in DRIVERS {
        let close = [("Connection", "close")];
        for request in [
            RequestSpec {
                headers: &close,
                ..spec("GET", "/f")
            },
            // Content is refused by default, with a close.
            RequestSpec {
                body: b"x",
                ..spec("POST", "/f")
            },
        ] {
            let (addr, server) = serve(session_server);
            let mut stream = connect(addr);
            let mut connection = client();
            let got = run(driver, &mut connection, &mut stream, &request).unwrap();
            let want = if request.method == "GET" { 200 } else { 405 };
            assert_eq!(got.status, want);
            assert!(!connection.is_reusable());
            assert_eq!(
                connection.send_request(&spec("GET", "/f")),
                Err(ClientError::NotReusable)
            );
            // The server did close its side.
            assert_eq!(stream.read(&mut [0; 1]).unwrap(), 0);
            drop(stream);
            server.join().unwrap();
        }
    }
}

// Against hand-written servers.

#[test]
fn every_fixture_dribbled_an_octet_at_a_time_is_read() {
    for f in FIXTURES {
        for driver in DRIVERS {
            let (addr, server) = serve(|mut stream| {
                read_head(&mut stream);
                dribble(&mut stream, f.input);
                if f.close {
                    stream.shutdown(Shutdown::Write).unwrap();
                }
                // Otherwise the connection stays open: the framing alone ends the response.
                until_closed(&mut stream);
            });
            let mut stream = connect(addr);
            let mut connection = client();
            let got = run(driver, &mut connection, &mut stream, &spec(f.method, "/")).unwrap();
            assert_eq!(
                (got.status, &got.body[..], connection.is_reusable()),
                (f.status, f.body, f.reusable),
                "{} {driver:?}",
                f.name
            );
            drop(stream);
            server.join().unwrap();
        }
    }
}

#[test]
fn a_large_chunked_response_arrives_whole_and_the_connection_is_used_again() {
    let data = content();
    for driver in DRIVERS {
        let sent = data.clone();
        let (addr, server) = serve(move |mut stream| {
            for _ in 0..2 {
                read_head(&mut stream);
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                    .unwrap();
                for chunk in sent.chunks(1777) {
                    let mut out = format!("{:x};n=v\r\n", chunk.len()).into_bytes();
                    out.extend_from_slice(chunk);
                    out.extend_from_slice(b"\r\n");
                    stream.write_all(&out).unwrap();
                }
                stream.write_all(b"0\r\nDigest: x\r\n\r\n").unwrap();
            }
            until_closed(&mut stream);
        });
        let mut stream = connect(addr);
        let mut connection = client();
        for _ in 0..2 {
            let got = run(driver, &mut connection, &mut stream, &spec("GET", "/")).unwrap();
            assert_eq!(got.body, data, "{driver:?}");
            assert_eq!(got.header("digest"), None, "trailers are dropped");
        }
        drop(stream);
        server.join().unwrap();
    }
}

#[test]
fn interim_responses_before_and_after_the_content_is_read_are_dropped() {
    for driver in DRIVERS {
        let (addr, server) = serve(|mut stream| {
            assert!(read_head(&mut stream).contains("Expect: 100-continue\r\n"));
            stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").unwrap();
            let mut body = [0; 4];
            stream.read_exact(&mut body).unwrap();
            assert_eq!(&body, b"body");
            for interim in [
                &b"HTTP/1.1 102 Processing\r\n\r\n"[..],
                b"HTTP/1.1 103 Early Hints\r\nLink: </a>\r\n\r\n",
            ] {
                stream.write_all(interim).unwrap();
                thread::sleep(Duration::from_millis(5));
            }
            stream
                .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
            until_closed(&mut stream);
        });
        let mut stream = connect(addr);
        let mut connection = client();
        let request = RequestSpec {
            headers: &[("Expect", "100-continue")],
            body: b"body",
            ..spec("POST", "/")
        };
        let got = run(driver, &mut connection, &mut stream, &request).unwrap();
        assert_eq!((got.status, got.header("link")), (201, None), "{driver:?}");
        assert!(connection.is_reusable());
        drop(stream);
        server.join().unwrap();
    }
}

#[test]
fn a_server_that_closes_early_gives_an_error_never_a_short_body() {
    use ClientError::{NoResponse, Truncated};
    let cases: [(&[u8], ClientError); 9] = [
        (b"", NoResponse),
        (b"HTTP/1.1 200", Truncated),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r", Truncated),
        (
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhell",
            Truncated,
        ),
        (b"HTTP/1.1 100 Continue\r\n\r\n", Truncated),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel",
            Truncated,
        ),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n",
            Truncated,
        ),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nA: b\r\n",
            Truncated,
        ),
        (b"HTTP/1.1 200 OK\r\nX: a\r\n b", Truncated),
    ];
    for (sent, want) in cases {
        for driver in DRIVERS {
            let (addr, server) = serve(move |mut stream| {
                read_head(&mut stream);
                stream.write_all(sent).unwrap();
            });
            let mut stream = connect(addr);
            let mut connection = client();
            let got = run(driver, &mut connection, &mut stream, &spec("GET", "/"));
            assert_eq!(got, Err(want), "{} {driver:?}", sent.escape_ascii());
            assert!(!connection.is_reusable());
            assert_eq!(connection.poll_response(), None);
            server.join().unwrap();
        }
    }
}

#[test]
fn a_close_delimited_body_ends_at_the_servers_close() {
    let data = content();
    for driver in DRIVERS {
        let sent = data.clone();
        let (addr, server) = serve(move |mut stream| {
            read_head(&mut stream);
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
            for piece in sent.chunks(999) {
                stream.write_all(piece).unwrap();
            }
        });
        let mut stream = connect(addr);
        let mut connection = client();
        let got = run(driver, &mut connection, &mut stream, &spec("GET", "/")).unwrap();
        assert_eq!(got.body, data, "{driver:?}");
        assert!(!connection.is_reusable());
        server.join().unwrap();
    }
}

#[test]
fn junk_in_the_same_write_as_a_response_ends_reuse_and_keeps_the_response() {
    // Sent in one write of a few octets, so loopback delivers it in one read.
    let (addr, server) = serve(|mut stream| {
        read_head(&mut stream);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nxjunk")
            .unwrap();
        until_closed(&mut stream);
    });
    let mut stream = connect(addr);
    let mut connection = client();
    let got = exchange(&mut connection, &mut stream, &spec("GET", "/")).unwrap();
    assert_eq!(got.body, b"x");
    assert!(!connection.is_reusable());
    drop(stream);
    server.join().unwrap();
}

/// A server that answers one request and then, only once the client has the response, sends
/// `late`.
fn late_junk(
    late: &'static [u8],
) -> (
    TcpStream,
    ClientConnection,
    mpsc::Sender<()>,
    JoinHandle<()>,
) {
    let (go, gone) = mpsc::channel();
    let (sent, arrived) = mpsc::channel();
    let (addr, server) = serve(move |mut stream| {
        read_head(&mut stream);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nx")
            .unwrap();
        gone.recv_timeout(PATIENCE).unwrap();
        stream.write_all(late).unwrap();
        sent.send(()).unwrap();
        until_closed(&mut stream);
    });
    let mut stream = connect(addr);
    let mut connection = client();
    let got = exchange(&mut connection, &mut stream, &spec("GET", "/")).unwrap();
    assert_eq!(got.body, b"x");
    assert!(connection.is_reusable(), "nothing wrong has been seen");
    go.send(()).unwrap();
    arrived.recv_timeout(PATIENCE).unwrap();
    // Wait until the octets are here.
    assert!(stream.peek(&mut [0; 1]).unwrap() > 0);
    (stream, connection, go, server)
}

#[test]
fn junk_that_arrives_between_requests_is_refused_when_the_caller_feeds_it() {
    let (mut stream, mut connection, _go, server) = late_junk(b"junk");
    let mut buf = [0; 64];
    let n = stream.read(&mut buf).unwrap();
    assert_eq!(
        connection.feed(&buf[..n]),
        Err(ClientError::UnsolicitedData)
    );
    assert!(!connection.is_reusable());
    drop(stream);
    server.join().unwrap();
}

/// `exchange` writes before it reads, so it cannot see what arrived while the connection was idle:
/// junk is met as a bad status line. (A whole late response would be taken for the answer; the
/// documentation of `exchange` says so.)
#[test]
fn junk_that_arrives_between_requests_is_not_the_next_response() {
    let (mut stream, mut connection, _go, server) = late_junk(b"junk\r\n\r\n");
    let error = exchange(&mut connection, &mut stream, &spec("GET", "/")).unwrap_err();
    assert!(
        matches!(error, ExchangeError::Client(ClientError::BadStatusLine)),
        "{error}"
    );
    assert!(!connection.is_reusable());
    drop(stream);
    server.join().unwrap();
}

#[test]
fn an_idle_connection_the_server_has_closed_fails_the_next_request() {
    let (addr, server) = serve(|mut stream| {
        read_head(&mut stream);
        stream
            .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
            .unwrap();
    });
    let mut stream = connect(addr);
    let mut connection = client();
    exchange(&mut connection, &mut stream, &spec("GET", "/")).unwrap();
    server.join().unwrap();
    assert!(connection.is_reusable(), "the close has not been seen");
    // A close, or a reset in answer to the request: which one is the platform's choice.
    match exchange(&mut connection, &mut stream, &spec("GET", "/")).unwrap_err() {
        ExchangeError::Client(e) => assert_eq!(e, ClientError::NoResponse),
        ExchangeError::Io(e) => assert!(
            matches!(
                e.kind(),
                io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
            ),
            "{e}"
        ),
        other => panic!("{other}"),
    }
    assert!(!connection.is_reusable());
}

fn is_time_out(e: &ExchangeError) -> bool {
    matches!(e, ExchangeError::Io(e)
        if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut))
}

/// A socket whose reads get the [`STALL`] time-out only once `left` more octets have come: the
/// time-out under test then starts when the server has said everything, however late it runs.
struct StallAfter {
    stream: TcpStream,
    left: usize,
}

impl StallAfter {
    fn new(stream: TcpStream, left: usize) -> Self {
        let this = Self { stream, left };
        this.arm();
        this
    }

    fn arm(&self) {
        if self.left == 0 {
            self.stream.set_read_timeout(Some(STALL)).unwrap();
        }
    }
}

impl Read for StallAfter {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.stream.read(buf)?;
        if self.left > 0 {
            self.left = self.left.saturating_sub(n);
            self.arm();
        }
        Ok(n)
    }
}

impl Write for StallAfter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.stream.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

#[test]
fn a_server_that_stops_ends_in_the_streams_time_out() {
    for sent in [
        &b""[..],
        b"HTTP/1.1 200 OK\r\n",
        b"HTTP/1.1 100 Continue\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhel",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n",
        b"HTTP/1.1 200 OK\r\n\r\npart",
    ] {
        let (addr, server) = serve(move |mut stream| {
            read_head(&mut stream);
            stream.write_all(sent).unwrap();
            until_closed(&mut stream);
        });
        let mut stream = StallAfter::new(connect(addr), sent.len());
        let mut connection = client();
        let error = exchange(&mut connection, &mut stream, &spec("GET", "/")).unwrap_err();
        assert_eq!(stream.left, 0, "all of it came first: {error}");
        assert!(is_time_out(&error), "{} {error}", sent.escape_ascii());
        assert!(!connection.is_reusable());
        assert_eq!(connection.poll_response(), None);
        drop(stream);
        server.join().unwrap();
    }
}

/// More than loopback will buffer for a peer that does not read.
const UNBUFFERABLE: usize = 64 << 20;

/// A server that refuses a request from its head and reads no content until told to.
fn early_refusal() -> (SocketAddr, mpsc::Sender<()>, JoinHandle<()>) {
    let (done, wait) = mpsc::channel();
    let (addr, server) = serve(move |mut stream| {
        read_head(&mut stream);
        stream
            .write_all(b"HTTP/1.1 413 Content Too Large\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
        wait.recv_timeout(PATIENCE * 2).unwrap();
    });
    (addr, done, server)
}

#[test]
fn an_early_answer_is_read_while_content_is_unsent_by_a_caller_that_takes_turns() {
    let body = vec![0; UNBUFFERABLE];
    let request = RequestSpec {
        body: &body,
        ..spec("PUT", "/")
    };
    let (addr, done, server) = early_refusal();
    let mut stream = connect(addr);
    let mut connection = client();
    let got = by_hand(&mut connection, &mut stream, &request, 4096).unwrap();
    assert_eq!(got.status, 413);
    // The rest of the content is dropped and the connection is finished with.
    assert_eq!(connection.poll_transmit(&mut [0; 64]), 0);
    assert!(!connection.is_reusable());
    done.send(()).unwrap();
    server.join().unwrap();
}

/// `exchange` sends the whole request before it reads, so it hears an early answer from a server
/// that stops reading only once the write fails (RFC 9112 section 9.5 paragraph 5).
#[test]
fn exchange_reads_an_early_answer_once_the_write_times_out() {
    let body = vec![0; UNBUFFERABLE];
    let request = RequestSpec {
        body: &body,
        ..spec("PUT", "/")
    };
    let (addr, done, server) = early_refusal();
    let mut stream = connect(addr);
    // Only the write is to time out soon. The read after it has to wait for the server to run.
    stream.set_write_timeout(Some(STALL)).unwrap();
    let mut connection = client();
    let got = exchange(&mut connection, &mut stream, &request).unwrap();
    assert_eq!(got.status, 413);
    assert!(!connection.is_reusable());
    done.send(()).unwrap();
    server.join().unwrap();
}

/// Notes when the first octet of a response is read.
struct FirstRead<'a> {
    stream: TcpStream,
    at: &'a Cell<Option<Instant>>,
}

impl Read for FirstRead<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.stream.read(buf)?;
        if n > 0 && self.at.get().is_none() {
            self.at.set(Some(Instant::now()));
        }
        Ok(n)
    }
}

impl Write for FirstRead<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.stream.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// Every read succeeds well inside the stream's time-out, so only the caller's own deadline ends
/// this. The deadline is counted from the first octet of the response: counted from the request, it
/// could pass before the server had run at all.
#[test]
fn a_deadline_in_exchange_with_ends_a_server_that_dribbles() {
    let (addr, server) = serve(|mut stream| {
        read_head(&mut stream);
        stream.write_all(b"HTTP/1.1 200 OK\r\nX: ").unwrap();
        while stream.write_all(b"v").is_ok() {
            thread::sleep(Duration::from_millis(5));
        }
    });
    let first = Cell::new(None);
    let mut stream = FirstRead {
        stream: connect(addr),
        at: &first,
    };
    let mut connection = client();
    let started = Instant::now();
    let error = exchange_with(&mut connection, &mut stream, &spec("GET", "/"), || {
        if first.get().is_none_or(|at: Instant| at.elapsed() < STALL) {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    })
    .unwrap_err();
    assert!(matches!(error, ExchangeError::Cancelled), "{error}");
    assert!(started.elapsed() < PATIENCE);
    assert!(connection.response_started());
    drop(stream);
    server.join().unwrap();
}
