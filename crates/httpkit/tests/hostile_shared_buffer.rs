//! The head half of `hdr.buffer`: what `feed` accepts is bounded by `max_head + 1`, both while a
//! head is incomplete and while a response waits to be drained. The body half of the row cannot
//! be tested: the session reads no request body (`docs/evidence-hostile.md`).
#![allow(missing_docs)]

mod hostile_common;

use hostile_common::{small_files, statuses};
use httpkit::{Config, Limits, MemoryFiles, Session};

const CAP: usize = 256 + 1;

fn session() -> Session<MemoryFiles> {
    let limits = Limits {
        max_head: 256,
        ..Limits::default()
    };
    Session::new(
        small_files(),
        Config {
            limits,
            ..Config::default()
        },
    )
}

fn drain(s: &mut Session<MemoryFiles>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 512];
    while s.has_output() {
        let n = s.poll_transmit(&mut buf).unwrap();
        out.extend_from_slice(&buf[..n]);
    }
    out
}

#[test]
fn hdr_buffer_one_feed_takes_at_most_the_cap() {
    let mut s = session();
    let flood = vec![b'a'; 1 << 20];
    assert_eq!(s.feed(&flood), CAP);
    assert!(s.should_close() || s.has_output());
}

#[test]
fn hdr_buffer_behind_an_unread_response_at_most_the_cap_is_held() {
    let mut s = session();
    let request = b"GET /x HTTP/1.1\r\nHost: h\r\n\r\n";
    assert_eq!(s.feed(request), request.len());
    assert!(s.has_output());
    let flood = request.repeat(10_000);
    let mut held = 0;
    for _ in 0..1000 {
        held += s.feed(&flood[held..]);
    }
    assert_eq!(held, CAP, "the caller is told to drain output first");
    assert_eq!(s.feed(&flood[held..]), 0);
    // Draining answers the first request and every whole one that was held, and makes room.
    let whole = CAP / request.len();
    assert_eq!(statuses(&drain(&mut s)), vec![200; 1 + whole]);
    assert!(s.feed(&flood[held..]) > 0);
}

#[test]
fn hdr_buffer_an_incomplete_head_is_refused_once_the_cap_is_reached() {
    let mut s = session();
    let mut head = b"GET /x HTTP/1.1\r\nHost: h\r\n".to_vec();
    head.extend(b"a:b\r\n".repeat(1000));
    let mut taken = 0;
    for b in &head {
        assert_eq!(s.feed(&[*b]), 1);
        taken += 1;
        if s.has_output() {
            break;
        }
    }
    assert_eq!(taken, CAP);
    assert_eq!(statuses(&drain(&mut s)), [431]);
}
