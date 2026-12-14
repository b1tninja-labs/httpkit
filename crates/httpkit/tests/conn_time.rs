//! `conn.timeouts`, `conn.slow` and `hdr.slow`: deadlines as data (RFC 9112 section 9.5, RFC 9110
//! section 15.5.9 and section 17.5 paragraph 1).
#![allow(missing_docs)]

mod conn_common;

use core::time::Duration;

use conn_common::{
    S, draining, feed_all, get, ms, no_limits, one, output, secs, session, statuses,
};
use httpkit::{CloseReason, CloseStage, DeadlineKind, Timeouts};

/// The kind and time of the nearest deadline.
fn next(s: &S) -> Option<(DeadlineKind, Duration)> {
    s.next_deadline().map(|d| (d.kind, d.at))
}

fn with(mut s: S, set: impl FnOnce(&mut Timeouts)) -> S {
    let mut t = no_limits();
    set(&mut t);
    s.set_timeouts(t);
    s
}

const BODY_HEAD: &[u8] = b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nContent-Length: 1000\r\n\r\n";

#[test]
fn conn_timeouts_the_nearest_deadline_names_what_is_waited_for() {
    let mut s = session();
    assert_eq!(next(&s), None, "no time, no deadline");
    s.on_time(secs(100));
    assert_eq!(next(&s), Some((DeadlineKind::Idle, secs(130))));
    feed_all(&mut s, b"GET /boot/a.efi HTTP/1.1\r\n");
    assert_eq!(next(&s), None, "moved on and not told the time since");
    s.on_time(secs(101));
    assert_eq!(s.next_deadline().unwrap().kind, DeadlineKind::Head);
    feed_all(&mut s, b"Host: h\r\n\r\n");
    s.on_time(secs(102));
    assert_eq!(next(&s), Some((DeadlineKind::WriteStall, secs(132))));
    assert_eq!(statuses(&mut s), [200]);
    s.on_time(secs(103));
    assert_eq!(next(&s), Some((DeadlineKind::Idle, secs(133))));
}

#[test]
fn conn_timeouts_the_defaults_are_as_documented() {
    let t = Timeouts::default();
    assert_eq!(t.idle, Some(secs(30)));
    assert_eq!(t.head, Some(secs(10)));
    assert_eq!(t.body, Some(secs(60)));
    assert_eq!(t.write_stall, Some(secs(30)));
    assert_eq!(t.drain, Some(secs(1)));
    assert_eq!(
        (t.drain_bytes, t.min_head_rate, t.min_body_rate),
        (65536, 64, 128)
    );
    assert_eq!(t.rate_grace, secs(5));
}

#[test]
fn conn_timeouts_an_idle_expiry_closes_without_a_response() {
    for served in [false, true] {
        let mut s = with(session(), |t| t.idle = Some(secs(5)));
        if served {
            feed_all(&mut s, &get("/boot/a.efi"));
            assert_eq!(statuses(&mut s), [200]);
        }
        s.on_time(secs(10));
        s.on_time(ms(14_999));
        assert_eq!(s.close_stage(), CloseStage::Open);
        s.on_time(secs(15));
        assert_eq!(output(&mut s), b"");
        assert!(s.should_close());
        // A graceful close (RFC 9112 section 9.5 paragraph 2), itself bounded.
        assert_eq!(s.close_stage(), CloseStage::HalfClose);
        assert_eq!(s.close_reason(), Some(CloseReason::IdleTimeout));
        feed_all(&mut s, &get("/boot/a.efi"));
        assert_eq!(output(&mut s), b"");
    }
}

#[test]
fn conn_timeouts_the_empty_line_before_a_request_does_not_restart_the_idle_count() {
    let mut s = with(session(), |t| t.idle = Some(secs(5)));
    s.on_time(secs(0));
    feed_all(&mut s, b"\r\n");
    s.on_time(secs(4));
    assert_eq!(next(&s), Some((DeadlineKind::Idle, secs(5))));
}

#[test]
fn conn_timeouts_an_incomplete_head_is_408_and_close() {
    let cases: [(&[u8], bool); 2] = [
        (b"GET /boot/a.efi HT", false),
        (b"HEAD /x HTTP/1.1\r\n", true),
    ];
    for (partial, head) in cases {
        let mut s = with(session(), |t| t.head = Some(secs(5)));
        s.set_time(Some(784_111_777));
        feed_all(&mut s, partial);
        s.on_time(secs(0));
        s.on_time(secs(5));
        assert_eq!(s.close_reason(), Some(CloseReason::HeadTimeout));
        let r = one(&mut s, head);
        assert_eq!(r.status, 408);
        assert_eq!(r.header("connection"), Some("close"));
        assert_eq!(r.header("date"), Some("Sun, 06 Nov 1994 08:49:37 GMT"));
        assert_eq!(r.body.is_empty(), head);
        assert_eq!(s.close_stage(), CloseStage::HalfClose);
    }
}

