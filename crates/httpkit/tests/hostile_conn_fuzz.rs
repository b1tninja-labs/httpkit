//! `hostile.fuzz`: a deterministic mutation corpus (bit flips, length edits, splices of the
//! `smug.*` and `hdr.*` fixtures and of requests with content, random chunking) through the whole
//! `conn` engine. Asserted: no panic, bounded input held, output only from the fixed set, and the
//! same events and output however the input was cut. The same inputs then go through `Session`,
//! which must find the same request boundaries (request smuggling is two readers that do not).
//! `HTTPKIT_FUZZ_ITERATIONS` scales the loops.
#![allow(missing_docs)]

mod hostile_common;
mod hostile_shared_corpus;
mod hostile_shared_lex;

use std::collections::BTreeMap;

use hostile_common::{Xorshift, iterations};
use hostile_shared_corpus::{Fixture, extracted_chunked, hdr_fixtures, request_fixtures};
use httpkit::conn::{
    ConnConfig, Connection, Event, Failure, RequestContent, RequestHead, Response, Transport,
};
use httpkit::{
    BodyPolicy, ChunkedLimits, CloseStage, Config, Limits, MemoryFiles, Session, sanitize_path,
};

fn fixture(name: &str, bytes: Vec<u8>) -> Fixture {
    Fixture {
        name: name.to_owned(),
        bytes,
    }
}

/// Requests with content, each followed by a request that must be read as itself. The chunked
/// streams are those of the chunked suites.
fn content_fixtures() -> Vec<Fixture> {
    const NEXT: &str = "GET /next HTTP/1.1\r\nHost: h\r\n\r\n";
    let mut v = Vec::new();
    let mut add = |method: &str, target: &str, fields: &str, content: &[u8]| {
        let mut bytes =
            format!("{method} {target} HTTP/1.1\r\nHost: h\r\n{fields}\r\n").into_bytes();
        bytes.extend_from_slice(content);
        bytes.extend_from_slice(NEXT.as_bytes());
        v.push(fixture("content", bytes));
    };
    let chunked = "Transfer-Encoding: chunked\r\n";
    for stream in extracted_chunked() {
        add("GET", "/x", chunked, &stream.bytes);
    }
    for method in ["GET", "HEAD", "OPTIONS", "POST"] {
        for target in ["/x", "/x/", "/..", "*"] {
            add(method, target, "Content-Length: 5\r\n", b"hello");
            add(method, target, "Content-Length: 0\r\n", b"");
            add(
                method,
                target,
                chunked,
                b"5;a=b\r\nhello\r\n0\r\nT: v\r\n\r\n",
            );
            let expect = "Expect: 100-continue\r\nContent-Length: 3\r\n";
            add(method, target, expect, b"abc");
            add(
                method,
                target,
                "Expect: other\r\nContent-Length: 3\r\n",
                b"abc",
            );
            add(method, target, "Expect: other\r\n", b"");
        }
    }
    v.push(fixture(
        "pipelined",
        b"\r\nHEAD /a HTTP/1.1\r\nHost: h\r\n\r\n\r\nGET /b HTTP/1.0\r\nConnection: keep-alive\r\n\r\nGET /c HTTP/1.0\r\n\r\nGET /d HTTP/1.0\r\n\r\n".to_vec(),
    ));
    v
}

fn corpus(limits: &Limits) -> Vec<Fixture> {
    let mut v = request_fixtures();
    v.extend(hdr_fixtures(limits));
    v.extend(content_fixtures());
    v
}

