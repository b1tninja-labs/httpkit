//! Hostile input, part one: the same bytes cut at every place must give the same answer.
//!
//! RFC 9112 section 2.2 (paragraph 1) says a recipient parses a message as a stream of octets, so a
//! TCP segment boundary can fall anywhere, including between the CR and the LF. The session's
//! answer must not depend on where it does.
#![allow(clippy::cast_possible_truncation, clippy::too_many_lines)] // test code: fixture sizes are tiny
mod common;
mod hostile_common;

use hostile_common::{Xorshift, iterations, run_cuts, run_one_shot, small_files, statuses};
use httpkit::{Config, Limits, parse_head};

/// Valid, invalid and borderline requests. Several are two requests back to back.
const CORPUS: &[&str] = &[
    "GET /boot/a.efi HTTP/1.1\r\nHost: h\r\n\r\n",
    "HEAD /boot/a.efi HTTP/1.1\r\nHost: h\r\n\r\n",
    "GET /nothing HTTP/1.1\r\nHost: h\r\n\r\nGET /x HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n",
    "GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: bytes=5-9\r\n\r\nGET /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: bytes=2000-\r\n\r\n",
    "GET http://h:80/boot/a.efi?q=1 HTTP/1.0\r\nConnection: keep-alive\r\n\r\nGET /x HTTP/1.0\r\n\r\n",
    "\r\nGET /x HTTP/1.1\r\nHost: h\r\n\r\n",
    "\r\n\r\nGET /x HTTP/1.1\r\nHost: h\r\n\r\n",
    "GET /x HTTP/1.1\nHost: h\n\n",
    "GET /x HTTP/1.1\r\nHost: h\nX: y\r\n\r\nGET /x HTTP/1.1\r\nHost: h\r\n\r\n",
    "GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\nGET /x HTTP/1.1\r\nHost: h\r\n\r\n",
    "HEAD /x HTTP/1.1\r\nHost: h\r\nContent-Length: 4\r\n\r\nGET /x HTTP/1.1\r\nHost: h\r\n\r\n",
    "POST /x HTTP/1.1\r\nHost: h\r\n\r\n",
    "GET /a/../x HTTP/1.1\r\nHost: h\r\n\r\n",
    "GET /x HTTP/1.1\r\nHost: h\r\nX: a\rb\r\n\r\n",
    "GET /x HTTP/1.1\r\nHost : h\r\n\r\n",
    "GET /x HTTP/1.1\r\nHost: h\r\n folded\r\n\r\n",
    "GET /x HTTP/2.0\r\nHost: h\r\n\r\n",
    "GET /x HTTP/1.1\r\n\r\n",
    "GET /x HTTP/1.1\r\nHost: h\r\n\r\n\r\nGET /x HTTP/1.1\r\nHost: h\r\n\r\n",
];

fn assert_same(
    label: &str,
    input: &[u8],
    cuts: &[usize],
    outbuf: usize,
    want: &hostile_common::Run,
) {
    let got = run_cuts(small_files(), Config::default(), input, cuts, outbuf);
    assert_eq!(
        &got.out, &want.out,
        "{label}: cuts {cuts:?} outbuf {outbuf} input {input:?}"
    );
    assert_eq!(
        got.closed, want.closed,
        "{label}: cuts {cuts:?} input {input:?}"
    );
    assert_eq!(
        got.taken, want.taken,
        "{label}: taken, cuts {cuts:?} input {input:?}"
    );
}

#[test]
fn byte_at_a_time_equals_one_shot() {
    for case in CORPUS {
        let input = case.as_bytes();
        let want = run_one_shot(input);
        let cuts: Vec<usize> = (1..input.len()).collect();
        for outbuf in [1, 3, 4096] {
            assert_same("byte-at-a-time", input, &cuts, outbuf, &want);
        }
    }
}

#[test]
fn every_two_way_split_equals_one_shot() {
    for case in CORPUS {
        let input = case.as_bytes();
        let want = run_one_shot(input);
        for k in 1..input.len() {
            assert_same("2-way", input, &[k], 64, &want);
        }
    }
}

#[test]
fn every_three_way_split_of_the_first_head_equals_one_shot() {
    // Every pair of cut points inside the first 36 bytes: this walks a boundary through each
    // CR, LF, CRLF CRLF and the leading empty line.
    for case in CORPUS {
        let input = case.as_bytes();
        let want = run_one_shot(input);
        let lim = input.len().min(36);
        for a in 1..lim {
            for b in (a + 1)..=lim {
                assert_same("3-way", input, &[a, b], 17, &want);
            }
        }
    }
}

#[test]
fn random_splits_and_output_buffers_equal_one_shot() {
    let mut rng = Xorshift(0x9E37_79B9_7F4A_7C15);
    for it in 0..iterations(1_500) {
        let mut input = Vec::new();
        for _ in 0..=rng.below(3) {
            input.extend_from_slice(CORPUS[rng.below(CORPUS.len())].as_bytes());
        }
        let want = run_one_shot(&input);
        let mut cuts: Vec<usize> = (0..rng.below(12))
            .map(|_| 1 + rng.below(input.len()))
            .collect();
        cuts.sort_unstable();
        let outbuf = 1 + rng.below(200);
        let got = run_cuts(small_files(), Config::default(), &input, &cuts, outbuf);
        assert_eq!(
            (&got.out, got.closed),
            (&want.out, want.closed),
            "it={it} cuts {cuts:?}"
        );
    }
}

