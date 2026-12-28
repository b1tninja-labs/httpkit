//! `exchange_to`, `Deadline` and `redirect::follow` over real TCP on 127.0.0.1. Every socket has a
//! time-out, so nothing here can hang. The large runs are ignored by default:
//! `cargo test --release --test client_loopback_features -- --ignored`.
#![allow(missing_docs)]

mod client_common;

use std::cell::Cell;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use client_common::spec;
use httpkit::client::{
    ClientConnection, ClientError, ClientLimits, Deadline, ExchangeError, RequestSpec, Response,
    StreamError, Streamed, exchange, exchange_to,
};
use httpkit::redirect::{
    FollowError, Redirect, RedirectError, RedirectPolicy, follow as follow_redirects,
};
use httpkit::uri::HttpUri;
use httpkit::{ChunkedError, client};

const PATIENCE: Duration = Duration::from_secs(30);
const STALL: Duration = Duration::from_millis(600);
const MIB: u64 = 1 << 20;

fn timed(stream: TcpStream, limit: Duration) -> TcpStream {
    stream.set_read_timeout(Some(limit)).unwrap();
    stream.set_write_timeout(Some(limit)).unwrap();
    stream.set_nodelay(true).unwrap();
    stream
}

fn connect(addr: SocketAddr) -> TcpStream {
    timed(TcpStream::connect(addr).unwrap(), PATIENCE)
}

fn listen() -> (SocketAddr, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    (listener.local_addr().unwrap(), listener)
}

/// A server that handles one connection with `script`. Join it to see its assertions.
fn serve(script: impl FnOnce(TcpStream) + Send + 'static) -> (SocketAddr, JoinHandle<()>) {
    let (addr, listener) = listen();
    let server = thread::spawn(move || script(timed(listener.accept().unwrap().0, PATIENCE)));
    (addr, server)
}

/// Reads one request head, octet by octet so that nothing after it is taken. `None` at a close
/// between requests.
fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut octet = [0];
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read(&mut octet) {
            Ok(1) => head.push(octet[0]),
            Ok(_) if head.is_empty() => return None,
            Err(e) if head.is_empty() && e.kind() == io::ErrorKind::ConnectionReset => return None,
            other => panic!("inside a request head: {other:?}"),
        }
    }
    Some(String::from_utf8(head).unwrap())
}

/// Reads until the client closes, and says how much came.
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

// Content made as it is sent and checked as it arrives: octet `i` is `i % 251`.

const PIECE: usize = 65536;

fn table() -> Vec<u8> {
    (0..PIECE + 251)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect()
}

/// The `n` octets of content from offset `at`; `n` is at most `PIECE`.
fn content(table: &[u8], at: u64, n: usize) -> &[u8] {
    let start = usize::try_from(at % 251).unwrap();
    &table[start..start + n]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    Length,
    Chunked(usize),
    Close,
}

/// Writes a whole response of `len` octets. Stops when the client has gone.
fn respond(stream: &mut TcpStream, framing: Framing, len: u64) -> io::Result<()> {
    let table = table();
    let head = match framing {
        Framing::Length => format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\n\r\n"),
        Framing::Chunked(_) => "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_owned(),
        Framing::Close => "HTTP/1.1 200 OK\r\n\r\n".to_owned(),
    };
    stream.write_all(head.as_bytes())?;
    let size = match framing {
        Framing::Chunked(size) => size,
        _ => PIECE,
    };
    let mut at = 0;
    let mut out = Vec::new();
    while at < len {
        let n = usize::try_from((len - at).min(u64::try_from(size).unwrap())).unwrap();
        out.clear();
        if let Framing::Chunked(_) = framing {
            write!(out, "{n:x}\r\n")?;
        }
        out.extend_from_slice(content(&table, at, n));
        if let Framing::Chunked(_) = framing {
            out.extend_from_slice(b"\r\n");
        }
        stream.write_all(&out)?;
        at += u64::try_from(n).unwrap();
    }
    if let Framing::Chunked(_) = framing {
        stream.write_all(b"0\r\n\r\n")?;
    }
    Ok(())
}

