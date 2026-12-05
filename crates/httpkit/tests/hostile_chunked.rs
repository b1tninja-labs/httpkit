//! Hostile-input tests for the chunked decoder: every split, every prefix, seeded mutation,
//! huge sizes, endless streams and smuggling shapes. Names begin with the `ROADMAP.md` row id.
//! Rules cited are RFC 9112 unless another RFC is named (read through the primarysource tools).
#![allow(missing_docs)]

mod hostile_common;

use hostile_common::{Xorshift, iterations};
use httpkit::{ChunkedDecoder, ChunkedError, ChunkedLimits, Progress, TrailerField};

/// Everything observable about decoding one input.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    out: Vec<u8>,
    result: Result<Progress, ChunkedError>,
    /// Octets taken, only meaningful (and compared) when the body completed.
    consumed: Option<usize>,
    trailers: Vec<TrailerField>,
}

/// Feeds `input` cut at the offsets in `cuts` (ascending). Stops at `Done` like a session would.
fn run(input: &[u8], cuts: &[usize], limits: ChunkedLimits) -> Outcome {
    let mut d = ChunkedDecoder::new(limits);
    let mut out = Vec::new();
    let mut bounds: Vec<usize> = cuts.iter().copied().filter(|&c| c < input.len()).collect();
    bounds.push(input.len());
    let (mut pos, mut result) = (0usize, Ok(Progress::NeedMore));
    for end in bounds {
        match d.feed(&input[pos..end], &mut out) {
            Err(e) => {
                result = Err(e);
                break;
            }
            Ok((n, p)) => {
                if p == Progress::NeedMore {
                    assert_eq!(n, end - pos, "NeedMore must consume everything");
                }
                pos += n;
                result = Ok(p);
                if p == Progress::Done {
                    break;
                }
            }
        }
    }
    let consumed = (result == Ok(Progress::Done)).then_some(pos);
    if result == Ok(Progress::NeedMore) {
        assert_eq!(d.finish(), Err(ChunkedError::Truncated));
    }
    Outcome {
        out,
        result,
        consumed,
        trailers: d.trailers().to_vec(),
    }
}

fn limits() -> ChunkedLimits {
    ChunkedLimits::default()
}

fn valid_fixtures() -> Vec<(&'static str, Vec<u8>, Vec<u8>)> {
    let big: Vec<u8> = (0..300u32).map(|i| (i % 251) as u8).collect();
    let mut bigm = b"12c\r\n".to_vec();
    bigm.extend_from_slice(&big);
    bigm.extend_from_slice(b"\r\n0\r\n\r\n");
    let f = |n: &'static str, m: &[u8], body: &[u8]| (n, m.to_vec(), body.to_vec());
    vec![
        f("empty", b"0\r\n\r\n", b""),
        f("one", b"5\r\nhello\r\n0\r\n\r\n", b"hello"),
        f(
            "many",
            b"1\r\na\r\n2\r\nbc\r\nA\r\n0123456789\r\n0\r\n\r\n",
            b"abc0123456789",
        ),
        f("zeros", b"0005\r\nhello\r\n000\r\n\r\n", b"hello"),
        f(
            "ext",
            b"5;a=b;c=\"d\\\"e\" ; f\r\nhello\r\n0;sig=x\r\n\r\n",
            b"hello",
        ),
        f("ws-ext", b"3 ;a \t= b\r\nabc\r\n0 ; z\r\n\r\n", b"abc"),
        f(
            "trailer",
            b"3\r\nabc\r\n0\r\nX-Sum: 1  \r\nY:\r\nZ: a\tb\r\n\r\n",
            b"abc",
        ),
        f("crlf-data", b"4\r\n\r\n\r\n\r\n0\r\n\r\n", b"\r\n\r\n"),
        ("big", bigm, big),
    ]
}

