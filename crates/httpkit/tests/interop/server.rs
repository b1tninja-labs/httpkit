//! `conn::Connection` behind a socket, with the routes the third-party clients ask for.
//!
//! Every response says what the server saw: `X-Conn` (which accepted connection), `X-Read` (which
//! read of the socket brought the head: equal numbers mean the requests were pipelined),
//! `X-Expect`, `X-Chunked` and `X-Version`.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use httpkit::conn::{
    ConnConfig, Connection, Event, RequestContent, RequestHead, Response, Transport,
};
use httpkit::{CloseStage, Version};

/// The size of the large bodies.
pub const BIG: usize = 8 * 1024 * 1024;

/// Content whose every position is checkable.
pub fn pattern(length: usize) -> Vec<u8> {
    (0..length)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect()
}

/// Starts a server on a port of the system's choosing and returns its base URL. It lives as long
/// as the test process.
pub fn start() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for (number, stream) in listener.incoming().enumerate() {
            let stream = stream.unwrap();
            thread::spawn(move || drive(stream, number));
        }
    });
    base
}

struct Seen {
    number: usize,
    read: usize,
    head: Box<RequestHead>,
    content: Vec<u8>,
    trailers: usize,
}

impl Seen {
    fn response(&self, status: u16) -> Response {
        let flag = |b: bool| if b { "1" } else { "0" };
        let version = if self.head.version == Version::Http10 {
            "1.0"
        } else {
            "1.1"
        };
        Response::new(status)
            .header("X-Conn", self.number.to_string())
            .header("X-Read", self.read.to_string())
            .header("X-Expect", flag(self.head.expects_continue))
            .header(
                "X-Chunked",
                flag(self.head.content == RequestContent::Chunked),
            )
            .header("X-Version", version)
            .header("X-Trailers", self.trailers.to_string())
    }
}

/// What is left of a streamed response.
struct Rest {
    content: Vec<u8>,
    sent: usize,
}

fn answer(conn: &mut Connection, seen: &Seen) -> Option<Rest> {
    let redirect = |status, to: &str| seen.response(status).header("Location", to);
    let respond = |conn: &mut Connection, response: Response| {
        conn.respond(response).unwrap();
        None
    };
    let stream = |conn: &mut Connection, content: Vec<u8>, known: bool| {
        let length = known.then_some(content.len() as u64);
        conn.start_response(seen.response(200), length).unwrap();
        Some(Rest { content, sent: 0 })
    };
    let parts: Vec<u8> = (0..10)
        .flat_map(|n| format!("part{n};").into_bytes())
        .collect();
    match seen.head.path.as_str() {
        "/hello" => respond(conn, seen.response(200).body(b"hello".to_vec())),
        // Slow to answer, so that requests sent without waiting pile up behind this one.
        "/pause" => {
            thread::sleep(Duration::from_millis(300));
            respond(conn, seen.response(200).body(b"hello".to_vec()))
        }
        "/echo" => respond(conn, seen.response(200).body(seen.content.clone())),
        "/chunked" => stream(conn, parts, false),
        "/big" => stream(conn, pattern(BIG), true),
        "/bigchunked" => stream(conn, pattern(BIG), false),
        "/r302" => respond(conn, redirect(302, "/hello")),
        "/r303" => respond(conn, redirect(303, "/hello")),
        "/r307" => respond(conn, redirect(307, "/echo")),
        "/r308" => respond(conn, redirect(308, "/echo")),
        "/status204" => respond(conn, seen.response(204)),
        "/status304" => respond(conn, seen.response(304).header("ETag", "\"x\"")),
        "/close" => respond(conn, seen.response(200).body(b"bye".to_vec()).close()),
        _ => respond(conn, seen.response(404).body(b"no\n".to_vec())),
    }
}

/// An event that no longer borrows the connection.
enum Owned {
    Head(Box<RequestHead>),
    Body(Vec<u8>),
    End(usize),
    Failed,
}

// One loop over the calls in the order `conn` documents them.
#[allow(clippy::too_many_lines)]
fn drive(mut stream: TcpStream, number: usize) {
    let patience = Some(Duration::from_secs(20));
    stream.set_read_timeout(patience).unwrap();
    stream.set_write_timeout(patience).unwrap();
    let mut config = ConnConfig::default();
    config.limits.content.max_body = BIG as u64;
    // Read all of a refused upload after the half-close, so that no reset overtakes the answer.
    // The default, 64 KiB, leaves that to chance for content this large.
    config.timeouts.drain_bytes = 2 * BIG as u64;
    let mut conn = Connection::new(config, Transport::Plain);
    let mut buf = vec![0; 16 * 1024];
    let mut input: Vec<u8> = Vec::new();
    let mut reads = 0;
    let mut seen: Option<Seen> = None;
    let mut rest: Option<Rest> = None;
    let mut eof = false;
    loop {
        let taken = conn.feed(&input);
        input.drain(..taken);
        let mut progressed = taken > 0;
        while rest.is_none() {
            let event = match conn.poll_event() {
                Some(Event::Head(head)) => Owned::Head(head),
                Some(Event::Body(piece)) => Owned::Body(piece.to_vec()),
                Some(Event::End(trailers)) => Owned::End(trailers.len()),
                Some(_) => Owned::Failed,
                None => break,
            };
            progressed = true;
            match event {
                Owned::Head(head) => {
                    let request = Seen {
                        number,
                        read: reads,
                        head,
                        content: Vec::new(),
                        trailers: 0,
                    };
                    // Refused on the head: no `100 Continue` goes out.
                    if request.head.path == "/deny" {
                        conn.respond(request.response(403).body(b"denied\n".to_vec()))
                            .unwrap();
                        seen = None;
                    } else {
                        seen = Some(request);
                    }
                }
                Owned::Body(piece) => {
                    if let Some(request) = &mut seen {
                        request.content.extend_from_slice(&piece);
                    }
                }
                Owned::End(trailers) => {
                    if let Some(mut request) = seen.take() {
                        request.trailers = trailers;
                        rest = answer(&mut conn, &request);
                    }
                }
                Owned::Failed => seen = None,
            }
        }
        if let Some(r) = &mut rest {
            let n = conn.write_body(&r.content[r.sent..]).unwrap();
            r.sent += n;
            progressed |= n > 0;
            if r.sent == r.content.len() {
                conn.finish().unwrap();
                rest = None;
                progressed = true;
            }
        }
        loop {
            let n = conn.poll_transmit(&mut buf);
            if n == 0 {
                break;
            }
            if stream.write_all(&buf[..n]).is_err() {
                return;
            }
            progressed = true;
        }
        match conn.close_stage() {
            CloseStage::Close => return,
            CloseStage::HalfClose => {
                // Lingering close (RFC 9112 section 9.6): a reset would cost the peer the answer.
                let _ = stream.shutdown(Shutdown::Write);
                while conn.close_stage() != CloseStage::Close {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            conn.feed(&buf[..n]);
                        }
                    }
                }
                return;
            }
            _ => {}
        }
        if !progressed {
            if eof {
                return;
            }
            match stream.read(&mut buf) {
                Err(_) => return,
                Ok(0) => {
                    eof = true;
                    conn.peer_closed();
                }
                Ok(n) => {
                    reads += 1;
                    input.extend_from_slice(&buf[..n]);
                }
            }
        }
    }
}
