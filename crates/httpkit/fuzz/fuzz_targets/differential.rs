//! Request smuggling is two readers of one stream that disagree about where a request ends: `conn`
//! and `Session` are fed the same octets one at a time and must answer each request after the same
//! number of them, with the same status and decision to close. The first octet chooses the limits.
//!
//! The comparison is a copy of the one in `tests/hostile_conn_fuzz.rs`, which says why each
//! difference it allows is allowed. Keep the two alike.
#![no_main]

mod common;

use std::collections::BTreeMap;

use common::{content_limits, head_limits};
use httpkit::conn::{
    ConnConfig, Connection, Event, Failure, RequestContent, RequestHead, Response, Transport,
};
use httpkit::{BodyPolicy, ChunkedLimits, Config, Limits, MemoryFiles, Session, sanitize_path};
use libfuzzer_sys::fuzz_target;

/// The methods `Session` serves.
fn served(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "OPTIONS")
}

/// A path `Session` refuses with `400`: not safe, and not a safe one with a `/` after it.
fn refused_path(path: &str) -> bool {
    let directory = path
        .strip_suffix('/')
        .is_some_and(|p| p.len() > 1 && sanitize_path(p).is_ok());
    sanitize_path(path).is_err() && !directory
}

/// What the program does with a request, which is what `Session` with no files would do, so that
/// the two can be compared. `at_end` says which of `Event::Head` and `Event::End` this is.
fn answer(head: &RequestHead, at_end: bool) -> Option<Response> {
    let early = if !served(&head.method) {
        Some(
            if matches!(
                head.method.as_str(),
                "POST" | "PUT" | "DELETE" | "TRACE" | "PATCH"
            ) {
                405
            } else {
                501
            },
        )
    } else if head.expects_continue
        && head.method != "OPTIONS"
        && sanitize_path(&head.path).is_err()
    {
        // A target that names no file is answered at once, directory or not.
        Some(if refused_path(&head.path) { 400 } else { 404 })
    } else {
        None
    };
    if let Some(status) = early {
        return (!at_end).then(|| Response::new(status).close());
    }
    at_end.then(|| {
        if head.method == "OPTIONS" {
            Response::new(200)
        } else if refused_path(&head.path) {
            Response::new(400).close()
        } else {
            Response::new(404)
        }
    })
}

/// What one run of a connection showed.
#[derive(Debug, Default, PartialEq, Eq)]
struct Trace {
    /// Each request delivered, with its content joined.
    requests: Vec<(RequestHead, Vec<u8>)>,
    ended: usize,
    failures: Vec<Failure>,
    output: Vec<u8>,
    /// For each response: how many octets had been fed when its head left, and the head's status
    /// and whether it closes.
    answers: Vec<(usize, u16, bool)>,
    closed: bool,
}

/// Splits the output that appeared after `fed` octets into its responses.
fn note_answers(answers: &mut Vec<(usize, u16, bool)>, mut out: &[u8], fed: usize) {
    while let Some(end) = out.windows(4).position(|w| w == b"\r\n\r\n") {
        let head = std::str::from_utf8(&out[..end]).expect("ASCII head");
        let status = head[9..12].parse().expect("status");
        let close = head.split("\r\n").any(|l| l == "Connection: close");
        answers.push((fed, status, close));
        let length = head
            .split("\r\n")
            .find_map(|l| l.strip_prefix("Content-Length: "))
            .map_or(0, |v| v.parse::<usize>().expect("length"));
        let rest = &out[end + 4..];
        // The answer to HEAD announces a length and sends nothing.
        let body = if rest.starts_with(b"HTTP/1.1 ") {
            0
        } else {
            length.min(rest.len())
        };
        out = &rest[body..];
    }
}