fn invalid_fixtures() -> Vec<(&'static str, &'static [u8])> {
    vec![
        ("sign", b"+5\r\nhello\r\n0\r\n\r\n"),
        ("0x", b"0x5\r\nhello\r\n0\r\n\r\n"),
        ("ws-size", b" 5\r\nhello\r\n0\r\n\r\n"),
        ("size-ws-end", b"5 \r\nhello\r\n0\r\n\r\n"),
        ("overflow", b"10000000000000000\r\nx"),
        ("huge", b"ffffffffffffffff\r\nx"),
        ("bare-lf-size", b"5\nhello\r\n0\r\n\r\n"),
        ("bare-cr-size", b"5\rhello\r\n0\r\n\r\n"),
        ("data-lf", b"5\r\nhello\n0\r\n\r\n"),
        ("data-extra", b"5\r\nhello!\r\n0\r\n\r\n"),
        ("data-cr", b"5\r\nhello\rX0\r\n\r\n"),
        ("ext-nul", b"5;a\x00\r\nhello\r\n0\r\n\r\n"),
        ("ext-cr", b"5;a=\"b\rc\"\r\nhello\r\n0\r\n\r\n"),
        ("ext-lf", b"5;a=b\nc\r\nhello\r\n0\r\n\r\n"),
        ("ext-eq", b"5;a==b\r\nhello\r\n0\r\n\r\n"),
        ("trailer-ws-colon", b"0\r\nA : b\r\n\r\n"),
        ("trailer-fold", b"0\r\nA: b\r\n c\r\n\r\n"),
        ("trailer-nul", b"0\r\nA: b\x00\r\n\r\n"),
        ("trailer-cr", b"0\r\nA: b\rc\r\n\r\n"),
        ("trailer-lf", b"0\r\nA: b\n\r\n"),
        ("final-lf", b"0\r\n\n"),
        ("final-cr", b"0\r\n\rX"),
    ]
}

/// `hostile.differential` for the chunked decoder: every split of every fixture gives the same
/// output, result, consumed count and trailers as one call. One cut at every offset, then two
/// cuts at every pair of offsets, then one octet at a time.
#[test]
fn hostile_differential_every_split_of_every_fixture_is_identical() {
    let mut all: Vec<(String, Vec<u8>)> = Vec::new();
    for (n, m, _) in valid_fixtures() {
        // trailing octets that are the next request must never be consumed
        let mut t = m.clone();
        t.extend_from_slice(b"GET / HTTP/1.1\r\n\r\n");
        all.push((format!("{n}+next"), t));
        all.push((n.to_string(), m));
    }
    for (n, m) in invalid_fixtures() {
        all.push((n.to_string(), m.to_vec()));
    }
    for (name, m) in &all {
        let whole = run(m, &[], limits());
        for c in 0..=m.len() {
            assert_eq!(run(m, &[c], limits()), whole, "{name} cut {c}");
        }
        let every: Vec<usize> = (0..m.len()).collect();
        assert_eq!(run(m, &every, limits()), whole, "{name} byte at a time");
        if m.len() <= 64 {
            for a in 0..m.len() {
                for b in a..=m.len() {
                    assert_eq!(run(m, &[a, b], limits()), whole, "{name} cuts {a},{b}");
                }
            }
        }
    }
}

/// The valid fixtures decode to their body, and consume exactly their own length, in every split.
#[test]
fn body_te_chunked_valid_fixtures_decode_in_every_split() {
    for (name, m, body) in valid_fixtures() {
        let mut next = m.clone();
        next.extend_from_slice(b"NEXT");
        for c in 0..=next.len() {
            let o = run(&next, &[c], limits());
            assert_eq!(o.result, Ok(Progress::Done), "{name} {c}");
            assert_eq!(o.out, body, "{name} {c}");
            assert_eq!(o.consumed, Some(m.len()), "{name} {c}");
        }
    }
}

/// `hostile.truncate`: every strict prefix of a valid body is `NeedMore` (and `finish` says
/// truncated); the whole is `Done`. Every prefix of an invalid fixture is `NeedMore` or an error.
/// `0\r\n\r\n` is complete, `0\r\n` is not.
#[test]
fn hostile_truncate_every_prefix_needs_more_or_errors() {
    for (name, m, body) in valid_fixtures() {
        for n in 0..m.len() {
            let o = run(&m[..n], &[], limits());
            assert_eq!(o.result, Ok(Progress::NeedMore), "{name} prefix {n}");
            assert!(body.starts_with(&o.out), "{name} prefix {n}");
        }
        assert_eq!(run(&m, &[], limits()).result, Ok(Progress::Done), "{name}");
    }
    for (name, m) in invalid_fixtures() {
        for n in 0..=m.len() {
            let o = run(&m[..n], &[], limits());
            assert!(
                matches!(o.result, Ok(Progress::NeedMore) | Err(_)),
                "{name} prefix {n}"
            );
        }
        assert!(run(m, &[], limits()).result.is_err(), "{name}");
    }
    assert_eq!(run(b"0\r\n\r\n", &[], limits()).result, Ok(Progress::Done));
    assert_eq!(run(b"0\r\n", &[], limits()).result, Ok(Progress::NeedMore));
    assert_eq!(
        run(b"0\r\n\r", &[], limits()).result,
        Ok(Progress::NeedMore)
    );
    assert_eq!(run(b"0\r", &[], limits()).result, Ok(Progress::NeedMore));
}

