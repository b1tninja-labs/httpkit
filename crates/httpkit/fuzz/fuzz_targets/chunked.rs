//! The chunked decoder and encoder. The first octet chooses the limits, the second the size of
//! the pieces; the rest is a body.
//!
//! The same data, end, error and trailers must come however the body is cut, and what the encoder
//! writes must decode to what it was given.
#![no_main]

mod common;

use common::{Pieces, content_limits};
use httpkit::chunked::Progress;
use httpkit::{
    ChunkedDecoder, ChunkedError, ChunkedLimits, TrailerField, encode_chunk, encode_last_chunk,
};
use libfuzzer_sys::fuzz_target;

#[derive(Debug, PartialEq)]
struct Outcome {
    out: Vec<u8>,
    used: usize,
    end: Result<bool, ChunkedError>,
    finish: Result<(), ChunkedError>,
    decoded: u64,
    trailers: Vec<TrailerField>,
}

fn decode(limits: ChunkedLimits, body: &[u8], sizes: &mut dyn FnMut() -> usize) -> Outcome {
    let mut d = ChunkedDecoder::new(limits);
    let mut out = Vec::new();
    let mut used = 0;
    let mut end = Ok(false);
    let mut pos = 0;
    while pos < body.len() {
        let next = pos.saturating_add(sizes().max(1)).min(body.len());
        match d.feed(&body[pos..next], &mut out) {
            Ok((n, progress)) => {
                used += n;
                if progress == Progress::Done {
                    end = Ok(true);
                    break;
                }
                assert_eq!(n, next - pos);
            }
            Err(e) => {
                // Where in the input the fault is depends on the cut, and is not reported.
                used = 0;
                end = Err(e);
                assert_eq!(d.feed(b"0", &mut out), Err(e), "stays failed");
                break;
            }
        }
        pos = next;
    }
    assert_eq!(d.is_done(), end == Ok(true));
    assert_eq!(d.decoded_len(), out.len() as u64);
    assert!(out.len() as u64 <= limits.max_body);
    assert!(out.len() <= body.len());
    assert!(d.trailers().len() <= limits.max_trailer_fields);
    Outcome {
        out,
        used,
        end,
        finish: d.finish(),
        decoded: d.decoded_len(),
        trailers: d.take_trailers(),
    }
}

fuzz_target!(|data: &[u8]| {
    let [choice, step, body @ ..] = data else {
        return;
    };
    let limits = content_limits(choice & 1 != 0);
    let whole = decode(limits, body, &mut || usize::MAX);
    let mut pieces = Pieces::new(*step);
    assert_eq!(decode(limits, body, &mut || pieces.next()), whole);

    let mut wire = Vec::new();
    let mut pieces = Pieces::new(*step);
    let mut rest = body;
    while !rest.is_empty() {
        let n = pieces.next().min(rest.len());
        let before = wire.len();
        assert_eq!(encode_chunk(&rest[..n], &mut wire), wire.len() - before);
        rest = &rest[n..];
    }
    encode_last_chunk(&mut wire);
    let mut limits = ChunkedLimits::default();
    limits.max_chunk_overhead = usize::MAX;
    let back = decode(limits, &wire, &mut || usize::MAX);
    assert_eq!((back.end, back.used), (Ok(true), wire.len()));
    assert_eq!(back.out, body);
});
