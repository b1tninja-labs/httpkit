//! Hostile input, part three: `Range` abuse (RFC 9110 sections 14.1.2, 14.2 and 15.5.17).
//!
//! The server answers one satisfiable range with 206, one unsatisfiable range with 416 and ignores
//! everything else (section 14.2 paragraph 3 lets a server ignore `Range`). It must never panic,
//! never overflow, never answer a body whose length differs from its `Content-Length`, and never
//! answer with more than the file.
#![allow(clippy::cast_possible_truncation, clippy::too_many_lines)] // test code: fixture sizes are tiny
mod common;
mod hostile_common;

use common::{A_EFI_LEN, parse_responses, pattern};
use hostile_common::{Xorshift, iterations, run_one_shot};
use httpkit::{FileProvider, RangeOutcome, SafePath, evaluate_range};
use std::io;

fn get_range(range: &str) -> common::Resp {
    let input = format!("GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: {range}\r\n\r\n");
    let r = run_one_shot(input.as_bytes());
    let mut v = parse_responses(&r.out, &[]);
    assert_eq!(v.len(), 1, "{range}");
    v.remove(0)
}

/// Range header, expected status, expected inclusive slice.
type Case = (String, u16, Option<(usize, usize)>);

#[test]
fn overflow_and_reversed_values_through_the_session() {
    let all = pattern(A_EFI_LEN);
    let last = A_EFI_LEN - 1;
    let big = "18446744073709551616"; // u64::MAX + 1
    let huge = "99999999999999999999999999999999999999999999";
    // (range, expected status, expected inclusive slice)
    let cases: Vec<Case> = vec![
        // A last-pos beyond the length is the remainder (section 14.1.2 paragraph 6).
        (format!("bytes=0-{big}"), 206, Some((0, last))),
        (format!("bytes=5-{huge}"), 206, Some((5, last))),
        ("bytes=0-18446744073709551615".into(), 206, Some((0, last))),
        // A suffix longer than the file is the whole file (paragraph 7).
        (format!("bytes=-{big}"), 206, Some((0, last))),
        (format!("bytes=-{huge}"), 206, Some((0, last))),
        // A first-pos beyond the length is unsatisfiable (paragraph 11).
        (format!("bytes={big}-"), 416, None),
        (format!("bytes={huge}-"), 416, None),
        (format!("bytes={huge}-{huge}"), 416, None),
        ("bytes=1000-".into(), 416, None),
        ("bytes=1000-1000".into(), 416, None),
        ("bytes=-0".into(), 416, None),
        // The last byte, and one past it.
        ("bytes=999-999".into(), 206, Some((last, last))),
        ("bytes=999-".into(), 206, Some((last, last))),
        ("bytes=-1".into(), 206, Some((last, last))),
        // last-pos below first-pos is an invalid spec and is ignored (section 14.1.1).
        ("bytes=10-5".into(), 200, None),
        ("bytes=1-0".into(), 200, None),
        ("bytes=999-0".into(), 200, None),
        // Several ranges: ignored, never a multipart body.
        ("bytes=0-0,1-1".into(), 200, None),
        ("bytes=0-10,5-15".into(), 200, None),
        ("bytes=0-,0-".into(), 200, None),
        ("bytes=0-0,-1".into(), 200, None),
        ("bytes=0-0,".into(), 200, None),
        ("bytes=,0-0".into(), 200, None),
        ("bytes=,".into(), 200, None),
        // Malformed.
        ("bytes=".into(), 200, None),
        ("bytes".into(), 200, None),
        ("bytes=-".into(), 200, None),
        ("bytes=--1".into(), 200, None),
        ("bytes=1--1".into(), 200, None),
        ("bytes=-1-".into(), 200, None),
        ("bytes=+1-2".into(), 200, None),
        ("bytes=0x1-2".into(), 200, None),
        ("bytes=1e2-".into(), 200, None),
        ("bytes=1 -2".into(), 200, None),
        ("bytes=1- 2".into(), 200, None),
        ("bytes=a-b".into(), 200, None),
        ("bytes=0-0-0".into(), 200, None),
        ("=0-1".into(), 200, None),
        ("0-1".into(), 200, None),
        ("bytes 0-1".into(), 200, None),
        ("bytes:0-1".into(), 200, None),
        ("bytes==0-1".into(), 200, None),
        ("items=0-1".into(), 200, None),
        (String::new(), 200, None),
        // Unit is case-insensitive (section 14.1 paragraph 3 range units are tokens compared that way).
        ("BYTES=0-1".into(), 206, Some((0, 1))),
        ("bytes=0-1 ".into(), 206, Some((0, 1))),
    ];
    for (range, status, slice) in cases {
        let r = get_range(&range);
        assert_eq!(r.status, status, "{range}");
        match slice {
            Some((s, e)) => {
                assert_eq!(r.body, all[s..=e], "{range}");
                assert_eq!(
                    r.header("Content-Range"),
                    Some(format!("bytes {s}-{e}/{A_EFI_LEN}").as_str()),
                    "{range}"
                );
                assert_eq!(
                    r.header("Content-Length"),
                    Some((e - s + 1).to_string().as_str())
                );
            }
            None if status == 200 => {
                assert_eq!(r.body, all, "{range}");
                assert_eq!(r.header("Content-Range"), None, "{range}");
                assert_ne!(
                    r.header("Content-Type").map(|t| t.starts_with("multipart")),
                    Some(true)
                );
            }
            None => {
                assert_eq!(
                    r.header("Content-Range"),
                    Some(format!("bytes */{A_EFI_LEN}").as_str())
                );
                assert_eq!(
                    r.header("Connection"),
                    None,
                    "416 keeps the connection: {range}"
                );
            }
        }
    }
}

