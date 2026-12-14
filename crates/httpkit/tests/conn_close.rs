//! `conn.close` and `conn.close-staged` (RFC 9112 section 9.6 paragraphs 6, 7, 9, 10 and 12).
#![allow(missing_docs)]

mod conn_common;

use std::io;

use conn_common::{
    S, draining, feed_all, get, ms, no_limits, one, output, secs, session, statuses,
};
use httpkit::{
    CloseReason, CloseStage, Config, DeadlineKind, FileProvider, SafePath, Session, Timeouts,
};

const CLOSING: &[u8] = b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n";

#[test]
fn conn_close_the_stages_follow_a_closing_response() {
    for request in [CLOSING, b"GET /boot/a.efi HTTP/1.0\r\n\r\n"] {
        let mut s = session();
        assert_eq!(s.close_stage(), CloseStage::Open);
        // A second request behind the closing one is never processed.
        feed_all(&mut s, &[request, &get("/big.wim")].concat());
        assert_eq!(s.close_stage(), CloseStage::Flush);
        assert!(!s.should_close());
        let r = one(&mut s, false);
        assert_eq!((r.status, r.header("connection")), (200, Some("close")));
        assert!(s.should_close());
        assert_eq!(s.close_stage(), CloseStage::HalfClose);
        assert_eq!(s.close_reason(), None);
        feed_all(&mut s, &get("/big.wim"));
        assert_eq!(output(&mut s), b"");
        assert_eq!(s.close_stage(), CloseStage::HalfClose);
        s.peer_closed();
        assert_eq!(s.close_stage(), CloseStage::Close);
    }
}

#[test]
fn conn_close_a_peer_that_closes_first_still_gets_the_last_response() {
    let mut s = session();
    feed_all(&mut s, CLOSING);
    s.peer_closed();
    assert_eq!(s.close_stage(), CloseStage::Flush);
    assert_eq!(statuses(&mut s), [200]);
    assert_eq!(s.close_stage(), CloseStage::Close);
}

#[test]
fn conn_close_a_half_closed_peer_gets_every_request_it_sent_answered() {
    let mut s = session();
    let three = [get("/boot/a.efi"), get("/nope"), get("/empty.bin")].concat();
    feed_all(&mut s, &three);
    s.peer_closed();
    assert_eq!(s.close_stage(), CloseStage::Open);
    assert_eq!(statuses(&mut s), [200, 404, 200]);
    assert!(s.should_close());
    assert_eq!(s.close_stage(), CloseStage::Close);
    assert_eq!(s.close_reason(), None);
}

#[test]
fn conn_close_a_peer_that_closes_between_requests_gets_nothing() {
    for served in [false, true] {
        let mut s = session();
        if served {
            feed_all(&mut s, &get("/boot/a.efi"));
            assert_eq!(statuses(&mut s), [200]);
        }
        s.peer_closed();
        assert_eq!(output(&mut s), b"");
        assert_eq!(s.close_stage(), CloseStage::Close);
        assert_eq!(s.close_reason(), None);
    }
}

#[test]
fn conn_close_a_request_cut_short_by_the_peer_is_400() {
    let cases: [(&[u8], bool); 5] = [
        (b"GET /boot/a.efi HT", false),
        (b"HEAD /boot/a.efi HTTP/1.1\r\nHost: h\r\n", true),
        (
            b"GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\n\r\nab",
            false,
        ),
        (
            b"HEAD /x HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\n\r\nab",
            true,
        ),
        (
            b"GET /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n",
            false,
        ),
    ];
    for (input, head) in cases {
        let mut s = draining();
        feed_all(&mut s, input);
        s.peer_closed();
        assert_eq!(s.close_reason(), Some(CloseReason::IncompleteRequest));
        let r = one(&mut s, head);
        assert_eq!((r.status, r.header("connection")), (400, Some("close")));
        assert_eq!(s.close_stage(), CloseStage::Close);
    }
}