/// Half of the time an input is a fixture with one to four edits, else two or three in a row, so
/// that whole requests often follow whole requests.
fn mutate(rng: &mut Xorshift, seeds: &[Fixture]) -> Vec<u8> {
    let mut v = seeds[rng.below(seeds.len())].bytes.clone();
    if rng.below(2) == 0 {
        for _ in 0..=rng.below(2) {
            v.extend_from_slice(&seeds[rng.below(seeds.len())].bytes);
        }
    }
    for _ in 0..rng.below(4) {
        let other = &seeds[rng.below(seeds.len())].bytes;
        if v.is_empty() {
            v.extend_from_slice(other);
            continue;
        }
        let i = rng.below(v.len());
        match rng.below(7) {
            // Bit flip.
            0 => v[i] ^= 1 << rng.below(8),
            // Length edits: drop a run, repeat a run.
            1 => {
                let n = (1 + rng.below(8)).min(v.len() - i);
                v.drain(i..i + n);
            }
            2 => {
                let n = (1 + rng.below(16)).min(v.len() - i);
                let run = v[i..i + n].to_vec();
                for _ in 0..=rng.below(8) {
                    v.splice(i..i, run.iter().copied());
                }
            }
            // Splices: a head of one with a tail of another; one after the other; one inside.
            3 => {
                v.truncate(i);
                v.extend_from_slice(&other[rng.below(other.len() + 1)..]);
            }
            4 => v.extend_from_slice(other),
            5 => {
                v.splice(i..i, other.iter().copied());
            }
            // An octet that means something to a framing.
            _ => v.insert(i, b"\r\n :;,0123456789aft*"[rng.below(20)]),
        }
        v.truncate(8000);
    }
    v
}

fn config(head: Limits, content: ChunkedLimits, input_window: usize) -> ConnConfig {
    let mut cfg = ConnConfig::default();
    cfg.limits.head = head;
    cfg.limits.content = content;
    cfg.limits.input_window = input_window;
    cfg
}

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

const STATUSES: [(u16, &str); 9] = [
    (400, "Bad Request"),
    (404, "Not Found"),
    (405, "Method Not Allowed"),
    (413, "Content Too Large"),
    (414, "URI Too Long"),
    (417, "Expectation Failed"),
    (431, "Request Header Fields Too Large"),
    (501, "Not Implemented"),
    (505, "HTTP Version Not Supported"),
];

/// Every response head is one of a fixed set, whatever the peer sent; a response has no content,
/// or the fixed text of its status.
fn check_output(mut out: &[u8], context: &str) {
    while !out.is_empty() {
        let end = out
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .unwrap_or_else(|| panic!("torn head: {context}"));
        let head = std::str::from_utf8(&out[..end]).expect("ASCII head");
        out = &out[end + 4..];
        let mut lines = head.split("\r\n");
        let status = lines.next().unwrap_or("");
        let reason = STATUSES
            .iter()
            .find(|(code, reason)| status == format!("HTTP/1.1 {code} {reason}"))
            .map(|(code, reason)| format!("{code} {reason}\n"));
        let fixed = ["HTTP/1.1 100 Continue", "HTTP/1.1 200 OK"].contains(&status);
        assert!(fixed || reason.is_some(), "{status:?}: {context}");
        for line in lines {
            let known = [
                "Content-Type: text/plain; charset=us-ascii",
                "Connection: close",
                "Connection: keep-alive",
            ];
            let length = line
                .strip_prefix("Content-Length: ")
                .is_some_and(|v| v.parse::<u8>().is_ok());
            assert!(known.contains(&line) || length, "{line:?}: {context}");
        }
        if let Some(text) = reason {
            if out.starts_with(text.as_bytes()) {
                out = &out[text.len()..];
            }
        }
    }
}