#[test]
fn conn_timeouts_incomplete_content_is_408_and_close() {
    let cases: [(&[u8], bool); 3] = [
        (BODY_HEAD, false),
        (
            b"HEAD /x HTTP/1.1\r\nHost: h\r\nContent-Length: 9\r\n\r\n",
            true,
        ),
        (
            b"GET /x HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n",
            false,
        ),
    ];
    for (request, head) in cases {
        let mut s = with(draining(), |t| t.body = Some(secs(20)));
        feed_all(&mut s, request);
        s.on_time(secs(1));
        assert_eq!(next(&s), Some((DeadlineKind::Body, secs(21))));
        s.on_time(secs(21));
        assert_eq!(s.close_reason(), Some(CloseReason::BodyTimeout));
        let r = one(&mut s, head);
        assert_eq!((r.status, r.header("connection")), (408, Some("close")));
        assert_eq!(s.close_stage(), CloseStage::HalfClose);
    }
}

#[test]
fn conn_timeouts_content_is_waited_for_once_100_continue_is_taken() {
    let mut s = with(draining(), |t| {
        t.body = Some(secs(20));
        t.write_stall = Some(secs(3));
    });
    feed_all(
        &mut s,
        b"GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: 9\r\nExpect: 100-continue\r\n\r\n",
    );
    s.on_time(secs(1));
    assert_eq!(next(&s), Some((DeadlineKind::WriteStall, secs(4))));
    assert_eq!(statuses(&mut s), [100]);
    s.on_time(secs(2));
    assert_eq!(next(&s), Some((DeadlineKind::Body, secs(22))));
}

#[test]
fn conn_timeouts_a_stalled_write_drops_the_connection() {
    let mut s = with(session(), |t| t.write_stall = Some(secs(5)));
    feed_all(&mut s, &get("/big.wim"));
    s.on_time(secs(0));
    let mut one_byte = [0u8; 1];
    // Progress, however small, restarts the count.
    for t in [4, 8, 12] {
        s.on_time(secs(t));
        assert_eq!(s.poll_transmit(&mut one_byte).unwrap(), 1);
        s.on_time(secs(t));
        assert_eq!(next(&s), Some((DeadlineKind::WriteStall, secs(t + 5))));
    }
    // Asking for nothing is not progress.
    s.on_time(secs(14));
    assert_eq!(s.poll_transmit(&mut []).unwrap(), 0);
    s.on_time(secs(16));
    assert_eq!(next(&s), Some((DeadlineKind::WriteStall, secs(17))));
    s.on_time(secs(17));
    assert!(!s.has_output());
    assert!(s.should_close());
    assert_eq!(s.close_stage(), CloseStage::Close);
    assert_eq!(s.close_reason(), Some(CloseReason::WriteStalled));
    assert_eq!(s.poll_transmit(&mut one_byte).unwrap(), 0);
}

#[test]
fn conn_timeouts_a_clock_that_stands_or_goes_back_expires_nothing() {
    let mut s = with(session(), |t| t.idle = Some(secs(5)));
    s.on_time(secs(100));
    s.on_time(secs(1));
    s.on_time(secs(100));
    assert_eq!(s.close_stage(), CloseStage::Open);
    // Near the end of the clock there is no deadline rather than a wrapped one.
    let mut s = with(session(), |t| t.idle = Some(secs(5)));
    s.on_time(Duration::MAX);
    assert_eq!(next(&s), None);
}

#[test]
fn conn_timeouts_one_call_starts_the_count_for_what_follows_it() {
    let mut s = with(session(), |t| {
        t.head = Some(secs(5));
        t.write_stall = Some(secs(7));
    });
    feed_all(&mut s, b"G");
    s.on_time(secs(0));
    s.on_time(secs(5));
    assert_eq!(next(&s), Some((DeadlineKind::WriteStall, secs(12))));
}

