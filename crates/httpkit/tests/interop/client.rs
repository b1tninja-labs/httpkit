//! This crate's client against a server that follows the contract of `tests/interop/`: the routes
//! of `server.rs`, and `/trailers`, `/loop`, `/drip`, `/many`, `/coded` and `/untilclose`. Every response names the
//! client's port in `X-Peer-Port`, so reuse of a connection can be seen.

use std::cell::Cell;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use httpkit::client::{
    ClientConnection, ClientError, ClientLimits, Deadline, ExchangeError, RequestSpec, Response,
    StreamError, Streamed, exchange, exchange_to,
};
use httpkit::redirect::{FollowError, Redirect, RedirectError, RedirectPolicy, follow};
use httpkit::uri::HttpUri;

use super::server::{BIG, pattern};

/// What a particular server can be asked to do.
// Each flag is an independent fact about a peer.
#[allow(clippy::struct_excessive_bools)]
pub struct Peer {
    /// The name its `Host` field must carry.
    pub host: &'static str,
    pub refuses_before_continue: bool,
    pub sends_trailers: bool,
    /// `Transfer-Encoding: gzip, chunked`.
    pub sends_other_codings: bool,
    /// `/untilclose`: content with neither a length nor a coding.
    pub sends_until_close: bool,
}

impl Default for Peer {
    fn default() -> Self {
        Self {
            host: "127.0.0.1",
            refuses_before_continue: true,
            sends_trailers: true,
            sends_other_codings: true,
            sends_until_close: false,
        }
    }
}

struct Link {
    host: String,
    connection: ClientConnection,
    stream: TcpStream,
}

impl Link {
    fn open(peer: &Peer, port: u16, limits: ClientLimits) -> Self {
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let patience = Some(Duration::from_secs(20));
        stream.set_read_timeout(patience).unwrap();
        stream.set_write_timeout(patience).unwrap();
        Self {
            host: format!("{}:{port}", peer.host),
            connection: ClientConnection::new(limits),
            stream,
        }
    }

