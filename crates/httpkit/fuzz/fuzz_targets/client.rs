//! The client's response reader, sans I/O and over a blocking stream. The first two octets choose
//! the request and limits and the size of the pieces; the rest is what the server sends.
//!
//! The same response or error must come however the input is cut, the limits hold, and
//! `exchange_to` sends to its sink what `exchange` keeps.
#![no_main]

mod common;

use std::io::{self, Read, Write};

use common::Pieces;
use httpkit::client::{
    self, ClientConnection, ClientError, ClientLimits, RequestSpec, Response, StreamError,
};
use libfuzzer_sys::fuzz_target;

const METHODS: [&str; 4] = ["GET", "HEAD", "POST", "OPTIONS"];

#[derive(Debug, PartialEq)]
struct Outcome {
    error: Option<ClientError>,
    response: Option<Response>,
    reusable: bool,
}

fn spec(method: &str) -> RequestSpec<'_> {
    RequestSpec {
        method,
        target: "/",
        host: "h",
        headers: &[],
        body: b"",
    }
}

fn check(limits: &ClientLimits, r: &Response) {
    assert!(r.body.len() <= limits.max_body);
    assert!(r.headers.len() <= limits.max_fields);
    assert!(!(100..200).contains(&r.status) && r.status < 1000);
    for (name, value) in &r.headers {
        assert!(!name.is_empty() && name.bytes().all(|b| b.is_ascii_graphic()));
        assert!(!name.bytes().any(|b| b.is_ascii_uppercase()));
        assert!(
            value
                .chars()
                .all(|c| c == '\t' || (c >= ' ' && c != '\x7f'))
        );
        assert_eq!(value.trim_matches([' ', '\t']), value);
    }
}

fn run(
    method: &str,
    limits: ClientLimits,
    input: &[u8],
    sizes: &mut dyn FnMut() -> usize,
    close: bool,
) -> Outcome {
    let mut c = ClientConnection::new(limits);
    c.send_request(&spec(method)).expect("a plain request");
    c.advance_transmit(usize::MAX);
    let mut error = None;
    let mut pos = 0;
    while pos < input.len() {
        let next = pos.saturating_add(sizes().max(1)).min(input.len());
        match c.feed(&input[pos..next]) {
            Ok(n) => assert_eq!(n, next - pos),
            Err(e) => {
                error = Some(e);
                break;
            }
        }
        pos = next;
    }
    if error.is_none() {
        error = if close {
            c.finish().err()
        } else {
            let e = c.abort();
            (e != ClientError::Aborted).then_some(e)
        };
    }
    let response = c.poll_response();
    assert_eq!(c.poll_response(), None, "a response is given once");
    let error = error.or(c.failure());
    if let Some(r) = &response {
        check(&limits, r);
    }
    Outcome {
        error,
        response,
        reusable: c.is_reusable(),
    }
}

struct Stream<'a> {
    input: &'a [u8],
    pieces: Option<Pieces>,
}

impl Read for Stream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let step = self.pieces.as_mut().map_or(usize::MAX, Pieces::next);
        let n = step.max(1).min(buf.len()).min(self.input.len());
        buf[..n].copy_from_slice(&self.input[..n]);
        self.input = &self.input[n..];
        Ok(n)
    }
}

impl Write for Stream<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fuzz_target!(|data: &[u8]| {
    let [flags, step, input @ ..] = data else {
        return;
    };
    let method = METHODS[usize::from(*flags) % METHODS.len()];
    let close = flags & 4 != 0;
    let mut limits = ClientLimits::default();
    if flags & 8 != 0 {
        limits.max_head = 96;
        limits.max_fields = 4;
        limits.max_body = 24;
        limits.max_interim = 2;
        limits.max_size_line = 12;
        limits.max_chunk_ext_total = 8;
        limits.max_trailer_total = 16;
        limits.max_trailer_fields = 2;
        limits.max_chunk_overhead = 40;
    }
    let whole = run(method, limits, input, &mut || usize::MAX, close);
    let mut pieces = Pieces::new(*step);
    let cut = run(method, limits, input, &mut || pieces.next(), close);
    assert_eq!(cut, whole);

    let kept = |pieces: Option<Pieces>| {
        let mut c = ClientConnection::new(limits);
        let mut stream = Stream { input, pieces };
        client::exchange(&mut c, &mut stream, &spec(method)).map_err(|e| format!("{e:?}"))
    };
    let exchanged = kept(None);
    assert_eq!(kept(Some(Pieces::new(*step))), exchanged);
    // A stream closes in an orderly way at its end.
    if close {
        match &exchanged {
            Ok(r) => assert_eq!(whole.response.as_ref(), Some(r)),
            Err(e) => {
                assert_eq!(whole.response, None);
                let want = whole.error.expect("an error");
                assert_eq!(*e, format!("Client({want:?})"));
            }
        }
    }

    let mut c = ClientConnection::new(limits);
    let mut stream = Stream {
        input,
        pieces: Some(Pieces::new(*step)),
    };
    let mut sink = Vec::new();
    let cap = limits.max_body as u64;
    let streamed = client::exchange_to(&mut c, &mut stream, &spec(method), &mut sink, cap);
    assert!(sink.len() <= limits.max_body);
    match (streamed, exchanged) {
        (Ok(s), Ok(mut r)) => {
            assert_eq!(s.body_len, sink.len() as u64);
            assert_eq!(sink, r.body);
            r.body.clear();
            assert_eq!(s.response, r);
        }
        (Err(StreamError::Exchange(a)), Err(b)) => assert_eq!(format!("{a:?}"), b),
        (a, b) => panic!("exchange_to {a:?}, exchange {b:?}"),
    }
});
