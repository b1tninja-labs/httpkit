//! The parsers that take a whole value, and the chunked decoder.
#![no_main]

use httpkit::{
    ChunkedDecoder, ChunkedLimits, EntityTag, Limits, evaluate_range, parse_head, parse_http_date,
    request::parse_authority, sanitize_path,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = parse_head(data, &Limits::default());
    let _ = parse_http_date(data);
    let mut out = Vec::new();
    let _ = ChunkedDecoder::new(ChunkedLimits::default()).feed(data, &mut out);
    assert!(out.len() <= data.len());
    if let Ok(text) = core::str::from_utf8(data) {
        let _ = sanitize_path(text);
        let _ = parse_authority(text);
        let _ = evaluate_range(Some(text), 1000);
        let _ = EntityTag::parse(text);
    }
});
