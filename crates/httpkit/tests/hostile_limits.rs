//! Hostile input, part four: bounded buffering, slow heads, pipelining depth and response size.
//!
//! The session owns no clock (README: the caller owns timeouts), so the property tested here is
//! the one a sans-I/O core can have: a client that sends half a head and stops costs a bounded
//! buffer and no output, and a client that sends too much is told so once and then ignored.
#![allow(clippy::cast_possible_truncation, clippy::too_many_lines)] // test code: fixture sizes are tiny
mod common;
mod hostile_common;

use hostile_common::{Xorshift, run_cuts, run_one_shot, small_files, statuses};
use httpkit::{Config, Limits, Session};

fn small_cfg() -> Config {
    Config {
        limits: Limits {
            max_request_line: 128,
            max_header_line: 64,
            max_headers: 8,
            max_head: 256,
        },
        ..Config::default()
    }
}

/// Feeds `data` one byte at a time; returns how many bytes were taken when the first output
/// appeared, or `None` if no output ever did.
fn drip(cfg: Config, data: &[u8]) -> (Option<usize>, Session<httpkit::MemoryFiles>) {
    let mut s = Session::new(small_files(), cfg);
    let mut taken = 0;
    for b in data {
        taken += s.feed(std::slice::from_ref(b));
        if s.has_output() {
            return (Some(taken), s);
        }
    }
    (None, s)
}

fn drain(s: &mut Session<httpkit::MemoryFiles>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 512];
    while s.has_output() {
        let n = s.poll_transmit(&mut buf).unwrap();
        out.extend_from_slice(&buf[..n]);
    }
    out
}

#[test]
fn an_endless_request_line_is_refused_at_the_line_limit_plus_one() {
    let mut data = b"GET /".to_vec();
    data.extend(std::iter::repeat_n(b'a', 10_000));
    let (taken, mut s) = drip(small_cfg(), &data);
    // The 129th byte of an unterminated line is the first one over 128.
    assert_eq!(taken, Some(129));
    assert_eq!(statuses(&drain(&mut s)), [414]);
    assert!(s.should_close());
}

#[test]
fn an_endless_stream_of_valid_field_lines_is_refused_at_the_head_limit_plus_one() {
    let mut data = b"GET /x HTTP/1.1\r\nHost: h\r\n".to_vec();
    for _ in 0..1000 {
        data.extend_from_slice(b"X: y\r\n");
    }
    let (taken, mut s) = drip(small_cfg(), &data);
    assert_eq!(taken, Some(257), "max_head + 1 bytes are buffered, no more");
    assert_eq!(statuses(&drain(&mut s)), [431]);
    assert!(s.should_close());
}

#[test]
fn a_field_line_that_never_ends_costs_at_most_the_head_limit() {
    let mut data = b"GET /x HTTP/1.1\r\nHost: h\r\nX: ".to_vec();
    data.extend(std::iter::repeat_n(b'a', 10_000));
    let (taken, mut s) = drip(small_cfg(), &data);
    assert_eq!(taken, Some(257));
    assert_eq!(statuses(&drain(&mut s)), [431]);
}

#[test]
fn trickled_cr_and_lf_bytes_cannot_hold_the_buffer_open_forever() {
    // "\r\n" pairs after a head line: each is an empty line, which ends the head, so this is a
    // short head answered at once; alone, a stream of CR bytes is bounded like any other bytes.
    let data = vec![b'\r'; 10_000];
    let (taken, mut s) = drip(small_cfg(), &data);
    assert_eq!(
        taken,
        Some(129),
        "a CR run is a request line over the limit"
    );
    assert_eq!(statuses(&drain(&mut s)), [414]);
    let blanks: Vec<u8> = b"\r\n".repeat(100);
    let (taken, mut s) = drip(small_cfg(), &blanks);
    assert_eq!(
        taken,
        Some(4),
        "one leading empty line is skipped, the second is refused"
    );
    assert_eq!(statuses(&drain(&mut s)), [400]);
}