    fn try_call(
        &mut self,
        method: &str,
        target: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Response, ExchangeError> {
        let spec = RequestSpec {
            method,
            target,
            host: &self.host,
            headers,
            body,
        };
        exchange(&mut self.connection, &mut self.stream, &spec)
    }

    fn call(&mut self, method: &str, target: &str, body: &[u8]) -> Response {
        self.try_call(method, target, &[], body)
            .unwrap_or_else(|e| panic!("{method} {target}: {e}"))
    }

    fn download(
        &mut self,
        target: &str,
        sink: &mut Vec<u8>,
        cap: u64,
    ) -> Result<Streamed, StreamError> {
        let spec = RequestSpec {
            method: "GET",
            target,
            host: &self.host,
            headers: &[],
            body: b"",
        };
        exchange_to(&mut self.connection, &mut self.stream, &spec, sink, cap)
    }

    /// Reads once, feeds what came and adds it to `seen`.
    fn receive(&mut self, seen: &mut Vec<u8>) {
        let mut buf = [0; 4096];
        let n = self.stream.read(&mut buf).unwrap();
        assert!(n > 0, "closed early");
        self.connection.feed(&buf[..n]).unwrap();
        seen.extend_from_slice(&buf[..n]);
    }

    /// Writes the first `n` octets still to be sent.
    fn send(&mut self, n: usize) {
        self.stream
            .write_all(&self.connection.pending_transmit()[..n])
            .unwrap();
        self.connection.advance_transmit(n);
    }
}

fn big_limits() -> ClientLimits {
    ClientLimits {
        max_body: BIG,
        // Counted over the whole body, and a server's chunk size is its own business.
        max_chunk_overhead: 1024 * 1024,
        ..ClientLimits::default()
    }
}

fn parts() -> Vec<u8> {
    (0..10)
        .flat_map(|n| format!("part{n};").into_bytes())
        .collect()
}

fn peer_port(response: &Response) -> String {
    response
        .header("x-peer-port")
        .expect("x-peer-port")
        .to_owned()
}

/// Every case, named on standard output as it holds.
pub fn suite(port: u16, peer: &Peer) {
    reuse(port, peer);
    println!("ok reuse");
    streamed(port, peer);
    println!("ok streamed");
    expect_continue(port, peer);
    println!("ok expect");
    redirects(port, peer);
    println!("ok redirects");
    deadline(port, peer);
    println!("ok deadline");
    refusals(port, peer);
    println!("ok refusals");
}

fn reuse(port: u16, peer: &Peer) {
    let mut link = Link::open(peer, port, big_limits());
    let first = link.call("GET", "/hello", b"");
    assert_eq!((first.status, &first.body[..]), (200, &b"hello"[..]));
    let same = peer_port(&first);
    let check = |response: &Response, status: u16| {
        assert_eq!(response.status, status, "{:?}", response.headers);
        assert_eq!(peer_port(response), same, "a new connection");
    };
    let head = link.call("HEAD", "/hello", b"");
    check(&head, 200);
    assert_eq!(head.header("content-length"), Some("5"));
    assert_eq!(head.body, b"");
    let chunked = link.call("GET", "/chunked", b"");
    check(&chunked, 200);
    assert_eq!(chunked.header("transfer-encoding"), Some("chunked"));
    assert_eq!(chunked.body, parts());
    if peer.sends_trailers {
        let trailed = link.call("GET", "/trailers", b"");
        check(&trailed, 200);
        assert_eq!(trailed.body, b"trailed");
        assert_eq!(trailed.header("x-checksum"), None);
    }
    for target in ["/big", "/bigchunked"] {
        let big = link.call("GET", target, b"");
        check(&big, 200);
        assert!(
            big.body == pattern(BIG),
            "{target}: {} octets",
            big.body.len()
        );
    }
    let upload = pattern(4 * 1024 * 1024);
    let echoed = link.call("POST", "/echo", &upload);
    check(&echoed, 200);
    assert!(echoed.body == upload, "{} octets", echoed.body.len());
    let empty = link.call("POST", "/echo", b"");
    check(&empty, 200);
    assert_eq!(empty.body, b"");
    check(&link.call("GET", "/status204", b""), 204);
    check(&link.call("GET", "/status304", b""), 304);
    check(&link.call("GET", "/nosuch", b""), 404);
    check(&link.call("GET", "/hello", b""), 200);
    let closing = link.call("GET", "/close", b"");
    check(&closing, 200);
    assert_eq!(closing.body, b"bye");
    assert!(!link.connection.is_reusable());

    if peer.sends_until_close {
        let mut link = Link::open(peer, port, ClientLimits::default());
        let response = link.call("GET", "/untilclose", b"");
        assert_eq!(response.body, b"until close");
        assert_eq!(response.header("content-length"), None);
        assert_eq!(response.header("transfer-encoding"), None);
        assert!(!link.connection.is_reusable());
    }
}

fn streamed(port: u16, peer: &Peer) {
    // `max_body` stays at its default: the cap of the call takes its place.
    let limits = ClientLimits {
        max_body: ClientLimits::default().max_body,
        ..big_limits()
    };
    let mut link = Link::open(peer, port, limits);
    for target in ["/big", "/bigchunked"] {
        let mut sink = Vec::new();
        let done = link.download(target, &mut sink, BIG as u64).unwrap();
        assert_eq!((done.response.status, done.body_len), (200, BIG as u64));
        assert!(sink == pattern(BIG), "{target}");
        assert!(link.connection.is_reusable());
    }
    // One octet under what is coming.
    for target in ["/big", "/bigchunked"] {
        let mut link = Link::open(peer, port, limits);
        let mut sink = Vec::new();
        let refused = link.download(target, &mut sink, BIG as u64 - 1);
        assert!(
            matches!(
                refused,
                Err(StreamError::Exchange(ExchangeError::Client(
                    ClientError::BodyTooLarge
                )))
            ),
            "{refused:?}"
        );
        assert!(sink.len() < BIG && !link.connection.is_reusable());
    }
}

/// Sends the head, waits to hear something, and only then lets the content go.
fn expect_continue(port: u16, peer: &Peer) {
    let expect = [("Expect", "100-continue")];
    // `exchange` does not wait: the interim response arrives when it does and is dropped.
    let mut link = Link::open(peer, port, big_limits());
    let echoed = link.try_call("POST", "/echo", &expect, b"abc").unwrap();
    assert_eq!((echoed.status, &echoed.body[..]), (200, &b"abc"[..]));
    let again = link.call("GET", "/hello", b"");
    assert_eq!(peer_port(&again), peer_port(&echoed));

    for (target, status) in [("/echo", 200), ("/deny", 403)] {
        if target == "/deny" && !peer.refuses_before_continue {
            continue;
        }
        let mut link = Link::open(peer, port, big_limits());
        let content = pattern(100_000);
        let spec = RequestSpec {
            method: "POST",
            target,
            host: &link.host,
            headers: &expect,
            body: &content,
        };
        link.connection.send_request(&spec).unwrap();
        let pending = link.connection.pending_transmit();
        let head = pending.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        link.send(head);
        // The connection does not say whether what it has had is a `100` or the head of a final
        // response still short of its content, so the status is read off the wire here.
        let mut seen = Vec::new();
        while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
            link.receive(&mut seen);
        }
        if seen.starts_with(b"HTTP/1.1 100 ") {
            link.send(link.connection.pending_transmit().len());
        }
        let response = loop {
            if let Some(response) = link.connection.poll_response() {
                break response;
            }
            link.receive(&mut seen);
        };
        assert_eq!(response.status, status);
        if status == 200 {
            assert!(response.body == content && link.connection.is_reusable());
        } else {
            // The content was never sent, so the connection cannot carry another request.
            assert!(!link.connection.is_reusable());
        }
    }
}