/// `hostile.fuzz`: seeded single and multiple bit flips, byte replacements with framing
/// characters, insertions and deletions never panic and are split-independent.
#[test]
fn hostile_fuzz_seeded_mutations_are_split_independent() {
    let fixtures = valid_fixtures();
    let mut rng = Xorshift(0x9e37_79b9_7f4a_7c15);
    let specials = [
        0u8, b'\r', b'\n', b' ', b'\t', b';', b'=', b'"', b'\\', b':', 0x80, 0xff,
    ];
    for _ in 0..iterations(20_000) {
        let (_, m, _) = &fixtures[rng.below(fixtures.len())];
        let mut v = m.clone();
        for _ in 0..=rng.below(3) {
            match rng.below(5) {
                0 => {
                    let i = rng.below(v.len());
                    v[i] ^= 1 << rng.below(8);
                }
                1 => {
                    let i = rng.below(v.len());
                    v[i] = specials[rng.below(specials.len())];
                }
                2 => {
                    let i = rng.below(v.len() + 1);
                    v.insert(i, specials[rng.below(specials.len())]);
                }
                3 if v.len() > 1 => {
                    let i = rng.below(v.len());
                    v.remove(i);
                }
                _ => {
                    let n = rng.below(v.len() + 1);
                    v.truncate(n);
                }
            }
            if v.is_empty() {
                v.push(b'0');
            }
        }
        let whole = run(&v, &[], limits());
        let mut cuts: Vec<usize> = (0..=rng.below(5)).map(|_| rng.below(v.len() + 1)).collect();
        cuts.sort_unstable();
        assert_eq!(run(&v, &cuts, limits()), whole, "{v:?} {cuts:?}");
    }
}

/// Every single-octet substitution of every fixture with a framing character is
/// split-independent and never panics; the substitution of a byte in a chunk body is the only
/// kind that can still decode.
#[test]
fn hostile_fuzz_exhaustive_single_octet_substitution() {
    for (name, m, _) in valid_fixtures() {
        if m.len() > 64 {
            continue;
        }
        for i in 0..m.len() {
            for b in [
                0u8, b'\r', b'\n', b' ', b'\t', b';', b'"', b':', 0x80, 0xff, b'g', b'+',
            ] {
                let mut v = m.clone();
                v[i] = b;
                let whole = run(&v, &[], limits());
                let every: Vec<usize> = (0..v.len()).collect();
                assert_eq!(run(&v, &every, limits()), whole, "{name} {i} {b:#x}");
                assert_eq!(run(&v, &[i], limits()), whole, "{name} {i} {b:#x}");
            }
        }
    }
}

