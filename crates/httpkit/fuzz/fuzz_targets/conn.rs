//! The whole `conn` engine. The first three octets choose the program's behaviour, the input
//! window and the size of the pieces; the rest is what the peer sends.
//!
//! The same events, content, output and closing must come however the input is cut, and what
//! is written must be read back by the client, response by response.
#![no_main]

mod common;

use common::{Pieces, content_limits, head_limits};
use httpkit::client::{ClientConnection, ClientLimits, RequestSpec};
use httpkit::conn::{
    ConnConfig, Connection, Event, Failure, RequestContent, RequestHead, Response, Transport,
};
use libfuzzer_sys::fuzz_target;

const STATUSES: [u16; 5] = [200, 204, 205, 304, 404];

/// What the program does with a request.
#[derive(Clone, Copy)]
struct Program {
    /// 0: answers at the end; 1: at the head; 2: streams without a length; 3: with one.
    mode: u8,
    status: u16,
    close: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Trace {
    /// Each request delivered, with its content joined.
    requests: Vec<(RequestHead, Vec<u8>)>,
    ended: usize,
    failures: Vec<Failure>,
    output: Vec<u8>,
    /// Per response: the method, the echoed value, the content and the status sent.
    sent: Vec<(String, String, Vec<u8>, u16)>,
    closed: bool,
}

fn drain(c: &mut Connection, buf: &mut [u8], out: &mut Vec<u8>) -> bool {
    let before = out.len();
    loop {
        let n = c.poll_transmit(buf);
        if n == 0 {
            return out.len() > before;
        }
        out.extend_from_slice(&buf[..n]);
    }
}

fn answer(c: &mut Connection, p: Program, t: &mut Trace, buf: &mut [u8]) {
    let (head, content) = t.requests.last().expect("a head");
    // A value from the peer goes back in a field: it is refused or it comes back as it is.
    let echo = head.header("x").unwrap_or(&head.path).to_owned();
    let mut content = if content.is_empty() {
        head.path.clone().into_bytes()
    } else {
        content.clone()
    };
    content.truncate(4096);
    let method = head.method.clone();
    let base = |echo: &str| {
        let r = Response::new(p.status).header("X-Echo", echo);
        if p.close { r.close() } else { r }
    };
    let echo = echo.trim_matches([' ', '\t']).to_owned();
    let (echo, ok) = match p.mode {
        0 | 1 => match c.respond(base(&echo).body(content.clone())) {
            Ok(()) => (echo, true),
            Err(_) => {
                let ok = c.respond(base("-").body(content.clone())).is_ok();
                ("-".to_owned(), ok)
            }
        },
        mode => {
            let length = (mode == 3).then_some(content.len() as u64);
            let (echo, started) = match c.start_response(base(&echo), length) {
                Ok(()) => (echo, true),
                Err(_) => ("-".to_owned(), c.start_response(base("-"), length).is_ok()),
            };
            if started {
                let mut rest = &content[..];
                while !rest.is_empty() {
                    let n = c.write_body(rest).expect("a response is started");
                    assert!(n <= rest.len());
                    rest = &rest[n..];
                    let moved = drain(c, buf, &mut t.output);
                    assert!(n > 0 || moved, "output window wedged");
                }
                c.finish().expect("the announced length was written");
            }
            (echo, started)
        }
    };
    assert!(ok, "a waiting request takes a plain response");
    t.sent.push((method, echo, content, p.status));
}

fn drive(
    cfg: ConnConfig,
    transport: Transport,
    p: Program,
    input: &[u8],
    sizes: &mut dyn FnMut() -> usize,
    outbuf: usize,
) -> Trace {
    let mut c = Connection::new(cfg, transport);
    let mut t = Trace::default();
    let mut buf = vec![0u8; outbuf];
    let window = cfg.limits.input_window.max(cfg.limits.head.max_head + 1);
    let (mut pos, mut eof) = (0, false);
    loop {
        let mut progress = false;
        if pos < input.len() {
            let end = pos.saturating_add(sizes().max(1)).min(input.len());
            let n = c.feed(&input[pos..end]);
            assert!(n <= end - pos);
            pos += n;
            progress = n > 0;
        }
        loop {
            let respond_now = match c.poll_event() {
                None => None,
                Some(Event::Head(h)) => {
                    assert!(h.headers.len() <= cfg.limits.head.max_headers);
                    t.requests.push((*h, Vec::new()));
                    Some(p.mode == 1)
                }
                Some(Event::Body(piece)) => {
                    assert!(!piece.is_empty() && piece.len() <= window);
                    let content = &mut t.requests.last_mut().expect("a head").1;
                    content.extend_from_slice(piece);
                    assert!(content.len() as u64 <= cfg.limits.content.max_body);
                    Some(false)
                }
                Some(Event::End(trailers)) => {
                    assert!(trailers.len() <= cfg.limits.content.max_trailer_fields);
                    let (head, content) = t.requests.last().expect("a head");
                    if let RequestContent::Length(n) = head.content {
                        assert_eq!(content.len() as u64, n);
                    }
                    t.ended += 1;
                    Some(p.mode != 1)
                }
                Some(Event::Failed(f)) => {
                    t.failures.push(f);
                    Some(false)
                }
                Some(other) => panic!("{other:?}"),
            };
            if respond_now == Some(true) {
                answer(&mut c, p, &mut t, &mut buf);
            }
            let moved = drain(&mut c, &mut buf, &mut t.output);
            progress |= moved || respond_now.is_some();
            if respond_now.is_none() && !moved {
                break;
            }
        }
        if !progress {
            assert_eq!(pos, input.len(), "wedged");
            if eof {
                break;
            }
            eof = true;
            c.peer_closed();
        }
    }
    t.closed = c.should_close();
    t
}

/// The client reads what the server wrote: every response the program sent, in order, with its
/// status, field and content, and nothing is left over.
fn read_back(t: &Trace) {
    // The connection's own refusals are not the program's responses.
    if !t.failures.is_empty() || t.sent.len() != t.requests.len() {
        return;
    }
    let mut limits = ClientLimits::default();
    limits.max_head = 1 << 20;
    limits.max_fields = 16;
    limits.max_body = 1 << 20;
    let mut rest = &t.output[..];
    for (i, (method, echo, content, status)) in t.sent.iter().enumerate() {
        let method = if method == "HEAD" { "HEAD" } else { "GET" };
        let mut client = ClientConnection::new(limits);
        client
            .send_request(&RequestSpec {
                method,
                target: "/",
                host: "h",
                headers: &[],
                body: b"",
            })
            .expect("a plain request");
        while client.pending_transmit() != b"" {
            client.advance_transmit(usize::MAX);
        }
        let response = loop {
            if let Some(r) = client.poll_response() {
                break r;
            }
            let Some((b, after)) = rest.split_first() else {
                client.finish().expect("a close-delimited response ends");
                break client.poll_response().expect("a whole response");
            };
            client
                .feed(core::slice::from_ref(b))
                .expect("the server's own response");
            rest = after;
        };
        assert_eq!(response.status, *status);
        assert_eq!(response.header("x-echo"), Some(echo.as_str()));
        let bare = method == "HEAD" || matches!(*status, 204 | 205 | 304);
        let want: &[u8] = if bare { b"" } else { content };
        assert_eq!(response.body, want, "response {i}");
        if !client.is_reusable() {
            assert_eq!(i + 1, t.sent.len(), "a response after the last");
        }
    }
    // A `100 Continue` can only be in front of a response, and the client takes those.
    assert!(rest.is_empty(), "{:?}", String::from_utf8_lossy(rest));
}

fuzz_target!(|data: &[u8]| {
    let [flags, window, step, input @ ..] = data else {
        return;
    };
    let small = flags & 1 != 0;
    let program = Program {
        mode: (flags >> 1) & 3,
        status: STATUSES[usize::from(flags >> 3) % STATUSES.len()],
        close: flags & 0x40 != 0,
    };
    let transport = if flags & 0x80 != 0 {
        Transport::Secure
    } else {
        Transport::Plain
    };
    let mut cfg = ConnConfig::default();
    cfg.limits.head = head_limits(small);
    cfg.limits.content = content_limits(small);
    cfg.limits.output_window = usize::from(*step) * 3 + 1;
    let whole = drive(cfg, transport, program, input, &mut || usize::MAX, 4096);
    read_back(&whole);
    cfg.limits.input_window = usize::from(*window) + 1;
    let mut pieces = Pieces::new(*step);
    let outbuf = usize::from(*window) + 1;
    let cut = drive(
        cfg,
        transport,
        program,
        input,
        &mut || pieces.next(),
        outbuf,
    );
    assert_eq!(cut, whole);
});
