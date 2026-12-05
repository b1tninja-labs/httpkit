//! `resp.chunked`: the response-side chunked encoder (RFC 9112 sections 6.1, 6.3 and 7.1).
mod common;

use common::{SplitMix64, iterations};
use httpkit::{Framing, Version, encode_chunk, encode_last_chunk, framing_for_unknown_length};

/// Decodes a chunked body strictly (the decoder of RFC 9112 section 7.1.3 paragraph 2, without
/// extensions or trailers) so the encoder is checked against a reader, not against itself.
fn decode(mut b: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let eol = b
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or("no size line")?;
        let line = std::str::from_utf8(&b[..eol]).map_err(|e| e.to_string())?;
        if line.is_empty() || !line.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("bad chunk-size {line:?}"));
        }
        let n = usize::from_str_radix(line, 16).map_err(|e| e.to_string())?;
        b = &b[eol + 2..];
        if n == 0 {
            return if b == b"\r\n" {
                Ok(out)
            } else {
                Err(format!("after last-chunk: {b:?}"))
            };
        }
        if b.len() < n + 2 || &b[n..n + 2] != b"\r\n" {
            return Err("chunk-data not followed by CRLF".into());
        }
        out.extend_from_slice(&b[..n]);
        b = &b[n + 2..];
    }
}

/// RFC 9112 section 7.1 paragraph 2: `chunk = chunk-size CRLF chunk-data CRLF`, `chunk-size =
/// 1*HEXDIG`; lowercase hex, no leading zeros, CRLF in both places.
#[test]
fn chunk_framing_is_size_crlf_data_crlf() {
    let mut o = Vec::new();
    assert_eq!(encode_chunk(b"hello", &mut o), 10);
    assert_eq!(o, b"5\r\nhello\r\n");
    o.clear();
    assert_eq!(encode_chunk(b"a", &mut o), 6);
    assert_eq!(o, b"1\r\na\r\n");
    o.clear();
    for (n, hex) in [
        (10, "a"),
        (15, "f"),
        (16, "10"),
        (255, "ff"),
        (256, "100"),
        (4095, "fff"),
        (4096, "1000"),
        (65_535, "ffff"),
    ] {
        let data = vec![0xAB; n];
        let w = encode_chunk(&data, &mut o);
        assert_eq!(w, hex.len() + 2 + n + 2);
        assert_eq!(&o[..hex.len() + 2], format!("{hex}\r\n").as_bytes());
        assert_eq!(&o[hex.len() + 2..hex.len() + 2 + n], &data[..]);
        assert_eq!(&o[o.len() - 2..], b"\r\n");
        assert_eq!(o.len(), w);
        o.clear();
    }
    // appends, never overwrites
    let mut o = b"head".to_vec();
    // the return value counts only what this call appended, not what was already there
    assert_eq!(encode_chunk(b"xy", &mut o), 7);
    assert_eq!(o, b"head2\r\nxy\r\n");
}

/// RFC 9112 section 7.1 paragraph 2 (`last-chunk`, no `chunk-ext`, empty `trailer-section`, final
/// CRLF) and paragraph 3: the body ends with `0\r\n\r\n`.
#[test]
fn last_chunk_is_zero_crlf_crlf() {
    let mut o = Vec::new();
    assert_eq!(encode_last_chunk(&mut o), 5);
    assert_eq!(o, b"0\r\n\r\n");
    let mut o = b"x".to_vec();
    encode_last_chunk(&mut o);
    assert_eq!(o, b"x0\r\n\r\n");
}

/// RFC 9112 section 7.1 paragraph 2 (`chunk-data = 1*OCTET`) and paragraph 3 (a chunk-size of
/// zero ends the body): empty data must write nothing, never `0\r\n\r\n`.
#[test]
fn empty_data_never_becomes_the_last_chunk() {
    let mut o = Vec::new();
    assert_eq!(encode_chunk(b"", &mut o), 0);
    assert_eq!(o, b"");
    encode_chunk(b"ab", &mut o);
    assert_eq!(encode_chunk(&[], &mut o), 0);
    encode_last_chunk(&mut o);
    assert_eq!(o, b"2\r\nab\r\n0\r\n\r\n");
    assert_eq!(decode(&o).unwrap(), b"ab");
}

/// RFC 9112 section 7.1.3 paragraph 2: a recipient reading chunk-size, data and CRLF recovers the
/// content. Seeded random splits of random content; an empty body is just the last-chunk.
#[test]
fn chunked_round_trip_seeded() {
    assert_eq!(decode(b"0\r\n\r\n").unwrap(), b"");
    let mut rng = SplitMix64(0x5EED_C4C4_0000_0003);
    for i in 0..iterations(5_000) {
        let len = usize::try_from(rng.below(3000)).unwrap();
        let content: Vec<u8> = (0..len).map(|_| rng.next().to_le_bytes()[0]).collect();
        let mut o = Vec::new();
        let mut at = 0;
        while at < len {
            let n = usize::try_from(1 + rng.below(700)).unwrap().min(len - at);
            encode_chunk(&content[at..at + n], &mut o);
            at += n;
            if rng.below(5) == 0 {
                encode_chunk(b"", &mut o); // empty writes in the middle change nothing
            }
        }
        encode_last_chunk(&mut o);
        assert_eq!(
            decode(&o).unwrap(),
            content,
            "seed 0x5EEDC4C400000003 iteration {i}"
        );
    }
}

/// RFC 9112 section 6.1 paragraph 13: a server MUST NOT send `Transfer-Encoding` unless the
/// request indicates HTTP/1.1 (or later minor revisions); section 6.3 paragraph 2 item 8 and
/// paragraph 3: the HTTP/1.0 case is close-delimited.
#[test]
fn framing_chunked_only_for_http11_requests() {
    assert_eq!(
        framing_for_unknown_length(Version::Http11),
        Framing::Chunked
    );
    assert_eq!(
        framing_for_unknown_length(Version::Http10),
        Framing::CloseDelimited
    );
}