/// A sink that keeps only how much came and whether it was the content expected.
struct Check {
    table: Vec<u8>,
    seen: u64,
    wrong: bool,
    largest: usize,
}

impl Check {
    fn new() -> Self {
        Self {
            table: table(),
            seen: 0,
            wrong: false,
            largest: 0,
        }
    }
}

impl Write for Check {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.largest = self.largest.max(data.len());
        for piece in data.chunks(PIECE) {
            self.wrong |= piece != content(&self.table, self.seen, piece.len());
            self.seen += u64::try_from(piece.len()).unwrap();
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn get<S: Read + Write>(
    connection: &mut ClientConnection,
    stream: &mut S,
    sink: &mut Check,
    cap: u64,
) -> Result<Streamed, StreamError> {
    exchange_to(connection, stream, &spec("GET", "/"), sink, cap)
}

fn client_error(result: Result<Streamed, StreamError>) -> ClientError {
    match result {
        Err(StreamError::Exchange(ExchangeError::Client(e))) => e,
        other => panic!("{other:?}"),
    }
}

fn new_client() -> ClientConnection {
    ClientConnection::new(ClientLimits::default())
}

// `exchange_to`.

#[test]
fn a_sink_gets_each_framing_whole_and_a_persistent_connection_is_used_again() {
    // Far over `ClientLimits::max_body`, and exactly the cap of the call.
    let len = 3 * MIB + 17;
    let framings = [
        Framing::Length,
        Framing::Chunked(8192),
        Framing::Chunked(1777),
        Framing::Length,
        Framing::Close,
    ];
    let (addr, server) = serve(move |mut stream| {
        for framing in framings {
            read_head(&mut stream).unwrap();
            respond(&mut stream, framing, len).unwrap();
        }
    });
    let mut stream = connect(addr);
    let mut connection = new_client();
    for framing in framings {
        let mut sink = Check::new();
        let done = get(&mut connection, &mut stream, &mut sink, len).unwrap();
        assert_eq!(
            (done.response.status, done.body_len, sink.seen, sink.wrong),
            (200, len, len, false),
            "{framing:?}"
        );
        assert!(done.response.body.is_empty() && sink.largest <= 4096);
        assert_eq!(connection.is_reusable(), framing != Framing::Close);
    }
    server.join().unwrap();
}

#[test]
fn a_body_cut_short_by_a_close_is_an_error_after_the_sink_has_the_part() {
    let part = content(&table(), 0, 10_000).to_vec();
    let length = b"HTTP/1.1 200 OK\r\nContent-Length: 20000\r\n\r\n".to_vec();
    let inside_chunk = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4e20\r\n".to_vec();
    let no_last = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2710\r\n".to_vec();
    for (mut sent, tail) in [(length, ""), (inside_chunk, ""), (no_last, "\r\n")] {
        sent.extend_from_slice(&part);
        sent.extend_from_slice(tail.as_bytes());
        let (addr, server) = serve(move |mut stream| {
            read_head(&mut stream).unwrap();
            stream.write_all(&sent).unwrap();
        });
        let mut stream = connect(addr);
        let mut connection = new_client();
        let mut sink = Check::new();
        let result = get(&mut connection, &mut stream, &mut sink, MIB);
        assert_eq!(client_error(result), ClientError::Truncated);
        assert_eq!((sink.seen, sink.wrong), (10_000, false));
        assert!(!connection.is_reusable());
        server.join().unwrap();
    }
}

/// Lets the server drop its socket once the client has the content.
struct Release(std::sync::mpsc::Sender<()>, u64);
impl Write for Release {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.1 += u64::try_from(data.len()).unwrap();
        if self.1 == 1000 {
            self.0.send(()).unwrap();
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A socket dropped with the request unread is reset, not closed: a close-delimited body must not
/// be taken as whole.
#[test]
fn a_reset_never_completes_a_close_delimited_body() {
    let (go, wait) = std::sync::mpsc::channel();
    let (addr, server) = serve(move |mut stream| {
        assert!(stream.peek(&mut [0; 1]).unwrap() > 0);
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
        stream.write_all(content(&table(), 0, 1000)).unwrap();
        wait.recv_timeout(PATIENCE).unwrap();
    });
    let mut stream = connect(addr);
    let mut connection = new_client();
    let mut sink = Release(go, 0);
    let result = exchange_to(
        &mut connection,
        &mut stream,
        &spec("GET", "/"),
        &mut sink,
        MIB,
    );
    match result {
        Err(StreamError::Exchange(ExchangeError::Io(e))) => {
            assert_eq!(e.kind(), io::ErrorKind::ConnectionReset, "{e}");
        }
        other => panic!("{other:?}"),
    }
    assert!(!connection.is_reusable());
    server.join().unwrap();
}

#[test]
fn the_cap_holds_in_every_framing_and_the_sink_never_gets_more() {
    let len = 200_000;
    for framing in [Framing::Length, Framing::Chunked(8192), Framing::Close] {
        let (addr, server) = serve(move |mut stream| {
            read_head(&mut stream).unwrap();
            // The client gives up part way.
            let _ = respond(&mut stream, framing, len);
        });
        let mut stream = connect(addr);
        let mut connection = new_client();
        let mut sink = Check::new();
        let result = get(&mut connection, &mut stream, &mut sink, len - 1);
        assert_eq!(client_error(result), ClientError::BodyTooLarge);
        assert!(!sink.wrong && sink.seen < len, "{framing:?} {}", sink.seen);
        if framing == Framing::Length {
            assert_eq!(sink.seen, 0, "refused with the head");
        }
        assert!(!connection.is_reusable());
        drop(stream);
        server.join().unwrap();
    }
}

/// Downloads `len` octets over loopback with `limits`, and returns the outcome and what the sink saw.
fn download(
    framing: Framing,
    len: u64,
    limits: ClientLimits,
) -> (Result<Streamed, StreamError>, Check) {
    let (addr, server) = serve(move |mut stream| {
        read_head(&mut stream).unwrap();
        let _ = respond(&mut stream, framing, len);
    });
    let mut stream = connect(addr);
    let mut connection = ClientConnection::new(limits);
    let mut sink = Check::new();
    let started = Instant::now();
    let result = get(&mut connection, &mut stream, &mut sink, len);
    println!(
        "{framing:?}: {} octets to the sink in {:.2?}",
        sink.seen,
        started.elapsed()
    );
    drop(stream);
    server.join().unwrap();
    (result, sink)
}

#[test]
#[ignore = "moves 1.5 GiB over loopback"]
fn large_bodies_reach_the_sink_whole() {
    let len = 512 * MIB + 3;
    for framing in [Framing::Length, Framing::Chunked(PIECE), Framing::Close] {
        let (result, sink) = download(framing, len, ClientLimits::default());
        assert_eq!(result.unwrap().body_len, len);
        assert_eq!((sink.seen, sink.wrong), (len, false));
        assert!(sink.largest <= 4096);
    }
}

/// The figure of `docs/limits.md`: each 8 KiB chunk costs 8 framing octets (`2000`, CRLF, CRLF) and
/// the end costs 5, so the default 262144 allows 32767 chunks.
#[test]
#[ignore = "moves 1 GiB over loopback"]
fn the_default_chunk_overhead_allows_32767_chunks_of_8_kib() {
    let most = 32767 * 8192;
    let (result, sink) = download(Framing::Chunked(8192), most, ClientLimits::default());
    assert_eq!(result.unwrap().body_len, 268_427_264);
    assert_eq!((sink.seen, sink.wrong), (most, false));

    // One octet more needs a chunk of its own, five octets of framing where three are left.
    for over in [most + 1, most + 8192] {
        let (result, sink) = download(Framing::Chunked(8192), over, ClientLimits::default());
        assert_eq!(
            client_error(result),
            ClientError::Chunked(ChunkedError::OverheadExceeded)
        );
        assert!(sink.seen <= over && !sink.wrong);
    }

    // The overhead of a body is what has to be allowed: 512 MiB in 8 KiB chunks.
    let len = 512 * MIB;
    let limits = ClientLimits {
        max_chunk_overhead: 65536 * 8 + 5,
        ..ClientLimits::default()
    };
    let (result, _) = download(Framing::Chunked(8192), len, limits);
    assert_eq!(result.unwrap().body_len, len);
}

// `Deadline`.

/// A socket that counts what it reads into `got`.
struct Counted<'a> {
    socket: TcpStream,
    got: &'a Cell<usize>,
}

impl Read for Counted<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.socket.read(buf)?;
        self.got.set(self.got.get() + n);
        Ok(n)
    }
}

impl Write for Counted<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.socket.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

/// An exchange through a deadline of `limit`, on a socket whose calls time out after `socket`.
/// The limit starts at the first call on the stream made once `from` octets have been read: an
/// earlier start would also be timing how soon the server's thread gets to run, or, with `from`
/// of 0, how long a large request takes to copy. The time returned is counted from that start.
fn under_deadline(
    addr: SocketAddr,
    socket: Duration,
    limit: Duration,
    from: usize,
    request: &RequestSpec<'_>,
) -> (io::Error, bool, Duration, u64) {
    let got = Cell::new(0);
    let armed = Cell::new(None);
    let stream = Counted {
        socket: timed(connect(addr), socket),
        got: &got,
    };
    let mut stream = Deadline::new(stream, || {
        if got.get() < from {
            return false;
        }
        let at = armed.get().unwrap_or_else(Instant::now);
        armed.set(Some(at));
        Instant::now() >= at + limit
    });
    let mut connection = new_client();
    let mut sink = Check::new();
    let result = exchange_to(&mut connection, &mut stream, request, &mut sink, MIB);
    let took = armed.get().expect("the limit never started").elapsed();
    assert!(!connection.is_reusable() && !sink.wrong);
    match result {
        Err(StreamError::Exchange(ExchangeError::Io(e))) => (e, stream.passed(), took, sink.seen),
        other => panic!("{other:?}"),
    }
}

/// A socket on which a server says `left` octets and no more. Once they have been read its reads
/// time out after [`STALL`], and `up` is set, if there is one, inside the next of those reads.
struct GoesQuiet<'a> {
    socket: TcpStream,
    left: usize,
    up: Option<&'a Cell<bool>>,
}