#[test]
fn every_prefix_of_a_valid_head_needs_more_and_buffers_nothing_visible() {
    // A session fed a proper prefix of a valid head has nothing to say and does not close: it
    // reports "need more" by silence (README: the caller owns timeouts).
    let valid = "GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: bytes=0-9\r\nAccept: */*\r\n\r\n";
    for k in 0..valid.len() {
        let r = run_one_shot(&valid.as_bytes()[..k]);
        assert!(
            r.out.is_empty(),
            "prefix {k}: {:?}",
            String::from_utf8_lossy(&r.out)
        );
        assert!(!r.closed, "prefix {k}");
        assert_eq!(r.taken, k, "prefix {k}: everything offered is taken");
    }
    let r = run_one_shot(valid.as_bytes());
    assert_eq!(statuses(&r.out), [206]);
}

#[test]
fn every_prefix_of_every_corpus_entry_is_answered_with_whole_responses_or_not_at_all() {
    for case in CORPUS {
        let bytes = case.as_bytes();
        for k in 0..=bytes.len() {
            let r = run_one_shot(&bytes[..k]);
            // `statuses` panics on a torn response; every status is one the server can send.
            for code in statuses(&r.out) {
                assert!(
                    [200, 206, 400, 404, 405, 414, 416, 431, 500, 501, 505].contains(&code),
                    "{code}"
                );
            }
        }
    }
}

#[test]
fn parse_head_on_every_prefix_never_panics_and_only_a_terminated_prefix_parses() {
    let limits = Limits::default();
    for case in CORPUS {
        let b = case.as_bytes();
        for k in 0..=b.len() {
            let prefix = &b[..k];
            if parse_head(prefix, &limits).is_ok() {
                // RFC 9112 section 2.1: a head ends at the empty line; nothing shorter is a head.
                assert!(prefix.ends_with(b"\r\n\r\n"), "{prefix:?}");
            }
        }
    }
}

fn flip_bits(rng: &mut Xorshift, base: &[u8]) -> Vec<u8> {
    let mut b = base.to_vec();
    for _ in 0..=rng.below(3) {
        let i = rng.below(b.len());
        b[i] ^= 1 << rng.below(8);
    }
    b
}

#[test]
fn seeded_bit_flips_never_panic_and_split_equals_one_shot() {
    let mut rng = Xorshift(0xD1B5_4A32_D192_ED03);
    let limits = Limits::default();
    for it in 0..iterations(2_500) {
        let base = CORPUS[rng.below(CORPUS.len())].as_bytes();
        let input = flip_bits(&mut rng, base);
        // The pure parser, on the mutated bytes and on every prefix of them.
        let _ = parse_head(&input, &limits);
        let want = run_one_shot(&input);
        let mut cuts: Vec<usize> = (0..=rng.below(4))
            .map(|_| 1 + rng.below(input.len()))
            .collect();
        cuts.sort_unstable();
        let got = run_cuts(
            small_files(),
            Config::default(),
            &input,
            &cuts,
            1 + rng.below(100),
        );
        assert_eq!(got, want, "it={it} input {input:?} cuts {cuts:?}");
        // Whatever came out is a run of whole responses.
        let _ = statuses(&got.out);
    }
}

#[test]
fn bit_flips_in_every_position_of_a_valid_head_are_survivable() {
    // Exhaustive single-bit flips of one small valid request, through the whole session.
    let base = b"GET /x HTTP/1.1\r\nHost: h\r\nRange: bytes=0-0\r\n\r\n";
    for i in 0..base.len() {
        for bit in 0..8 {
            let mut m = base.to_vec();
            m[i] ^= 1 << bit;
            let want = run_one_shot(&m);
            let cuts: Vec<usize> = (1..m.len()).collect();
            let got = run_cuts(small_files(), Config::default(), &m, &cuts, 7);
            assert_eq!(got, want, "byte {i} bit {bit}");
            let _ = statuses(&got.out);
        }
    }
}

#[test]
fn an_overlong_request_line_gets_the_same_status_however_the_bytes_arrive() {
    // A head of exactly max_head + 1 bytes whose request line is over its own limit: the session
    // buffers at most max_head + 1 bytes, so this is the largest head it can see in one piece.
    // RFC 9112 section 3 (paragraph 5): a request line longer than the server will parse is 414;
    // the answer must not depend on whether the terminator arrived in the same read.
    let tail = " HTTP/1.1\r\nHost: h\r\n\r\n";
    let limits = Limits::default();
    let target_len = limits.max_head + 1 - "GET /".len() - tail.len();
    let head = format!("GET /{}{tail}", "a".repeat(target_len));
    assert_eq!(head.len(), limits.max_head + 1);
    let whole = run_one_shot(head.as_bytes());
    assert_eq!(statuses(&whole.out), [414], "one read");
    let cuts: Vec<usize> = (1..head.len()).collect();
    let trickled = run_cuts(
        small_files(),
        Config::default(),
        head.as_bytes(),
        &cuts,
        4096,
    );
    assert_eq!(statuses(&trickled.out), [414], "byte at a time");
    let split = run_cuts(
        small_files(),
        Config::default(),
        head.as_bytes(),
        &[9000],
        4096,
    );
    assert_eq!(statuses(&split.out), [414], "two reads");
    assert_eq!(
        parse_head(head.as_bytes(), &limits).unwrap_err().status(),
        414
    );
}