/// RFC 9112 section 7.1 paragraph 5: sizes beyond the integer width are errors; sizes inside it
/// but beyond the body limit are refused with no data read and no allocation from the size.
#[test]
fn smug_chunk_size_huge_sizes_are_refused_without_reading_or_allocating() {
    for size in [
        "ffffffffffffffff",
        "8000000000000000",
        "7fffffffffffffff",
        "100000000",
        "ffffffff",
        "1000000000000",
    ] {
        let m = format!("{size}\r\nxxxx");
        let mut d = ChunkedDecoder::new(limits());
        let mut out = Vec::new();
        assert_eq!(
            d.feed(m.as_bytes(), &mut out),
            Err(ChunkedError::BodyTooLarge)
        );
        assert!(out.is_empty(), "{size}");
        assert_eq!(out.capacity(), 0, "{size}: nothing allocated");
    }
    for size in [
        "10000000000000000",
        "ffffffffffffffffff",
        "fffffffffffffffffffffffffffffffffffffffffffff",
    ] {
        let mut d = ChunkedDecoder::new(ChunkedLimits {
            max_size_line: 1000,
            ..limits()
        });
        let m = format!("{size}\r\n");
        assert_eq!(
            d.feed(m.as_bytes(), &mut Vec::new()),
            Err(ChunkedError::ChunkSizeOverflow),
            "{size}"
        );
    }
    // a megabyte of F digits is refused at the 17th digit, by a limit-free decoder too
    let mut d = ChunkedDecoder::new(ChunkedLimits {
        max_size_line: usize::MAX,
        max_chunk_overhead: usize::MAX,
        max_body: u64::MAX,
        ..limits()
    });
    let mut fed = 0usize;
    let mut r = Ok((0, Progress::NeedMore));
    while r.is_ok() && fed < 1 << 20 {
        r = d.feed(b"f", &mut Vec::new());
        fed += 1;
    }
    assert_eq!(r, Err(ChunkedError::ChunkSizeOverflow));
    assert_eq!(fed, 17);
}

/// An endless run of leading zeros is a size line that never ends: the line limit stops it.
#[test]
fn hdr_chunk_ext_size_endless_zeros_stop_at_the_line_limit() {
    let l = ChunkedLimits {
        max_size_line: 100,
        ..limits()
    };
    let mut d = ChunkedDecoder::new(l);
    let mut fed = 0usize;
    let mut r = Ok((0, Progress::NeedMore));
    while r.is_ok() && fed < 10_000 {
        r = d.feed(b"0", &mut Vec::new());
        fed += 1;
    }
    assert_eq!(r, Err(ChunkedError::SizeLineTooLong));
    assert_eq!(fed, 101);
}

/// `hdr.chunk-ext-size`: an endless extension, with and without a line limit in the way, is
/// stopped at exactly the limit.
#[test]
fn hdr_chunk_ext_size_endless_extension_stops_at_the_limit() {
    let l = ChunkedLimits {
        max_size_line: usize::MAX,
        max_chunk_overhead: usize::MAX,
        max_chunk_ext_total: 5000,
        ..limits()
    };
    for unit in [&b"a"[..], b";a", b";a=b", b" ", b";a=\"b\"", b";a=\"bbbb"] {
        let mut d = ChunkedDecoder::new(l);
        d.feed(b"1", &mut Vec::new()).unwrap();
        // first octet must start an extension
        let mut stream: Vec<u8> = b";x".to_vec();
        while stream.len() < 100_000 {
            stream.extend_from_slice(unit);
        }
        let mut fed = 0usize;
        let mut r = Ok((0, Progress::NeedMore));
        for b in &stream {
            r = d.feed(std::slice::from_ref(b), &mut Vec::new());
            if r.is_err() {
                break;
            }
            fed += 1;
        }
        // the stream may legitimately be refused earlier for syntax, never later than the limit
        assert!(r.is_err(), "{unit:?}");
        assert!(fed <= 5000, "{unit:?} consumed {fed}");
    }
    // the plain case lands exactly on the limit
    let mut d = ChunkedDecoder::new(l);
    d.feed(b"1;", &mut Vec::new()).unwrap();
    let mut n = 1usize;
    let mut r = Ok((0, Progress::NeedMore));
    while r.is_ok() {
        r = d.feed(b"a", &mut Vec::new());
        n += 1;
    }
    assert_eq!(r, Err(ChunkedError::ExtensionsTooLarge));
    assert_eq!(n, 5001);
}