#[test]
fn a_half_head_that_stops_is_waited_for_with_no_output_and_no_close() {
    // The slowloris shape: nothing more ever arrives. The session reports need-more by silence.
    for half in [
        &b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nX-Slow: a"[..],
        b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\n\r",
        b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\n",
        b"GET /boot/a.efi HT",
        b"G",
        b"\r\n",
        b"\r",
    ] {
        let mut s = Session::new(small_files(), Config::default());
        assert_eq!(s.feed(half), half.len());
        assert!(!s.has_output(), "{half:?}");
        assert!(!s.should_close(), "{half:?}");
        let mut buf = [0u8; 64];
        assert_eq!(s.poll_transmit(&mut buf).unwrap(), 0, "{half:?}");
    }
}

#[test]
fn a_big_feed_takes_only_the_cap_and_an_oversize_head_is_refused_once() {
    let mut s = Session::new(small_files(), small_cfg());
    let junk = vec![b'a'; 1 << 20];
    let n = s.feed(&junk);
    assert!(n <= 257, "took {n}");
    // An endless run of token octets with no SP is a method longer than the line limit: 501
    // (RFC 9112 section 3 paragraph 4), no longer 414 (see `hostile_rows.rs`).
    assert_eq!(statuses(&drain(&mut s)), [501]);
    // Once refused, further input is swallowed and counted taken, never buffered or answered.
    assert_eq!(s.feed(&junk), junk.len());
    assert!(!s.has_output());
    assert!(s.should_close());
}

#[test]
fn input_pipelined_behind_an_unread_response_is_bounded_by_the_cap() {
    // A 100 KB response is pending and never drained; the client keeps sending requests.
    let cfg = Config::default();
    let mut s = Session::new(small_files(), cfg);
    let first = b"GET /big.wim HTTP/1.1\r\nHost: h\r\n\r\n";
    assert_eq!(s.feed(first), first.len());
    let req = b"GET /x HTTP/1.1\r\nHost: h\r\n\r\n";
    let mut taken = 0usize;
    for _ in 0..10_000 {
        taken += s.feed(req);
    }
    assert!(
        taken <= cfg.limits.max_head + 1,
        "buffered {taken} bytes behind one unsent response"
    );
    assert!(s.has_output());
}

#[test]
fn pipelining_thousands_deep_is_answered_in_order_with_bounded_input() {
    let mut input = Vec::new();
    let mut want = Vec::new();
    for i in 0..4000 {
        match i % 4 {
            0 => {
                input.extend_from_slice(b"GET /x HTTP/1.1\r\nHost: h\r\n\r\n");
                want.push(200);
            }
            1 => {
                input.extend_from_slice(b"GET /missing HTTP/1.1\r\nHost: h\r\n\r\n");
                want.push(404);
            }
            2 => {
                input.extend_from_slice(
                    b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: bytes=10-19\r\n\r\n",
                );
                want.push(206);
            }
            _ => {
                input.extend_from_slice(b"HEAD /boot/a.efi HTTP/1.1\r\nHost: h\r\n\r\n");
                want.push(200);
            }
        }
    }
    for outbuf in [1, 7, 4096] {
        let cuts: Vec<usize> = (1..=input.len() / 1000).map(|k| k * 1000).collect();
        let r = run_cuts(small_files(), Config::default(), &input, &cuts, outbuf);
        assert_eq!(statuses(&r.out), want, "outbuf {outbuf}");
        assert!(!r.closed);
        assert_eq!(r.taken, input.len());
    }
}

#[test]
fn a_bad_request_inside_a_pipeline_ends_it_and_the_rest_is_never_answered() {
    let ok = b"GET /x HTTP/1.1\r\nHost: h\r\n\r\n";
    for bad_at in [0usize, 1, 2, 500] {
        let mut input = Vec::new();
        for i in 0..(bad_at + 20) {
            if i == bad_at {
                input.extend_from_slice(b"GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 1\r\n\r\n");
            } else {
                input.extend_from_slice(ok);
            }
        }
        let r = run_cuts(small_files(), Config::default(), &input, &[], 64);
        let mut want = vec![200; bad_at];
        want.push(400);
        assert_eq!(statuses(&r.out), want, "bad_at {bad_at}");
        assert!(r.closed);
    }
}

