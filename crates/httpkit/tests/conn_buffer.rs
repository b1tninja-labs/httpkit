//! `hdr.buffer`: input held is bounded while a head is incomplete and, by the body window, while
//! content streams (RFC 9110 section 17.5 paragraph 1). The head half is also in
//! `hostile_shared_buffer.rs`.
#![allow(missing_docs)]

mod conn_common;

use conn_common::{S, draining, feed_all, files, statuses};
use httpkit::{BodyPolicy, ChunkedLimits, Config, Limits, Session};

const WAITING: &[u8] = b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nContent-Length: 1000\r\n\
    Expect: 100-continue\r\n\r\n";

/// Offers far more than fits, a few times over, with `100 Continue` not yet taken.
fn held(s: &mut S) -> usize {
    let flood = vec![b'x'; 1 << 20];
    let taken: usize = (0..4).map(|_| s.feed(&flood)).sum();
    assert!(s.has_output(), "a short count comes with output to take");
    taken
}

#[test]
fn hdr_buffer_behind_100_continue_the_body_window_bounds_what_is_held() {
    let mut s = draining();
    s.set_body_window(16);
    feed_all(&mut s, WAITING);
    assert_eq!(held(&mut s), 16);
    assert_eq!(s.feed(b"x"), 0);
    // Taking the output makes room.
    assert_eq!(statuses(&mut s), [100]);
    assert_eq!(s.feed(&[b'x'; 100]), 16);
}

#[test]
fn hdr_buffer_the_default_body_window_is_the_head_cap() {
    let limits = Limits {
        max_head: 256,
        ..Limits::default()
    };
    let cfg = Config {
        limits,
        ..Config::default()
    };
    let mut s = Session::new(files(), cfg);
    s.set_body_policy(BodyPolicy::Drain(ChunkedLimits::default()));
    feed_all(&mut s, WAITING);
    assert_eq!(held(&mut s), 257);
}

#[test]
fn hdr_buffer_content_streams_through_any_window() {
    let chunked = b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n";
    let length = b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nContent-Length: 29\r\n\r\n";
    let body = b"5;e=\"q\"\r\nhello\r\n0\r\nX-T: v\r\n\r\n";
    assert_eq!(body.len(), 29);
    for window in [0, 1, 2, 7] {
        for head in [&chunked[..], length] {
            let mut s = draining();
            s.set_body_window(window);
            // The head is not under the body window.
            feed_all(&mut s, head);
            let mut rest = &body[..];
            while !rest.is_empty() {
                let n = s.feed(rest);
                assert!((1..=window.max(1)).contains(&n), "{window}: {n}");
                rest = &rest[n..];
            }
            assert_eq!(statuses(&mut s), [200], "{window}");
        }
    }
}

#[test]
fn hdr_buffer_the_window_ends_with_the_content() {
    let mut s = draining();
    s.set_body_window(1);
    feed_all(
        &mut s,
        b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nContent-Length: 1\r\n\r\n",
    );
    feed_all(&mut s, b"x");
    feed_all(&mut s, b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\n\r\n");
    assert_eq!(statuses(&mut s), [200, 200]);
}