impl Read for GoesQuiet<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let (0, Some(up)) = (self.left, self.up) {
            up.set(true);
        }
        let n = self.socket.read(buf)?;
        if self.left > 0 {
            self.left = self.left.saturating_sub(n);
            if self.left == 0 {
                self.socket.set_read_timeout(Some(STALL))?;
            }
        }
        Ok(n)
    }
}

impl Write for GoesQuiet<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.socket.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

/// A server that goes silent is ended by the socket's time-out; the deadline cannot interrupt it.
#[test]
fn a_stalled_server_is_ended_by_the_socket_time_out_under_a_deadline() {
    // Time is up while the client is blocked in its next read, or never is.
    for passes in [true, false] {
        let mut part = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n".to_vec();
        part.extend_from_slice(content(&table(), 0, 10));
        let length = part.len();
        let (addr, server) = serve(move |mut stream| {
            read_head(&mut stream).unwrap();
            stream.write_all(&part).unwrap();
            until_closed(&mut stream);
        });
        let up = Cell::new(false);
        let socket = GoesQuiet {
            socket: connect(addr),
            left: length,
            up: passes.then_some(&up),
        };
        let mut stream = Deadline::new(socket, || up.get());
        let mut connection = new_client();
        let mut sink = Check::new();
        let started = Instant::now();
        let result = exchange_to(
            &mut connection,
            &mut stream,
            &spec("GET", "/"),
            &mut sink,
            MIB,
        );
        let took = started.elapsed();
        match result {
            Err(StreamError::Exchange(ExchangeError::Io(e))) => assert!(
                matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ),
                "{e}"
            ),
            other => panic!("{other:?}"),
        }
        // No later call was made, so the deadline was never found to have passed, though by now it
        // has.
        assert!(!stream.passed());
        assert_eq!(up.get(), passes);
        assert_eq!((sink.seen, sink.wrong), (10, false));
        // Windows may end a timed read a little early.
        assert!(took + Duration::from_millis(50) >= STALL && took < PATIENCE);
        drop(stream);
        server.join().unwrap();
    }
}