#[test]
fn hdr_slow_a_head_not_complete_by_its_deadline_is_408_however_fast_it_trickles() {
    let mut s = session();
    let mut t = Timeouts::default();
    t.head = Some(secs(10));
    t.min_head_rate = 1;
    s.set_timeouts(t);
    feed_all(&mut s, b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\n");
    s.on_time(secs(0));
    // Far faster than the minimum rate, and new field lines do not move the deadline.
    for step in 1..10 {
        feed_all(
            &mut s,
            format!("X-{step}: {}\r\n", "a".repeat(200)).as_bytes(),
        );
        s.on_time(secs(step));
        assert_eq!(next(&s), Some((DeadlineKind::Head, secs(10))));
    }
    s.on_time(secs(10));
    assert_eq!(statuses(&mut s), [408]);
    assert!(s.should_close());
}

#[test]
fn hdr_slow_a_head_complete_in_time_is_served_and_the_next_has_its_own_deadline() {
    let mut s = with(session(), |t| t.head = Some(secs(10)));
    feed_all(&mut s, b"GET /boot/a.efi HTTP/1.1\r\n");
    s.on_time(secs(0));
    // The second head begins behind the first.
    feed_all(&mut s, b"Host: h\r\n\r\nGET /boot/a.efi HT");
    s.on_time(secs(9));
    assert_eq!(statuses(&mut s), [200]);
    s.on_time(secs(50));
    assert_eq!(next(&s), Some((DeadlineKind::Head, secs(60))));
}

/// Sends `bytes` at `per_second`, telling the time each second; returns the second at which the
/// session stopped waiting, if it did.
fn trickle(s: &mut S, bytes: &[u8], per_second: usize) -> Option<u64> {
    s.on_time(secs(0));
    for (t, piece) in (1..).zip(bytes.chunks(per_second)) {
        s.on_time(secs(t));
        if s.has_output() || s.should_close() {
            return Some(t);
        }
        feed_all(s, piece);
        s.on_time(secs(t));
    }
    None
}

#[test]
fn conn_slow_one_byte_a_second_is_cut_off_by_the_minimum_rate() {
    // The defaults: 64 bytes a second after 5 seconds, well before the 10 second deadline. The
    // head is first seen at second 1, so it has until just past second 6.
    let mut s = session();
    let at = trickle(&mut s, &get("/boot/a.efi"), 1);
    assert_eq!(at, Some(7));
    assert_eq!(s.close_reason(), Some(CloseReason::HeadTimeout));
    assert_eq!(statuses(&mut s), [408]);
}

#[test]
fn conn_slow_the_rate_deadline_moves_out_as_bytes_arrive() {
    let rate = |t: &mut Timeouts| {
        t.min_head_rate = 10;
        t.min_body_rate = 10;
        t.rate_grace = secs(2);
    };
    let mut s = with(session(), rate);
    feed_all(&mut s, &[b'G'; 30]);
    s.on_time(secs(100));
    assert_eq!(next(&s), Some((DeadlineKind::Head, secs(105))));
    feed_all(&mut s, &[b'G'; 5]);
    s.on_time(secs(101));
    assert_eq!(next(&s), Some((DeadlineKind::Head, ms(105_500))));
    s.on_time(ms(105_499));
    assert_eq!(s.close_stage(), CloseStage::Open);
    s.on_time(ms(105_500));
    assert_eq!(s.close_reason(), Some(CloseReason::HeadTimeout));
}

#[test]
fn conn_slow_content_is_rated_from_its_own_start_and_for_each_request() {
    let mut s = with(draining(), |t| {
        t.min_body_rate = 10;
        t.rate_grace = secs(2);
    });
    for _ in 0..2 {
        feed_all(&mut s, BODY_HEAD);
        s.on_time(secs(200));
        assert_eq!(next(&s), Some((DeadlineKind::Body, secs(202))));
        feed_all(&mut s, &[b'x'; 20]);
        assert_eq!(next(&s), Some((DeadlineKind::Body, secs(204))));
        feed_all(&mut s, &[b'x'; 980]);
        assert_eq!(statuses(&mut s), [200]);
    }
}

#[test]
fn conn_slow_content_below_the_rate_is_408_and_above_it_survives() {
    for (per_second, ends) in [(1, true), (200, false)] {
        let mut s = draining();
        feed_all(&mut s, BODY_HEAD);
        let at = trickle(&mut s, &[b'x'; 1000], per_second);
        assert_eq!(at.is_some(), ends, "{per_second} B/s: {at:?}");
        assert_eq!(statuses(&mut s), [if ends { 408 } else { 200 }]);
    }
}

#[test]
fn conn_slow_a_zero_rate_turns_the_rule_off() {
    let mut s = with(session(), |t| t.head = Some(secs(100)));
    feed_all(&mut s, b"G");
    s.on_time(secs(0));
    assert_eq!(next(&s), Some((DeadlineKind::Head, secs(100))));
}

#[test]
fn conn_slow_a_peer_that_sends_nothing_is_closed_by_the_idle_deadline() {
    let mut s = session();
    s.on_time(secs(0));
    s.on_time(secs(30));
    assert_eq!(s.close_reason(), Some(CloseReason::IdleTimeout));
    assert_eq!(output(&mut s), b"");
}