/// `hdr.trailer-size`: endless trailer fields and an endless single field are both bounded.
#[test]
fn hdr_trailer_size_endless_trailer_stops_at_the_limits() {
    let l = ChunkedLimits {
        max_chunk_overhead: usize::MAX,
        max_trailer_total: 1000,
        max_trailer_fields: usize::MAX,
        ..limits()
    };
    // endless fields
    let mut d = ChunkedDecoder::new(l);
    d.feed(b"0\r\n", &mut Vec::new()).unwrap();
    let mut fed = 0usize;
    let mut r = Ok((0, Progress::NeedMore));
    while r.is_ok() && fed < 100_000 {
        r = d.feed(b"A:b\r\n", &mut Vec::new());
        fed += 5;
    }
    assert_eq!(r, Err(ChunkedError::TrailerTooLarge));
    assert!(fed <= 1005, "{fed}");
    assert!(d.trailers().len() * 5 <= 1000);
    // endless single value and endless single name, byte by byte
    for head in [&b"0\r\nA: "[..], b"0\r\n"] {
        let mut d = ChunkedDecoder::new(l);
        d.feed(head, &mut Vec::new()).unwrap();
        let mut n = head.len();
        let mut r = Ok((0, Progress::NeedMore));
        while r.is_ok() {
            r = d.feed(b"x", &mut Vec::new());
            n += 1;
        }
        assert_eq!(r, Err(ChunkedError::TrailerTooLarge));
        assert!(n < 1100 + head.len());
    }
    // count limit alone
    let l = ChunkedLimits {
        max_chunk_overhead: usize::MAX,
        max_trailer_total: usize::MAX,
        max_trailer_fields: 100,
        ..limits()
    };
    let mut d = ChunkedDecoder::new(l);
    d.feed(b"0\r\n", &mut Vec::new()).unwrap();
    let mut count = 0usize;
    let mut r = Ok((0, Progress::NeedMore));
    while r.is_ok() {
        r = d.feed(b"A:\r\n", &mut Vec::new());
        count += 1;
    }
    assert_eq!(r, Err(ChunkedError::TrailerTooManyFields));
    assert_eq!(count, 101);
}

/// `hdr.chunk-count`: a million one-octet chunks. Under default limits the framing budget stops
/// it long before the end and the decoder has produced only what the budget paid for; under a
/// generous budget `max_body` stops it; with both generous the decode is exact and the budget is
/// inclusive.
#[test]
fn hdr_chunk_count_a_million_one_octet_chunks_are_bounded() {
    let mut m = Vec::new();
    for _ in 0..1_000_000 {
        m.extend_from_slice(b"1\r\nx\r\n");
    }
    m.extend_from_slice(b"0\r\n\r\n");
    // default limits: framing budget of 256 KiB
    let o = run(&m, &[], limits());
    assert_eq!(o.result, Err(ChunkedError::OverheadExceeded));
    assert!(o.out.len() <= limits().max_chunk_overhead / 5 + 1);
    assert!(o.out.len() > 1000, "the budget is not absurdly small");
    // a budget large enough, but a small body limit
    let l = ChunkedLimits {
        max_chunk_overhead: usize::MAX,
        max_body: 1000,
        ..limits()
    };
    let o = run(&m, &[], l);
    assert_eq!(o.result, Err(ChunkedError::BodyTooLarge));
    assert_eq!(o.out.len(), 1000);
    // everything generous: decodes; the overhead is 5 per chunk plus 5 for the end
    let exact = 5_000_005usize;
    let l = ChunkedLimits {
        max_chunk_overhead: exact,
        max_body: 1_000_000,
        ..limits()
    };
    let o = run(&m, &[], l);
    assert_eq!(o.result, Ok(Progress::Done));
    assert_eq!(o.out.len(), 1_000_000);
    let o = run(
        &m,
        &[],
        ChunkedLimits {
            max_chunk_overhead: exact - 1,
            ..l
        },
    );
    assert_eq!(o.result, Err(ChunkedError::OverheadExceeded));
    let o = run(
        &m,
        &[],
        ChunkedLimits {
            max_body: 999_999,
            ..l
        },
    );
    assert_eq!(o.result, Err(ChunkedError::BodyTooLarge));
}

/// `0` ends the body (RFC 9112 section 7.1 paragraph 3), so a stream of `0` size lines is not a
/// loop of empty chunks: the second one is a malformed trailer field.
#[test]
fn hdr_chunk_count_zero_chunks_end_the_body() {
    let o = run(b"0\r\n0\r\n0\r\n0\r\n", &[], limits());
    assert_eq!(o.result, Err(ChunkedError::TrailerSyntax));
    assert_eq!(o.out.len(), 0);
}