#[test]
fn conn_close_a_peer_that_closes_behind_100_continue_is_told_after_it() {
    let mut s = draining();
    feed_all(
        &mut s,
        b"GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\nExpect: 100-continue\r\n\r\n",
    );
    s.peer_closed();
    assert_eq!(statuses(&mut s), [100, 400]);
    assert_eq!(s.close_stage(), CloseStage::Close);
}

/// A file that is shorter than it said.
struct Short;

impl FileProvider for Short {
    fn file_len(&self, _: &SafePath) -> io::Result<Option<u64>> {
        Ok(Some(10))
    }

    fn read_at(&self, _: &SafePath, _: u64, _: &mut [u8]) -> io::Result<usize> {
        Ok(0)
    }
}

#[test]
fn conn_close_a_provider_that_fails_mid_body_leaves_nothing_to_drain() {
    let mut s = Session::new(Short, Config::default());
    let request = get("/x");
    assert_eq!(s.feed(&request), request.len());
    let mut buf = [0u8; 4096];
    assert!(s.poll_transmit(&mut buf).is_err());
    assert_eq!(s.close_stage(), CloseStage::Close);
}

/// A session half-closed after a response, with `timeouts`.
fn half_closed(timeouts: Timeouts) -> S {
    let mut s = session();
    s.set_timeouts(timeouts);
    feed_all(&mut s, CLOSING);
    assert_eq!(statuses(&mut s), [200]);
    assert_eq!(s.close_stage(), CloseStage::HalfClose);
    s
}

#[test]
fn conn_close_staged_the_drain_is_bounded_in_bytes() {
    let mut t = no_limits();
    t.drain_bytes = 10;
    let mut s = half_closed(t);
    feed_all(&mut s, &[b'a'; 6]);
    feed_all(&mut s, &[b'a'; 4]);
    assert_eq!(
        s.close_stage(),
        CloseStage::HalfClose,
        "the limit is inclusive"
    );
    feed_all(&mut s, b"a");
    assert_eq!(s.close_stage(), CloseStage::Close);
}

#[test]
fn conn_close_staged_the_default_byte_bound_is_64_kib() {
    let mut s = half_closed(Timeouts::default());
    feed_all(&mut s, &vec![b'a'; 64 * 1024]);
    assert_eq!(s.close_stage(), CloseStage::HalfClose);
    feed_all(&mut s, b"a");
    assert_eq!(s.close_stage(), CloseStage::Close);
}

#[test]
fn conn_close_staged_bytes_before_the_half_close_are_not_the_drain() {
    let mut t = no_limits();
    t.drain_bytes = 10;
    let mut s = session();
    s.set_timeouts(t);
    feed_all(&mut s, CLOSING);
    feed_all(&mut s, &[b'a'; 100]);
    assert_eq!(statuses(&mut s), [200]);
    assert_eq!(s.close_stage(), CloseStage::HalfClose);
}

#[test]
fn conn_close_staged_the_drain_is_bounded_in_time_however_much_arrives() {
    let mut t = no_limits();
    t.drain = Some(secs(2));
    let mut s = half_closed(t);
    s.on_time(secs(100));
    let d = s.next_deadline().unwrap();
    assert_eq!((d.kind, d.at), (DeadlineKind::Drain, secs(102)));
    for step in 1..20 {
        feed_all(&mut s, b"more");
        s.on_time(secs(100) + ms(100 * step));
        assert_eq!(s.close_stage(), CloseStage::HalfClose);
    }
    assert_eq!(s.next_deadline().unwrap().at, secs(102));
    s.on_time(secs(102));
    assert_eq!(s.close_stage(), CloseStage::Close);
    assert_eq!(s.next_deadline(), None);
}

#[test]
fn conn_close_staged_no_time_limit_means_no_deadline() {
    let mut s = half_closed(no_limits());
    s.on_time(secs(1));
    assert_eq!(s.next_deadline(), None);
    s.on_time(secs(1_000_000));
    assert_eq!(s.close_stage(), CloseStage::HalfClose);
}