/// What the connection takes while the program does nothing is bounded: before a head is asked
/// for, while content waits to be asked for, and while a response is outstanding.
fn check_bounded(cfg: ConnConfig, input: &[u8], context: &str) {
    let head = cfg.limits.head.max_head + 1;
    let window = cfg.limits.input_window.max(1);
    let mut c = Connection::new(cfg, Transport::Plain);
    let mut pos = 0;
    let mut saturate = |c: &mut Connection| {
        let mut taken = 0;
        // A connection that is closing takes everything and keeps nothing.
        while pos < input.len() && c.close_stage() == CloseStage::Open {
            let n = c.feed(&input[pos..]);
            assert!(n <= input.len() - pos, "{context}");
            pos += n;
            taken += n;
            if n == 0 {
                break;
            }
        }
        taken
    };
    let first = saturate(&mut c);
    assert!(first <= head, "{first} before the head: {context}");
    let mut has_content = false;
    loop {
        match c.poll_event() {
            Some(Event::Head(h)) => has_content = h.content != RequestContent::Empty,
            Some(Event::Body(_)) => {}
            Some(Event::End(_) | Event::Failed(_)) | None => break,
            Some(other) => panic!("{other:?}"),
        }
        let n = saturate(&mut c);
        let cap = if has_content { window.max(head) } else { head };
        assert!(n <= cap, "{n} while content waits: {context}");
    }
    let n = saturate(&mut c);
    assert!(n <= window.max(head), "{n} with no response: {context}");
}

fn small() -> (Limits, ChunkedLimits) {
    let head = hostile_shared_corpus::small_limits();
    let content = ChunkedLimits {
        max_body: 24,
        max_size_line: 12,
        max_chunk_ext_total: 8,
        max_trailer_total: 16,
        max_trailer_fields: 2,
        max_chunk_overhead: 40,
    };
    (head, content)
}

fn run_fuzz(seed: u64, head: Limits, content: ChunkedLimits) {
    let seeds = corpus(&head);
    let mut rng = Xorshift(seed);
    for it in 0..iterations(4_000) {
        let input = mutate(&mut rng, &seeds);
        let shown = format!("it={it} {:?}", String::from_utf8_lossy(&input));
        let whole = drive(
            config(head, content, 64 * 1024),
            &input,
            &mut || usize::MAX,
            4096,
        );
        check_output(&whole.output, &shown);
        let window = 1 + rng.below(96);
        let step = 1 + rng.below(40);
        let outbuf = 1 + rng.below(300);
        let mut sizes = Xorshift(rng.next() | 1);
        let cut = drive(
            config(head, content, window),
            &input,
            &mut || 1 + sizes.below(step),
            outbuf,
        );
        // Where an answer appears depends on the cut; which answers appear does not.
        let strip = |t: &Trace| {
            let answers: Vec<_> = t.answers.iter().map(|a| (a.1, a.2)).collect();
            (
                t.ended,
                t.failures.clone(),
                t.output.clone(),
                answers,
                t.closed,
            )
        };
        assert_eq!(strip(&cut), strip(&whole), "{shown}");
        assert_eq!(cut.requests, whole.requests, "{shown}");
        check_bounded(config(head, content, window), &input, &shown);
    }
}

#[test]
fn hostile_fuzz_mutated_and_spliced_fixtures_through_conn() {
    run_fuzz(
        0x3C6E_F372_FE94_F82B,
        Limits::default(),
        ChunkedLimits::default(),
    );
}

/// The same under limits small enough for mutation to cross them.
#[test]
fn hostile_fuzz_mutated_fixtures_through_conn_under_small_limits() {
    let (head, content) = small();
    run_fuzz(0xA54F_F53A_5F1D_36F1, head, content);
}