#[test]
fn many_ranges_in_one_header_are_ignored_in_bounded_work() {
    // The longest value a field line can carry: thousands of overlapping ranges.
    let one = "0-0,";
    let mut v = String::from("bytes=");
    while v.len() + one.len() < 8000 {
        v.push_str(one);
    }
    v.push_str("0-0");
    let r = get_range(&v);
    assert_eq!(r.status, 200);
    assert_eq!(r.body, pattern(A_EFI_LEN));
    // The same split over 64 field lines is ignored too (two Range lines are ignored, section 14.2).
    let mut input = String::from("GET /boot/a.efi HTTP/1.1\r\nHost: h\r\n");
    for _ in 0..60 {
        input.push_str("Range: bytes=0-0\r\n");
    }
    input.push_str("\r\n");
    let out = run_one_shot(input.as_bytes());
    let rs = parse_responses(&out.out, &[]);
    assert_eq!((rs[0].status, rs[0].body.len()), (200, A_EFI_LEN));
}

#[test]
fn range_is_ignored_where_a_validator_or_method_forbids_it() {
    // If-Range with any value: no validator is ever issued, so it cannot match (RFC 9110 13.1.5).
    for ir in ["\"x\"", "W/\"x\"", "Wed, 21 Oct 2015 07:28:00 GMT", ""] {
        let input = format!(
            "GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: bytes=0-0\r\nIf-Range: {ir}\r\n\r\n"
        );
        let r = run_one_shot(input.as_bytes());
        let rs = parse_responses(&r.out, &[]);
        assert_eq!(
            (rs[0].status, rs[0].body.len()),
            (200, A_EFI_LEN),
            "If-Range {ir:?}"
        );
    }
    // HEAD ignores Range; the head says 200 with the full length.
    let r = run_one_shot(b"HEAD /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: bytes=0-0\r\n\r\n");
    let rs = parse_responses(&r.out, &[true]);
    assert_eq!(rs[0].status, 200);
    assert_eq!(rs[0].header("Content-Length"), Some("1000"));
    // A range on a missing file is a 404, on an empty file the whole (empty) body with 200.
    let r = run_one_shot(b"GET /nope HTTP/1.1\r\nHost: h\r\nRange: bytes=0-0\r\n\r\n");
    assert_eq!(parse_responses(&r.out, &[])[0].status, 404);
    let r = run_one_shot(b"GET /empty.bin HTTP/1.1\r\nHost: h\r\nRange: bytes=-1\r\n\r\n");
    let rs = parse_responses(&r.out, &[]);
    assert_eq!((rs[0].status, rs[0].body.len()), (200, 0));
}

#[test]
fn range_request_closes_exactly_like_a_plain_one() {
    let r = run_one_shot(
        b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: bytes=0-1\r\nConnection: close\r\n\r\nGET /x HTTP/1.1\r\nHost: h\r\n\r\n",
    );
    assert!(r.closed);
    assert_eq!(parse_responses(&r.out, &[]).len(), 1);
    let r = run_one_shot(
        b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: bytes=5000-\r\nConnection: close\r\n\r\nGET /x HTTP/1.1\r\nHost: h\r\n\r\n",
    );
    assert!(r.closed, "416 with Connection: close closes");
    assert_eq!(parse_responses(&r.out, &[]).len(), 1);
}

/// A file of `u64::MAX` bytes whose content at offset `o` is `o as u8`; nothing is stored.
struct Endless;

impl FileProvider for Endless {
    fn file_len(&self, _path: &SafePath) -> io::Result<Option<u64>> {
        Ok(Some(u64::MAX))
    }