fn redirects(port: u16, peer: &Peer) {
    let mut link = Link::open(peer, port, ClientLimits::default());
    let base = format!("http://{}", link.host);
    let mut go = |method: &str, path: &str, body: &[u8]| {
        let start = HttpUri::parse(&format!("{base}{path}")).unwrap();
        let mut redirect = Redirect::new(RedirectPolicy::new(3), method, start, &[], body);
        let result = follow(
            &mut redirect,
            |_| true,
            |_, spec| exchange(&mut link.connection, &mut link.stream, spec),
        );
        (result, redirect.uri().to_string(), redirect.followed())
    };
    for (method, path, body, expected, end) in [
        ("GET", "/r302", "", "hello", "/hello"),
        ("POST", "/r303", "gone", "hello", "/hello"),
        ("POST", "/r307", "kept", "kept", "/echo"),
        ("POST", "/r308", "kept too", "kept too", "/echo"),
    ] {
        let (result, uri, followed) = go(method, path, body.as_bytes());
        let response = result.unwrap_or_else(|e| panic!("{path}: {e}"));
        assert_eq!(
            (response.status, &response.body[..]),
            (200, expected.as_bytes()),
            "{path}"
        );
        assert_eq!((uri, followed), (format!("{base}{end}"), 1));
    }
    let (result, _, followed) = go("GET", "/loop", b"");
    assert!(
        matches!(
            result,
            Err(FollowError::Redirect {
                error: RedirectError::TooManyRedirects,
                ..
            })
        ),
        "{result:?}"
    );
    assert_eq!(followed, 3);
}

/// A socket that notes when the first octet has been read.
struct FirstOctet<'a> {
    socket: &'a mut TcpStream,
    at: &'a Cell<Option<Instant>>,
}

impl Read for FirstOctet<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.socket.read(buf)?;
        if n > 0 && self.at.get().is_none() {
            self.at.set(Some(Instant::now()));
        }
        Ok(n)
    }
}

impl Write for FirstOctet<'_> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.socket.write(data)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.socket.flush()
    }
}

/// `/drip` sends a chunk every 50 ms for five seconds. The limit is counted from the first octet of
/// the response: counted from the request, it could pass before the peer had run at all.
fn deadline(port: u16, peer: &Peer) {
    let mut link = Link::open(peer, port, ClientLimits::default());
    let spec = RequestSpec {
        method: "GET",
        target: "/drip",
        host: &link.host,
        headers: &[],
        body: b"",
    };
    let first = Cell::new(None);
    let socket = FirstOctet {
        socket: &mut link.stream,
        at: &first,
    };
    let limit = Duration::from_millis(500);
    let mut stream = Deadline::new(socket, || {
        first.get().is_some_and(|at: Instant| at.elapsed() >= limit)
    });
    let result = exchange(&mut link.connection, &mut stream, &spec);
    assert!(
        matches!(&result, Err(ExchangeError::Io(e)) if e.kind() == ErrorKind::TimedOut),
        "{result:?}"
    );
    assert!(stream.passed() && link.connection.response_started());
    assert!(!link.connection.is_reusable());
}

fn refused(port: u16, peer: &Peer, target: &str, limits: ClientLimits) -> ClientError {
    let mut link = Link::open(peer, port, limits);
    match link.try_call("GET", target, &[], b"") {
        Err(ExchangeError::Client(e)) => e,
        other => panic!("{target}: {other:?}"),
    }
}

fn refusals(port: u16, peer: &Peer) {
    let small = ClientLimits::default();
    for target in ["/big", "/bigchunked"] {
        assert_eq!(
            refused(port, peer, target, small),
            ClientError::BodyTooLarge
        );
    }
    assert_eq!(
        refused(port, peer, "/many", small),
        ClientError::TooManyFields
    );
    let short = ClientLimits {
        max_head: 40,
        ..small
    };
    assert_eq!(
        refused(port, peer, "/hello", short),
        ClientError::HeadTooLarge
    );
    if peer.sends_other_codings {
        assert_eq!(
            refused(port, peer, "/coded", small),
            ClientError::UnsupportedTransferCoding
        );
    }
}