#[test]
fn a_deadline_ends_a_server_that_dribbles_a_head_or_a_body() {
    let limit = Duration::from_secs(1);
    for start in [
        &b"HTTP/1.1 200 OK\r\nX: "[..],
        b"HTTP/1.1 200 OK\r\nContent-Length: 100000\r\n\r\n",
    ] {
        let (addr, server) = serve(move |mut stream| {
            read_head(&mut stream).unwrap();
            stream.write_all(start).unwrap();
            let table = table();
            let body = start.ends_with(b"\r\n\r\n");
            // It gives up and closes long after the deadline, so that the test ends without one.
            for at in 0..2000 {
                let octet = if body { content(&table, at, 1) } else { b"v" };
                if stream.write_all(octet).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        });
        // The limit starts once a dribbled octet is here.
        let (error, passed, took, seen) =
            under_deadline(addr, PATIENCE, limit, start.len() + 1, &spec("GET", "/"));
        assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
        assert!(passed);
        assert!(took >= limit && took < PATIENCE, "{took:?}");
        assert_eq!(seen > 0, start.ends_with(b"\r\n\r\n"));
        server.join().unwrap();
    }
}

/// The server takes the request slowly: every write succeeds or waits, and the deadline ends it.
#[test]
fn a_deadline_ends_a_request_that_is_read_slowly() {
    let limit = Duration::from_millis(400);
    let body = vec![0; 64 << 20];
    let (addr, server) = serve(|mut stream| {
        read_head(&mut stream).unwrap();
        let mut buf = vec![0; 65536];
        while matches!(stream.read(&mut buf), Ok(n) if n > 0) {
            thread::sleep(Duration::from_millis(10));
        }
    });
    let request = RequestSpec {
        body: &body,
        ..spec("PUT", "/")
    };
    let (error, passed, took, _) = under_deadline(addr, PATIENCE, limit, 0, &request);
    assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
    assert!(passed);
    assert!(took >= limit && took < PATIENCE, "{took:?}");
    server.join().unwrap();
}

#[test]
fn one_deadline_covers_two_exchanges_and_nothing_is_sent_once_it_has_passed() {
    let (addr, server) = serve(|mut stream| {
        read_head(&mut stream).unwrap();
        respond(&mut stream, Framing::Length, 5).unwrap();
        assert_eq!(until_closed(&mut stream), 0);
    });
    let up = Cell::new(false);
    let mut stream = Deadline::new(connect(addr), || up.get());
    let mut connection = new_client();
    let first = exchange(&mut connection, &mut stream, &spec("GET", "/")).unwrap();
    assert_eq!(first.body.len(), 5);
    up.set(true);
    let mut sink = Check::new();
    match get(&mut connection, &mut stream, &mut sink, MIB) {
        Err(StreamError::Exchange(ExchangeError::Io(e))) => {
            assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        }
        other => panic!("{other:?}"),
    }
    assert!(stream.passed());
    drop(stream);
    server.join().unwrap();
}

// `redirect::follow` across two listeners.

#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    method: String,
    target: String,
    /// Names lowercased.
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

type Log = Arc<Mutex<Vec<Seen>>>;

/// Serves one connection, request after request, answering each as `route` says: a status, and a
/// `Location` if there is one.
fn origin(
    listener: TcpListener,
    route: impl Fn(&str) -> (u16, Option<String>) + Send + 'static,
) -> (Log, JoinHandle<()>) {
    let log = Log::default();
    let seen = Arc::clone(&log);
    let server = thread::spawn(move || {
        let mut stream = timed(listener.accept().unwrap().0, PATIENCE);
        while let Some(head) = read_head(&mut stream) {
            let mut lines = head.trim_end().split("\r\n");
            let mut request_line = lines.next().unwrap().split(' ');
            let method = request_line.next().unwrap().to_owned();
            let target = request_line.next().unwrap().to_owned();
            let headers: Vec<(String, String)> = lines
                .map(|l| l.split_once(": ").unwrap())
                .map(|(n, v)| (n.to_ascii_lowercase(), v.to_owned()))
                .collect();
            let length = headers
                .iter()
                .find(|(n, _)| n == "content-length")
                .map_or(0, |(_, v)| v.parse().unwrap());
            let mut body = vec![0; length];
            stream.read_exact(&mut body).unwrap();
            let (status, location) = route(&target);
            let location = location.map_or_else(String::new, |l| format!("Location: {l}\r\n"));
            let response = format!("HTTP/1.1 {status} R\r\n{location}Content-Length: 2\r\n\r\n");
            seen.lock().unwrap().push(Seen {
                method: method.clone(),
                target,
                headers,
                body,
            });
            stream.write_all(response.as_bytes()).unwrap();
            if method != "HEAD" {
                stream.write_all(b"ok").unwrap();
            }
        }
    });
    (log, server)
}

/// `follow` with a `perform` that keeps one connection for each origin.
fn follow_over_tcp(
    redirect: &mut Redirect<'_>,
    allow: impl FnMut(&httpkit::redirect::NextHop<'_>) -> bool,
) -> Result<Response, FollowError<ExchangeError>> {
    let mut open: HashMap<String, (TcpStream, ClientConnection)> = HashMap::new();
    follow_redirects(redirect, allow, |target: &HttpUri, request| {
        let (stream, connection) =
            open.entry(target.host_header().to_owned())
                .or_insert_with(|| {
                    let addr = target.host_header().parse().unwrap();
                    (connect(addr), new_client())
                });
        client::exchange(connection, stream, request)
    })
}

fn start(addr: SocketAddr, path: &str) -> HttpUri {
    HttpUri::parse(&format!("http://{addr}{path}")).unwrap()
}

const CREDENTIALS: [(&str, &str); 5] = [
    ("Authorization", "Bearer t"),
    ("Cookie", "a=b"),
    ("Proxy-Authorization", "Basic eA=="),
    ("X-Api-Key", "k"),
    ("X-Plain", "p"),
];
const SECRET: [&str; 4] = [
    "authorization",
    "cookie",
    "proxy-authorization",
    "x-api-key",
];

#[test]
fn credentials_go_to_their_own_origin_only_and_do_not_come_back() {
    let (a, a_listener) = listen();
    let (b, b_listener) = listen();
    let (a_log, a_server) = origin(a_listener, move |target| match target {
        "/start" => (302, Some("/same".to_owned())),
        "/same" => (307, Some(format!("http://{b}/there"))),
        _ => (200, None),
    });
    let (b_log, b_server) = origin(b_listener, move |_| (302, Some(format!("http://{a}/back"))));
    let policy = RedirectPolicy::new(5).sensitive_header("x-api-key");
    let mut redirect = Redirect::new(policy, "GET", start(a, "/start"), &CREDENTIALS, b"");
    let response = follow_over_tcp(&mut redirect, |_| true).unwrap();
    assert_eq!((response.status, &response.body[..]), (200, &b"ok"[..]));
    a_server.join().unwrap();
    b_server.join().unwrap();

    let (at_a, at_b) = (a_log.lock().unwrap(), b_log.lock().unwrap());
    let targets: Vec<&str> = at_a.iter().map(|s| s.target.as_str()).collect();
    assert_eq!(targets, ["/start", "/same", "/back"]);
    assert_eq!(at_b.len(), 1);
    for name in SECRET {
        assert!(at_a[0].header(name).is_some() && at_a[1].header(name).is_some());
        assert_eq!(at_b[0].header(name), None, "{name} crossed origins");
        assert_eq!(at_a[2].header(name), None, "{name} came back");
    }
    for seen in at_a.iter().chain(at_b.iter()) {
        assert_eq!(seen.header("x-plain"), Some("p"));
    }
    assert_eq!(at_b[0].header("host"), Some(b.to_string().as_str()));
    assert_eq!(at_a[2].header("host"), Some(a.to_string().as_str()));
}

#[test]
fn the_hop_limit_stops_a_loop_after_that_many_redirects() {
    let (a, listener) = listen();
    let (log, server) = origin(listener, |_| (302, Some("/loop".to_owned())));
    let mut redirect = Redirect::new(RedirectPolicy::new(3), "GET", start(a, "/loop"), &[], b"");
    match follow_over_tcp(&mut redirect, |_| true) {
        Err(FollowError::Redirect { error, response }) => {
            assert_eq!(error, RedirectError::TooManyRedirects);
            assert_eq!((response.status, &response.body[..]), (302, &b"ok"[..]));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(redirect.followed(), 3);
    server.join().unwrap();
    assert_eq!(log.lock().unwrap().len(), 4);
}

#[test]
fn a_refused_target_is_never_connected_to() {
    let (a, a_listener) = listen();
    let (b, b_listener) = listen();
    let (log, server) = origin(a_listener, move |_| (307, Some(format!("http://{b}/x"))));
    let mut redirect = Redirect::new(
        // The policy would carry the content there, so only the predicate stands in the way.
        RedirectPolicy::new(3).allow_cross_origin_content(),
        "POST",
        start(a, "/"),
        &[],
        b"secret",
    );
    let result = follow_over_tcp(&mut redirect, |next| {
        assert!(next.cross_origin() && next.has_content());
        false
    });
    assert!(matches!(
        result,
        Err(FollowError::Redirect {
            error: RedirectError::Refused,
            ..
        })
    ));
    server.join().unwrap();
    assert_eq!(log.lock().unwrap().len(), 1);
    b_listener.set_nonblocking(true).unwrap();
    assert_eq!(
        b_listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn method_and_content_on_the_wire_follow_the_status() {
    let headers = [
        ("Content-Type", "text/plain"),
        ("Digest", "d"),
        ("Authorization", "Bearer t"),
    ];
    // Status, first method, the method the second request must have.
    let cases = [
        (301, "POST", "GET"),
        (302, "POST", "GET"),
        (303, "POST", "GET"),
        (303, "PUT", "GET"),
        (303, "HEAD", "HEAD"),
        (301, "PUT", "PUT"),
        (307, "POST", "POST"),
        (308, "PUT", "PUT"),
    ];
    for cross in [false, true] {
        for (status, first, then) in cases {
            let body: &[u8] = if first == "HEAD" { b"" } else { b"content" };
            let (a, a_listener) = listen();
            let other = cross.then(listen);
            let next = other
                .as_ref()
                .map_or_else(|| "/end".to_owned(), |(b, _)| format!("http://{b}/end"));
            let route = move |target: &str| {
                if target == "/" {
                    (status, Some(next.clone()))
                } else {
                    (200, None)
                }
            };
            let (a_log, a_server) = origin(a_listener, route);
            let b_side = other.map(|(_, l)| origin(l, |_| (200, None)));
            let policy = RedirectPolicy::new(1).allow_cross_origin_content();
            let mut redirect = Redirect::new(policy, first, start(a, "/"), &headers, body);
            assert_eq!(
                follow_over_tcp(&mut redirect, |_| true).unwrap().status,
                200
            );
            a_server.join().unwrap();
            let mut seen = a_log.lock().unwrap().clone();
            if let Some((log, server)) = b_side {
                server.join().unwrap();
                assert_eq!(seen.len(), 1);
                seen.extend(log.lock().unwrap().clone());
            }
            let got = &seen[1];
            let kept = then == first;
            let what = format!("{status} {first} cross={cross}");
            assert_eq!((got.method.as_str(), got.target.as_str()), (then, "/end"));
            assert_eq!(got.body, if kept { body } else { b"" }, "{what}");
            assert_eq!(got.header("content-type").is_some(), kept, "{what}");
            assert_eq!(got.header("digest").is_some(), kept, "{what}");
            assert_eq!(got.header("authorization").is_some(), !cross, "{what}");
            if !kept {
                assert_eq!(got.header("content-length"), None, "{what}");
            }
        }
    }
}