    fn read_at(&self, _path: &SafePath, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        for (i, b) in buf.iter_mut().enumerate() {
            *b = offset.wrapping_add(i as u64) as u8;
        }
        Ok(buf.len())
    }
}

#[test]
fn a_file_of_u64_max_bytes_does_not_overflow_or_allocate() {
    use httpkit::{Config, Session};
    let run = |range: &str, pull: usize| {
        let mut s = Session::new(Endless, Config::default());
        s.feed(format!("GET /f HTTP/1.1\r\nHost: h\r\nRange: {range}\r\n\r\n").as_bytes());
        let mut out = Vec::new();
        let mut buf = [0u8; 1024];
        while out.len() < pull && s.has_output() {
            let n = s.poll_transmit(&mut buf).unwrap();
            out.extend_from_slice(&buf[..n]);
        }
        out
    };
    let text = |v: &[u8]| String::from_utf8_lossy(v).into_owned();
    let o = run("bytes=-1", 100_000);
    let t = text(&o);
    assert!(t.starts_with("HTTP/1.1 206 "), "{t}");
    assert!(t.contains(
        "Content-Range: bytes 18446744073709551614-18446744073709551614/18446744073709551615"
    ));
    assert!(t.contains("Content-Length: 1\r\n"));
    assert_eq!(
        *o.last().unwrap(),
        0xFE,
        "the last byte of the file is offset MAX-1"
    );
    let o = run("bytes=18446744073709551614-", 100_000);
    assert!(text(&o).starts_with("HTTP/1.1 206 "));
    let o = run("bytes=18446744073709551615-", 100_000);
    assert!(
        text(&o).starts_with("HTTP/1.1 416 "),
        "first-pos == length is unsatisfiable"
    );
    // Without a range the head promises MAX bytes; pulling a few KiB works and stops at the buffer.
    let o = run("bytes=0-0,1-1", 5_000);
    let t = text(&o[..200.min(o.len())]);
    assert!(
        t.starts_with("HTTP/1.1 200 ") && t.contains("Content-Length: 18446744073709551615"),
        "{t}"
    );
    assert!(o.len() >= 5_000);
}

#[test]
fn evaluator_never_panics_and_partial_is_always_inside_the_file() {
    let mut rng = Xorshift(0x1234_5678_9ABC_DEF1);
    let alphabet: &[u8] = b"0123456789-,= bytesBYTES\t\x00\xff+x";
    let lens = [
        0u64,
        1,
        2,
        10,
        255,
        256,
        65_535,
        u64::from(u32::MAX),
        u64::MAX - 1,
        u64::MAX,
    ];
    for it in 0..iterations(60_000) {
        let n = rng.below(24);
        let mut s: Vec<u8> = (0..n)
            .map(|_| alphabet[rng.below(alphabet.len())])
            .collect();
        if rng.below(2) == 0 {
            let mut p = b"bytes=".to_vec();
            p.extend_from_slice(&s);
            s = p;
        }
        let Ok(text) = String::from_utf8(s) else {
            continue;
        };
        let len = lens[rng.below(lens.len())];
        match evaluate_range(Some(&text), len) {
            RangeOutcome::Partial { start, end } => {
                assert!(
                    start <= end && end < len,
                    "it={it} {text:?} len={len}: {start}-{end}"
                );
            }
            RangeOutcome::Full | RangeOutcome::Unsatisfiable => {}
        }
    }
}

#[test]
fn evaluator_agrees_with_a_reference_model_on_well_formed_single_ranges() {
    let mut rng = Xorshift(0x0DDB_A11D_EADB_EEF1);
    for it in 0..iterations(60_000) {
        let len = 1 + rng.below(300) as u64;
        let a = rng.below(400) as u64;
        let b = rng.below(400) as u64;
        let (spec, want) = match rng.below(3) {
            0 => (
                format!("bytes={a}-{b}"),
                if b < a {
                    RangeOutcome::Full
                } else if a >= len {
                    RangeOutcome::Unsatisfiable
                } else {
                    RangeOutcome::Partial {
                        start: a,
                        end: b.min(len - 1),
                    }
                },
            ),
            1 => (
                format!("bytes={a}-"),
                if a >= len {
                    RangeOutcome::Unsatisfiable
                } else {
                    RangeOutcome::Partial {
                        start: a,
                        end: len - 1,
                    }
                },
            ),
            _ => (
                format!("bytes=-{a}"),
                if a == 0 {
                    RangeOutcome::Unsatisfiable
                } else {
                    RangeOutcome::Partial {
                        start: len.saturating_sub(a),
                        end: len - 1,
                    }
                },
            ),
        };
        assert_eq!(
            evaluate_range(Some(&spec), len),
            want,
            "it={it} {spec} len={len}"
        );
    }
}