/// Feeds `input` in the pieces `sizes` gives, takes every event and every output octet after each
/// (through a buffer of `outbuf`), and then closes.
fn drive(cfg: ConnConfig, input: &[u8], sizes: &mut dyn FnMut() -> usize, outbuf: usize) -> Trace {
    let mut c = Connection::new(cfg, Transport::Plain);
    let mut t = Trace::default();
    let mut buf = vec![0u8; outbuf];
    let (mut pos, mut eof, mut guard) = (0, false, 0u32);
    let window = cfg.limits.input_window.max(cfg.limits.head.max_head + 1);
    loop {
        guard += 1;
        assert!(guard < 100_000, "no progress");
        let mut progress = false;
        if pos < input.len() {
            let end = pos.saturating_add(sizes().max(1)).min(input.len());
            let n = c.feed(&input[pos..end]);
            pos += n;
            progress = n > 0;
        }
        loop {
            // `None`: no event. `Some(None)`: an event the program does not answer.
            let response = match c.poll_event() {
                None => None,
                Some(Event::Head(h)) => {
                    progress = true;
                    assert!(h.headers.len() <= cfg.limits.head.max_headers);
                    let response = answer(&h, false);
                    t.requests.push((*h, Vec::new()));
                    Some(response)
                }
                Some(Event::Body(piece)) => {
                    progress = true;
                    assert!(
                        !piece.is_empty() && piece.len() <= window,
                        "{}",
                        piece.len()
                    );
                    let content = &mut t.requests.last_mut().expect("a head").1;
                    content.extend_from_slice(piece);
                    assert!(content.len() as u64 <= cfg.limits.content.max_body);
                    Some(None)
                }
                Some(Event::End(trailers)) => {
                    progress = true;
                    assert!(trailers.len() <= cfg.limits.content.max_trailer_fields);
                    t.ended += 1;
                    Some(answer(&t.requests.last().expect("a head").0, true))
                }
                Some(Event::Failed(f)) => {
                    progress = true;
                    t.failures.push(f);
                    Some(None)
                }
                Some(other) => panic!("{other:?}"),
            };
            let idle = response.is_none();
            if let Some(Some(response)) = response {
                c.respond(response).expect("a request is waiting");
            }
            let mut out = Vec::new();
            loop {
                let n = c.poll_transmit(&mut buf);
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..n]);
            }
            progress |= !out.is_empty();
            note_answers(&mut t.answers, &out, pos + usize::from(eof));
            t.output.extend_from_slice(&out);
            if idle && out.is_empty() {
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

/// The same answers as [`drive`] records, of a session with no files, fed one octet at a time.
fn session_answers(
    head: Limits,
    content: Option<ChunkedLimits>,
    input: &[u8],
) -> (Vec<(usize, u16, bool)>, bool) {
    let cfg = Config {
        limits: head,
        ..Config::default()
    };
    let mut s = Session::new(MemoryFiles::new(), cfg);
    if let Some(limits) = content {
        s.set_body_policy(BodyPolicy::Drain(limits));
    }
    let mut answers = Vec::new();
    let mut buf = [0u8; 512];
    let mut drain = |s: &mut Session<MemoryFiles>, fed: usize| {
        let mut out = Vec::new();
        while s.has_output() {
            let n = s.poll_transmit(&mut buf).expect("memory provider");
            out.extend_from_slice(&buf[..n]);
        }
        note_answers(&mut answers, &out, fed);
    };
    for (at, octet) in input.iter().enumerate() {
        assert_eq!(s.feed(core::slice::from_ref(octet)), 1);
        drain(&mut s, at + 1);
    }
    s.peer_closed();
    drain(&mut s, input.len() + 1);
    (answers, s.should_close())
}

/// Compares the two readers of one input, answer by answer: each must come when the same number
/// of octets has arrived. Returns how many answers were compared and counts why it stopped early.
fn compare(
    conn: &Trace,
    head: Limits,
    content: ChunkedLimits,
    drains: bool,
    input: &[u8],
    stops: &mut BTreeMap<&'static str, u64>,
) -> Result<usize, String> {
    let (session, session_closed) = session_answers(head, drains.then_some(content), input);
    // The requests in order, to know what each answer was to.
    let mut delivered = conn.requests.iter();
    let mut compared = 0;
    let finals = |a: &[(usize, u16, bool)]| -> Vec<(usize, u16, bool)> {
        a.iter().copied().filter(|a| drains || a.1 != 100).collect()
    };
    let (ours, theirs) = (finals(&conn.answers), finals(&session));
    for i in 0..ours.len().max(theirs.len()) {
        let (Some(&a), Some(&b)) = (ours.get(i), theirs.get(i)) else {
            // A `Session` that refuses content answers at the head, `conn` when the content has
            // come, which may be never.
            return Err(format!("answer {i}: conn {ours:?}, session {theirs:?}"));
        };
        // Which request `conn` was answering. It makes `100` on the way to one, and `417` without
        // giving the program the request.
        let request = if matches!(a.1, 100 | 417) {
            None
        } else {
            delivered.next()
        };
        // `Session` refuses a method it does not serve from the request line; `conn` may refuse
        // the same head for another reason and, for an expectation, keep the connection.
        if matches!(b.1, 405 | 501) && b.2 && a.0 == b.0 {
            *stops.entry("method").or_default() += 1;
            return Ok(compared);
        }
        // By default a session reads no content: it refuses at the head and closes.
        let carries = request.is_some_and(|r| r.0.content != RequestContent::Empty);
        if !drains && matches!(b.1, 400 | 501) && b.2 && (carries || a.1 == 417 || a.1 == 413) {
            *stops.entry("content refused").or_default() += 1;
            return Ok(compared);
        }
        // Nor does it look at `Expect`.
        let same_status = a.1 == b.1 || (!drains && a.1 == 417);
        if a.0 != b.0 || !same_status || a.2 != b.2 {
            return Err(format!("answer {i}: conn {ours:?}, session {theirs:?}"));
        }
        compared += 1;
    }
    if conn.closed != session_closed {
        return Err(format!(
            "closed: conn {}, session {session_closed}",
            conn.closed
        ));
    }
    Ok(compared)
}

fuzz_target!(|data: &[u8]| {
    let [choice, input @ ..] = data else {
        return;
    };
    // Octet by octet costs the square of the length.
    if input.len() > 1024 {
        return;
    }
    let small = choice & 1 != 0;
    let (head, content) = (head_limits(small), content_limits(small));
    let mut cfg = ConnConfig::default();
    cfg.limits.head = head;
    cfg.limits.content = content;
    let conn = drive(cfg, input, &mut || 1, 4096);
    for drains in [true, false] {
        let mut stops = BTreeMap::new();
        if let Err(why) = compare(&conn, head, content, drains, input, &mut stops) {
            panic!("drains={drains} {why}");
        }
    }
});
