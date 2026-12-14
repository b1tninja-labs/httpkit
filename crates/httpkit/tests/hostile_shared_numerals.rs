//! `hdr.numerals` and `hostile.alloc`: every numeral read from a peer at and past its width, and
//! huge in-range numbers in tiny inputs, which would abort the process if they sized an
//! allocation.
#![allow(missing_docs)]

mod hostile_common;

use std::io;

use hostile_common::{run_one_shot, statuses};
use httpkit::request::parse_authority;
use httpkit::{
    ChunkedDecoder, ChunkedError, ChunkedLimits, Config, FileProvider, Limits, ParseError,
    Progress, RangeOutcome, SafePath, Session, evaluate_range, parse_head,
};

/// An allocation of this many octets cannot succeed on any machine that runs the tests.
const HUGE: u64 = 1 << 62;
/// 2^64: a parser that wraps reads it as zero.
const TWO_64: u128 = 1 << 64;

/// `Content-Length` is read into a `u64` and saturates; anything but zero is refused. A wrapping
/// parser would read 2^64 as 0 and serve the request with 200.
#[test]
fn hdr_numerals_content_length_never_wraps() {
    let head = |v: &str| format!("GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: {v}\r\n\r\n");
    let over = [
        "1".to_owned(),
        u64::MAX.to_string(),
        TWO_64.to_string(),
        format!("000{TWO_64}"),
        (TWO_64 * 1000).to_string(),
        (TWO_64 + 0x8000_0000).to_string(),
        "340282366920938463463374607431768211456".to_owned(),
        "9".repeat(4000),
    ];
    for v in &over {
        assert_eq!(
            parse_head(head(v).as_bytes(), &Limits::default()),
            Err(ParseError::BodyNotSupported),
            "{v:.40}"
        );
        assert_eq!(statuses(&run_one_shot(head(v).as_bytes()).out), [400]);
    }
    let zero = "0".repeat(4000);
    assert!(parse_head(head(&zero).as_bytes(), &Limits::default()).is_ok());
}

/// A chunk size is read into a `u64` with checked arithmetic; past the width it is an error.
#[test]
fn hdr_numerals_chunk_size_past_u64_is_an_error() {
    let unlimited = ChunkedLimits {
        max_body: u64::MAX,
        ..ChunkedLimits::default()
    };
    for v in [TWO_64, TWO_64 + 5, TWO_64 * 16, u128::MAX] {
        let mut d = ChunkedDecoder::new(unlimited);
        let line = format!("{v:x}\r\n");
        assert_eq!(
            d.feed(line.as_bytes(), &mut Vec::new()),
            Err(ChunkedError::ChunkSizeOverflow),
            "{v:x}"
        );
    }
    let mut d = ChunkedDecoder::new(unlimited);
    let line = format!("{:x}\r\n", u64::MAX);
    assert_eq!(
        d.feed(line.as_bytes(), &mut Vec::new()),
        Ok((line.len(), Progress::NeedMore))
    );
}

/// A port is a `u16` of at most five digits; past it is `BadHost`, never a smaller port.
#[test]
fn hdr_numerals_port_is_u16() {
    assert_eq!(parse_authority("h:65535").unwrap().port, Some(65535));
    assert_eq!(parse_authority("h:00080").unwrap().port, Some(80));
    for p in ["65536", "65616", "99999", "000080", "4294967376", "-1"] {
        assert_eq!(
            parse_authority(&format!("h:{p}")),
            Err(ParseError::BadHost),
            "{p}"
        );
        let head = format!("GET /x HTTP/1.1\r\nHost: h:{p}\r\n\r\n");
        assert_eq!(statuses(&run_one_shot(head.as_bytes()).out), [400], "{p}");
    }
}

/// A range position is a `u64` that saturates. A wrapping parser would read 2^64+3 as 3.
#[test]
fn hdr_numerals_range_positions_saturate() {
    let len = 1000;
    let all = RangeOutcome::Partial { start: 0, end: 999 };
    for past in [TWO_64, TWO_64 + 3, TWO_64 * 10, u128::MAX] {
        let ev = |v: String| evaluate_range(Some(&v), len);
        assert_eq!(
            ev(format!("bytes={past}-")),
            RangeOutcome::Unsatisfiable,
            "{past}"
        );
        assert_eq!(ev(format!("bytes=0-{past}")), all, "{past}");
        assert_eq!(ev(format!("bytes=-{past}")), all, "{past}");
    }
}

/// `hostile.alloc`, the chunk size: an accepted huge size costs only what has arrived.
#[test]
fn hostile_alloc_a_huge_chunk_size_reserves_nothing() {
    let mut d = ChunkedDecoder::new(ChunkedLimits {
        max_body: u64::MAX,
        ..ChunkedLimits::default()
    });
    let mut out = Vec::new();
    let input = format!("{HUGE:x}\r\nabcd");
    assert_eq!(
        d.feed(input.as_bytes(), &mut out),
        Ok((input.len(), Progress::NeedMore))
    );
    assert_eq!(out, b"abcd");
    assert!(out.capacity() < 64, "{}", out.capacity());
}

/// A file of `u64::MAX` octets, nothing stored.
struct Endless;

impl FileProvider for Endless {
    fn file_len(&self, _: &SafePath) -> io::Result<Option<u64>> {
        Ok(Some(u64::MAX))
    }

    fn read_at(&self, _: &SafePath, _: u64, buf: &mut [u8]) -> io::Result<usize> {
        buf.fill(0);
        Ok(buf.len())
    }
}

/// `hostile.alloc`, range positions and the file length: the transfer is sized by the caller's
/// buffer, not by the numbers.
#[test]
fn hostile_alloc_a_huge_range_or_file_is_streamed_through_the_callers_buffer() {
    for range in [
        format!("bytes=0-{HUGE}"),
        format!("bytes=-{HUGE}"),
        format!("bytes={HUGE}-"),
        "bytes=0-0,1-1".to_owned(),
    ] {
        let mut s = Session::new(Endless, Config::default());
        s.feed(format!("GET /f HTTP/1.1\r\nHost: h\r\nRange: {range}\r\n\r\n").as_bytes());
        let mut buf = [0u8; 4096];
        for _ in 0..4 {
            assert_eq!(s.poll_transmit(&mut buf).unwrap(), buf.len(), "{range}");
        }
        assert!(s.has_output());
    }
}

/// `hostile.alloc`, `Content-Length`: refused before anything is sized from it.
#[test]
fn hostile_alloc_a_huge_content_length_is_refused() {
    let head = format!("GET /x HTTP/1.1\r\nHost: h\r\nContent-Length: {HUGE}\r\n\r\n");
    assert_eq!(
        parse_head(head.as_bytes(), &Limits::default()),
        Err(ParseError::BodyNotSupported)
    );
    assert_eq!(statuses(&run_one_shot(head.as_bytes()).out), [400]);
}