#[test]
fn connection_close_in_a_pipeline_answers_that_request_and_no_later_one() {
    let input = b"GET /x HTTP/1.1\r\nHost: h\r\n\r\nGET /x HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\nGET /x HTTP/1.1\r\nHost: h\r\n\r\n";
    let r = run_one_shot(input);
    assert_eq!(statuses(&r.out), [200, 200]);
    assert!(r.closed);
}

#[test]
fn error_responses_are_small_and_do_not_grow_with_the_request() {
    // boot.hostile.amplify: an error costs a fixed few hundred bytes, whatever the request. The
    // ratio to the smallest request that provokes it is the stated multiple (see the sweep notes).
    let long = "a".repeat(8000);
    let inputs: Vec<(String, u16)> = vec![
        ("\r\n\r\n".into(), 400),
        ("x\r\n\r\n".into(), 400),
        ("POST / HTTP/1.1\r\nHost: h\r\n\r\n".into(), 405),
        ("GET / HTTP/2.0\r\nHost: h\r\n\r\n".into(), 505),
        (
            "GET /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n".into(),
            501,
        ),
        (format!("GET /{long} HTTP/1.1\r\nHost: h\r\n\r\n"), 400),
        (
            format!("GET /x HTTP/1.1\r\nHost: h\r\nX: {long}\r\n\r\n"),
            200,
        ),
        (format!("GET /x?{long} HTTP/1.1\r\nHost: h\r\n\r\n"), 200),
        (
            format!("GET /{} HTTP/1.1\r\nHost: h\r\n\r\n", "a".repeat(20_000)),
            414,
        ),
        (
            format!(
                "GET /x HTTP/1.1\r\nHost: h\r\nX: {}\r\n\r\n",
                "a".repeat(9000)
            ),
            431,
        ),
        ("GET /nope HTTP/1.1\r\nHost: h\r\n\r\n".into(), 404),
        (
            "GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: bytes=5000-\r\n\r\n".into(),
            416,
        ),
    ];
    for (input, status) in inputs {
        let r = run_one_shot(input.as_bytes());
        let got = statuses(&r.out);
        assert_eq!(got[0], status);
        if status >= 400 {
            assert!(
                r.out.len() <= 260,
                "{status}: {} bytes for a {} byte request",
                r.out.len(),
                input.len()
            );
        }
    }
    // The size of one error does not depend on the size of the request that caused it.
    let small = run_one_shot(b"GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 1\r\n\r\n")
        .out
        .len();
    let big = run_one_shot(
        format!(
            "GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 1\r\nX: {}\r\n\r\n",
            "b".repeat(8000)
        )
        .as_bytes(),
    )
    .out
    .len();
    assert_eq!(small, big);
}

#[test]
fn random_hostile_streams_never_panic_and_a_full_session_is_never_wedged() {
    // Random bytes, random chunking, tiny limits. After every feed the session has either taken
    // everything offered or has something to say (it is not wedged).
    let mut rng = Xorshift(0xFEED_FACE_CAFE_BEEF);
    let alphabet = b"GET HEAD/ HTTP/1.1\r\n:Host abc%0123456789.-?=,\t\x00\xff";
    for it in 0..hostile_common::iterations(3_000) {
        let mut s = Session::new(small_files(), small_cfg());
        let mut buf = [0u8; 97];
        for _ in 0..rng.below(40) {
            let n = 1 + rng.below(90);
            let chunk: Vec<u8> = (0..n)
                .map(|_| alphabet[rng.below(alphabet.len())])
                .collect();
            let took = s.feed(&chunk);
            while s.has_output() {
                let _ = s.poll_transmit(&mut buf).unwrap();
            }
            if s.should_close() {
                break;
            }
            assert!(
                took == chunk.len() || s.has_output() || s.should_close(),
                "it={it}: short take with nothing to drain"
            );
        }
    }
}