/// Smuggling shapes in size lines: NUL, CR, LF, and the characters that other parsers strip or
/// treat as a line end. Each is refused; none can make the decoder reach `Done` at the wrong
/// place (RFC 9112 section 11.2, section 2.2 paragraphs 3 and 4).
#[test]
fn smug_chunk_framing_nul_cr_lf_shapes_never_complete() {
    let shapes: &[&[u8]] = &[
        b"5\x00\r\nhello\r\n0\r\n\r\n",
        b"\x005\r\nhello\r\n0\r\n\r\n",
        b"5\r\x00\nhello\r\n0\r\n\r\n",
        b"5\r\r\nhello\r\n0\r\n\r\n",
        b"5\n\nhello\r\n0\r\n\r\n",
        b"5\n\rhello\r\n0\r\n\r\n",
        b"5\x0b\r\nhello\r\n0\r\n\r\n",
        b"5\x0c\r\nhello\r\n0\r\n\r\n",
        b"5\x1f\r\nhello\r\n0\r\n\r\n",
        b"5\x7f\r\nhello\r\n0\r\n\r\n",
        b"5;\x00\r\nhello\r\n0\r\n\r\n",
        b"5;a=\"\x00\"\r\nhello\r\n0\r\n\r\n",
        b"5;a=\"\r\n\"\r\nhello\r\n0\r\n\r\n",
        b"5;a=\"\\\r\n\"\r\nhello\r\n0\r\n\r\n",
        b"5;a=b\r\x00\nhello\r\n0\r\n\r\n",
        b"5;a=b\n\r\nhello\r\n0\r\n\r\n",
        b"5\r\nhello\r\x00\n0\r\n\r\n",
        b"5\r\nhello\n\r\n0\r\n\r\n",
        b"5\r\nhello\r\r\n0\r\n\r\n",
        b"5\r\nhello\x00\r\n0\r\n\r\n",
        b"5\r\nhello\r\n0\r\n\r\x00",
        b"5\r\nhello\r\n0\r\n\r\r",
        b"5\r\nhello\r\n0\r\n\n",
        b"5\r\nhello\r\n0\n\r\n",
        b"5\r\nhello\r\n0\r\r\n\r\n",
        b"5\r\nhello\r\n0\r\nA: b\x00\r\n\r\n",
        b"5\r\nhello\r\n0\r\nA: b\r\x00\n\r\n",
        b"5\r\nhello\r\n0\r\nA\x00: b\r\n\r\n",
        b"5\r\nhello\r\n0\r\nA: b\r\r\n\r\n",
        b"5\r\nhello\r\n0\r\nA: b\n\n",
        b"5\r\nhello\r\n0\r\nA: b\r\n\x00\r\n",
        b"5\r\nhello\r\n0\r\nA: b\r\n\n",
        b"5\r\nhello\r\n0\r\nA: b\r\n\r\x00",
    ];
    for s in shapes {
        let o = run(s, &[], limits());
        assert!(
            o.result.is_err() || o.result == Ok(Progress::NeedMore),
            "{s:?}"
        );
        assert_ne!(o.result, Ok(Progress::Done), "{s:?}");
        let every: Vec<usize> = (0..s.len()).collect();
        assert_eq!(run(s, &every, limits()), o, "{s:?}");
    }
    // a request hidden after a bare-LF terminated last chunk is never reached
    let smuggled = b"5\r\nhello\r\n0\n\nGET /admin HTTP/1.1\r\nHost: x\r\n\r\n";
    assert_eq!(
        run(smuggled, &[], limits()).result,
        Err(ChunkedError::BareLf)
    );
    // the same hidden request after a proper end is left unconsumed for the caller
    let proper = b"5\r\nhello\r\n0\r\n\r\nGET /admin HTTP/1.1\r\n\r\n";
    let o = run(proper, &[], limits());
    assert_eq!(o.consumed, Some(15));
}

/// `body.chunked.trailer`: trailer fields that name framing or routing fields are returned as
/// trailers, never acted upon or merged: the decoder has no header section to merge into.
#[test]
fn body_chunked_trailer_framing_fields_are_only_data() {
    let m = b"3\r\nabc\r\n0\r\nContent-Length: 999\r\nTransfer-Encoding: identity\r\nHost: evil\r\n\r\n";
    let o = run(m, &[], limits());
    assert_eq!(o.result, Ok(Progress::Done));
    assert_eq!(o.out, b"abc");
    assert_eq!(o.trailers.len(), 3);
    assert_eq!(o.trailers[0].name, "Content-Length");
    assert_eq!(o.trailers[0].value, "999");
}