/// A program that calls the engine in any order: answers early, late, twice, streams, ignores
/// back pressure, lets time run out. Only that nothing panics or grows without bound, and that
/// what is sent begins with a response, is asserted.
#[test]
fn hostile_fuzz_random_calls_through_conn() {
    let (small_head, small_content) = small();
    let seeds = corpus(&small_head);
    let mut rng = Xorshift(0x9B05_688C_2B3E_6C1F);
    for it in 0..iterations(4_000) {
        let input = mutate(&mut rng, &seeds);
        let shown = format!("it={it} {:?}", String::from_utf8_lossy(&input));
        let mut cfg = if rng.below(2) == 0 {
            config(
                Limits::default(),
                ChunkedLimits::default(),
                1 + rng.below(96),
            )
        } else {
            config(small_head, small_content, 1 + rng.below(96))
        };
        cfg.limits.output_window = 1 + rng.below(64);
        let transport = [Transport::Plain, Transport::Secure][rng.below(2)];
        let mut c = Connection::new(cfg, transport);
        let (mut pos, mut secs, mut sent) = (0, 0u64, Vec::new());
        let mut buf = [0u8; 128];
        for _ in 0..400 {
            let status = [100, 101, 200, 204, 304, 404, 500, 42][rng.below(8)];
            let mut response = Response::new(status);
            if rng.below(3) == 0 {
                let name = ["X-A", "Content-Length", "Connection", "a b", ""][rng.below(5)];
                response = response.header(name, ["1", "close", "a\r\nb"][rng.below(3)]);
            }
            if rng.below(3) == 0 {
                response = response.body(vec![b'x'; rng.below(9)]);
            }
            match rng.below(11) {
                0 | 1 => {
                    let n = 1 + rng.below(60);
                    let end = pos + n.min(input.len() - pos);
                    pos += c.feed(&input[pos..end]);
                }
                2 | 3 => {
                    let _ = c.poll_event();
                }
                4 => {
                    let _ = c.respond(response);
                }
                5 => {
                    let length = [None, Some(0), Some(5)][rng.below(3)];
                    let _ = c.start_response(response, length);
                }
                6 => {
                    let data = vec![b'y'; rng.below(9)];
                    if let Ok(n) = c.write_body(&data) {
                        assert!(n <= data.len(), "{shown}");
                    }
                }
                7 => {
                    let _ = c.finish();
                }
                8 => {
                    secs = secs.saturating_add([0, 1, 7, 100_000, u64::MAX / 2][rng.below(5)]);
                    c.on_time(core::time::Duration::from_secs(secs));
                    c.set_time([None, Some(784_111_777), Some(u64::MAX)][rng.below(3)]);
                }
                9 => {
                    if rng.below(20) == 0 {
                        c.peer_closed();
                    }
                }
                _ => {
                    let n = c.poll_transmit(&mut buf[..rng.below(129)]);
                    sent.extend_from_slice(&buf[..n]);
                }
            }
            let _ = (c.has_output(), c.should_close(), c.close_stage());
            let _ = (c.close_reason(), c.next_deadline());
        }
        assert!(sent.len() < 64 * 1024, "{}: {shown}", sent.len());
        let start = &sent[..sent.len().min(9)];
        assert!(b"HTTP/1.1 ".starts_with(start), "{start:?}: {shown}");
    }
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

/// Request smuggling is two readers of one stream that disagree about where a request ends.
/// `conn` and `Session` share the parser and the framing rules, and each drives them itself.
#[test]
fn hostile_differential_conn_and_session_find_the_same_request_boundaries() {
    for (head, content) in [(Limits::default(), ChunkedLimits::default()), small()] {
        let seeds = corpus(&head);
        let mut rng = Xorshift(0x510E_527F_ADE6_82D1);
        let mutants: Vec<Vec<u8>> = (0..iterations(1_500))
            .map(|_| mutate(&mut rng, &seeds))
            .collect();
        let (mut answers, mut several) = (0, 0u64);
        let mut stops = BTreeMap::new();
        // Octet by octet costs the square of the length. The long inputs are the fixtures of the
        // default limits, whose shapes the pass under small limits compares.
        let inputs = seeds.iter().map(|f| &f.bytes).chain(&mutants);
        for input in inputs.filter(|i| i.len() <= 1024) {
            let conn = drive(config(head, content, 64 * 1024), input, &mut || 1, 4096);
            for drains in [true, false] {
                let n = compare(&conn, head, content, drains, input, &mut stops).unwrap_or_else(
                    |why| {
                        panic!(
                            "drains={drains} {why}: {:?}",
                            String::from_utf8_lossy(input)
                        )
                    },
                );
                answers += n as u64;
                several += u64::from(n > 1);
            }
        }
        // The comparison has to have seen something: requests after requests.
        assert!(answers > 1_000, "{answers} {stops:?}");
        assert!(several > 100, "{several} {stops:?}");
    }
}
