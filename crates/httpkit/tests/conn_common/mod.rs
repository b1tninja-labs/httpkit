//! Helpers for the `conn.*` suites.
#![allow(dead_code, unused_imports, missing_docs)]

use core::time::Duration;

use httpkit::{BodyPolicy, ChunkedLimits, Config, MemoryFiles, Session, Timeouts};

#[path = "../common/mod.rs"]
pub mod common;

pub use common::{Resp, files, get, parse_responses};

pub type S = Session<MemoryFiles>;

pub fn session() -> S {
    Session::new(files(), Config::default())
}

/// A session that reads (and discards) request content.
pub fn draining() -> S {
    let mut s = session();
    s.set_body_policy(BodyPolicy::Drain(ChunkedLimits::default()));
    s
}

/// Every limit off; a test turns on the one it is about.
pub fn no_limits() -> Timeouts {
    let mut t = Timeouts::default();
    t.idle = None;
    t.head = None;
    t.body = None;
    t.write_stall = None;
    t.drain = None;
    t.min_head_rate = 0;
    t.min_body_rate = 0;
    t
}

pub fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

pub fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

pub fn feed_all(s: &mut S, bytes: &[u8]) {
    assert_eq!(s.feed(bytes), bytes.len(), "the input did not fit");
}

/// Takes every pending output byte.
pub fn output(s: &mut S) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 256];
    while s.has_output() {
        let n = s.poll_transmit(&mut buf).unwrap();
        out.extend_from_slice(&buf[..n]);
    }
    out
}

/// The one response pending.
pub fn one(s: &mut S, head: bool) -> Resp {
    let mut all = parse_responses(&output(s), &[head]);
    assert_eq!(all.len(), 1, "{all:?}");
    all.remove(0)
}

pub fn statuses(s: &mut S) -> Vec<u16> {
    parse_responses(&output(s), &[])
        .iter()
        .map(|r| r.status)
        .collect()
}
